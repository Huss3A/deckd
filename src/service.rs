//! The deck service: connect, upload the layout, run button actions, keep the heartbeat, reload on config change.
//! Runs on its own thread; the GUI (or the console `serve` command) watches `Status`.

use crate::{
    actions,
    config::{Action, Config, StateSource, DOUBLE_MS, REPEAT_DELAY_MS, REPEAT_MAX_SECS},
    layout,
    protocol::{self, cmd, Event, HEARTBEAT_EVERY, PACKET},
};
use hidapi::{HidApi, HidDevice};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

const DEBOUNCE: Duration = Duration::from_millis(40); // a flaky cable once produced phantom presses; kept short so double taps work
const LOG_LINES: usize = 200;

#[derive(Default)]
pub struct Status {
    pub connected: bool,
    pub info: String,
    pub log: VecDeque<String>,
    /// Last button press seen (index, when) so the GUI can flash it.
    pub pressed: Option<(u8, Instant)>,
    /// Set when the config file on disk could not be loaded (the service keeps the old config).
    pub config_error: Option<String>,
    /// Page currently shown on the deck (1-based, 0 = not connected yet).
    pub page: u8,
    /// Name of the app profile the smart keys show (None = default layout).
    pub profile: Option<String>,
    /// Rim color currently shown on each deck button (None = plain tile); the window mirrors it.
    pub rims: [Option<[u8; 3]>; 14],
}

#[derive(Clone)]
pub struct Ctx {
    pub status: Arc<Mutex<Status>>,
    /// Called after any status change (the GUI uses it to repaint).
    pub notify: Arc<dyn Fn() + Send + Sync>,
    /// Also print log lines to the console.
    pub echo: bool,
    /// Set to ask the service to finish what it is doing (never mid-transfer) and end.
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// Set by the service once it has stopped and released the deck.
    stopped: Arc<std::sync::atomic::AtomicBool>,
}

impl Ctx {
    pub fn new(echo: bool, notify: Arc<dyn Fn() + Send + Sync>) -> Ctx {
        Ctx { status: Arc::new(Mutex::new(Status::default())), notify, echo, stop: Arc::default(), stopped: Arc::default() }
    }

    fn stopping(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Ask the service to stop and wait (up to `wait`) until it has let go of the deck. Call this before the process exits:
    /// killing the process in the middle of a transfer leaves the deck wedged until the USB cable is replugged.
    pub fn shutdown(&self, wait: Duration) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let end = Instant::now() + wait;
        while !self.stopped.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Status) -> R) -> R {
        let r = f(&mut self.status.lock().unwrap_or_else(|e| e.into_inner()));
        (self.notify)();
        r
    }

    pub fn log(&self, msg: impl Into<String>) {
        let msg = msg.into();
        if self.echo {
            println!("{msg}");
        }
        let line = format!("{} {msg}", chrono::Local::now().format("%H:%M:%S"));
        if let Some(p) = LOG_FILE.get() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "{line}");
            }
        }
        self.with(|s| {
            s.log.push_back(line);
            while s.log.len() > LOG_LINES {
                s.log.pop_front();
            }
        });
    }
}

/// `deckd.log` next to the config: every log line is also appended here (so it can be read or copied after the fact).
static LOG_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
/// `events.ndjson` next to the config: one JSON object per deck event, read by `deckd events`.
static EVENTS_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// File names the service writes beside the config; `deckd status` and `deckd events` read them.
pub const STATUS_FILE: &str = "status.json";
pub const EVENTS_NAME: &str = "events.ndjson";

pub fn sibling(config: &Path, name: &str) -> PathBuf {
    config.parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")).join(name)
}

fn init_log_file(config: &Path) {
    let p = sibling(config, "deckd.log");
    // start a fresh file when the old one has grown large
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::remove_file(&p);
    }
    let _ = LOG_FILE.set(p);
    let e = sibling(config, EVENTS_NAME);
    if std::fs::metadata(&e).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::remove_file(&e);
    }
    let _ = EVENTS_FILE.set(e);
}

/// Appends one event line (`event` plus any extra fields) to the events file.
fn emit(event: &str, extra: serde_json::Value) {
    let Some(p) = EVENTS_FILE.get() else { return };
    let now = chrono::Local::now();
    let mut o = serde_json::json!({ "ts_ms": now.timestamp_millis(), "time": now.format("%H:%M:%S%.3f").to_string(), "event": event });
    if let (Some(m), Some(x)) = (o.as_object_mut(), extra.as_object()) {
        m.extend(x.clone());
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{o}");
    }
}

fn pos_of(index: u8) -> String {
    format!("{},{}", index % 5, index / 5)
}

