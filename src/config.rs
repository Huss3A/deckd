//! deck.toml: what each button shows and does.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const COLS: u8 = 5;
pub const ROWS: u8 = 3;
pub const MAX_PAGES: u8 = 9;
/// Press-and-hold threshold and double-tap window used by the service.
pub const DEFAULT_HOLD_MS: u16 = 500;
pub const DEFAULT_LONG_MS: u16 = 1500;
fn default_hold_ms() -> u16 {
    DEFAULT_HOLD_MS
}
fn default_long_ms() -> u16 {
    DEFAULT_LONG_MS
}
fn is_false(v: &bool) -> bool {
    !*v
}

/// One step of a hold macro: runs on release if the button was held at least `ms`.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct HoldStep {
    /// Hold duration in ms (100-10000).
    #[serde(default = "default_hold_ms")]
    pub ms: u16,
    pub action: Action,
    /// Optional rim color (#rrggbb) shown while holding once this duration is reached (default: automatic per tier).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Hard split: don't chain this step after the previous step at the same duration; start a separate, parallel run.
    #[serde(default, skip_serializing_if = "is_false")]
    pub split: bool,
}
pub const DOUBLE_MS: u64 = 350;
pub const DEFAULT_WINDOW_MS: u16 = 350;
fn default_window_ms() -> u16 {
    DEFAULT_WINDOW_MS
}
fn is_default_window(v: &u16) -> bool {
    *v == DEFAULT_WINDOW_MS
}
/// Holding longer than this starts the `repeat` action; it then repeats every `repeat_ms`.
pub const REPEAT_DELAY_MS: u64 = 400;
/// Safety stop: a repeat never runs longer than this even if the deck's release event is lost.
pub const REPEAT_MAX_SECS: u64 = 20;
pub const DEFAULT_REPEAT_MS: u16 = 150;

fn default_repeat_ms() -> u16 {
    DEFAULT_REPEAT_MS
}
fn is_default_repeat(v: &u16) -> bool {
    *v == DEFAULT_REPEAT_MS
}

fn yes() -> bool {
    true
}

fn one() -> u8 {
    1
}
fn is_one(v: &u8) -> bool {
    *v == 1
}

/// Colored rim flashed on a button (drawn into its picture, sent as a partial update) when a gesture fires.
/// Verified on the deck 2026-11-14: a 10 px rim is visible.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Feedback {
    pub enabled: bool,
    /// Rim width in pixels (2-40) on the 196 px tile.
    pub width: u8,
    /// Corner rounding of the rim in pixels (0 = square, up to 60).
    pub radius: u8,
    /// How long the rim stays, in ms (100-3000). A repeat keeps its rim for as long as you hold.
    pub flash_ms: u16,
    pub tap: String,
    pub double: String,
    pub hold: String,
    pub repeat: String,
}

impl Default for Feedback {
    fn default() -> Self {
        Feedback { enabled: true, width: 12, radius: 18, flash_ms: 350, tap: "#2f81f7".into(), double: "#3fb950".into(), hold: "#f0883e".into(), repeat: "#a371f7".into() }
    }
}

/// "#rrggbb" -> [r, g, b]
/// The one config file every command uses when no path is given: `%APPDATA%\deckd\deck.toml`, so it no longer depends on the
/// folder deckd was launched from. The first time, an existing `deck.toml` next to the exe (else in the current folder) is
/// copied there. Falls back to `deck.toml` in the current folder if there is no %APPDATA%.
pub fn default_path() -> PathBuf {
    let Some(dir) = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("deckd")) else {
        return PathBuf::from("deck.toml");
    };
    let target = dir.join("deck.toml");
    if !target.exists() {
        let beside_exe = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("deck.toml")));
        let seed = beside_exe.into_iter().chain(std::iter::once(PathBuf::from("deck.toml"))).find(|p| p.exists());
        if let Some(seed) = seed {
            if std::fs::create_dir_all(&dir).is_ok() && std::fs::copy(&seed, &target).is_ok() {
                eprintln!("deckd: config now lives at {} (copied from {})", target.display(), seed.display());
            }
        }
    }
    target
}

pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten().map(|v| [(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Rotate an RGB color's hue by `degrees` (keeps saturation and brightness).
pub fn rotate_hue(rgb: [u8; 3], degrees: f32) -> [u8; 3] {
    let [r, g, b] = [rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0];
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let d = mx - mn;
    let mut h = if d == 0.0 {
        0.0
    } else if mx == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if mx == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    h = (h + degrees).rem_euclid(360.0);
    let (s, v) = (if mx == 0.0 { 0.0 } else { d / mx }, mx);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [((r1 + m) * 255.0).round() as u8, ((g1 + m) * 255.0).round() as u8, ((b1 + m) * 255.0).round() as u8]
}

impl Feedback {
    /// Rim color shown while holding, once the step group with duration `ms` is reached. A step can set its own `color`;
    /// otherwise the hold color is hue-shifted by 55 degrees per tier so each stage looks different.
    pub fn tier_color(&self, button: &Button, ms: u16) -> [u8; 3] {
        if let Some(c) = button.holds.iter().filter(|h| h.ms == ms).find_map(|h| h.color.as_deref().and_then(parse_hex)) {
            return c;
        }
        let mut tiers: Vec<u16> = button.holds.iter().map(|h| h.ms).collect();
        tiers.sort_unstable();
        tiers.dedup();
        let idx = tiers.iter().position(|t| *t == ms).unwrap_or(0);
        rotate_hue(parse_hex(&self.hold).unwrap_or([0xf0, 0x88, 0x3e]), 55.0 * idx as f32)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(2..=40).contains(&self.width) {
            return Err("feedback.width must be 2-40".into());
        }
        if self.radius > 60 {
            return Err("feedback.radius must be 0-60".into());
        }
        if !(100..=3000).contains(&self.flash_ms) {
            return Err("feedback.flash_ms must be 100-3000".into());
        }
        for (n, c) in [("tap", &self.tap), ("double", &self.double), ("hold", &self.hold), ("repeat", &self.repeat)] {
            parse_hex(c).ok_or_else(|| format!("feedback.{n}: bad color {c:?}, use #rrggbb"))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default = "default_brightness")]
    pub brightness: u8,
    /// Number of pages (1-9). Pages with buttons beyond this are still counted.
    #[serde(default = "one")]
    pub pages: u8,
    /// Font file used for `glyph` (default: Segoe UI Symbol).
    #[serde(default = "default_font")]
    pub glyph_font: String,
    /// Play GIFs in the window (the deck itself always animates them). Off = show the first frame.
    #[serde(default = "yes")]
    pub animate_gifs: bool,
    /// City for the weather faces (looked up on Open-Meteo). Empty = no weather.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub weather_city: String,
    /// Show weather in °F instead of °C.
    #[serde(default, skip_serializing_if = "is_false")]
    pub weather_fahrenheit: bool,
    /// Draw button pictures with rounded corners in the window (the deck's own screen is unaffected).
    #[serde(default = "yes")]
    pub round_icons: bool,
    /// Glow feedback on the deck's buttons.
    #[serde(default)]
    pub feedback: Feedback,
    /// OBS WebSocket server used by `obs` actions and states.
    #[serde(default, skip_serializing_if = "crate::obs::Settings::is_default")]
    pub obs: crate::obs::Settings,
    /// Keys ("col,row") that change with the active window. Their normal buttons are the default layout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub smart: Vec<String>,
    /// Per-app layouts for the smart keys.
    #[serde(default, rename = "profile", skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<Profile>,
    /// Text of the label under each icon: font size (deck default is 10).
    #[serde(default, rename = "button")]
    pub buttons: Vec<Button>,
    /// Directory of the config file; relative icon paths resolve against it.
    #[serde(skip)]
    pub base_dir: PathBuf,
    /// The profile being shown (service) or edited (window, CLI). None = the default layout. Never saved.
    #[serde(skip)]
    pub profile: Option<usize>,
    /// Other profiles that apply right now (service only), most important first: they fill smart keys `profile` leaves alone.
    #[serde(skip)]
    pub under: Vec<usize>,
}

/// Every state a layout can follow, with a title for the window.
pub fn contexts() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    crate::obs::CONTEXTS.iter().chain(&crate::discord::CONTEXTS)
}

/// The smart keys' layout while a matching window is in front.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Profile {
    /// Program name, e.g. "chrome" (case and ".exe" don't matter). Empty = any program (then `title` decides).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app: String,
    /// Only when the window title contains this (case does not matter).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// A state reported by OBS or a plugin, e.g. "obs:live" (see `contexts`). Then `app` / `title` are not used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub context: String,
    /// With `context`: keep this layout while other programs are in front (not only while the plugin's app is).
    #[serde(default, skip_serializing_if = "is_false")]
    pub anywhere: bool,
    /// Buttons for smart keys. A smart key without one here shows its default button.
    #[serde(default, rename = "button", skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<Button>,
}

impl Profile {
    pub fn name(&self) -> String {
        if !self.context.is_empty() {
            return contexts().find(|c| c.0 == self.context).map_or(self.context.clone(), |c| c.1.to_string());
        }
        match (self.app.is_empty(), self.title.is_empty()) {
            (false, true) => self.app.clone(),
            (false, false) => format!("{}: {}", self.app, self.title),
            _ => self.title.clone(),
        }
    }

    fn matches(&self, app: &str, title: &str) -> bool {
        let want = self.app.trim().to_lowercase();
        let want = want.trim_end_matches(".exe");
        (want.is_empty() || want == app.to_lowercase().trim_end_matches(".exe"))
            && title.to_lowercase().contains(&self.title.to_lowercase())
            && !(want.is_empty() && self.title.is_empty())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Button {
    /// Page number, 1-based (omitted = page 1).
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub page: u8,
    /// "col,row" with col 0-4, row 0-2 (top-left is "0,0"). Row 2 only has cols 0-2; the rest is the clock slot.
    pub pos: String,
    /// Pinned: shows on every page at this position (a page's own button at that position wins).
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// Extra action when the button is tapped twice quickly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub double: Option<Action>,
    /// Hold steps, fired when the button is released. Each has its own duration; on release the group of steps with the
    /// longest duration that was reached runs. Steps sharing a duration run together as one macro, in list order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<HoldStep>,
    // Legacy single-slot hold fields: read from old config files and migrated into `holds` on load; never written back.
    #[serde(default, skip_serializing)]
    pub hold: Option<Action>,
    #[serde(default = "default_hold_ms", skip_serializing)]
    pub hold_ms: u16,
    #[serde(default, skip_serializing)]
    pub hold_long: Option<Action>,
    #[serde(default = "default_long_ms", skip_serializing)]
    pub hold_long_ms: u16,
    /// Repeated while the button stays down (e.g. volume up), starting after 0.4 s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Action>,
    /// Milliseconds between repeats (30-2000).
    #[serde(default = "default_repeat_ms", skip_serializing_if = "is_default_repeat")]
    pub repeat_ms: u16,
    /// Repeated while held after a tap ("tap, then hold"; e.g. volume down). Uses `repeat_ms`. The first tap does not fire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap_hold: Option<Action>,
    /// How long (ms, 150-1000) a tap waits for a second press (double tap / tap-then-hold). Default 350.
    #[serde(default = "default_window_ms", skip_serializing_if = "is_default_window")]
    pub window_ms: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Background color like "#1f6feb" (used when there is no icon).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Path to an image; it is scaled to 196x196.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Symbol drawn large in the middle of the button, e.g. "▶" or "🔇". Needs a font that has the glyph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glyph: Option<String>,
    /// Glyph color, "#rrggbb" (default white).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glyph_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    /// What decides when the alternate look (`alt`) is shown: `toggle` (flips on every tap), `output_muted` (the default speaker is
    /// muted) or `mic_muted` (the default microphone is muted). With `alt` set and no `state`, `toggle` is assumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<StateSource>,
    /// The look the button switches to while its state is "on"; any field left out keeps the normal look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<Alt>,
    /// Old name for `face = "clock"`; read from old config files and migrated on load, never written back.
    #[serde(default, skip_serializing)]
    pub keep_clock: bool,
    /// What the button shows: its picture/symbol (default), or a live clock / live stats picture drawn by deckd. On the wide slot (3,2)
    /// only, `clock` / `stats` hand the display to the firmware's own clock / stats readout (no picture, no rim).
    #[serde(default, skip_serializing_if = "Face::is_image")]
    pub face: Face,
    /// Live faces: redraw interval in ms (200-60000). Animated GIF icons use the GIF's own frame timing instead.
    #[serde(default = "default_refresh_ms", skip_serializing_if = "is_default_refresh")]
    pub refresh_ms: u16,
    /// `live_clock`: chrono/strftime format, e.g. "%H:%M" (default) or "%H:%M:%S".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_format: Option<String>,
    /// `live_stats`: "bars" (default), "line" or "text".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats_style: Option<String>,
    /// Rim color for this button's tap (overrides `[feedback] tap`), "#rrggbb".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rim_tap: Option<String>,
    /// Rim color for this button's double tap (overrides `[feedback] double`), "#rrggbb".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rim_double: Option<String>,
}

/// Where a state-aware button gets its on/off state from.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StateSource {
    /// Flips every time the button's tap action fires (deckd's own memory; resets when deckd restarts).
    Toggle,
    /// Real state: the default playback device is muted (follows the `mute` media key and anything else that mutes it).
    OutputMuted,
    /// Real state: the default microphone is muted (pair it with the `mic_mute` media key).
    MicMuted,
    /// OBS is recording / streaming / running the virtual camera / running the replay buffer.
    ObsRecording,
    ObsStreaming,
    ObsVirtualcam,
    ObsReplay,
    /// The scene named by the button's `obs scene` action is on air.
    ObsScene,
    /// The source named by the button's `obs mute` action is muted.
    ObsMuted,
    /// Discord voice (through the deckd Vencord plugin).
    DiscordMuted,
    DiscordDeafened,
    DiscordInVoice,
    DiscordStreaming,
}

impl StateSource {
    pub fn is_obs(self) -> bool {
        matches!(self, Self::ObsRecording | Self::ObsStreaming | Self::ObsVirtualcam | Self::ObsReplay | Self::ObsScene | Self::ObsMuted)
    }
}

/// The alternate look of a state-aware button (shown while its state is "on").
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct Alt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glyph: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glyph_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl Alt {
    pub fn is_empty(&self) -> bool {
        *self == Alt::default()
    }
}

/// What a button shows.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Face {
    /// Its picture / symbol / animated GIF (default).
    #[default]
    Image,
    /// Wide slot only: the firmware's own clock.
    Clock,
    /// Wide slot only: the firmware's own CPU/memory readout (values sent in the heartbeat).
    Stats,
    /// A clock drawn by deckd as a picture (any button).
    LiveClock,
    /// CPU / memory graphs drawn by deckd as a picture (any button).
    LiveStats,
    /// Current weather drawn by deckd (needs a city in Settings).
    LiveWeather,
    /// Alternates between the live clock and the weather every few seconds.
    ClockWeather,
    /// Time, date and weather together in one picture.
    Everything,
}

impl Face {
    pub fn is_image(&self) -> bool {
        *self == Face::Image
    }
    /// The firmware draws these itself; no picture is sent for the cell.
    pub fn is_firmware(self) -> bool {
        matches!(self, Face::Clock | Face::Stats)
    }
    /// deckd redraws these on a timer.
    pub fn is_live(self) -> bool {
        matches!(self, Face::LiveClock | Face::LiveStats | Face::LiveWeather | Face::ClockWeather | Face::Everything)
    }
}

pub const DEFAULT_REFRESH_MS: u16 = 1000;
fn default_refresh_ms() -> u16 {
    DEFAULT_REFRESH_MS
}
fn is_default_refresh(v: &u16) -> bool {
    *v == DEFAULT_REFRESH_MS
}

/// What happens when the button is pressed. Nothing runs unless a button defines an action.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Start a program.
    Run { command: String, #[serde(default)] args: Vec<String> },
    /// Open a file, folder or URL with its default app.
    Open { target: String },
    /// Press a key combination, e.g. "ctrl+shift+m" or "win+shift+s".
    Hotkey { keys: String },
    /// Media key: vol_up, vol_down, mute, play_pause, next, prev, stop.
    Media { key: String },
    /// Switch the deck to another page: "next", "prev", "home" (page 1) or a number.
    Page { to: String },
    /// Write a message to the deckd log (handy for testing double tap / hold).
    Print { text: String },
    /// Wait, in milliseconds (10-60000). Only useful as a step in a macro.
    Delay { ms: u32 },
    /// Type a text into the focused window (as if typed on a keyboard; line breaks press Enter).
    Text { text: String },
    /// Bring a window to the front as if you had clicked it. `window` matches part of its title or its program name
    /// (case does not matter), e.g. "discord" or "Untitled - Notepad".
    Focus { window: String },
    /// Several actions run in order on their own thread (no pages or nested macros inside).
    Macro { steps: Vec<Action> },
    /// Control OBS Studio: see `obs::COMMANDS`. `target` is the scene or source name for `scene` / `mute`.
    Obs { command: String, #[serde(default, skip_serializing_if = "String::is_empty")] target: String },
    /// Control Discord voice: mute, deafen or leave.
    Discord { command: String },
}

pub const MACRO_MAX_STEPS: usize = 50;
pub const TEXT_MAX_CHARS: usize = 1000;

fn default_brightness() -> u8 {
    86
}

fn default_font() -> String {
    r"C:\Windows\Fonts\seguisym.ttf".into()
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let mut cfg: Config = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        cfg.base_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        crate::obs::configure(&cfg.obs);
        // migrate the old single hold / long hold fields into the `holds` list
        for b in &mut cfg.buttons {
            if std::mem::take(&mut b.keep_clock) {
                b.face = Face::Clock;
            }
            if let Some(a) = b.hold.take() {
                b.holds.push(HoldStep { ms: b.hold_ms, action: a, color: None, split: false });
            }
            if let Some(a) = b.hold_long.take() {
                b.holds.push(HoldStep { ms: b.hold_long_ms, action: a, color: None, split: false });
            }
        }
        if !(1..=MAX_PAGES).contains(&cfg.pages) {
            return Err(format!("pages must be 1-{MAX_PAGES}"));
        }
        cfg.feedback.validate()?;
        cfg.check_smart()?;
        for b in cfg.all_buttons() {
            b.cell()?;
            if !(1..=MAX_PAGES).contains(&b.page) {
                return Err(format!("button {:?}: page must be 1-{MAX_PAGES}", b.pos));
            }
            for h in &b.holds {
                if !(100..=10000).contains(&h.ms) {
                    return Err(format!("button {:?} (page {}): hold step duration must be 100-10000 ms", b.pos, b.page));
                }
                crate::actions::validate(&h.action).map_err(|e| format!("button {:?} (page {}): {e}", b.pos, b.page))?;
                if let Some(c) = &h.color {
                    parse_hex(c).ok_or_else(|| format!("button {:?}: hold step color {c:?} must be #rrggbb", b.pos))?;
                }
            }
            b.check_face()?;
            for (n, c) in [("rim_tap", &b.rim_tap), ("rim_double", &b.rim_double)] {
                if let Some(c) = c {
                    parse_hex(c).ok_or_else(|| format!("button {:?}: {n} {c:?} must be #rrggbb", b.pos))?;
                }
            }
            for a in [&b.action, &b.double, &b.repeat, &b.tap_hold].into_iter().flatten() {
                crate::actions::validate(a).map_err(|e| format!("button {:?} (page {}): {e}", b.pos, b.page))?;
            }
            if matches!(b.repeat, Some(Action::Page { .. })) || matches!(b.tap_hold, Some(Action::Page { .. })) {
                return Err(format!("button {:?} (page {}): a page switch can't be used as a repeat action", b.pos, b.page));
            }
            if matches!(b.repeat, Some(Action::Macro { .. } | Action::Delay { .. })) || matches!(b.tap_hold, Some(Action::Macro { .. } | Action::Delay { .. })) {
                return Err(format!("button {:?} (page {}): a macro or delay can't be used as a repeat action", b.pos, b.page));
            }
            for h in &b.holds {
                crate::actions::validate(&h.action).map_err(|e| format!("button {:?} (page {}) hold step: {e}", b.pos, b.page))?;
            }
            if !(150..=1000).contains(&b.window_ms) {
                return Err(format!("button {:?}: window_ms must be 150-1000", b.pos));
            }
            if !(30..=2000).contains(&b.repeat_ms) {
                return Err(format!("button {:?}: repeat_ms must be 30-2000", b.pos));
            }
        }
        Ok(cfg)
    }

    /// How many pages exist (the configured count, or more if buttons live on later pages).
    pub fn page_count(&self) -> u8 {
        self.buttons.iter().map(|b| b.page).max().unwrap_or(1).max(self.pages).clamp(1, MAX_PAGES)
    }

    /// The button for an index reported by the deck (index = row*5 + col) on a page.
    pub fn button_for_index(&self, page: u8, index: u8) -> Option<&Button> {
        if let Some(b) = self.profile_button(index % COLS, index / COLS) {
            return Some(b);
        }
        let at = |b: &&Button| b.cell().map(|(c, r)| r * COLS + c) == Ok(index);
        self.buttons.iter().filter(at).find(|b| b.page == page).or_else(|| self.buttons.iter().filter(at).find(|b| b.pinned))
    }

    /// The wide slot's display mode for the heartbeat: 1 = firmware clock, 0 = firmware stats, 2 = our own picture.
    pub fn wide_mode(&self, page: u8) -> u8 {
        match self.button_at(page, 3, 2).map(|b| b.face) {
            None | Some(Face::Clock) => 1,
            Some(Face::Stats) => 0,
            Some(_) => 2,
        }
    }

    pub fn button_at(&self, page: u8, col: u8, row: u8) -> Option<&Button> {
        if let Some(b) = self.profile_button(col, row) {
            return Some(b);
        }
        let at = |b: &&Button| b.cell() == Ok((col, row));
        // the page's own button, else one pinned to all pages
        self.buttons.iter().filter(at).find(|b| b.page == page).or_else(|| self.buttons.iter().filter(at).find(|b| b.pinned))
    }

    /// Every button, the default layout's and every profile's.
    pub fn all_buttons(&self) -> impl Iterator<Item = &Button> {
        self.buttons.iter().chain(self.profiles.iter().flat_map(|p| p.buttons.iter()))
    }

    pub fn is_smart(&self, col: u8, row: u8) -> bool {
        self.smart.iter().any(|s| Button { pos: s.clone(), ..Button::default() }.cell() == Ok((col, row)))
    }

    pub fn set_smart(&mut self, col: u8, row: u8, on: bool) {
        self.smart.retain(|s| Button { pos: s.clone(), ..Button::default() }.cell() != Ok((col, row)));
        if on {
            self.smart.push(format!("{col},{row}"));
            self.smart.sort_by_key(|s| s.split_once(',').map(|(c, r)| (r.to_string(), c.to_string())));
        }
    }

    /// The active profile that defines this smart key: the current one, else the first one under it that has the key.
    pub fn profile_owner(&self, col: u8, row: u8) -> Option<usize> {
        if !self.is_smart(col, row) {
            return None;
        }
        let has = |i: &usize| self.profiles.get(*i).is_some_and(|p| p.buttons.iter().any(|b| b.cell() == Ok((col, row))));
        self.profile.into_iter().chain(self.under.iter().copied()).find(has)
    }

    /// The active profiles' button for a smart key, if one of them has it (it applies on every page).
    pub fn profile_button(&self, col: u8, row: u8) -> Option<&Button> {
        self.profiles[self.profile_owner(col, row)?].buttons.iter().find(|b| b.cell() == Ok((col, row)))
    }

    /// Every profile that applies to the window in front and the contexts OBS / plugins report, most important first; each
    /// smart key uses the first one that defines it. In order: contexts while their own app is in front, then the layout for
    /// this window title, else for this program, then contexts that apply anywhere.
    pub fn match_profiles(&self, app: &str, title: &str, contexts: &[&str]) -> Vec<usize> {
        let by_context = |ok: &dyn Fn(&Profile) -> bool| -> Vec<usize> { contexts.iter().filter_map(|x| self.profiles.iter().position(|p| p.context == *x && ok(p))).collect() };
        let window = |with_title: bool| self.profiles.iter().position(|p| p.context.is_empty() && p.title.is_empty() != with_title && p.matches(app, title));
        let own_app = |p: &Profile| if p.context.starts_with("obs:") { crate::obs::is_obs(app) } else { crate::discord::is_discord(app) };
        let mut all = by_context(&own_app);
        all.extend(window(true).or_else(|| window(false)));
        all.extend(by_context(&|p| p.anywhere));
        let mut seen = Vec::new();
        all.retain(|i| !seen.contains(i) && { seen.push(*i); true });
        all
    }

    /// Index of the profile with exactly this app, title and context.
    pub fn find_profile(&self, app: &str, title: &str, context: &str) -> Option<usize> {
        self.profiles.iter().position(|p| p.app.eq_ignore_ascii_case(app) && p.title.eq_ignore_ascii_case(title) && p.context == context)
    }

    pub fn check_smart(&self) -> Result<(), String> {
        for s in &self.smart {
            Button { pos: s.clone(), ..Button::default() }.cell().map_err(|e| format!("smart: {e}"))?;
        }
        if self.profiles.iter().any(|p| p.app.trim().is_empty() && p.title.trim().is_empty() && p.context.is_empty()) {
            return Err("a profile needs an app, a title or a context".into());
        }
        if let Some(p) = self.profiles.iter().find(|p| !p.context.is_empty() && !contexts().any(|c| c.0 == p.context)) {
            let names: Vec<&str> = contexts().map(|c| c.0).collect();
            return Err(format!("unknown context {:?}: use {}", p.context, names.join(", ")));
        }
        Ok(())
    }

    /// Is (col, row) edited in the current profile rather than in the default layout?
    fn in_profile(&self, col: u8, row: u8) -> bool {
        self.profile.is_some_and(|i| i < self.profiles.len()) && self.is_smart(col, row)
    }

    /// The button at (col, row) on a page, created empty if it does not exist yet. A pinned button from another page is
    /// returned as it is (editing it edits it everywhere).
    pub fn button_mut(&mut self, page: u8, col: u8, row: u8) -> &mut Button {
        if self.in_profile(col, row) {
            // the profile's own copy, started from whatever the key shows now
            let shown = self.button_at(page, col, row).cloned();
            let p = &mut self.profiles[self.profile.unwrap_or(0)];
            let i = p.buttons.iter().position(|b| b.cell() == Ok((col, row))).unwrap_or_else(|| {
                p.buttons.push(Button { page: 1, pinned: false, pos: format!("{col},{row}"), ..shown.unwrap_or_default() });
                p.buttons.len() - 1
            });
            return &mut p.buttons[i];
        }
        let own = self.buttons.iter().position(|b| b.page == page && b.cell() == Ok((col, row)));
        let i = match own.or_else(|| self.buttons.iter().position(|b| b.pinned && b.cell() == Ok((col, row)))) {
            Some(i) => i,
            None => {
                self.buttons.push(Button { page, pos: format!("{col},{row}"), ..Button::default() });
                self.buttons.len() - 1
            }
        };
        &mut self.buttons[i]
    }

    pub fn clear_button(&mut self, page: u8, col: u8, row: u8) {
        if self.in_profile(col, row) {
            // clearing the profile's own key goes back to the default; clearing an inherited one blanks it for this app
            let had_own = self.profile_button(col, row).is_some();
            let p = &mut self.profiles[self.profile.unwrap_or(0)];
            p.buttons.retain(|b| b.cell() != Ok((col, row)));
            if !had_own && self.button_at(page, col, row).is_some() {
                self.button_mut(page, col, row);
                let p = &mut self.profiles[self.profile.unwrap_or(0)];
                p.buttons.retain(|b| b.cell() != Ok((col, row)));
                p.buttons.push(Button { page: 1, pos: format!("{col},{row}"), ..Button::default() });
            }
            return;
        }
        let had_own = self.buttons.iter().any(|b| b.page == page && b.cell() == Ok((col, row)));
        self.buttons.retain(|b| !(b.page == page && b.cell() == Ok((col, row))));
        // clearing a key that only shows because it is pinned elsewhere: leave an empty key on this page instead
        if !had_own && self.button_at(page, col, row).is_some() {
            self.buttons.push(Button { page, pos: format!("{col},{row}"), ..Button::default() });
        }
    }

    /// Write to disk atomically (temp file + rename) so a running service never reads a half-written file.
    /// Note: comments in the file are not preserved.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        let text = format!("# deckd config. Written by the deckd window; hand edits are fine too (comments are lost on the next save).\n{body}");
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
    }
}

