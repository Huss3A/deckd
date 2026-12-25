/*
 * deckd bridge: lets deckd (the Ulanzi D200H app) see and control Discord voice.
 * Connects only to deckd on this computer. Copy this folder to Vencord/src/userplugins/deckd and build Vencord.
 */

import definePlugin from "@utils/types";
import { FluxEvents } from "@vencord/discord-types";
import { findByPropsLazy, findStoreLazy } from "@webpack";
import { ChannelStore, FluxDispatcher, MediaEngineStore, SelectedChannelStore, showToast } from "@webpack/common";

// Discord's own CSP allows ws://127.0.0.1:*, so no Vencord CSP rule is needed
const DECKD_URL = "ws://127.0.0.1:4457";
const EVENTS: FluxEvents[] = [
    "AUDIO_TOGGLE_SELF_MUTE", "AUDIO_SET_SELF_MUTE", "AUDIO_TOGGLE_SELF_DEAF",
    "VOICE_CHANNEL_SELECT", "VOICE_STATE_UPDATES", "CONNECTION_OPEN",
    "CHANNEL_SELECT", "STREAM_CREATE", "STREAM_DELETE"
];

const StreamingStore = findStoreLazy("ApplicationStreamingStore");
const RunningGameStore = findStoreLazy("RunningGameStore");
const VoiceActions = findByPropsLazy("toggleSelfMute", "toggleSelfDeaf");
const ChannelActions = findByPropsLazy("selectVoiceChannel", "selectChannel");

let socket: WebSocket | null = null;
let retry: ReturnType<typeof setTimeout> | undefined;
let running = false;

function failed(err: unknown) {
    console.error("[deckd] screen share failed", err);
    showToast({ text: `deckd: could not share (${err})`, variant: "critical" });
}

/** Start a stream of the detected game or of screen 1, or stop the one that is running. */
async function share(what: "game" | "screen") {
    const stream = StreamingStore.getCurrentUserActiveStream();
    if (stream != null) {
        const { streamType, guildId, channelId, ownerId } = stream;
        const streamKey = (streamType === "guild" ? [streamType, guildId, channelId, ownerId] : [streamType, channelId, ownerId]).join(":");
        FluxDispatcher.dispatch({ type: "STREAM_STOP", streamKey, appContext: "APP" });
        return;
    }

    const channel = ChannelStore.getChannel(SelectedChannelStore.getVoiceChannelId()!);
    if (channel == null) return showToast({ text: "Join a voice channel first", variant: "critical" });

    let source: Record<string, unknown>;
    if (what === "game") {
        const game = RunningGameStore.getVisibleGame();
        if (game == null) return showToast({ text: "Discord does not detect a game or app", variant: "critical" });
        source = { pid: game.pid };
    } else {
        // the third argument (use Windows Graphics Capture) must be a boolean: the native module rejects undefined
        const screens = await (MediaEngineStore.getMediaEngine() as any).getScreenPreviews(150, 150, true);
        const screen = screens.find((s: { name: string; }) => s.name === "Screen 1") ?? screens[0];
        if (screen == null) return showToast({ text: "No screen found to share", variant: "critical" });
        source = { pid: null, sourceId: screen.id, sourceName: screen.name };
    }

    // the same action Discord's own "go live" sends
    FluxDispatcher.dispatch({
        type: "STREAM_START",
        streamType: channel.guild_id ? "guild" : "call",
        guildId: channel.guild_id ?? null,
        channelId: channel.id,
        appContext: "APP",
        ...source
    });
}

/** A direct or group message is the channel on screen. */
function isDm() {
    const channel = ChannelStore.getChannel(SelectedChannelStore.getChannelId());
    return channel != null && (channel.isDM() || channel.isGroupDM());
}

function report() {
    // wait a tick so the stores have applied the event
    setTimeout(() => {
        if (socket?.readyState !== WebSocket.OPEN) return;
        socket.send(JSON.stringify({
            type: "state",
            muted: MediaEngineStore.isSelfMute(),
            deafened: MediaEngineStore.isSelfDeaf(),
            inVoice: SelectedChannelStore.getVoiceChannelId() != null,
            streaming: StreamingStore.getCurrentUserActiveStream() != null,
            dm: isDm()
        }));
    }, 0);
}

function connect() {
    if (!running) return;
    const ws = socket = new WebSocket(DECKD_URL);
    ws.onopen = report;
    ws.onmessage = e => {
        let msg: { type?: string; command?: string; };
        try {
            msg = JSON.parse(e.data);
        } catch {
            return;
        }
        if (msg.type !== "command") return;
        if (msg.command === "mute") VoiceActions.toggleSelfMute();
        else if (msg.command === "deafen") VoiceActions.toggleSelfDeaf();
        else if (msg.command === "leave") ChannelActions.selectVoiceChannel(null);
        else if (msg.command === "share_game") share("game").catch(failed);
        else if (msg.command === "share_screen") share("screen").catch(failed);
        report();
    };
    ws.onclose = () => {
        if (socket !== ws) return; // already replaced (plugin turned off and on again)
        socket = null;
        if (running) retry = setTimeout(connect, 3000); // deckd not running yet
    };
}

export default definePlugin({
    name: "deckd",
    description: "Shows mute / deafen state on a deckd Stream Deck and lets its keys control voice",
    authors: [{ name: "deckd", id: 0n }],
    enabledByDefault: true, // can still be turned off in Vencord's plugin list

    start() {
        running = true;
        EVENTS.forEach(e => FluxDispatcher.subscribe(e, report));
        connect();
    },

    stop() {
        running = false;
        clearTimeout(retry);
        EVENTS.forEach(e => FluxDispatcher.unsubscribe(e, report));
        socket?.close();
        socket = null;
    }
});