/// Keeps `status.json` current (every 2 s, and right away on a change) so `deckd status` can tell whether a service is running.
fn status_writer(config: PathBuf, ctx: Ctx) {
    let path = sibling(&config, STATUS_FILE);
    let mut last = String::new();
    let mut written = Instant::now() - Duration::from_secs(10);
    while !ctx.stopping() {
        let (connected, info, page, err) = {
            let s = ctx.status.lock().unwrap_or_else(|e| e.into_inner());
            (s.connected, s.info.clone(), s.page, s.config_error.clone())
        };
        let profile = ctx.status.lock().unwrap_or_else(|e| e.into_inner()).profile.clone();
        let body = serde_json::json!({ "pid": std::process::id(), "connected": connected, "info": info, "page": page, "profile": profile, "config_error": err, "config": config.display().to_string() }).to_string();
        if body != last || written.elapsed() >= Duration::from_secs(2) {
            let doc = serde_json::json!({ "updated_ms": chrono::Local::now().timestamp_millis(), "state": serde_json::from_str::<serde_json::Value>(&body).unwrap_or_default() });
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, doc.to_string()).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
            last = body;
            written = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // clean shutdown: say so instead of leaving a stale "connected"
    let doc = serde_json::json!({ "updated_ms": chrono::Local::now().timestamp_millis(), "state": { "pid": std::process::id(), "connected": false, "stopped": true } });
    let _ = std::fs::write(&path, doc.to_string());
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Hash of the picture each deck cell currently shows (so an identical picture is never sent twice in a row).
static LAST_SENT: Mutex<[Option<u64>; 14]> = Mutex::new([None; 14]);

fn upload_layout(dev: &HidDevice, cfg: &Config, page: u8, ctx: &Ctx, live: &layout::Live) -> Result<(), String> {
    let zip = layout::build_zip_live(cfg, page, live)?;
    protocol::upload_zip(dev, cmd::FULL_LAYOUT, &zip, true)?;
    let mut hashes = [None; 14];
    for (i, h) in hashes.iter_mut().enumerate() {
        *h = layout::cell_png_hash(cfg, page, (i % 5) as u8, (i / 5) as u8, None, live);
    }
    *LAST_SENT.lock().unwrap_or_else(|e| e.into_inner()) = hashes;
    ctx.with(|s| s.rims = [None; 14]); // a full layout carries no rims
    ctx.log(format!("page {page}/{}: layout uploaded ({} bytes)", cfg.page_count(), zip.len()));
    Ok(())
}

#[derive(Debug, Clone, Copy)]
enum Fire {
    Single,
    Double,
    Repeat,
    TapHold,
}

/// Which gesture fired (picks the rim color).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Glow {
    Tap,
    Double,
    Hold,
    Repeat,
}

/// Flash requests collected while handling a press; the session loop sends them to the deck.
type GlowQueue = Vec<(u8, Glow)>;

fn send_cell(dev: &HidDevice, ctx: &Ctx, cfg: &Config, page: u8, idx: usize, rim: Option<([u8; 3], u32, u32)>, live: &layout::Live) -> Result<(), String> {
    // a wide slot whose display belongs to the firmware (clock / stats) has no picture to draw a rim on
    if idx == 13 && cfg.button_at(page, 3, 2).is_some_and(|b| b.face.is_firmware()) {
        return Ok(());
    }
    let (col, row) = ((idx % 5) as u8, (idx / 5) as u8);
    // Re-sending the picture the cell already shows (same name, same content) makes the deck blank it: skip those.
    let hash = layout::cell_png_hash(cfg, page, col, row, rim, live);
    let unchanged = hash.is_some() && idx < 14 && LAST_SENT.lock().unwrap_or_else(|e| e.into_inner())[idx] == hash;
    if !unchanged {
        let zip = layout::cell_zip(cfg, page, col, row, rim, live)?;
        protocol::upload_zip(dev, cmd::PARTIAL_LAYOUT, &zip, false)?;
        if idx < 14 {
            LAST_SENT.lock().unwrap_or_else(|e| e.into_inner())[idx] = hash;
        }
    }
    // let the window show the same rim the deck now shows
    let color = rim.map(|r| r.0);
    if idx < 14 && ctx.status.lock().unwrap_or_else(|e| e.into_inner()).rims[idx] != color {
        ctx.with(|s| s.rims[idx] = color);
    }
    Ok(())
}

/// Per-button press tracking for double-tap and hold.
#[derive(Clone, Copy, Default)]
struct Key {
    down: Option<Instant>,
    /// A first tap is waiting to see whether a second one follows.
    tap_at: Option<Instant>,
    /// The current press began inside the window of a first tap (second press of a double tap / tap-then-hold).
    armed: bool,
    /// The repeat action is running; `last_repeat` is when it last fired.
    repeating: bool,
    last_repeat: Option<Instant>,
    /// While holding: the hold-step duration (ms) whose rim is currently shown on the deck.
    tier_shown: Option<u16>,
}

/// The wide slot (button 13) does not report like the normal buttons (decoded 2026-11-14, see NOTES.md): a short tap arrives as a
/// burst of quick down/up pairs with stepping state bytes (c8, c9, ca, ...), a long press as one down (c8) and one up with state 01.
/// The owner asked (2026-11-14) that nothing is dropped: every down/up from the wide slot is handled as a real press/release, whatever
/// its state byte, and the owner judges whether detection is right. (A burst filter existed before; see git history.)
#[derive(Default)]
struct WideFilter;

impl WideFilter {
    /// Normal buttons: only state 01 counts. The wide slot (index 13): every event counts.
    fn accept(&mut self, index: u8, state: u8, _pressed: bool) -> bool {
        index == 13 || state == 0x01
    }
}

fn make_live(sampler: &crate::sysstats::Sampler, anim_start: Instant, active: [bool; 14]) -> layout::Live {
    layout::Live { now: chrono::Local::now(), stats: sampler.stats(), tick_ms: anim_start.elapsed().as_millis() as u64, active }
}

/// Which layout a key's button comes from (a profile's key has its own toggle state).
fn layout_of(cfg: &Config, index: u8) -> Option<usize> {
    cfg.profile_owner(index % 5, index / 5)
}

/// Buttons (page, index, profile) whose `toggle` state is currently "on".
static TOGGLES: Mutex<Vec<(u8, u8, Option<usize>)>> = Mutex::new(Vec::new());

fn flip_toggle(page: u8, index: u8, layout: Option<usize>) {
    let mut t = TOGGLES.lock().unwrap_or_else(|e| e.into_inner());
    match t.iter().position(|&k| k == (page, index, layout)) {
        Some(p) => {
            t.remove(p);
        }
        None => t.push((page, index, layout)),
    }
}

/// Real system state polled for state-aware buttons (speaker / microphone mute).
struct SysState {
    out_muted: bool,
    mic_muted: bool,
    obs: crate::obs::State,
    discord: crate::discord::State,
    polled: Instant,
}

impl SysState {
    fn new() -> SysState {
        SysState { out_muted: false, mic_muted: false, obs: Default::default(), discord: Default::default(), polled: Instant::now() - Duration::from_secs(5) }
    }

    /// Poll the audio devices (about 3 times a second), but only when a button on this page follows them.
    fn poll(&mut self, cfg: &Config, page: u8) {
        if self.polled.elapsed() < Duration::from_millis(300) {
            return;
        }
        let uses = |s: StateSource| (0..14u8).any(|i| cfg.button_for_index(page, i).and_then(|b| b.state_source()) == Some(s));
        if uses(StateSource::OutputMuted) {
            self.out_muted = crate::audio::muted(crate::audio::Kind::Output).unwrap_or(self.out_muted);
        }
        if uses(StateSource::MicMuted) {
            self.mic_muted = crate::audio::muted(crate::audio::Kind::Mic).unwrap_or(self.mic_muted);
        }
        // OBS is only polled while a button on this page, or a smart-key layout, follows it
        let on_page: Vec<_> = (0..14u8).filter_map(|i| cfg.button_for_index(page, i)).collect();
        if on_page.iter().any(|b| b.state_source().is_some_and(StateSource::is_obs)) || cfg.profiles.iter().any(|p| p.context.starts_with("obs:")) {
            let sources = on_page.iter().filter_map(|b| b.obs_target("mute").map(String::from)).collect();
            self.obs = crate::obs::state(sources);
        }
        self.discord = crate::discord::state();
        self.polled = Instant::now();
    }
}

/// Which buttons on `page` show their alternate look right now.
fn compute_active(cfg: &Config, page: u8, sys: &SysState) -> [bool; 14] {
    let toggles = TOGGLES.lock().unwrap_or_else(|e| e.into_inner());
    let mut a = [false; 14];
    for (i, slot) in a.iter_mut().enumerate() {
        let button = cfg.button_for_index(page, i as u8);
        *slot = match button.and_then(|b| b.state_source()) {
            Some(StateSource::Toggle) => toggles.contains(&(page, i as u8, layout_of(cfg, i as u8))),
            Some(StateSource::OutputMuted) => sys.out_muted,
            Some(StateSource::MicMuted) => sys.mic_muted,
            Some(StateSource::ObsRecording) => sys.obs.recording,
            Some(StateSource::ObsStreaming) => sys.obs.streaming,
            Some(StateSource::ObsVirtualcam) => sys.obs.virtualcam,
            Some(StateSource::ObsReplay) => sys.obs.replay,
            Some(StateSource::ObsScene) => button.and_then(|b| b.obs_target("scene").or(b.obs_target("scene_toggle"))) == Some(sys.obs.scene.as_str()),
            Some(StateSource::ObsMuted) => button.and_then(|b| b.obs_target("mute")).is_some_and(|t| sys.obs.muted.get(t) == Some(&true)),
            Some(StateSource::DiscordMuted) => sys.discord.muted || sys.discord.deafened,
            Some(StateSource::DiscordDeafened) => sys.discord.deafened,
            Some(StateSource::DiscordInVoice) => sys.discord.in_voice,
            Some(StateSource::DiscordStreaming) => sys.discord.streaming,
            None => false,
        };
    }
    a
}

/// Runs an action. Returns the new page when it was a page switch.
fn run_action(action: &Action, page: u8, cfg: &Config, ctx: &Ctx) -> Option<u8> {
    if let Action::Page { to } = action {
        let n = cfg.page_count();
        return Some(match to.as_str() {
            "next" => if page >= n { 1 } else { page + 1 },
            "prev" => if page <= 1 { n } else { page - 1 },
            "home" => 1,
            s => s.parse().unwrap_or(page).clamp(1, n),
        });
    }
    if let Action::Print { text } = action {
        ctx.log(format!("PRINT: {text}"));
        return None;
    }
    if matches!(action, Action::Obs { .. }) {
        let (action, ctx) = (action.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Err(e) = actions::execute(&action) {
                ctx.log(format!("action failed: {e}"));
            }
        });
        return None;
    }
    if matches!(action, Action::Macro { .. } | Action::Delay { .. } | Action::Text { .. }) {
        // these take time (waits, typing): never block the loop that reads the deck
        let (action, ctx) = (action.clone(), ctx.clone());
        std::thread::spawn(move || {
            ctx.log("macro: running");
            match actions::execute_logged(&action, &|m| ctx.log(m)) {
                Ok(()) => ctx.log("macro: finished"),
                Err(e) => ctx.log(format!("macro failed: {e}")),
            }
        });
        return None;
    }
    if let Err(e) = actions::execute(action) {
        ctx.log(format!("action failed: {e}"));
    }
    None
}