impl Default for Config {
    fn default() -> Self {
        Config { brightness: default_brightness(), pages: 1, glyph_font: default_font(), animate_gifs: true, weather_city: String::new(), weather_fahrenheit: false, round_icons: true, feedback: Feedback::default(), obs: Default::default(), smart: Vec::new(), profiles: Vec::new(), buttons: Vec::new(), base_dir: PathBuf::new(), profile: None, under: Vec::new() }
    }
}

impl Default for Button {
    fn default() -> Self {
        Button { page: 1, pos: String::new(), pinned: false, double: None, holds: Vec::new(), hold: None, hold_ms: DEFAULT_HOLD_MS, hold_long: None, hold_long_ms: DEFAULT_LONG_MS, repeat: None, repeat_ms: DEFAULT_REPEAT_MS, tap_hold: None, window_ms: DEFAULT_WINDOW_MS, label: None, color: None, icon: None, glyph: None, glyph_color: None, action: None, state: None, alt: None, keep_clock: false, face: Face::Image, refresh_ms: DEFAULT_REFRESH_MS, clock_format: None, stats_style: None, rim_tap: None, rim_double: None }
    }
}

impl Button {
    /// The hold steps that fire for a release after `held_ms`: all steps sharing the longest duration reached, in list order.
    pub fn hold_group(&self, held_ms: u64) -> Vec<&HoldStep> {
        let top = self.holds.iter().filter(|h| h.ms as u64 <= held_ms).map(|h| h.ms).max();
        match top {
            Some(t) => self.holds.iter().filter(|h| h.ms == t).collect(),
            None => Vec::new(),
        }
    }

