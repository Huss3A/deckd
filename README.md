# deckd

> **AI disclosure:** the majority of this project's code was written with AI assistance,
> directed and tested on real hardware by the author. Treat it accordingly: read the code before you trust it with
> anything important, and expect rough edges.

A lightweight Rust replacement for Ulanzi Studio, for personal use with my own **Ulanzi D200H** deck
(USB `2207:0019`). Single ~11 MB executable instead of a ~200 MB Qt/WebEngine app.

Protocol knowledge lives in [NOTES.md](NOTES.md).

## Goals

1. **Replace Ulanzi Studio** with more granular control and a lighter footprint. *(core done, see Status)*
2. **A GUI** to design the deck: click a button, set label / color / symbol / image / action. *(done, needs refinement)*
3. **A scriptable CLI.** Inspect and change the deck, simulate presses and preview layouts without the GUI, with JSON output and
   safe defaults. *(built: status, events, list, get, set, clear, set-brightness, validate, preview, press, schema)*
4. Run at login, hidden, no console window. *(built: Settings > Launch on Startup, tray icon, close hides to the tray)*
5. Wide slot control: clock / date / weather / system stats / image or GIF. *(built)*
6. Multi-page layouts, double-tap and hold actions, macros, pinned keys, real program icons for `run` buttons. *(built)*
7. Integrations (OBS, Discord) and keys that change with what you are doing. *(built, new in 1.4.0)*

## Status