/// Runs a group of hold steps (all share one duration). Consecutive steps are chained into one macro that runs in order
/// on its own thread; a step marked `split` starts a separate macro that runs in parallel. Returns a page switch, if any.
fn run_hold_group(steps: Vec<crate::config::HoldStep>, index: u8, held_ms: u128, page: u8, cfg: &Config, ctx: &Ctx, glow: &mut GlowQueue) -> Option<u8> {
    glow.push((index, Glow::Hold));
    emit("gesture", serde_json::json!({ "button": index, "pos": pos_of(index), "page": page, "gesture": "hold", "held_ms": held_ms as u64, "assigned": true }));
    let mut jobs: Vec<Vec<Action>> = vec![Vec::new()];
    let mut switch = None;
    for s in steps.iter() {
        if s.split && !jobs.last().is_some_and(|j| j.is_empty()) {
            jobs.push(Vec::new());
        }
        if matches!(s.action, Action::Page { .. }) {
            switch = run_action(&s.action, page, cfg, ctx).or(switch);
        } else if let Some(j) = jobs.last_mut() {
            j.push(s.action.clone());
        }
    }
    jobs.retain(|j| !j.is_empty());
    ctx.log(format!(
        "button {index} hold detected (released after {held_ms} ms, tier {} ms): {} step(s), {} macro(s){}",
        steps.first().map_or(0, |s| s.ms),
        steps.len(),
        jobs.len(),
        if switch.is_some() { ", page switch" } else { "" }
    ));
    for job in jobs {
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for (n, a) in job.iter().enumerate() {
                if n > 0 {
                    std::thread::sleep(Duration::from_millis(60)); // small gap so apps see each step
                }
                match a {
                    Action::Print { text } => ctx.log(format!("PRINT: {text}")),
                    other => {
                        if let Err(e) = actions::execute_logged(other, &|m| ctx.log(m)) {
                            ctx.log(format!("action failed: {e}"));
                        }
                    }
                }
            }
        });
    }
    switch
}