    /// The scene / source named by this button's tap action, when that is `obs <command>`.
    pub fn obs_target(&self, command: &str) -> Option<&str> {
        match &self.action {
            Some(Action::Obs { command: c, target }) if c == command => Some(target),
            _ => None,
        }
    }

    /// Where the alternate look's on/off state comes from (None = this button has no state).
    pub fn state_source(&self) -> Option<StateSource> {
        self.state.or(self.alt.as_ref().map(|_| StateSource::Toggle))
    }

    /// The button as it should be drawn: with `active`, the alternate look is laid over the normal one. If the alternate look
    /// has its own picture (icon, or symbol) that replaces the normal picture entirely.
    pub fn shown(&self, active: bool) -> Button {
        let mut b = self.clone();
        let Some(a) = self.alt.as_ref().filter(|_| active) else { return b };
        if let Some(v) = &a.label {
            b.label = Some(v.clone());
        }
        if let Some(v) = &a.color {
            b.color = Some(v.clone());
        }
        if let Some(v) = &a.glyph_color {
            b.glyph_color = Some(v.clone());
        }
        if a.icon.is_some() || a.glyph.is_some() {
            b.icon = a.icon.clone();
            b.glyph = a.glyph.clone();
        }
        b
    }

    /// Validates the display settings (shared by the loader, the window and the agent CLI).
    pub fn check_face(&self) -> Result<(), String> {
        let at = || format!("button {:?} (page {})", self.pos, self.page);
        if self.face.is_firmware() && self.cell() != Ok((3, 2)) {
            return Err(format!("{}: face {:?} (firmware clock/stats) only works on the wide slot \"3,2\"", at(), self.face));
        }
        if !(200..=60000).contains(&self.refresh_ms) {
            return Err(format!("{}: refresh_ms must be 200-60000", at()));
        }
        if let Some(f) = &self.clock_format {
            if chrono::format::StrftimeItems::new(f).any(|i| matches!(i, chrono::format::Item::Error)) || f.is_empty() {
                return Err(format!("{}: clock_format {f:?} is not a valid time format (try \"%H:%M\" or \"%H:%M:%S\")", at()));
            }
        }
        if let Some(a) = &self.alt {
            for c in [&a.color, &a.glyph_color].into_iter().flatten() {
                parse_hex(c).ok_or_else(|| format!("{}: alt color {c:?} must be #rrggbb", at()))?;
            }
        }
        if let Some(s) = &self.stats_style {
            if !["bars", "line", "text"].contains(&s.as_str()) {
                return Err(format!("{}: stats_style must be bars, line or text", at()));
            }
        }
        Ok(())
    }

