import { Show } from "solid-js";
import { formatBytes, formatTime } from "../lib/format";
import { createCopy } from "../primitives/createCopy";
import type { ServeSnapshot } from "../primitives/createSendSession";
import { Button } from "./Button";
import { CodeCard } from "./CodeCard";

/** How long "Copy Key" says it copied. */
const COPIED_MS = 2000;

interface ServePanelProps {
    code: string;
    serveKey: string;
    status: ServeSnapshot | null;
    onStop: () => void;
}

/** A serve under way: its code, how it is going, and its key. */
export function ServePanel(props: ServePanelProps) {
    const { copied, copy } = createCopy(COPIED_MS);
    /** What went wrong, if anything, and the time left. */
    const later = (status: ServeSnapshot) =>
        [
            status.failed > 0 && `${status.failed} failed`,
            status.turnedAway > 0 && `${status.turnedAway} turned away`,
            `${formatTime(status.leftMs / 1000)} left`,
        ]
            .filter(Boolean)
            .join(", ");

    return (
        <div class="w-full max-w-[620px] mx-auto flex flex-col gap-4 pt-5">
            <CodeCard
                code={props.code}
                caption="Give this code to anyone who should get the files"
            />

            <Show when={props.status}>
                {(status) => (
                    <>
                        <div class="flex items-baseline justify-between gap-4 border-t border-line pt-5 mt-1.5">
                            <div class="text-[34px] font-bold tracking-[-0.02em] leading-none">
                                {formatBytes(status().rate)}
                                <span class="text-[19px] text-ink-dim">/s</span>
                            </div>
                            <div class="text-sm text-ink-dim text-right leading-normal">
                                <div>{status().receiving} receiving now</div>
                                <div>{status().done} got everything</div>
                            </div>
                        </div>
                        <div class="flex justify-between gap-4 font-mono text-xs text-ink-faint">
                            <span>{formatBytes(status().sent)} sent</span>
                            <span class="text-right">{later(status())}</span>
                        </div>
                    </>
                )}
            </Show>

            <div class="flex items-center justify-between gap-4 text-[13px] text-ink-faint">
                <span class="min-w-0">
                    Key{" "}
                    <span class="font-mono text-ink-muted break-all" aria-label="Serve Key">
                        {props.serveKey}
                    </span>
                    , to serve under this code again later
                </span>
                <button
                    onClick={() => copy(props.serveKey)}
                    class="shrink-0 border-b border-line pb-0.5 hover:text-ink-muted transition-colors cursor-pointer"
                >
                    {copied() ? "Copied!" : "Copy Key"}
                </button>
            </div>

            <div class="flex items-center justify-between gap-4 border-t border-line pt-4 mt-1.5">
                <Show
                    when={props.status?.reconnecting}
                    fallback={
                        <div class="flex items-center gap-2.5 text-sm text-ink-muted">
                            <span class="w-2 h-2 rounded-full bg-accent animate-pulse" />
                            Serving. Keep this tab open.
                        </div>
                    }
                >
                    <p class="text-sm text-warn-ink">Reconnecting to the relay...</p>
                </Show>
                <Button tone="ghost" size="sm" onClick={props.onStop}>
                    Stop Serving
                </Button>
            </div>
        </div>
    );
}