fn fire(which: Fire, index: u8, page: u8, cfg: &Config, ctx: &Ctx, glow: &mut GlowQueue) -> Option<u8> {
    let action = cfg.button_for_index(page, index).and_then(|b| match which {
        Fire::Single => b.action.as_ref(),
        Fire::Double => b.double.as_ref(),
        Fire::Repeat => b.repeat.as_ref(),
        Fire::TapHold => b.tap_hold.as_ref(),
    });
    let gesture = match which {
        Fire::Single => "tap",
        Fire::Double => "double tap",
        Fire::Repeat => "repeat",
        Fire::TapHold => "tap-hold repeat",
    };
    emit("gesture", serde_json::json!({ "button": index, "pos": pos_of(index), "page": page, "gesture": gesture, "assigned": action.is_some() }));
    match action {
        Some(a) => {
            ctx.log(format!("button {index} {gesture} detected -> {a:?}"));
            if matches!(which, Fire::Single) && cfg.button_for_index(page, index).and_then(|b| b.state_source()) == Some(StateSource::Toggle) {
                flip_toggle(page, index, layout_of(cfg, index)); // the alternate look follows the tap
            }
            glow.push((index, match which {
                Fire::Single => Glow::Tap,
                Fire::Double => Glow::Double,
                Fire::Repeat | Fire::TapHold => Glow::Repeat,
            }));
            run_action(a, page, cfg, ctx)
        }
        None => {
            ctx.log(format!("button {index} {gesture} detected, but nothing is assigned to it on page {page}"));
            None
        }
    }
}

