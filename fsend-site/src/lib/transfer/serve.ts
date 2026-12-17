import { MAX_ENCODERS } from "../../config";
import {
    DECIDE_TIMEOUT_MS,
    FIRST_RETRY_MS,
    LAST_RETRY_MS,
    PairingFailure,
    WRONG_CODES,
    WRONG_CODES_PER_SEC,
    loadProto,
    newServeKey,
    servedCode,
    type Algorithm,
    type ServedCode,
} from "../proto";
import { Relay, RelayFailure } from "../transport/relay";
import { OfferRejected, attachSenderSession, type Link } from "../transport/session";
import type { SelectedEntry } from "../types";
import { createEncoders, type Encoders } from "./codec";
import type { TransferEvent } from "./events";
import { PeerCancelled, unref } from "./peer";
import { MS_PER_SEC, messageOf } from "../format";
import { FileUnreadable, prepareSending, sendOver, type Sending } from "./send";

/** How a receiver's transfer ended: with everything, without, or by a side's choice. */
export type Outcome = "done" | "failed" | "stopped";

export type ServeEvent =
    /** Reading the files for their checksums, before serving. */
    | { type: "hashing"; done: number; total: number }
    | { type: "serving"; code: string; key: string; expiresInSecs: number }
    /** The relay was lost. Running transfers go on while serving starts again. */
    | { type: "reconnecting" }
    | { type: "reconnected" }
    /** A receiver was turned away. */
    | { type: "declined" }
    | { type: "joined" }
    /** `bytes` more file bytes went to some receiver. */
    | { type: "progress"; bytes: number }
    | { type: "finished"; outcome: Outcome }
    /** The time is up, and the transfers running then are done. */
    | { type: "ended" }
    | { type: "error"; message: string };

export type ServeListener = (event: ServeEvent) => void;

export interface ServeOptions {
    /** Receivers taken at once, pairing or receiving. */
    maxReceivers: number;
    checksums?: Algorithm;
    /** Of an earlier serve, to serve under its code again. */
    key?: string;
}

/**
 * Serves `selected` under one code to any number of receivers, each with a
 * transfer of its own, until the relay's time for it is up or `abort` fires.
 */
export async function runServe(
    selected: SelectedEntry[],
    emit: ServeListener,
    abort: AbortSignal,
    { maxReceivers, checksums, key }: ServeOptions,
): Promise<void> {
    // A core is left to the page.
    const cores = navigator.hardwareConcurrency ?? 2;
    const encoders = createEncoders(Math.max(1, Math.min(MAX_ENCODERS, cores - 1)));

    try {
        await loadProto();
        let served: ServedCode;
        try {
            served = servedCode(key ?? newServeKey());
        } catch (err) {
            throw new Error(`Invalid key: ${messageOf(err)}`);
        }

        const sending = await prepareSending(
            selected,
            (event) => event.type === "hashing" && emit(event),
            abort,
            { checksums },
        );
        await serve(served, sending, encoders, maxReceivers, emit, abort);
    } catch (err) {
        if (!abort.aborted) emit({ type: "error", message: messageOf(err) });
    } finally {
        encoders.close();
    }
}

async function serve(
    { code, key, owner }: ServedCode,
    sending: Sending,
    encoders: Encoders,
    maxReceivers: number,
    emit: ServeListener,
    abort: AbortSignal,
): Promise<void> {
    // Ends serving: the time is up, the user stopped, or something went wrong.
    const ending = new AbortController();
    const ended = new Promise<undefined>((resolve) =>
        ending.signal.addEventListener("abort", () => resolve(undefined), { once: true }),
    );
    const stop = () => ending.abort();
    abort.addEventListener("abort", stop, { once: true });
    if (abort.aborted) stop();

    let relay: Relay | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const transfers = new Set<Promise<void>>();
    let failure: unknown;

    try {
        relay = await Relay.connect(ending.signal);
        const expiresInSecs = await relay.serve(code, owner);
        // Reconnecting does not start the time over.
        timer = unref(setTimeout(stop, expiresInSecs * MS_PER_SEC));
        emit({ type: "serving", code, key, expiresInSecs });

        const wrongCodes = new WrongCodes();

        while (!ending.signal.aborted) {
            if (!relay) {
                relay = await reconnect(code, owner, ending.signal);
                if (relay) emit({ type: "reconnected" });
                continue;
            }

            let id;
            try {
                id = await Promise.race([relay.incoming(), ended]);
            } catch (err) {
                relay.close();
                relay = undefined;
                if (ending.signal.aborted) break;
                if (err instanceof RelayFailure && err.code === "expired") break;
                if (!relayLost(err)) throw err;
                emit({ type: "reconnecting" });
                continue;
            }

            if (id === undefined) break;
            if (transfers.size >= maxReceivers || !wrongCodes.allow()) {
                relay.decline(id);
                emit({ type: "declined" });
                continue;
            }

            emit({ type: "joined" });
            const transfer = serveOne(code, id, sending, encoders, emit, abort).then((error) => {
                transfers.delete(transfer);
                if (error instanceof PairingFailure && error.code === "wrong_code") {
                    wrongCodes.count();
                }

                if (error instanceof FileUnreadable) {
                    failure ??= error;
                    stop();
                }

                emit({ type: "finished", outcome: outcomeOf(error, abort) });
            });
            transfers.add(transfer);
        }
    } catch (err) {
        failure ??= err;
    } finally {
        clearTimeout(timer);
        relay?.close();
        abort.removeEventListener("abort", stop);
    }

    await Promise.all(transfers);
    if (failure !== undefined) throw failure;
    if (!abort.aborted) emit({ type: "ended" });
}

