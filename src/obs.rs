//! OBS Studio control over its built-in WebSocket server (obs-websocket 5, OBS 28+; Tools > WebSocket Server Settings).
//! Actions open a short connection each; button states are polled on a separate thread so the deck loop never waits on OBS.

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    net::{TcpStream, ToSocketAddrs},
    sync::{Mutex, Once},
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket};

const TIMEOUT: Duration = Duration::from_millis(1500);

/// `[obs]` in deck.toml.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub host: String,
    pub port: u16,
    /// The server password shown in OBS (empty = authentication turned off there).
    pub password: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { host: "127.0.0.1".into(), port: 4455, password: String::new() }
    }
}

impl Settings {
    pub fn is_default(&self) -> bool {
        *self == Settings::default()
    }
}

static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);

/// Called whenever a config is loaded or its OBS settings are edited.
pub fn configure(s: &Settings) {
    *lock(&SETTINGS) = Some(s.clone());
}

fn settings() -> Settings {
    lock(&SETTINGS).clone().unwrap_or_default()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Commands an `obs` action can name, with a title for the window. The scene commands and `mute` need a `target`.
pub const COMMANDS: [(&str, &str); 10] = [
    ("record", "Start / stop recording"),
    ("record_pause", "Pause / resume recording"),
    ("stream", "Start / stop streaming"),
    ("stop", "Stop stream and recording"),
    ("scene", "Switch scene"),
    ("scene_toggle", "Scene and back"),
    ("mute", "Mute / unmute source"),
    ("virtualcam", "Virtual camera on / off"),
    ("replay_buffer", "Replay buffer on / off"),
    ("save_replay", "Save replay"),
];

pub fn needs_target(command: &str) -> bool {
    matches!(command, "scene" | "scene_toggle" | "mute")
}

/// States a smart-key layout can follow, with a title for the window.
pub const CONTEXTS: [(&str, &str); 3] = [("obs:streaming", "OBS: streaming"), ("obs:recording", "OBS: recording"), ("obs:live", "OBS: streaming or recording")];

/// Is this program (with or without ".exe") OBS?
pub fn is_obs(app: &str) -> bool {
    matches!(app.to_lowercase().trim_end_matches(".exe"), "obs64" | "obs32" | "obs")
}

pub fn validate(command: &str, target: &str) -> Result<(), String> {
    if !COMMANDS.iter().any(|(c, _)| *c == command) {
        let names: Vec<&str> = COMMANDS.iter().map(|c| c.0).collect();
        return Err(format!("unknown obs command {command:?}: use {}", names.join(", ")));
    }
    if needs_target(command) && target.trim().is_empty() {
        return Err(format!("obs {command} needs a target (the {} name in OBS)", if command == "mute" { "source" } else { "scene" }));
    }
    Ok(())
}

pub struct Client {
    ws: WebSocket<TcpStream>,
    next_id: u64,
}

fn auth_string(password: &str, salt: &str, challenge: &str) -> String {
    let secret = B64.encode(Sha256::digest(format!("{password}{salt}")));
    B64.encode(Sha256::digest(format!("{secret}{challenge}")))
}

impl Client {
    pub fn connect(s: &Settings) -> Result<Client, String> {
        let at = format!("{}:{}", s.host, s.port);
        let unreachable = |e: String| format!("cannot reach OBS at {at} (is it running, with Tools > WebSocket Server Settings enabled?): {e}");
        let addr = at.to_socket_addrs().map_err(|e| unreachable(e.to_string()))?.next().ok_or_else(|| unreachable("no address".into()))?;
        let tcp = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(|e| unreachable(e.to_string()))?;
        tcp.set_read_timeout(Some(TIMEOUT)).and_then(|_| tcp.set_write_timeout(Some(TIMEOUT))).map_err(|e| unreachable(e.to_string()))?;
        let (ws, _) = tungstenite::client(format!("ws://{at}/"), tcp).map_err(|e| unreachable(e.to_string()))?;
        let mut c = Client { ws, next_id: 0 };

        let hello = c.read_op(0)?;
        let mut identify = json!({ "rpcVersion": 1, "eventSubscriptions": 0 });
        if let Some(a) = hello.get("authentication") {
            if s.password.is_empty() {
                return Err("OBS asks for a password: enter it in deckd's settings (OBS: Tools > WebSocket Server Settings > Show Connect Info)".into());
            }
            let part = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or_default();
            identify["authentication"] = json!(auth_string(&s.password, part("salt"), part("challenge")));
        }
        c.send(1, identify)?;
        c.read_op(2).map_err(|e| format!("OBS refused the connection (wrong password?): {e}"))?;
        Ok(c)
    }

    fn send(&mut self, op: u8, d: Value) -> Result<(), String> {
        self.ws.send(Message::text(json!({ "op": op, "d": d }).to_string())).map_err(|e| format!("OBS connection lost: {e}"))
    }

    /// The `d` of the next message with this opcode (anything else is skipped).
    fn read_op(&mut self, op: u64) -> Result<Value, String> {
        let end = Instant::now() + TIMEOUT;
        while Instant::now() < end {
            match self.ws.read().map_err(|e| format!("OBS connection lost: {e}"))? {
                Message::Text(t) => {
                    let mut v: Value = serde_json::from_str(t.as_str()).map_err(|e| format!("bad message from OBS: {e}"))?;
                    if v["op"].as_u64() == Some(op) {
                        return Ok(v["d"].take());
                    }
                }
                Message::Close(f) => return Err(f.map_or("OBS closed the connection".into(), |f| format!("OBS closed the connection: {} ({})", f.reason, f.code))),
                _ => {}
            }
        }
        Err("OBS did not answer in time".into())
    }

    pub fn request(&mut self, kind: &str, data: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id.to_string();
        self.send(6, json!({ "requestType": kind, "requestId": id, "requestData": data }))?;
        loop {
            let mut d = self.read_op(7)?;
            if d["requestId"].as_str() != Some(&id) {
                continue;
            }
            if d["requestStatus"]["result"].as_bool() != Some(true) {
                let why = d["requestStatus"]["comment"].as_str().unwrap_or("request failed");
                return Err(format!("OBS {kind}: {why} (code {})", d["requestStatus"]["code"]));
            }
            return Ok(d["responseData"].take());
        }
    }

    pub fn scenes(&mut self) -> Result<Vec<String>, String> {
        let v = self.request("GetSceneList", json!({}))?;
        // OBS lists scenes bottom-up
        Ok(names(&v["scenes"], "sceneName").into_iter().rev().collect())
    }

    pub fn inputs(&mut self) -> Result<Vec<String>, String> {
        let v = self.request("GetInputList", json!({}))?;
        Ok(names(&v["inputs"], "inputName"))
    }
}

fn names(list: &Value, key: &str) -> Vec<String> {
    list.as_array().into_iter().flatten().filter_map(|x| x[key].as_str().map(String::from)).collect()
}

/// Run one `obs` action.
pub fn run(command: &str, target: &str) -> Result<(), String> {
    validate(command, target)?;
    run_on(&mut Client::connect(&settings())?, command, target)
}

/// The scene that was on air before the current one: where `scene_toggle` goes back to.
static BACK: Mutex<Option<String>> = Mutex::new(None);

fn current_scene(c: &mut Client) -> Result<String, String> {
    let v = c.request("GetCurrentProgramScene", json!({}))?;
    Ok(v["sceneName"].as_str().or(v["currentProgramSceneName"].as_str()).unwrap_or_default().to_string())
}

fn run_on(c: &mut Client, command: &str, target: &str) -> Result<(), String> {
    let (kind, data) = match command {
        // only ever stops: OBS's own toggles would start whichever of the two is not running
        "stop" => {
            for (status, stop) in [("GetStreamStatus", "StopStream"), ("GetRecordStatus", "StopRecord")] {
                if c.request(status, json!({}))?["outputActive"].as_bool() == Some(true) {
                    c.request(stop, json!({}))?;
                }
            }
            return Ok(());
        }
        "scene_toggle" => {
            let now = current_scene(c)?;
            let to = if now == target {
                lock(&BACK).clone().filter(|b| b != target).ok_or("no earlier OBS scene to go back to yet")?
            } else {
                *lock(&BACK) = Some(now);
                target.to_string()
            };
            ("SetCurrentProgramScene", json!({ "sceneName": to }))
        }
        "record" => ("ToggleRecord", json!({})),
        "record_pause" => ("ToggleRecordPause", json!({})),
        "stream" => ("ToggleStream", json!({})),
        "virtualcam" => ("ToggleVirtualCam", json!({})),
        "replay_buffer" => ("ToggleReplayBuffer", json!({})),
        "save_replay" => ("SaveReplayBuffer", json!({})),
        "scene" => ("SetCurrentProgramScene", json!({ "sceneName": target })),
        "mute" => ("ToggleInputMute", json!({ "inputName": target })),
        other => return Err(format!("unknown obs command {other:?}")),
    };
    c.request(kind, data).map(|_| ())
}

/// What OBS is doing right now (everything off while it can't be reached).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub recording: bool,
    pub streaming: bool,
    pub virtualcam: bool,
    pub replay: bool,
    pub scene: String,
    pub muted: BTreeMap<String, bool>,
}

