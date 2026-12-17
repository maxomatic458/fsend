import { MAX_MESSAGE_BYTES } from "../../config";
import {
    GOODBYE_TIMEOUT_MS,
    WINDOW,
    FrameDecoder,
    Role,
    encodeFrame,
    type AcceptedFile,
    type Entry,
    type ErrorReport,
    type Offer,
    type PeerMessage,
    type ReceiverMessage,
    type SenderMessage,
    type Bytes,
} from "../proto";
import { nodeSize, presentBytes } from "../files/tree";
import { messageOf } from "../format";
import type { Link } from "../transport/session";
import { getConnectionType } from "../transport/webrtc";
import type { TransferEvent, TransferListener } from "./events";

/** A failed transfer, with the `report` the peer is told if it should know. */
export class TransferFailure extends Error {
    constructor(
        message: string,
        readonly report?: ErrorReport,
    ) {
        super(message);
    }
}

export const protocolError = (detail: string): TransferFailure =>
    new TransferFailure(`Protocol error: ${detail}`, {
        code: "protocol",
        message: detail,
    });

/** Runs `check`, turning what it throws into a protocol error. */
export async function asProtocolError<T>(check: () => T | Promise<T>): Promise<T> {
    try {
        return await check();
    } catch (err) {
        throw protocolError(messageOf(err));
    }
}

/** A timeout while waiting on `what`, which the peer is told about. */
export const timedOut = (what: string): TransferFailure =>
    new TransferFailure(`Timed out: ${what}`, { code: "timeout", message: what });

/** The other side chose to stop. */
export class PeerCancelled extends TransferFailure {
    constructor() {
        super("The other side cancelled the transfer");
    }
}

/** What a message means where the flow expects another one. */
export function unexpected(message: PeerMessage): TransferFailure {
    switch (message.type) {
        case "error":
            return new TransferFailure(`The other side failed: ${message.message}`);
        case "cancel":
            return new PeerCancelled();
        default:
            return protocolError(`unexpected ${message.type} message`);
    }
}

/** Data stream bytes not read yet. The window keeps a well-behaved peer below it. */
const MAX_QUEUED_BYTES = 2 * WINDOW;

/** What both sides send. */
type Common = Extract<SenderMessage, ReceiverMessage>;

/** What the peer sent on either channel. */
type Incoming<In> = In | Uint8Array;

/** Messages after which the peer says nothing more. */
const FINAL = new Set(["done", "cancel", "error"]);

/** Items in arrival order. Fails once the link stops. */
class Inbox<T> {
    private items: T[] = [];
    private waiting?: {
        resolve: (item: T) => void;
        reject: (error: Error) => void;
    };
    private error?: Error;

    push(item: T): void {
        // Nothing that arrives after a failure counts.
        if (this.error) return;

        const waiting = this.waiting;
        this.waiting = undefined;
        if (waiting) waiting.resolve(item);
        else this.items.push(item);
    }

    fail(error: Error): void {
        this.error ??= error;
        this.waiting?.reject(this.error);
        this.waiting = undefined;
    }

    /** Fails at once, dropping what has arrived. */
    abort(error: Error): void {
        this.items = [];
        this.fail(error);
    }

    /** The next item, if it has already arrived and `take` wants it. */
    pollIf(take: (item: T) => boolean): T | undefined {
        if (this.items.length > 0 && take(this.items[0])) return this.items.shift();

        return undefined;
    }

    /** An item that has already arrived, if any. */
    poll(): T | undefined {
        if (this.items.length > 0) return this.items.shift();
        if (this.error) throw this.error;

        return undefined;
    }

    /** The next item, failing after `timeoutMs` with a timeout that names `what`. */
    async next(timeoutMs?: number, what = ""): Promise<T> {
        const item = this.poll();
        if (item !== undefined) return item;

        return new Promise((resolve, reject) => {
            const timer =
                timeoutMs === undefined
                    ? undefined
                    : unref(
                          setTimeout(() => {
                              this.waiting = undefined;
                              reject(timedOut(what));
                          }, timeoutMs),
                      );
            const settled =
                <T>(settle: (value: T) => void) =>
                (value: T) => {
                    clearTimeout(timer);
                    settle(value);
                };
            this.waiting = { resolve: settled(resolve), reject: settled(reject) };
        });
    }
}

/**
 * The peer protocol over a link: messages on the control channel, chunks on the data channel.
 * We send `Out`, the peer sends `In`.
 */
export class Peer<Out extends PeerMessage, In extends PeerMessage> {
    /** Rejects once the peer is gone or the user aborted. */
    readonly stopped: Promise<never>;
    private inbox = new Inbox<Incoming<In>>();
    private decoder: FrameDecoder<In>;
    private gone = false;
    private queued = 0;

    static sender(link: Link, abort: AbortSignal): SenderPeer {
        return new Peer<SenderMessage, ReceiverMessage>(link, abort, Role.Sender);
    }

    static receiver(link: Link, abort: AbortSignal): ReceiverPeer {
        return new Peer<ReceiverMessage, SenderMessage>(link, abort, Role.Receiver);
    }

