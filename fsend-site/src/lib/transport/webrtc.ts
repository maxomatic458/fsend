import {
    STUN_SERVERS,
    ICE_GATHERING_TIMEOUT_MS,
    CONNECT_TIMEOUT_MS,
    MAX_DATA_MESSAGE_BYTES,
    MAX_MESSAGE_BYTES,
} from "../../config";
import type { Route } from "../proto";

const CONTROL_LABEL = "control";
const DATA_LABEL = "data";
export const DISCONNECT_GRACE_MS = 3000;

export interface WebRtcConnection {
    pc: RTCPeerConnection;
    controlChannel: RTCDataChannel;
    dataChannel: RTCDataChannel;
}

type Channels = Pick<WebRtcConnection, "controlChannel" | "dataChannel">;

/** `turn` adds TURN servers to fall back on. */
function createPeerConnection(turn: RTCIceServer[]): RTCPeerConnection {
    return new RTCPeerConnection({
        iceServers: [{ urls: STUN_SERVERS }, ...turn],
    });
}

function waitIceGathering(pc: RTCPeerConnection): Promise<void> {
    if (pc.iceGatheringState === "complete") return Promise.resolve();

    return new Promise((resolve) => {
        const done = () => {
            clearTimeout(timer);
            pc.removeEventListener("icegatheringstatechange", onChange);
            resolve();
        };
        const onChange = () => {
            if (pc.iceGatheringState === "complete") done();
        };
        pc.addEventListener("icegatheringstatechange", onChange);
        const timer = setTimeout(done, ICE_GATHERING_TIMEOUT_MS);
    });
}

/** Runs `describe`, then gathers ICE candidates. Returns the local SDP, or closes `pc` on failure. */
async function localSdp(pc: RTCPeerConnection, describe: () => Promise<void>): Promise<string> {
    try {
        await describe();
        await waitIceGathering(pc);
    } catch (err) {
        pc.close();
        throw err;
    }

    return pc.localDescription!.sdp;
}

export async function createOfferer(turn: RTCIceServer[]): Promise<{
    connection: WebRtcConnection;
    offerSdp: string;
}> {
    const pc = createPeerConnection(turn);
    const controlChannel = pc.createDataChannel(CONTROL_LABEL, { ordered: true });
    const dataChannel = pc.createDataChannel(DATA_LABEL, { ordered: true });
    controlChannel.binaryType = "arraybuffer";
    dataChannel.binaryType = "arraybuffer";
    const offerSdp = await localSdp(pc, async () => pc.setLocalDescription(await pc.createOffer()));

    return { connection: { pc, controlChannel, dataChannel }, offerSdp };
}

export async function createAnswerer(
    offerSdp: string,
    turn: RTCIceServer[],
): Promise<{ pc: RTCPeerConnection; channelsReady: Promise<Channels>; answerSdp: string }> {
    const pc = createPeerConnection(turn);

    const channels = new Map<string, RTCDataChannel>();
    const channelsReady = new Promise<Channels>((resolve, reject) => {
        pc.ondatachannel = ({ channel }) => {
            channel.binaryType = "arraybuffer";
            const known = channel.label === CONTROL_LABEL || channel.label === DATA_LABEL;
            if (!known || channels.has(channel.label)) {
                reject(new Error("The peer opened an unexpected data channel"));
                return;
            }

            channels.set(channel.label, channel);
            const controlChannel = channels.get(CONTROL_LABEL);
            const dataChannel = channels.get(DATA_LABEL);
            if (controlChannel && dataChannel) resolve({ controlChannel, dataChannel });
        };
    });

    const answerSdp = await localSdp(pc, async () => {
        await pc.setRemoteDescription(new RTCSessionDescription({ type: "offer", sdp: offerSdp }));
        await pc.setLocalDescription(await pc.createAnswer());
    });

    return { pc, channelsReady, answerSdp };
}

/** Rejects if the answer is unusable, rather than failing silently. */
export function applyAnswer(pc: RTCPeerConnection, answerSdp: string): Promise<void> {
    return pc.setRemoteDescription(new RTCSessionDescription({ type: "answer", sdp: answerSdp }));
}

/**
 * Resolves once the connection is up and `channels` are open. `channels` may
 * still be on their way, as the answerer's are until the peers connect.
 * Rejects if the connection fails, `timeoutMs` passes, or `abort` fires.
 */