Working and verified on the real deck:
- Full connect handshake and 5 s heartbeat (needed for the deck to report presses), brightness.
- Own layout rendering: colored buttons with symbol/label/image, built into the ZIP the deck expects, uploaded over HID.
- Button presses mapped to actions: `run`, `open`, `hotkey`, `media` (300 ms debounce).
- Config file `deck.toml`, hot reload, reconnect when the deck drops.
- GUI window (egui): clickable deck, button editor, brightness, live status/log. Edits save to `deck.toml`; the service re-uploads.
- [Discord](#discord-through-vencord) keys through a Vencord plugin, and [smart keys](#smart-keys) that follow a call or the app in front.

Also built: [OBS](#obs) keys over obs-websocket.

`deck.toml` is managed by the app: hand edits are picked up live, but saving from the window or CLI rewrites the file, so comments are not kept.

## Using it

Download the zip from the [latest release](https://github.com/Huss3A/deckd/releases/latest), unpack it anywhere and start
`deckd.exe`. To build it yourself instead:

```powershell
# cargo lives here on this machine
$env:Path += ";$env:USERPROFILE\.cargo\bin"
cargo build --release
.\target\release\deckd.exe            # opens the window (also runs the deck service)
```

**Close Ulanzi Studio first.** Only one program can hold the deck. The window, `serve`, and the debug commands all
compete for it: run only one at a time.

| Command | What it does |
|---|---|
| `deckd` / `deckd gui [deck.toml]` | Window + deck service |
| `deckd serve [deck.toml]` | Deck service in the console (no window) |
| `deckd init [deck.toml]` | Write the sample config |
| `deckd build [deck.toml] [out.zip]` | Render the layout ZIP without touching the deck (safe) |
| `deckd listen\|run [secs]` | Print button events (`run` also sends the heartbeat) |
| `deckd brightness <0-100>` | Set brightness |
| `deckd upload\|patch <zip> [secs]` | Send a raw layout ZIP (debugging) |
| `deckd status\|list\|get\|set\|clear\|set-brightness\|validate\|preview\|press\|schema` | Scriptable CLI: JSON output (`deckd schema` prints the config schema) |
| `deckd smart\|profiles` | Choose the smart keys; list or remove their layouts (see [Smart keys](#smart-keys)) |
| `deckd feedback` | Show or change the rim-glow settings |
| `deckd events [--secs N] [--count N] [--history]` | Streams deck events (connect, press, release, gestures, page changes) as NDJSON from the running service; exit 3 if none is running |

`deckd status` also reports `service_running`, `deck_connected`, `page` and the deck info. The running service writes `status.json`
and `events.ndjson` beside the config for this.

## Config (`deck.toml`)

Buttons are addressed `"col,row"` (cols 0-4, rows 0-2; row 2 has cols 0-2, and `"3,2"` is the wide slot, a 458x196 button; with
no button there it shows the firmware clock; `keep_clock = true` on that button keeps the clock and uses the slot for actions
only. Wide-slot support is built but only partly tried on the deck).
Button number reported by the deck = `row*5 + col`. See `deck.sample.toml` for every option.

```toml
[[button]]
pos = "0,0"
label = "Notepad"
color = "#1f6feb"
glyph = "✎"
action = { type = "run", command = "notepad.exe" }
```

Actions: `run {command,args}`, `open {target}`, `hotkey {keys}` (e.g. `win+shift+s`), `media {key}`
(`vol_up vol_down mute mic_mute play_pause next prev stop monitors_off`; `monitors_off` turns the screens off without
sleeping the PC, and moving the mouse wakes them), `page {to}` (`next`, `prev`, `home` or a page number),
`text {text}` (types the text into the focused window; line breaks press Enter), `delay {ms}` (10-60000) and
`macro {steps}`: several actions run in order on their own thread, e.g.
```toml
[button.action]
type = "macro"
steps = [
  { type = "hotkey", keys = "ctrl+c" },
  { type = "delay", ms = 250 },
  { type = "text", text = "Best regards," },
]
```
Macros work in every gesture (tap, double, hold steps); not as `repeat` / `tap_hold`, and no page switch or nested macro inside one.
Window: pick "Macro" for a gesture, then "+ Add step" (hotkey, type text, wait, program, open, media, print), reorder with the arrows.
CLI: `deckd set 1,1 --action-type hotkey --keys ctrl+c --append` adds a step (a plain action becomes step 1), also
`--action-type delay --ms 250` and `--action-type text --text "hi"`; `--remove-step N` deletes one. Nothing runs unless a button defines an action.

**Faces (what a button shows):** `face = "image"` (default: picture / symbol; an `icon` ending in `.gif` animates, using the GIF's own
frame timing, min 100 ms), `"live_clock"` (time drawn by deckd, `clock_format` strftime like `%H:%M` or `%H:%M\n%a %d %b`, colors =
`color` background / `glyph_color` text), `"live_stats"` (CPU and RAM, `stats_style` = `bars` | `line` | `text`; GPU is not sampled),
both redrawn every `refresh_ms` (200-60000, default 1000). Any button can use these. On the wide slot `"3,2"` only: `"clock"` keeps the
firmware clock and `"stats"` hands the slot to the firmware's CPU/RAM readout (heartbeat then carries the numbers every second); neither
draws a picture or a rim, so the button's actions still work under them. CLI: `deckd set 3,2 --face live_clock --clock-format %H:%M`.

**State-aware buttons (icon flips, e.g. mute):** give a button an `[button.alt]` look (`label`, `color`, `glyph`, `glyph_color`, `icon`; whatever
is set replaces the normal look while the state is "on") and a `state`: `toggle` (default; flips on every tap of the normal action, kept
in memory only), `output_muted` (the default speaker is muted: follows the `mute` media key and anything else that mutes it) or
`mic_muted` (the default microphone is muted). The media key `mic_mute` flips the microphone mute directly, in every app, so a mic
button is `action = media mic_mute` + `state = "mic_muted"`. Window: "Alternate look" with one-click Mic mute / Speaker mute presets.
CLI: `deckd set 0,0 --action-type media --key mic_mute --state mic_muted --alt-label "Mic MUTED" --alt-color "#b62324"`,
`deckd preview --alt` renders the alternate looks, `deckd audio` prints the current mute states (read-only).

**Pages:** top-level `pages = N` (1-9) and `page = 2` on a button (omitted = page 1). A `page` action on a button switches
the deck to another page (the service re-uploads that page's layout, ~1 s). Put a "back" button on each later page yourself.

**Extra gestures:** besides `action` (normal press) a button can have `double` (two quick taps, 0.35 s window), `holds`
(any number of hold steps, **fired on release**: `[[button.holds]] ms = 500` plus an `action`; `ms` is 100-10000. On release,
the steps that share the longest `ms` that was reached run; steps with the same `ms` are chained into one macro in list order,
and `split = true` on a step starts a separate macro that runs in parallel instead. Old `hold` / `hold_long` fields are
migrated automatically) and `repeat` (runs again and again while held, e.g. volume; starts after 0.4 s, every `repeat_ms`,
default 150, range 30-2000; stops on release, with a 20 s safety limit). With `double` set, the normal action waits for the
window to expire; with `hold` or `repeat`, a tap fires on release (so holding never also taps). `tap_hold` is a repeat for "tap, then press again
and keep holding" (the first tap then does not fire; a quick second tap is still a double tap); it shares `repeat_ms`. `window_ms`
(150-1000, default 350) is how long a tap waits for a second press. One-button audio: tap = `media mute` (with `state =
"output_muted"` for the flip icon), `repeat = media vol_up`, `tap_hold = media vol_down`. CLI: `set --on tap_hold --window-ms N`.
`print {text}` is an action that just writes to the log, for testing gestures.
**Feedback:** when a gesture fires, the button flashes a colored rim on the deck (`[feedback]`: `enabled`, `width` 2-40 px,
`radius` 0-60 px corner rounding, `flash_ms` 100-3000, colors `tap` / `double` / `hold` / `repeat`). A repeat keeps its rim while
you hold. While holding a button that has hold steps, the rim appears at each step you reach and changes color per step
(automatic hue shift, or a step's own `color`); releasing keeps the rim for `flash_ms` as the "fired" confirmation. After the
first tap of a button, nothing is shown while the double-tap window is open (an "armed" rim was tried and removed: it felt wrong).
Each button can override the tap and double-tap rim colors (`rim_tap`, `rim_double`, `#rrggbb`; window: "Rim:" row; CLI:
`set --rim-tap/--rim-double`, empty value resets). It works by re-sending
that one button's picture with a border, then the normal picture. Also in the window under "Button feedback", and `deckd feedback`.
Example volume-up button: `action = media vol_up` plus `repeat = media vol_up` (tap = one step, hold = continuous).

## Integrations

### OBS

Action `obs {command, target}` with `record`, `record_pause`, `stream`, `stop`, `scene`, `scene_toggle`, `mute`,
`virtualcam`, `replay_buffer` or `save_replay` (`target` = the scene or source name for the scene commands / `mute`). `stop` ends
whichever of stream and recording is running and never starts one; `scene_toggle` goes to the scene, and back to the previous
one when it is already on air. It uses the WebSocket server built into OBS 28+:
enable it under Tools > WebSocket Server Settings and enter its password in deckd's Settings (or `[obs] password = "..."`,
stored as plain text). States `obs_recording`, `obs_streaming`, `obs_virtualcam`, `obs_replay`, `obs_scene` and `obs_muted`
give a key an alternate look that follows OBS. CLI:
`deckd set 0,0 --action-type obs --obs scene --target Game --state obs_scene --alt-color "#b62324"`.

### Discord (through Vencord)

Action `discord {command}` with `mute`, `deafen`, `leave`, `share_game` (the game or app Discord detects) or `share_screen` (screen 1), the last two
toggling the stream, and states `discord_muted`, `discord_streaming`,
`discord_deafened`, `discord_in_voice`. Sharing needs you to be in a voice channel; `share_game` also needs Discord to
detect a game.
CLI: `deckd set 1,0 --action-type discord --discord mute --state discord_muted --alt-color "#b62324"`.

It needs the plugin in `tools/vencord-deckd`, which means running Vencord built from source (Node, git and pnpm). Quit
Discord before the last step.
```powershell
git clone https://github.com/Vendicated/Vencord
cd Vencord
New-Item -ItemType Directory -Force src\userplugins
Copy-Item -Recurse <deckd repo>\tools\vencord-deckd src\userplugins\deckd
pnpm install
pnpm build
pnpm inject
```
Keep that folder: Vencord's own updater keeps working from it, and the plugin survives updates. The plugin is on by default
("deckd" in Vencord's plugin list) and connects to deckd on `127.0.0.1:4457` (only Discord's pages are accepted), so the
deckd window or `serve` must be running. After changing the plugin, copy it again, `pnpm build` and press Ctrl+R in Discord.

## Smart keys

Pick some keys to be smart, then give apps their own buttons for them. The
other keys never change, and an app without a layout shows the default buttons. Window: select a key and tick "⚡ Smart key",
then use the "⚡ Smart keys" row under the deck ("+ App" lists open programs). In `deck.toml`:
```toml
smart = ["0,2", "1,2"]
[[profile]]
app = "chrome"            # program name; add title = "YouTube" to match only those windows
[[profile.button]]
pos = "0,2"
label = "New tab"
action = { type = "hotkey", keys = "ctrl+t" }
```
CLI: `deckd smart add 0,2 1,2`, `deckd set 0,2 --app chrome --label "New tab" --action-type hotkey --keys ctrl+t`,
`deckd profiles`, `deckd profiles remove --app chrome`; `get`, `clear`, `press` and `preview` take `--app` too.

**Plugin contexts:** a layout can follow a state a plugin reports instead of a program: `context = "discord:call"`,
`"discord:streaming"` or `"discord:dm"` (from the Vencord plugin; window: "+ When…"). It applies while Discord is in front,
or everywhere with `anywhere = true`, where a front app's own layout still wins. CLI: `set 0,2 --context discord:call
--anywhere ...`.

OBS works the same way without a plugin: `"obs:live"` (streaming or recording), `"obs:streaming"`,
`"obs:recording"`. Layouts that apply at the same time share the smart keys: each key uses the most important layout that
defines it (own app in front, then the front app's layout, then `anywhere` ones, OBS before Discord).

While deckd's own window is in front the keys keep the last app's layout. Store apps may all report as
`applicationframehost`, so match those by `title`.

## Window styles (skins)

The window's look is separate from the deck config. A style is a TOML file: drop `name.toml` (or a folder `name\style.toml` that
can also hold a font and a background image) into `<config folder>\styles\` (default `%APPDATA%\deckd\styles`), then pick it in
the window: gear icon, Settings, Window style. Saving the file updates the open window live. A style can change colors, corner
rounding, deck key size and gap, font and sizes, and the layout: which side the editor is on, its width, compact or comfortable
spacing, tab look (pills / underline / boxed), deck alignment, hints on or off, and a background picture. Anything left out falls
back to its `base` (dark or light), so a style can be three lines. A broken style never breaks the window: the previous look stays
and Settings shows what is wrong. "Create a style to edit" writes a commented template. Bundled examples: Midnight, Paper, Terminal
(copied into the styles folder on first run; source in `styles/`). The choice is stored in `ui.toml` beside `deck.toml`.
Styles only change the window, never what the deck shows.

**Window shortcuts:** Ctrl+Z / Ctrl+Y undo and redo (one step per saved batch of edits), Ctrl+C / Ctrl+V copy and paste a button
(also as TOML text on the clipboard), Ctrl+D duplicates to the next free key, Del clears, arrow keys move the selection, right-click
a key for the same actions. The editor has Look / Actions / State tabs with a live preview of the tile rendered by the same code
that feeds the deck; per-button rim colors sit next to the gesture they belong to; global feedback settings are in Settings.

## Layout of the repo

| Path | Purpose |
|---|---|
| `src/protocol.rs` | HID framing, handshake, ZIP upload |
| `src/layout.rs` | Renders icons, builds the layout ZIP (see gotchas in NOTES.md) |
| `src/config.rs` | `deck.toml` types, load/save/validate |
| `src/actions.rs` | Carries out actions; finds the app in front |
| `src/service.rs` | Background service: connect, upload, events, reload, reconnect |
| `src/gui.rs` | egui window |
| `src/agent.rs` | Scriptable CLI commands (JSON, exit codes) |
| `src/obs.rs` | obs-websocket client and OBS state |
| `src/discord.rs` | Local WebSocket the Vencord plugin connects to |
| `src/main.rs` | CLI entry |
| `tools/vencord-deckd` | The Vencord plugin |
| `tools/push.ps1`, `tools/release.ps1` | Publishing, for the owner |
| `tools/hook_hid.js` | Frida hook that logged Ulanzi Studio's HID traffic |
| `tools/*.py` | Small test scripts |

## License

MIT, see [LICENSE](LICENSE).