    private constructor(
        private link: Link,
        private abort: AbortSignal,
        private role: Role,
    ) {
        this.decoder = new FrameDecoder(role === Role.Sender ? Role.Receiver : Role.Sender);
        this.stopped = Promise.race([link.disconnected, untilAborted(abort)]);
        link.disconnected.catch(() => (this.gone = true));
        this.stopped.catch((error) => this.inbox.fail(error));

        // A text message, which `binaryType` leaves alone, is a protocol error.
        link.controlChannel.onmessage = (ev: MessageEvent<unknown>) => {
            try {
                if (!(ev.data instanceof ArrayBuffer)) throw new Error("a text message");

                this.decoder.push(new Uint8Array(ev.data));
                for (let m = this.decoder.next(); m; m = this.decoder.next()) {
                    this.inbox.push(m);
                }
            } catch (err) {
                this.inbox.fail(protocolError(messageOf(err)));
            }
        };
        link.dataChannel.onmessage = (ev: MessageEvent<unknown>) => {
            if (!(ev.data instanceof ArrayBuffer)) {
                return this.inbox.abort(protocolError("a text message"));
            }

            this.queued += ev.data.byteLength;
            if (this.queued > MAX_QUEUED_BYTES) {
                return this.inbox.abort(protocolError("the sender sent past the window"));
            }

            if (ev.data.byteLength > 0) this.inbox.push(new Uint8Array(ev.data));
        };
    }

    send(message: Out | Common): void {
        this.sendFrame(encodeFrame(message, this.role));
    }

    /** Frames go out in message-sized slices, which the peer reassembles. */
    sendFrame(frame: Bytes): void {
        for (let offset = 0; offset < frame.length; offset += MAX_MESSAGE_BYTES) {
            this.link.controlChannel.send(frame.subarray(offset, offset + MAX_MESSAGE_BYTES));
        }
    }

    /** The next message or data chunk. */
    async receive(timeoutMs?: number, what?: string): Promise<Incoming<In>> {
        return this.taken(await this.inbox.next(timeoutMs, what));
    }

    /** The next message. Data is not allowed here. */
    async next(timeoutMs?: number, what?: string): Promise<In> {
        return message(await this.inbox.next(timeoutMs, what));
    }

    /** A data chunk that has already arrived, if it is next. */
    pollData(): Uint8Array | undefined {
        const item = this.inbox.pollIf((item) => item instanceof Uint8Array);

        return item && (this.taken(item) as Uint8Array);
    }

    private taken<T extends Incoming<In>>(item: T): T {
        if (item instanceof Uint8Array) this.queued -= item.length;

        return item;
    }

    /** A message that has already arrived, if any. */
    poll(): In | undefined {
        const item = this.inbox.poll();

        return item === undefined ? undefined : message(item);
    }

    /** Gives the peer a moment to read our last message, until it hangs up or says its last word. */
    async goodbye(): Promise<void> {
        const lastWord = async () => {
            for (;;) {
                const item = await this.inbox.next();
                if (!(item instanceof Uint8Array) && FINAL.has(item.type)) return;
            }
        };
        const hungUp = this.link.disconnected;

        await Promise.race([
            // A broken or aborted inbox has nothing more to say, so wait for the hang-up.
            lastWord().catch(() => hungUp),
            hungUp,
            new Promise((resolve) => unref(setTimeout(resolve, GOODBYE_TIMEOUT_MS))),
        ]).catch(() => {});
    }

    /** Runs `flow`. If it fails, tells the peer why, if it should know. */
    async explained<T>(flow: () => Promise<T>): Promise<T> {
        try {
            return await flow();
        } catch (err) {
            const last = this.lastWord(err);
            if (last && !this.gone) {
                try {
                    this.send(last);
                    await this.goodbye();
                } catch {
                    // The channel is gone too.
                }
            }

            throw err;
        }
    }

    private lastWord(err: unknown): Common | undefined {
        if (this.abort.aborted) return { type: "cancel" };
        if (err instanceof TransferFailure) {
            return err.report && { type: "error", ...err.report };
        }

        // A local failure, such as a file that cannot be read or written.
        return { type: "error", code: "io", message: messageOf(err) };
    }
}

export type SenderPeer = Peer<SenderMessage, ReceiverMessage>;
export type ReceiverPeer = Peer<ReceiverMessage, SenderMessage>;

function message<In>(item: Incoming<In>): In {
    if (item instanceof Uint8Array) {
        throw protocolError("data arrived outside of a transfer");
    }

    return item;
}

/** The `transferring` event for `offer`, once `files` are accepted. */
export function transferring(offer: Offer, entries: Entry[], files: AcceptedFile[]): TransferEvent {
    const present = presentBytes(offer, entries, files);

    return {
        type: "transferring",
        entries: offer.entries.map((node, i) => ({
            name: node.name,
            sizeBytes: nodeSize(node),
            skipBytes: present[i],
            isDir: node.kind === "dir",
        })),
    };
}

/** Emits how `link` connects, once known. Cosmetic, so a failure is ignored. */
export function announceConnectionType(link: Link, emit: TransferListener): void {
    getConnectionType(link.pc)
        .then((kind) => emit({ type: "connectionType", kind }))
        .catch(() => {});
}

/** Rejects once `abort` fires. */
export function untilAborted(abort: AbortSignal): Promise<never> {
    return new Promise((_, reject) => {
        const aborted = () => reject(new DOMException("Aborted", "AbortError"));
        if (abort.aborted) aborted();
        else abort.addEventListener("abort", aborted, { once: true });
    });
}

/** Browsers return a number. Node returns a Timeout that would otherwise hold the test runner open. */
export function unref<T>(timer: T): T {
    (timer as { unref?: () => void }).unref?.();

    return timer;
}
