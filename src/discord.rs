//! Discord control through the `deckd` Vencord plugin (tools/vencord-deckd). deckd listens on 127.0.0.1 only; the plugin
//! inside Discord connects, reports mute / deafen / voice state, and carries out the commands deckd sends back.

use serde_json::{Value, json};
use std::{
    net::{TcpListener, TcpStream},
    sync::{Mutex, Once, mpsc},
    time::Duration,
};
use tungstenite::{
    Message,
    handshake::server::{ErrorResponse, Request, Response},
};

pub const PORT: u16 = 4457;

/// Commands a `discord` action can name, with a title for the window.
pub const COMMANDS: [(&str, &str); 5] = [("mute", "Mute / unmute"), ("deafen", "Deafen / undeafen"), ("leave", "Leave voice channel"), ("share_game", "Share game / stop sharing"), ("share_screen", "Share screen 1 / stop sharing")];

pub fn validate(command: &str) -> Result<(), String> {
    if COMMANDS.iter().any(|(c, _)| *c == command) {
        return Ok(());
    }
    let names: Vec<&str> = COMMANDS.iter().map(|c| c.0).collect();
    Err(format!("unknown discord command {command:?}: use {}", names.join(", ")))
}

/// States a smart-key layout can follow, with a title for the window.
pub const CONTEXTS: [(&str, &str); 3] = [("discord:call", "Discord: in a call"), ("discord:streaming", "Discord: streaming"), ("discord:dm", "Discord: DM open")];

/// Program names (without ".exe") that count as Discord being in front.
pub fn is_discord(app: &str) -> bool {
    let app = app.to_lowercase();
    matches!(app.trim_end_matches(".exe"), "discord" | "discordptb" | "discordcanary" | "vesktop")
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct State {
    pub streaming: bool,
    pub dm: bool,
    pub muted: bool,
    pub deafened: bool,
    pub in_voice: bool,
}

struct Link {
    /// Counts connections, so a replaced connection can't clear the newer one's state.
    id: u64,
    send: Option<mpsc::Sender<String>>,
    state: State,
}

static LINK: Mutex<Link> = Mutex::new(Link { id: 0, send: None, state: State { streaming: false, dm: false, muted: false, deafened: false, in_voice: false } });

fn link() -> std::sync::MutexGuard<'static, Link> {
    LINK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Latest state reported by Discord (all off while the plugin isn't connected).
pub fn state() -> State {
    link().state
}

impl State {
    /// Most specific first: it decides which layout wins when several apply.
    pub fn contexts(&self) -> Vec<&'static str> {
        [(self.streaming, CONTEXTS[1].0), (self.in_voice, CONTEXTS[0].0), (self.dm, CONTEXTS[2].0)].into_iter().filter(|c| c.0).map(|c| c.1).collect()
    }
}

pub fn run(command: &str) -> Result<(), String> {
    validate(command)?;
    let msg = json!({ "type": "command", "command": command }).to_string();
    match &link().send {
        Some(tx) if tx.send(msg).is_ok() => Ok(()),
        _ => Err("Discord is not connected: it needs the deckd Vencord plugin enabled, and the deckd window (or serve) running".into()),
    }
}

/// Start listening (once). A port that is already taken just leaves Discord buttons disconnected.
pub fn start(log: impl Fn(String) + Send + 'static) {
    static START: Once = Once::new();
    START.call_once(|| match TcpListener::bind(("127.0.0.1", PORT)) {
        Ok(l) => {
            std::thread::spawn(move || accept_loop(l));
        }
        Err(e) => log(format!("Discord bridge off: cannot listen on 127.0.0.1:{PORT}: {e}")),
    });
}

fn accept_loop(listener: TcpListener) {
    for stream in listener.incoming().flatten() {
        std::thread::spawn(move || serve(stream));
    }
}

/// Only Discord's own pages may connect: any website can try to open a socket to localhost.
fn allowed_origin(origin: &str) -> bool {
    matches!(origin, "https://discord.com" | "https://ptb.discord.com" | "https://canary.discord.com")
}

#[allow(clippy::result_large_err)] // the signature tungstenite asks for
fn check(req: &Request, res: Response) -> Result<Response, ErrorResponse> {
    if req.headers().get("Origin").and_then(|v| v.to_str().ok()).is_some_and(allowed_origin) {
        Ok(res)
    } else {
        let mut no = ErrorResponse::new(None);
        *no.status_mut() = tungstenite::http::StatusCode::FORBIDDEN;
        Err(no)
    }
}

fn serve(stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let Ok(mut ws) = tungstenite::accept_hdr(stream, check) else { return };
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(30)));
    let (tx, rx) = mpsc::channel::<String>();
    let id = {
        let mut l = link();
        l.id += 1;
        l.send = Some(tx);
        l.state = State::default();
        l.id
    };
    'connected: loop {
        while let Ok(msg) = rx.try_recv() {
            if ws.send(Message::text(msg)).is_err() {
                break 'connected;
            }
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                if let Some(s) = parse_state(t.as_str()) {
                    let mut l = link();
                    if l.id == id {
                        l.state = s;
                    }
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
        // a newer connection (Discord reloaded) took over
        if link().id != id {
            break;
        }
    }
    let mut l = link();
    if l.id == id {
        l.send = None;
        l.state = State::default();
    }
}

fn parse_state(text: &str) -> Option<State> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v["type"] != "state" {
        return None;
    }
    let flag = |k: &str| v[k].as_bool().unwrap_or(false);
    Some(State { streaming: flag("streaming"), dm: flag("dm"), muted: flag("muted"), deafened: flag("deafened"), in_voice: flag("inVoice") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tungstenite::client::IntoClientRequest;

    #[test]
    fn plugin_connects_reports_state_and_gets_commands() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || accept_loop(l));
        let connect = |origin: &str| {
            let mut req = format!("ws://{addr}/").into_client_request().unwrap();
            req.headers_mut().insert("Origin", origin.parse().unwrap());
            tungstenite::client(req, TcpStream::connect(addr).unwrap())
        };
        assert!(connect("https://evil.example").is_err());

        let (mut ws, _) = connect("https://discord.com").unwrap();
        ws.send(Message::text(r#"{"type":"state","muted":true,"deafened":false,"inVoice":true}"#)).unwrap();
        for _ in 0..100 {
            if state().muted {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state(), State { muted: true, deafened: false, in_voice: true, ..State::default() });
        assert_eq!(state().contexts(), vec!["discord:call"]);
        run("deafen").unwrap();
        assert!(ws.read().unwrap().to_text().unwrap().contains("deafen"));
        assert!(run("dance").is_err());
    }
}
