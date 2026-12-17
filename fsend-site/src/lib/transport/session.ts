import { Relay } from "./relay";
import {
    createOfferer,
    createAnswerer,
    applyAnswer,
    waitConnected,
    watchDisconnect,
} from "./webrtc";
import { loadProto, parseCode, type Bytes, type ConnectionInfo, type Offer } from "../proto";

/** A live connection to the peer. */
export interface Link {
    controlChannel: RTCDataChannel;
    dataChannel: RTCDataChannel;
    pc: RTCPeerConnection;
    /** Rejects once the peer is gone. */
    disconnected: Promise<never>;
    close(): void;
}

function webRtcInfo(sdp: string): ConnectionInfo {
    return { type: "web_rtc", sdp };
}

function sdpOf(info: ConnectionInfo): string {
    if (info.type !== "web_rtc") {
        throw new Error("The peer sent connection details for another transport");
    }

    return info.sdp;
}

function assemble(
    pc: RTCPeerConnection,
    controlChannel: RTCDataChannel,
    dataChannel: RTCDataChannel,
): Link {
    const watcher = watchDisconnect(pc, [controlChannel, dataChannel]);

    return {
        controlChannel,
        dataChannel,
        pc,
        disconnected: watcher.promise,
        close() {
            watcher.stop();
            pc.close();
        },
    };
}

/** The receiver turned the offer down. */
export class OfferRejected extends Error {
    constructor() {
        super("The receiver rejected the files");
    }
}

export interface ConnectHooks {
    /** The receiver joined and has the offer. Its user decides next. */
    onOffered(): void;
    /** The receiver accepted. The peers connect next. */
    onAccepted(): void;
}

export interface SenderSessionHooks extends ConnectHooks {
    onCode(code: string, expiresInSecs: number): void;
}

/** Runs `connect`, closing `pc` if it fails or is cancelled. Once connected, the transfer tells the peer instead. */
async function settingUp<T>(
    pc: RTCPeerConnection,
    abort: AbortSignal,
    connect: () => Promise<T>,
): Promise<T> {
    const closeOnAbort = () => pc.close();
    abort.addEventListener("abort", closeOnAbort);

    try {
        return await connect();
    } catch (err) {
        pc.close();
        throw err;
    } finally {
        abort.removeEventListener("abort", closeOnAbort);
    }
}

/** Offers `plaintext`, from `encodeOffer`, and connects once the receiver accepts. */
export async function openSenderSession(
    plaintext: Bytes,
    abort: AbortSignal,
    hooks: SenderSessionHooks,
): Promise<Link> {
    await loadProto();
    const relay = await Relay.connect(abort);

    try {
        await relay.pairAsSender(plaintext, hooks.onCode);
        return await connectSender(relay, abort, hooks);
    } finally {
        relay.close();
    }
}

/** Offers `plaintext` to the receiver `id` of the served `code`, and connects once it accepts. */
export async function attachSenderSession(
    code: string,
    id: string,
    plaintext: Bytes,
    abort: AbortSignal,
    hooks: ConnectHooks,
): Promise<Link> {
    const relay = await Relay.connect(abort);

    try {
        await relay.attach(code, id, plaintext);
        return await connectSender(relay, abort, hooks);
    } finally {
        relay.close();
    }
}

/** Connects over `relay` once the receiver, which has the offer, accepts it. */
async function connectSender(relay: Relay, abort: AbortSignal, hooks: ConnectHooks): Promise<Link> {
    hooks.onOffered();
    // Ready to connect once accepted. None of it reaches the receiver before.
    const offerer = createOfferer(relay.iceServers);

    let prepared;
    try {
        const answer = await relay.answer();
        if (answer.type === "reject") throw new OfferRejected();
        hooks.onAccepted();
        prepared = await offerer;
    } catch (err) {
        offerer.then(
            ({ connection }) => connection.pc.close(),
            () => {},
        );
        throw err;
    }

    const { connection, offerSdp } = prepared;
    const { pc, controlChannel, dataChannel } = connection;

    return settingUp(pc, abort, async () => {
        relay.sendConnection(webRtcInfo(offerSdp));
        await applyAnswer(pc, sdpOf(await relay.connection()));
        await waitConnected(pc, [controlChannel, dataChannel], abort);
        return assemble(pc, controlChannel, dataChannel);
    });
}

/** Joins the session of `code`. Returns the paired relay and the sender's offer. */
export async function pairReceiver(
    code: string,
    abort: AbortSignal,
): Promise<{ relay: Relay; offer: Offer }> {
    await loadProto();
    const parsed = parseCode(code);
    if ("error" in parsed) throw new Error(`Invalid code: ${parsed.message}`);

    const relay = await Relay.connect(abort);

    try {
        return { relay, offer: await relay.pairAsReceiver(parsed.code) };
    } catch (err) {
        relay.close();
        throw err;
    }
}

/** Accepts the offer over `relay`, which is closed afterwards, and connects to the sender. */
export async function connectReceiver(relay: Relay, abort: AbortSignal): Promise<Link> {
    try {
        relay.accept();
        const answerer = await createAnswerer(sdpOf(await relay.connection()), relay.iceServers);
        const { pc } = answerer;

        return await settingUp(pc, abort, async () => {
            relay.sendConnection(webRtcInfo(answerer.answerSdp));
            // The channels only arrive once the peers connect, which may never happen.
            const channels = answerer.channelsReady;
            await waitConnected(
                pc,
                channels.then((c) => [c.controlChannel, c.dataChannel]),
                abort,
            );
            const { controlChannel, dataChannel } = await channels;

            return assemble(pc, controlChannel, dataChannel);
        });
    } finally {
        relay.close();
    }
}