/// Point the smart keys at the profiles for `app` (the window in front) and for what OBS / Discord are doing. Returns whether
/// any key looks different now.
fn use_profile(cfg: &mut Config, page: u8, app: &Option<(String, String)>, sys: &SysState, ctx: &Ctx) -> bool {
    let (exe, title) = app.as_ref().map_or(("", ""), |(e, t)| (e.as_str(), t.as_str()));
    let mut contexts = sys.obs.contexts();
    contexts.extend(crate::discord::state().contexts());
    let mut next = cfg.match_profiles(exe, title, &contexts).into_iter();
    let (next, under) = (next.next(), next.collect::<Vec<_>>());
    let smart_keys = |c: &Config| -> Vec<String> {
        (0..14u8).filter(|i| c.is_smart(i % 5, i / 5)).map(|i| serde_json::to_string(&c.button_for_index(page, i)).unwrap_or_default()).collect()
    };
    let before = smart_keys(cfg);
    let changed = cfg.profile != next || cfg.under != under;
    cfg.profile = next;
    cfg.under = under;
    if changed {
        let names: Vec<String> = cfg.profile.iter().chain(&cfg.under).map(|&i| cfg.profiles[i].name()).collect();
        let name = (!names.is_empty()).then(|| names.join(" + "));
        ctx.log(format!("smart keys: {}", name.as_deref().unwrap_or("default")));
        emit("profile", serde_json::json!({ "profile": name }));
        ctx.with(|s| s.profile = name);
    }
    before != smart_keys(cfg)
}