impl State {
    /// Most specific first: it decides which layout wins when several define the same key.
    pub fn contexts(&self) -> Vec<&'static str> {
        [(self.streaming, CONTEXTS[0].0), (self.recording, CONTEXTS[1].0), (self.streaming || self.recording, CONTEXTS[2].0)].into_iter().filter(|c| c.0).map(|c| c.1).collect()
    }
}

struct Watch {
    wanted_at: Option<Instant>,
    sources: Vec<String>,
    state: State,
}

static WATCH: Mutex<Watch> = Mutex::new(Watch { wanted_at: None, sources: Vec::new(), state: State { recording: false, streaming: false, virtualcam: false, replay: false, scene: String::new(), muted: BTreeMap::new() } });

/// Ask for fresh state (call repeatedly while a button follows OBS; polling stops a few seconds after the last call).
/// `sources` are the inputs whose mute state is needed. Returns the latest known state without blocking.
pub fn state(sources: Vec<String>) -> State {
    static START: Once = Once::new();
    let current = {
        let mut w = lock(&WATCH);
        w.wanted_at = Some(Instant::now());
        w.sources = sources;
        w.state.clone()
    };
    START.call_once(|| {
        std::thread::spawn(poll_loop);
    });
    current
}

fn poll_loop() {
    let mut client: Option<(Settings, Client)> = None;
    loop {
        let (wanted, sources) = {
            let w = lock(&WATCH);
            (w.wanted_at.is_some_and(|t| t.elapsed() < Duration::from_secs(3)), w.sources.clone())
        };
        let mut pause = Duration::from_millis(400);
        if wanted {
            let now = settings();
            if client.as_ref().is_some_and(|(s, _)| *s != now) {
                client = None;
            }
            if client.is_none() {
                client = Client::connect(&now).ok().map(|c| (now, c));
            }
            match client.as_mut().map(|(_, c)| read_state(c, &sources)) {
                Some(Ok(s)) => {
                    let old = std::mem::replace(&mut lock(&WATCH).state, s.clone()).scene;
                    if !old.is_empty() && old != s.scene {
                        *lock(&BACK) = Some(old); // also when the scene was changed in OBS itself
                    }
                }
                _ => {
                    client = None;
                    lock(&WATCH).state = State::default();
                    pause = Duration::from_secs(3); // OBS is closed or refusing: don't hammer it
                }
            }
        } else {
            client = None;
        }
        std::thread::sleep(pause);
    }
}