/** Serves again after losing the relay, waiting longer after each failure. Undefined once serving ends. */
async function reconnect(
    code: string,
    owner: string,
    ending: AbortSignal,
): Promise<Relay | undefined> {
    for (let retry = FIRST_RETRY_MS; ; retry = Math.min(retry * 2, LAST_RETRY_MS)) {
        await pause(retry, ending);
        if (ending.aborted) return undefined;

        let relay;
        try {
            relay = await Relay.connect(ending);
            await relay.serve(code, owner);
            return relay;
        } catch (err) {
            relay?.close();
            if (ending.aborted) return undefined;
            if (!relayLost(err)) throw err;
        }
    }
}

/** Waits `ms`, or less if `signal` aborts. */
function pause(ms: number, signal: AbortSignal): Promise<void> {
    return new Promise((resolve) => {
        const done = () => {
            clearTimeout(timer);
            signal.removeEventListener("abort", done);
            resolve();
        };
        const timer = unref(setTimeout(done, ms));
        signal.addEventListener("abort", done, { once: true });
    });
}

/** Errors that serving again may get past. */
function relayLost(err: unknown): boolean {
    return err instanceof RelayFailure && (err.code === undefined || err.code === "busy");
}

/** One receiver's transfer over a relay connection of its own. Resolves to how it failed, if it did. */
async function serveOne(
    code: string,
    id: string,
    sending: Sending,
    encoders: Encoders,
    emit: ServeListener,
    abort: AbortSignal,
): Promise<unknown> {
    // Its own signal, so what listens to it goes when the transfer does.
    const own = new AbortController();
    const forward = () => own.abort();
    abort.addEventListener("abort", forward, { once: true });

    let link: Link | undefined;
    try {
        const hooks = { onOffered: () => {}, onAccepted: () => {} };
        link = await attachSenderSession(code, id, sending.plaintext, own.signal, hooks);
        const progress = (event: TransferEvent) => {
            if (event.type === "progress") emit({ type: "progress", bytes: event.bytes });
        };
        await sendOver(link, sending, encoders, progress, own.signal, DECIDE_TIMEOUT_MS);

        return undefined;
    } catch (err) {
        return err;
    } finally {
        link?.close();
        abort.removeEventListener("abort", forward);
    }
}

function outcomeOf(error: unknown, abort: AbortSignal): Outcome {
    if (error === undefined) return "done";
    if (abort.aborted || error instanceof OfferRejected || error instanceof PeerCancelled) {
        return "stopped";
    }

    return "failed";
}

/** Lets wrong codes through in a burst, then at a steady rate. */
class WrongCodes {
    private allowance = WRONG_CODES;
    private refilled = performance.now();

    private refill(): void {
        const now = performance.now();
        const refilled = ((now - this.refilled) / MS_PER_SEC) * WRONG_CODES_PER_SEC;
        this.allowance = Math.min(WRONG_CODES, this.allowance + refilled);
        this.refilled = now;
    }

    /** Whether another receiver may try. */
    allow(): boolean {
        this.refill();

        return this.allowance >= 1;
    }

    /** Receivers already pairing may take it below zero, to be made up for. */
    count(): void {
        this.refill();
        this.allowance -= 1;
    }
}
