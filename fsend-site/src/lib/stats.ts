import { MS_PER_SEC } from "./format";

const DEFAULT_WINDOW_MS = 3_000;

export interface FinishedTransfer {
    startTimeMs: number;
    /** 0 while it still runs. */
    endTimeMs: number;
    totalTransferredBytes: number;
    skippedBytes: number;
}

export interface TransferSummary {
    elapsedSecs: number;
    averageBytesPerSec: number;
}

/** Headline numbers for a finished transfer. */
export function summarize(transfer: FinishedTransfer): TransferSummary {
    const elapsedSecs = Math.max(0, (transfer.endTimeMs - transfer.startTimeMs) / MS_PER_SEC);
    const movedBytes = transfer.totalTransferredBytes - transfer.skippedBytes;

    return {
        elapsedSecs,
        averageBytesPerSec: elapsedSecs > 0 ? movedBytes / elapsedSecs : 0,
    };
}

interface Sample {
    timeMs: number;
    totalBytes: number;
}

/** The rate of a growing byte count over the last `windowMs`. */
export class TransferStats {
    private samples: Sample[] = [];

    constructor(private windowMs = DEFAULT_WINDOW_MS) {}

    record(totalBytes: number, nowMs = performance.now()): void {
        this.samples.push({ timeMs: nowMs, totalBytes });

        const cutoffMs = nowMs - this.windowMs;
        while (this.samples.length > 1 && this.samples[0].timeMs < cutoffMs) {
            this.samples.shift();
        }
    }

    get bytesPerSec(): number {
        if (this.samples.length < 2) return 0;

        const first = this.samples[0];
        const last = this.samples[this.samples.length - 1];
        const spanSecs = (last.timeMs - first.timeMs) / MS_PER_SEC;
        if (spanSecs <= 0) return 0;

        return (last.totalBytes - first.totalBytes) / spanSecs;
    }

    etaSecs(remainingBytes: number): number {
        const rate = this.bytesPerSec;
        if (rate <= 0) return Infinity;

        return remainingBytes / rate;
    }

    reset(): void {
        this.samples = [];
    }
}
