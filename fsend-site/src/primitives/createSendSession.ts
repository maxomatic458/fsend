import { createMemo, createSignal, onCleanup } from "solid-js";
import { runSend } from "../lib/transfer/send";
import { runServe } from "../lib/transfer/serve";
import { ServeStatus } from "../lib/transfer/serveStatus";
import { buildOffer, offerSize } from "../lib/files/tree";
import { createTransferRun, stepOf } from "./createTransferRun";
import type { SelectedEntry } from "../lib/types";
import { MAX_RECEIVERS, type Algorithm } from "../lib/proto";

/// How the files are checksummed, if the user asks for checksums.
const ALGORITHM: Algorithm = "sha256";
/// How often a serve's numbers are brought up to date.
const STATUS_REFRESH_MS = 1_000;

/** What a serve shows. */
export interface ServeSnapshot {
    /** Bytes per second, over the last few seconds. */
    rate: number;
    leftMs: number;
    sent: number;
    receiving: number;
    done: number;
    failed: number;
    turnedAway: number;
    reconnecting: boolean;
}

const snapshot = (status: ServeStatus): ServeSnapshot => ({
    rate: status.rate(),
    leftMs: status.left() ?? 0,
    sent: status.sent,
    receiving: status.receiving,
    done: status.done,
    failed: status.failed,
    turnedAway: status.turnedAway,
    reconnecting: status.reconnecting,
});

export interface SelectedItem {
    entry: SelectedEntry;
    /// null while measuring
    sizeBytes: number | null;
    /// Why it could not be measured.
    error?: string;
}

type SendState =
    | "selecting"
    | "hashing"
    | "connecting"
    | "waiting"
    | "handshaking"
    | "waitingAccept"
    | "transferring"
    | "completed"
    | "serving"
    /// The time to serve is up.
    | "served"
    | "error";

export function createSendSession() {
    const [state, setState] = createSignal<SendState>("selecting");
    const run = createTransferRun();

    const [items, setItems] = createSignal<SelectedItem[]>([]);
    const [shareCode, setShareCode] = createSignal("");
    const [expiresAtMs, setExpiresAtMs] = createSignal(0);
    /// Whether every file is offered with its checksum.
    const [checksums, setChecksums] = createSignal(false);
    /// 0-100 while the files are read for their checksums.
    const [hashed, setHashed] = createSignal(0);
    /// Whether the files are served under one code to any number of receivers.
    const [serve, setServe] = createSignal(false);
    /// Of an earlier serve, to serve under its code again.
    const [key, setKey] = createSignal("");
    /// The key of the running serve.
    const [servedKey, setServedKey] = createSignal("");
    const [status, setStatus] = createSignal<ServeSnapshot | null>(null);
    let ticker: ReturnType<typeof setInterval> | undefined;
    const stopTicking = () => clearInterval(ticker);
    onCleanup(stopTicking);

    const entries = createMemo(() => items().map((item) => item.entry));
    const selectionSizeBytes = createMemo(() =>
        items().reduce((total, item) => total + (item.sizeBytes ?? 0), 0),
    );

    const measure = async (item: SelectedItem) => {
        let measured: Partial<SelectedItem>;
        try {
            measured = {
                sizeBytes: offerSize((await buildOffer([item.entry])).offer),
            };
        } catch (err) {
            measured = { error: err instanceof Error ? err.message : String(err) };
        }
        setItems((current) =>
            current.includes(item)
                ? current.map((each) => (each === item ? { ...each, ...measured } : each))
                : current,
        );
    };

    const add = (added: SelectedEntry[]) => {
        const pending: SelectedItem[] = added.map((entry) => ({
            entry,
            sizeBytes: null,
        }));
        setItems((current) => [...current, ...pending]);
        for (const item of pending) void measure(item);
    };

    const remove = (index: number) => {
        setItems((current) => current.filter((_, i) => i !== index));
    };

    // Events of an earlier attempt that are still on their way are ignored.
    let attempt = 0;

    const start = () => {
        if (entries().length === 0) return;
        const signal = run.beginAttempt();
        const current = ++attempt;
        setState("connecting");
        if (serve()) {
            startServing(signal, current);
            return;
        }

        runSend(
            entries(),
            (event) => {
                if (current !== attempt) return;
                switch (event.type) {
                    case "hashing":
                        setHashed(event.total > 0 ? (event.done / event.total) * 100 : 100);
                        setState(event.done < event.total ? "hashing" : "connecting");
                        break;
                    case "code":
                        setShareCode(event.code);
                        setExpiresAtMs(Date.now() + event.expiresInSecs * 1000);
                        setState("waiting");
                        break;
                    case "handshaking":
                        setState("handshaking");
                        break;
                    case "waitingAccept":
                        setState("waitingAccept");
                        break;
                    case "transferring":
                        run.tracker.initialize(event.entries);
                        setState("transferring");
                        break;
                    case "progress":
                        run.tracker.recordBytes(event.entry, event.bytes);
                        break;
                    case "connectionType":
                        run.setConnection(event.kind);
                        break;
                    case "complete":
                        run.tracker.complete();
                        setState("completed");
                        break;
                    case "error":
                        run.tracker.cleanup();
                        run.setError(event.message);
                        setState("error");
                        break;
                }
            },
            signal,
            { checksums: checksums() ? ALGORITHM : undefined },
        );
    };

    const startServing = (signal: AbortSignal, current: number) => {
        const served = new ServeStatus();
        const refresh = () => setStatus(snapshot(served));
        runServe(
            entries(),
            (event) => {
                if (current !== attempt) return;
                served.record(event);
                switch (event.type) {
                    case "hashing":
                        setHashed(event.total > 0 ? (event.done / event.total) * 100 : 100);
                        setState(event.done < event.total ? "hashing" : "connecting");
                        break;
                    case "serving":
                        setShareCode(event.code);
                        setServedKey(event.key);
                        setState("serving");
                        refresh();
                        ticker = setInterval(refresh, STATUS_REFRESH_MS);
                        break;
                    case "ended":
                        stopTicking();
                        refresh();
                        setState("served");
                        break;
                    case "error":
                        stopTicking();
                        run.setError(event.message);
                        setState("error");
                        break;
                }
            },
            signal,
            {
                maxReceivers: MAX_RECEIVERS,
                checksums: checksums() ? ALGORITHM : undefined,
                key: key().trim() || undefined,
            },
        );
    };

    /// Back to the selection, which is kept.
    const reset = () => {
        attempt++;
        stopTicking();
        setStatus(null);
        setState("selecting");
        setShareCode("");
        run.setError("");
    };

    return {
        state,
        error: run.error,
        connection: run.connection,
        progress: run.progress,
        isTransferring: () => state() === "transferring" || state() === "serving",
        /** Which of Choose / Share Code / Transfer is in progress. */
        step: () => stepOf(state(), "selecting"),
        entries,
        shareCode,
        expiresAtMs,
        algorithm: ALGORITHM,
        checksums,
        setChecksums,
        hashed,
        serve,
        setServe,
        key,
        setKey,
        servedKey,
        status,
        items,
        selectionSizeBytes,
        add,
        remove,
        start,
        /// Back to an empty selection.
        cancel: () => {
            run.abort();
            reset();
            setItems([]);
        },
        /// Stops serving, back to the selection.
        stop: () => {
            run.abort();
            reset();
        },
        reset,
    };
}