export function waitConnected(
    pc: RTCPeerConnection,
    channels: RTCDataChannel[] | Promise<RTCDataChannel[]>,
    abort: AbortSignal,
    timeoutMs = CONNECT_TIMEOUT_MS,
): Promise<void> {
    return new Promise((resolve, reject) => {
        let opened: RTCDataChannel[] = [];
        let settled = false;
        const cleanup = () => {
            clearTimeout(timer);
            pc.removeEventListener("connectionstatechange", onState);
            abort.removeEventListener("abort", onAbort);
            for (const ch of opened) ch.removeEventListener("open", check);
        };
        const settle = (err?: Error) => {
            if (settled) return;
            settled = true;
            cleanup();
            if (err) reject(err);
            else resolve();
        };

        function check() {
            if (
                opened.length > 0 &&
                pc.connectionState === "connected" &&
                opened.every((ch) => ch.readyState === "open")
            ) {
                settle();
            }
        }

        function onState() {
            if (pc.connectionState === "failed") {
                settle(new Error("WebRTC connection failed"));
                return;
            }

            check();
        }

        function onAbort() {
            settle(new Error("Cancelled"));
        }

        const timer = setTimeout(
            () => settle(new Error("Timed out establishing the connection")),
            timeoutMs,
        );
        if (abort.aborted) return onAbort();
        if (pc.connectionState === "failed") return onState();

        pc.addEventListener("connectionstatechange", onState);
        abort.addEventListener("abort", onAbort);

        Promise.resolve(channels).then((chs) => {
            if (settled) return;

            opened = chs;
            for (const ch of opened) ch.addEventListener("open", check);
            check();
        }, settle);
    });
}

export interface DisconnectWatcher {
    /** Rejects once the peer is gone. */
    promise: Promise<never>;
    /** Whether `promise` has rejected. */
    isDown: () => boolean;
    stop: () => void;
}

/** Watches for the peer going away, giving a disconnected transport a moment to recover. */
export function watchDisconnect(
    pc: RTCPeerConnection,
    channels: RTCDataChannel[],
): DisconnectWatcher {
    let down = false;
    let stopped = false;
    let graceTimer: ReturnType<typeof setTimeout> | undefined;
    let fail!: () => void;

    const promise = new Promise<never>((_, reject) => {
        fail = () => {
            if (down || stopped) return;

            down = true;
            reject(new Error("Peer disconnected"));
        };
    });
    // Nothing may be awaiting this yet.
    promise.catch(() => {});

    // Either transport being down is enough.
    const isFatal = (s: string) => s === "failed" || s === "closed";
    const fatal = () => isFatal(pc.connectionState) || isFatal(pc.iceConnectionState);
    const isDown = () =>
        fatal() ||
        pc.connectionState === "disconnected" ||
        pc.iceConnectionState === "disconnected";

    const onState = () => {
        if (stopped) return;

        clearTimeout(graceTimer);
        graceTimer = undefined;
        if (fatal()) {
            fail();
        } else if (isDown()) {
            graceTimer = setTimeout(() => {
                if (isDown()) fail();
            }, DISCONNECT_GRACE_MS);
        }
    };

    const onChannelClose = () => fail();

    pc.addEventListener("connectionstatechange", onState);
    pc.addEventListener("iceconnectionstatechange", onState);
    for (const ch of channels) ch.addEventListener("close", onChannelClose);

    return {
        promise,
        isDown: () => down,
        stop: () => {
            stopped = true;
            clearTimeout(graceTimer);
            pc.removeEventListener("connectionstatechange", onState);
            pc.removeEventListener("iceconnectionstatechange", onState);
            for (const ch of channels) ch.removeEventListener("close", onChannelClose);
        },
    };
}

/** The largest data stream message both ends take, once connected. */
export const dataMessageBytes = (pc: RTCPeerConnection): number =>
    Math.min(pc.sctp?.maxMessageSize || MAX_MESSAGE_BYTES, MAX_DATA_MESSAGE_BYTES);

/** Whether the nominated candidate pair goes through a TURN relay. */
export async function getConnectionType(pc: RTCPeerConnection): Promise<Route> {
    const stats = await pc.getStats();
    for (const report of stats.values()) {
        if (report.type !== "candidate-pair" || !report.nominated) continue;

        const ends = [stats.get(report.localCandidateId), stats.get(report.remoteCandidateId)];

        return ends.some((end) => end?.candidateType === "relay") ? "relay" : "direct";
    }

    return "unknown";
}
