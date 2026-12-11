import type { ServeEvent } from "./serve";

/// How far back the upload rate looks.
const RATE_WINDOW_MS = 5_000;

/** A serve at a glance, kept up to date from its events. */
export class ServeStatus {
    /** File bytes sent to all receivers together. */
    sent = 0;
    /** Pairing or receiving now. */
    receiving = 0;
    /** Receivers that got everything. */
    done = 0;
    /** Receivers that ended without everything, other than by a side's choice. */
    failed = 0;
    turnedAway = 0;
    /** While the relay connection is lost. */
    reconnecting = false;
    private ends: number | undefined;
    /** What was sent by when, one sample per {@link ServeStatus.rate}. */
    private samples: [at: number, sent: number][] = [];

    record(event: ServeEvent, now = Date.now()): void {
        switch (event.type) {
            case "serving":
                this.ends = now + event.expiresInSecs * 1000;
                break;
            case "reconnecting":
                this.reconnecting = true;
                break;
            case "reconnected":
                this.reconnecting = false;
                break;
            case "declined":
                this.turnedAway++;
                break;
            case "joined":
                this.receiving++;
                break;
            case "progress":
                this.sent += event.bytes;
                break;
            case "finished":
                this.receiving--;
                if (event.outcome === "done") this.done++;
                if (event.outcome === "failed") this.failed++;
                break;
        }
    }

    /** Bytes per second over the last few seconds, as of `now`. Meant to be asked about once a second. */
    rate(now = Date.now()): number {
        while (this.samples.length > 0 && now - this.samples[0][0] > RATE_WINDOW_MS) {
            this.samples.shift();
        }
        this.samples.push([now, this.sent]);
        const [at, sent] = this.samples[0];
        return now > at ? ((this.sent - sent) * 1000) / (now - at) : 0;
    }

    /** Milliseconds until serving stops taking receivers, once it began. */
    left(now = Date.now()): number | undefined {
        return this.ends === undefined ? undefined : Math.max(0, this.ends - now);
    }
}