/// One connected session. Returns an error when the deck goes away.
fn session(cfg: &mut Config, path: &Path, seen: &mut Option<SystemTime>, ctx: &Ctx) -> Result<(), String> {
    let api = HidApi::new().map_err(|e| e.to_string())?; // fresh enumeration on every (re)connect
    let dev = protocol::open(&api)?;
    let info = protocol::handshake(&dev, cfg.brightness)?;
    ctx.log("deck connected");
    emit("connected", serde_json::json!({ "info": info }));
    ctx.with(|s| {
        s.connected = true;
        s.info = info;
    });
    let result = (|| {
        let mut page: u8 = 1;
        ctx.with(|s| s.page = page);
        let mut sampler = crate::sysstats::Sampler::new();
        std::thread::sleep(Duration::from_millis(50));
        sampler.sample();
        let anim_start = Instant::now();
        let mut last_sample = Instant::now();
        let mut sys = SysState::new();
        // the last window that was in front (other than deckd's own): the smart keys follow it
        let mut app = actions::foreground_app();
        let mut last_app = Instant::now();
        cfg.profile = None;
        cfg.under.clear();
        ctx.with(|s| s.profile = None);
        use_profile(cfg, page, &app, &sys, ctx);
        sys.poll(cfg, page);
        let mut live = make_live(&sampler, anim_start, compute_active(cfg, page, &sys));
        upload_layout(&dev, cfg, page, ctx, &live)?;
        // live faces / GIFs: when each cell's picture was last (re)sent; and which look (normal / alternate) it was drawn with
        let mut last_active = live.active;
        let mut last_draw = [Instant::now(); 14];
        let mut last_frame: [Option<usize>; 14] = [None; 14];
        let mut last_live = Instant::now();
        let mut last_beat = Instant::now();
        let mut last_check = Instant::now();
        let mut last_press = [Instant::now() - DEBOUNCE; 16];
        let mut keys = [Key::default(); 14];
        let mut wide = WideFilter::default();
        let mut switch: Option<u8> = None;
        let mut glow_q: GlowQueue = Vec::new();
        let mut glow_until: [Option<Instant>; 14] =[None; 14];
        // wide slot: when its last event came (the firmware reacts to touches on that slot, so we redraw our picture afterwards)
        let mut wide_event: Option<Instant> = None;
        let mut buf = [0u8; PACKET + 1];
        loop {
            if ctx.stopping() {
                ctx.log("stopping: released the deck");
                return Ok(());
            }
            if last_sample.elapsed() >= Duration::from_secs(1) {
                last_sample = Instant::now();
                sampler.sample();
            }
            // smart keys follow the active window, but never change under a finger or between the taps of a double tap
            if last_app.elapsed() >= Duration::from_millis(250) {
                last_app = Instant::now();
                if let Some(front) = actions::foreground_app() {
                    app = Some(front);
                }
                let busy = (0..14usize).any(|i| cfg.is_smart(i as u8 % 5, i as u8 / 5) && (keys[i].down.is_some() || keys[i].tap_at.is_some()));
                if !busy && use_profile(cfg, page, &app, &sys, ctx) {
                    glow_until = [None; 14];
                    glow_q.clear();
                    sys.polled = Instant::now() - Duration::from_secs(5);
                    sys.poll(cfg, page);
                    live.active = compute_active(cfg, page, &sys);
                    upload_layout(&dev, cfg, page, ctx, &live)?;
                    last_draw = [Instant::now(); 14];
                    last_frame = [None; 14];
                    last_active = live.active;
                }
            }
            sys.poll(cfg, page);
            live = make_live(&sampler, anim_start, compute_active(cfg, page, &sys));
            if let Some(p) = switch.take() {
                if p != page {
                    page = p;
                    keys = [Key::default(); 14];
                    glow_until = [None; 14]; // the full upload below redraws every tile
                    glow_q.clear();
                    emit("page", serde_json::json!({ "page": page }));
                    ctx.with(|s| s.page = page);
                    sys.polled = Instant::now() - Duration::from_secs(5); // the new page may follow other devices: poll now
                    sys.poll(cfg, page);
                    live.active = compute_active(cfg, page, &sys);
                    upload_layout(&dev, cfg, page, ctx, &live)?;
                    last_draw = [Instant::now(); 14];
                    last_frame = [None; 14];
                    last_active = live.active;
                }
            }
            // the firmware's own stats readout needs fresh numbers every second; otherwise the 5 s heartbeat is enough
            let mode = cfg.wide_mode(page);
            let beat_every = if mode == 0 { Duration::from_secs(1) } else { HEARTBEAT_EVERY };
            if last_beat.elapsed() >= beat_every {
                protocol::heartbeat_mode(&dev, mode, live.stats.cpu.round() as u8, live.stats.mem.round() as u8)?;
                last_beat = Instant::now();
            }
            // live faces and GIF animations: re-send a cell's picture when its interval is up (not while a rim is shown or the
            // button is held down: an upload blocks the read loop and would delay the release event)
            if last_live.elapsed() >= Duration::from_millis(50) {
                last_live = Instant::now();
                for i in 0..14usize {
                    let Some(b) = cfg.button_for_index(page, i as u8) else { continue };
                    if b.face.is_firmware() || glow_until[i].is_some() || keys[i].down.is_some() {
                        continue;
                    }
                    // live faces redraw on their refresh interval; a GIF whenever its frame changes
                    let frame = layout::gif_frame_index(b, cfg, i == 13, live.tick_ms);
                    let due = live.active[i] != last_active[i]
                        || if b.face.is_live() {
                            last_draw[i].elapsed() >= Duration::from_millis(b.refresh_ms as u64)
                        } else {
                            frame.is_some() && frame != last_frame[i]
                        };
                    if due {
                        last_draw[i] = Instant::now();
                        last_frame[i] = frame;
                        last_active[i] = live.active[i];
                        if let Err(e) = send_cell(&dev, ctx, cfg, page, i, None, &live) {
                            ctx.log(format!("live redraw failed on button {i}: {e}"));
                        }
                    }
                }
            }
            if last_check.elapsed() >= Duration::from_secs(1) {
                last_check = Instant::now();
                let now = modified(path);
                if now != *seen {
                    *seen = now;
                    match Config::load(path) {
                        Ok(new_cfg) => {
                            *cfg = new_cfg;
                            ctx.with(|s| s.profile = None);
                            use_profile(cfg, page, &app, &sys, ctx);
                            if page > cfg.page_count() {
                                page = 1;
                                ctx.with(|s| s.page = page);
                            }
                            ctx.with(|s| s.config_error = None);
                            ctx.log("config reloaded");
                            glow_until = [None; 14];
                            glow_q.clear();
                            protocol::send(&dev, cmd::BRIGHTNESS, cfg.brightness.min(100).to_string().as_bytes())?;
                            sys.polled = Instant::now() - Duration::from_secs(5);
                            sys.poll(cfg, page);
                            live.active = compute_active(cfg, page, &sys);
                            upload_layout(&dev, cfg, page, ctx, &live)?;
                            last_draw = [Instant::now(); 14];
                            last_frame = [None; 14];
                            last_active = live.active;
                        }
                        Err(e) => {
                            ctx.log(format!("config not reloaded (keeping the old one): {e}"));
                            ctx.with(|s| s.config_error = Some(e));
                        }
                    }
                }
            }
            // Wide slot: a tap there arrives as a burst whose last event may be a "down" with no "up", which would freeze the clock
            // (live redraws pause while a key counts as down). Treat a down that outlived any hold step as released, then redraw
            // our picture once the touches have settled (the firmware itself reacts to touches on that slot).
            if keys[13].down.is_some_and(|d| {
                let longest = cfg.button_for_index(page, 13).and_then(|b| b.holds.iter().map(|h| h.ms as u64).max()).unwrap_or(0);
                d.elapsed() > Duration::from_millis(longest.max(1500) + 1500)
            }) && !keys[13].repeating
            {
                ctx.log("wide slot: no release arrived, treating it as released");
                keys[13].down = None;
                keys[13].armed = false;
                keys[13].tier_shown = None;
                glow_until[13] = Some(Instant::now());
            }
            if wide_event.is_some_and(|t| t.elapsed() > Duration::from_millis(1500)) && keys[13].down.is_none() && glow_until[13].is_none() {
                wide_event = None;
                last_draw[13] = Instant::now();
                last_frame[13] = None;
                if let Err(e) = send_cell(&dev, ctx, cfg, page, 13, None, &live) {
                    ctx.log(format!("wide redraw failed: {e}"));
                }
            }
            // timers: hold threshold reached, or the double-tap window ran out
            for i in 0..14usize {
                let b = cfg.button_for_index(page, i as u8);
                // repeat while held: starts after REPEAT_DELAY_MS, then every repeat_ms, until release (or the safety limit)
                // a press that began inside a first tap's window repeats `tap_hold` instead (the first tap never fires then)
                let armed = keys[i].armed;
                let rep_action = if armed { b.and_then(|b| b.tap_hold.as_ref()) } else { b.and_then(|b| b.repeat.as_ref()) };
                if let (Some(d), Some(rep)) = (keys[i].down, rep_action) {
                    let every = Duration::from_millis(b.map_or(150, |b| b.repeat_ms) as u64);
                    if d.elapsed() >= Duration::from_secs(REPEAT_MAX_SECS) {
                        if keys[i].repeating {
                            ctx.log(format!("button {i}: repeat stopped (safety limit {REPEAT_MAX_SECS}s, release event never arrived)"));
                        }
                        keys[i].down = None;
                        keys[i].armed = false;
                        keys[i].repeating = false;
                        keys[i].tier_shown = None;
                        glow_until[i] = Some(Instant::now()); // end the repeat's rim
                    } else if !keys[i].repeating && d.elapsed() >= Duration::from_millis(REPEAT_DELAY_MS) {
                        keys[i].repeating = true;
                        keys[i].tap_at = None;
                        keys[i].last_repeat = Some(Instant::now());
                        switch = fire(if armed { Fire::TapHold } else { Fire::Repeat }, i as u8, page, cfg, ctx, &mut glow_q).or(switch); // logs "repeat detected" once
                    } else if keys[i].repeating && keys[i].last_repeat.is_none_or(|t| t.elapsed() >= every) {
                        keys[i].last_repeat = Some(Instant::now());
                        let _ = run_action(rep, page, cfg, ctx); // quiet: no log line per repeat
                    }
                }
                // live hold feedback: each time a longer hold step is reached, the rim changes color (release to fire it)
                if cfg.feedback.enabled && !keys[i].repeating {
                    if let (Some(d), Some(b)) = (keys[i].down, b) {
                        let top = b.hold_group(d.elapsed().as_millis() as u64).first().map(|h| h.ms);
                        if let (Some(ms), true) = (top, top != keys[i].tier_shown) {
                            let fb = &cfg.feedback;
                            let rgb = fb.tier_color(b, ms);
                            match send_cell(&dev, ctx, cfg, page, i, Some((rgb, fb.width as u32, fb.radius as u32)), &live) {
                                Ok(()) => {
                                    keys[i].tier_shown = Some(ms);
                                    glow_until[i] = Some(Instant::now() + Duration::from_secs(REPEAT_MAX_SECS + 1)); // until release
                                    ctx.log(format!("button {i}: holding, reached the {ms} ms step (release to fire it)"));
                                }
                                Err(e) => ctx.log(format!("glow failed: {e}")),
                            }
                        }
                    }
                }
                if let Some(t) = keys[i].tap_at {
                    if t.elapsed() >= Duration::from_millis(b.map_or(DOUBLE_MS, |b| b.window_ms as u64)) {
                        keys[i].tap_at = None;
                        switch = fire(Fire::Single, i as u8, page, cfg, ctx, &mut glow_q).or(switch);
                    }
                }
            }
            // a tap may just have flipped a toggle: draw the rim on the new look, not the old one
            live.active = compute_active(cfg, page, &sys);
            // glow feedback: start requested rims, then restore tiles whose rim time is up
            let requests: Vec<(u8, Glow)> = glow_q.drain(..).collect();
            for (idx, g) in requests {
                let fb = &cfg.feedback;
                if !fb.enabled || idx as usize >= 14 {
                    continue;
                }
                let btn = cfg.button_for_index(page, idx);
                let hex = match g {
                    Glow::Tap => btn.and_then(|b| b.rim_tap.as_ref()).unwrap_or(&fb.tap),
                    Glow::Double => btn.and_then(|b| b.rim_double.as_ref()).unwrap_or(&fb.double),
                    Glow::Hold => &fb.hold,
                    Glow::Repeat => &fb.repeat,
                };
                let rgb = crate::config::parse_hex(hex).unwrap_or([255, 255, 255]);
                match send_cell(&dev, ctx, cfg, page, idx as usize, Some((rgb, fb.width as u32, fb.radius as u32)), &live) {
                    Ok(()) => {
                        ctx.log(format!("rim: {g:?} on button {idx} (#{:02x}{:02x}{:02x})", rgb[0], rgb[1], rgb[2]));
                        // a repeat keeps its rim until release (the release handler ends it)
                        let hold_for = match g {
                            Glow::Repeat => Duration::from_secs(REPEAT_MAX_SECS + 1),
                            _ => Duration::from_millis(fb.flash_ms as u64),
                        };
                        glow_until[idx as usize] = Some(Instant::now() + hold_for);
                    }
                    Err(e) => ctx.log(format!("glow failed: {e}")),
                }
            }
            for i in 0..14usize {
                if glow_until[i].is_some_and(|t| Instant::now() >= t) {
                    // same reason as above: never block the loop with a restore while the button is mid-press
                    // (a live hold/repeat rim is restored on release instead)
                    if keys[i].down.is_some() && !keys[i].repeating && keys[i].tier_shown.is_none() {
                        continue;
                    }
                    glow_until[i] = None;
                    last_draw[i] = Instant::now();
                    last_frame[i] = None;
                    last_active[i] = live.active[i];
                    if let Err(e) = send_cell(&dev, ctx, cfg, page, i, None, &live) {
                        ctx.log(format!("glow restore failed: {e}"));
                    }
                }
            }
            match dev.read(&mut buf).map_err(|e| format!("read error: {e}"))? {
                0 => std::thread::sleep(Duration::from_millis(10)),
                n => match protocol::parse(&buf[..n]) {
                    Some(Event::Button { index, state, pressed }) if (index as usize) < 14 && wide.accept(index, state, pressed) => {
                        let i = index as usize;
                        if i == 13 {
                            wide_event = Some(Instant::now());
                        }
                        let b = cfg.button_for_index(page, index);
                        let (has_double, has_hold) = (b.is_some_and(|b| b.double.is_some()), b.is_some_and(|b| !b.holds.is_empty()));
                        let has_tap_hold = b.is_some_and(|b| b.tap_hold.is_some());
                        // a button with a hold gesture can't fire its tap on press (a hold would also tap): it fires on release
                        let defers = has_double || has_hold || has_tap_hold || b.is_some_and(|b| b.repeat.is_some());
                        if pressed {
                            if last_press[i].elapsed() < DEBOUNCE {
                                continue;
                            }
                            last_press[i] = Instant::now();
                            ctx.with(|s| s.pressed = Some((index, Instant::now())));
                            emit("press", serde_json::json!({ "button": index, "pos": pos_of(index), "page": page }));
                            keys[i].down = Some(Instant::now());
                            keys[i].armed = keys[i].tap_at.take().is_some();
                            if !defers {
                                switch = fire(Fire::Single, index, page, cfg, ctx, &mut glow_q).or(switch);
                            }
                        } else {
                            let held = keys[i].down.take().map(|d| d.elapsed());
                            if let Some(h) = held {
                                emit("release", serde_json::json!({ "button": index, "pos": pos_of(index), "page": page, "held_ms": h.as_millis() as u64 }));
                            }
                            let was_armed = std::mem::take(&mut keys[i].armed);
                            if keys[i].repeating {
                                // released after a repeat: that was a hold, not a tap
                                keys[i].repeating = false;
                                keys[i].tier_shown = None;
                                glow_until[i] = Some(Instant::now()); // end the repeat's rim
                                ctx.log(format!("button {i}: repeat stopped (released)"));
                                continue;
                            }
                            let Some(held) = held else { continue };
                            if !defers {
                                continue;
                            }
                            // holds fire on release: the steps sharing the longest duration that was reached run as a macro
                            let group: Vec<crate::config::HoldStep> =
                                b.map(|b| b.hold_group(held.as_millis() as u64).into_iter().cloned().collect()).unwrap_or_default();
                            // the live hold rim doubles as the "fired" confirmation: keep it for flash_ms, then restore
                            let progress = keys[i].tier_shown.take().is_some();
                            if progress {
                                glow_until[i] = Some(Instant::now() + Duration::from_millis(cfg.feedback.flash_ms as u64));
                            }
                            if !group.is_empty() {
                                keys[i].tap_at = None;
                                switch = run_hold_group(group, index, held.as_millis(), page, cfg, ctx, &mut glow_q).or(switch);
                                if progress {
                                    glow_q.retain(|(ix, g)| !(*ix == index && *g == Glow::Hold));
                                }
                            } else if has_double || has_tap_hold {
                                if !was_armed {
                                    keys[i].tap_at = Some(Instant::now()); // first tap: wait for a second press
                                } else if has_double {
                                    switch = fire(Fire::Double, index, page, cfg, ctx, &mut glow_q).or(switch);
                                } else {
                                    // second press was only a quick tap and there is no double tap: the first tap counts now
                                    switch = fire(Fire::Single, index, page, cfg, ctx, &mut glow_q).or(switch);
                                    keys[i].tap_at = Some(Instant::now());
                                }
                            } else {
                                switch = fire(Fire::Single, index, page, cfg, ctx, &mut glow_q).or(switch);
                            }
                        }
                    }
                    Some(Event::Other { cmd: cmd::CONFIG_REQUESTED, .. }) => {
                        ctx.log("deck asked for its layout again");
                        glow_until = [None; 14];
                        upload_layout(&dev, cfg, page, ctx, &live)?;
                        last_draw = [Instant::now(); 14];
                        last_frame = [None; 14];
                        last_active = live.active;
                    }
                    _ => {}
                },
            }
        }
    })();
    ctx.with(|s| s.connected = false);
    emit("disconnected", serde_json::json!({ "reason": result.as_ref().err() }));
    result
}

/// Never returns: keeps (re)connecting to the deck.
pub fn run(path: PathBuf, ctx: Ctx) {
    init_log_file(&path);
    let mut seen = modified(&path);
    let mut cfg = match Config::load(&path) {
        Ok(c) => c,
        Err(e) => {
            ctx.log(format!("config problem: {e}"));
            ctx.with(|s| s.config_error = Some(e));
            Config::default()
        }
    };
    ctx.log(format!("service started ({})", path.display()));
    {
        let c = ctx.clone();
        crate::discord::start(move |m| c.log(m));
    }
    {
        let (p, c) = (path.clone(), ctx.clone());
        std::thread::spawn(move || status_writer(p, c));
    }
    while !ctx.stopping() {
        if let Err(e) = session(&mut cfg, &path, &mut seen, &ctx) {
            ctx.log(e);
        }
        if ctx.stopping() {
            break;
        }
        ctx.log("waiting for the deck (is Ulanzi Studio closed?)...");
        for _ in 0..40 {
            if ctx.stopping() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    ctx.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
}