fn read_state(c: &mut Client, sources: &[String]) -> Result<State, String> {
    let active = |v: Value| v["outputActive"].as_bool().unwrap_or(false);
    let mut s = State {
        recording: active(c.request("GetRecordStatus", json!({}))?),
        streaming: active(c.request("GetStreamStatus", json!({}))?),
        ..State::default()
    };
    // these two answer with an error when OBS has no virtual camera / replay buffer set up: that just means "off"
    s.virtualcam = c.request("GetVirtualCamStatus", json!({})).map(active).unwrap_or(false);
    s.replay = c.request("GetReplayBufferStatus", json!({})).map(active).unwrap_or(false);
    s.scene = current_scene(c)?;
    for name in sources {
        // a source that doesn't exist (renamed in OBS) just reads as not muted
        if let Ok(v) = c.request("GetInputMute", json!({ "inputName": name })) {
            s.muted.insert(name.clone(), v["inputMuted"].as_bool().unwrap_or(false));
        }
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A stand-in for OBS: checks the password handshake, then answers `count` requests and returns what was asked.
    fn mock(password: &'static str, count: usize) -> (Settings, std::thread::JoinHandle<Vec<Value>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let mut ws = tungstenite::accept(l.accept().unwrap().0).unwrap();
            let say = |ws: &mut WebSocket<TcpStream>, v: Value| ws.send(Message::text(v.to_string())).unwrap();
            say(&mut ws, json!({ "op": 0, "d": { "authentication": { "salt": "s", "challenge": "c" } } }));
            let identify: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            if identify["d"]["authentication"] != json!(auth_string(password, "s", "c")) {
                ws.close(None).unwrap();
                let _ = ws.read();
                return Vec::new();
            }
            say(&mut ws, json!({ "op": 2, "d": {} }));
            (0..count)
                .map(|_| {
                    let r: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
                    let ok = r["d"]["requestData"]["sceneName"] != json!("missing");
                    say(&mut ws, json!({ "op": 7, "d": { "requestId": r["d"]["requestId"], "requestStatus": { "result": ok, "code": if ok { 100 } else { 600 } }, "responseData": { "sceneName": "Game", "outputActive": r["d"]["requestType"] == "GetRecordStatus" } } }));
                    r["d"].clone()
                })
                .collect()
        });
        (Settings { port, password: password.into(), ..Settings::default() }, h)
    }

    #[test]
    fn signs_in_and_sends_requests() {
        let (s, server) = mock("secret", 3);
        let mut c = Client::connect(&s).unwrap();
        run_on(&mut c, "scene", "Game").unwrap();
        run_on(&mut c, "mute", "Mic/Aux").unwrap();
        assert!(run_on(&mut c, "scene", "missing").is_err());
        let got = server.join().unwrap();
        assert_eq!(got[0]["requestType"], "SetCurrentProgramScene");
        assert_eq!(got[0]["requestData"]["sceneName"], "Game");
        assert_eq!(got[1]["requestType"], "ToggleInputMute");
        assert_eq!(got[1]["requestData"]["inputName"], "Mic/Aux");
    }

    /// The stand-in is recording (not streaming) with "Game" on air.
    #[test]
    fn stop_never_starts_anything_and_scenes_toggle_back() {
        let (s, server) = mock("secret", 7);
        let mut c = Client::connect(&s).unwrap();
        run_on(&mut c, "stop", "").unwrap();
        run_on(&mut c, "scene_toggle", "Be right back").unwrap(); // from Game to the target
        *lock(&BACK) = Some("Starting soon".into());
        run_on(&mut c, "scene_toggle", "Game").unwrap(); // already there: back to the earlier scene
        let got = server.join().unwrap();
        let asked: Vec<&str> = got.iter().filter_map(|r| r["requestType"].as_str()).collect();
        assert_eq!(asked, ["GetStreamStatus", "GetRecordStatus", "StopRecord", "GetCurrentProgramScene", "SetCurrentProgramScene", "GetCurrentProgramScene", "SetCurrentProgramScene"]);
        assert_eq!(got[4]["requestData"]["sceneName"], "Be right back");
        assert_eq!(got[6]["requestData"]["sceneName"], "Starting soon");
    }

    #[test]
    fn contexts_follow_the_outputs() {
        assert!(State::default().contexts().is_empty());
        assert_eq!(State { recording: true, ..State::default() }.contexts(), ["obs:recording", "obs:live"]);
        assert_eq!(State { streaming: true, ..State::default() }.contexts(), ["obs:streaming", "obs:live"]);
    }

    #[test]
    fn wrong_password_is_an_error() {
        let (mut s, server) = mock("secret", 0);
        s.password = "nope".into();
        assert!(Client::connect(&s).is_err());
        server.join().unwrap();
    }

    #[test]
    fn validation() {
        assert!(validate("record", "").is_ok());
        assert!(validate("scene", " ").is_err());
        assert!(validate("dance", "").is_err());
    }
}