    /// (col, row), validated against what the hardware has.
    pub fn cell(&self) -> Result<(u8, u8), String> {
        let bad = || format!("bad pos {:?}: use \"col,row\" (col 0-4, row 0-2; row 2 has cols 0-2 plus \"3,2\" = the wide slot)", self.pos);
        let (c, r) = self.pos.split_once(',').ok_or_else(bad)?;
        let (c, r): (u8, u8) = (c.trim().parse().map_err(|_| bad())?, r.trim().parse().map_err(|_| bad())?);
        if c >= COLS || r >= ROWS || (r == 2 && c >= 4) {
            return Err(bad());
        }
        Ok((c, r))
    }
}

pub const SAMPLE: &str = include_str!("../deck.sample.toml");


#[cfg(test)]
mod tests {
    use super::*;

    const SMART: &str = r##"
smart = ["0,0", "1,0"]
[[button]]
pos = "0,0"
label = "Default A"
[[button]]
pos = "1,0"
label = "Default B"
[[button]]
pos = "2,0"
label = "Fixed"
[[profile]]
app = "chrome"
[[profile.button]]
pos = "0,0"
label = "Chrome A"
[[profile]]
app = "chrome"
title = "YouTube"
[[profile.button]]
pos = "0,0"
label = "Video"
"##;

    fn label(c: &Config, col: u8) -> Option<&str> {
        c.button_at(1, col, 0).and_then(|b| b.label.as_deref())
    }

    #[test]
    fn smart_keys_follow_the_window() {
        let mut c: Config = toml::from_str(SMART).unwrap();
        assert_eq!(c.match_profiles("Chrome.exe", "Inbox", &[]), [0]);
        assert_eq!(c.match_profiles("chrome", "cats - YouTube", &[]), [1]);
        assert!(c.match_profiles("notepad", "YouTube", &[]).is_empty());
        c.profile = Some(0);
        assert_eq!((label(&c, 0), label(&c, 1), label(&c, 2)), (Some("Chrome A"), Some("Default B"), Some("Fixed")));
        assert_eq!(c.button_for_index(1, 0).and_then(|b| b.label.as_deref()), Some("Chrome A"));
    }

    #[test]
    fn plugin_contexts() {
        let mut c: Config = toml::from_str(SMART).unwrap();
        c.profiles.push(Profile { context: "discord:call".into(), ..Default::default() });
        assert_eq!(c.match_profiles("discord", "", &["discord:call"]), [2]);
        assert!(c.match_profiles("discord", "", &[]).is_empty());
        assert!(c.match_profiles("game", "", &["discord:call"]).is_empty());
        c.profiles[2].anywhere = true;
        assert_eq!(c.match_profiles("game", "", &["discord:call"]), [2]);
        assert_eq!(c.match_profiles("chrome", "", &["discord:call"]), [0, 2]); // the front app's own layout wins
        assert!(c.check_smart().is_ok());
        c.profiles[2].context = "discord:nope".into();
        assert!(c.check_smart().is_err());
    }

    #[test]
    fn layouts_that_apply_together_share_the_smart_keys() {
        let mut c: Config = toml::from_str(SMART).unwrap();
        let key = |pos: &str, label: &str| Button { pos: pos.into(), label: Some(label.into()), ..Button::default() };
        c.profiles.push(Profile { context: "discord:call".into(), anywhere: true, buttons: vec![key("0,0", "Mute")], ..Default::default() });
        c.profiles.push(Profile { context: "obs:live".into(), buttons: vec![key("0,0", "Stop"), key("1,0", "BRB")], ..Default::default() });
        assert!(c.check_smart().is_ok());
        assert!(c.match_profiles("game", "", &["obs:live"]).is_empty());
        assert_eq!(c.match_profiles("obs64.exe", "", &["obs:live"]), [3]);
        c.profiles[3].anywhere = true;
        let mut both = c.match_profiles("game", "", &["discord:call", "obs:live"]);
        assert_eq!(both, [2, 3]);
        c.profile = Some(both.remove(0));
        c.under = both;
        // each key comes from the first layout that has it; keys that are not smart never change
        assert_eq!((label(&c, 0), label(&c, 1), label(&c, 2)), (Some("Mute"), Some("BRB"), Some("Fixed")));
        assert_eq!((c.profile_owner(0, 0), c.profile_owner(1, 0), c.profile_owner(2, 0)), (Some(2), Some(3), None));
    }

    #[test]
    fn editing_a_profile_leaves_the_default_alone() {
        let mut c: Config = toml::from_str(SMART).unwrap();
        c.profile = Some(0);
        c.button_mut(1, 1, 0).label = Some("Chrome B".into()); // smart: stored in the profile
        c.button_mut(1, 2, 0).label = Some("Still fixed".into()); // not smart: the default layout
        c.clear_button(1, 0, 0); // own profile key: back to the default
        assert_eq!((label(&c, 0), label(&c, 1)), (Some("Default A"), Some("Chrome B")));
        c.clear_button(1, 0, 0); // inherited key: blank for this app only
        assert_eq!(label(&c, 0), None);
        c.profile = None;
        assert_eq!((label(&c, 0), label(&c, 1), label(&c, 2)), (Some("Default A"), Some("Default B"), Some("Still fixed")));
        let back: Config = toml::from_str(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!((back.smart.len(), back.profiles.len(), back.profiles[0].buttons.len()), (2, 2, 2));
    }
}
