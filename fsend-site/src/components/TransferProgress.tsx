import { For, Show, type JSX } from "solid-js";
import { formatBytes, formatSpeed, formatTime } from "../lib/format";
import { summarize } from "../lib/stats";
import type { ProgressStore } from "../primitives/createProgressTracker";
import { percentOf } from "../primitives/createTransferRun";
import type { ConnectionKind } from "../lib/transfer/events";
import { EntryName } from "./EntryName";
import { Panel } from "./Panel";
import { Facts, Headline } from "./Stats";

interface TransferProgressProps {
    progress: ProgressStore;
    /** "received" or "sent", for the byte counter beneath the bar. */
    verb: string;
    connection?: ConnectionKind;
    /** Sits opposite the actions, as a fact about the transfer. */
    hint?: string;
    actions?: JSX.Element;
}

export function TransferProgress(props: TransferProgressProps) {
    /** Once the clock has stopped, the live speed and ETA give way to totals. */
    const finished = () => props.progress.endTimeMs > 0;
    const summary = () => summarize(props.progress);
    const via = () =>
        props.connection && props.connection !== "unknown" ? ` - ${props.connection}` : "";

    const pct = () =>
        percentOf(props.progress.totalTransferredBytes, props.progress.totalSizeBytes, 0);

    return (
        <Panel>
            <Headline value={Math.round(pct())} unit="%">
                <Show
                    when={finished()}
                    fallback={
                        <>
                            <Show when={props.progress.speedBytesPerSec > 0}>
                                <div>
                                    {formatSpeed(props.progress.speedBytesPerSec)}
                                    {via()}
                                </div>
                            </Show>
                            <Show
                                when={
                                    props.progress.etaSecs > 0 && props.progress.etaSecs < Infinity
                                }
                            >
                                <div>{formatTime(props.progress.etaSecs)} remaining</div>
                            </Show>
                        </>
                    }
                >
                    <Show when={summary().averageBytesPerSec > 0}>
                        <div>
                            {formatSpeed(summary().averageBytesPerSec)} average
                            {via()}
                        </div>
                    </Show>
                    <div>{formatTime(summary().elapsedSecs)} total</div>
                </Show>
            </Headline>

            <div
                role="progressbar"
                aria-label="Transfer Progress"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={Math.floor(pct())}
                class="h-2 rounded bg-track overflow-hidden"
            >
                <div
                    class="h-full bg-gradient-to-r from-azure/40 to-azure"
                    style={{ width: `${pct()}%` }}
                />
            </div>

            <Facts
                left={`${formatBytes(props.progress.totalTransferredBytes)} ${props.verb}`}
                right={`${formatBytes(props.progress.totalSizeBytes)} total`}
            />

            <div class="flex flex-col gap-2.5 border-t border-line pt-4 mt-1.5 max-h-64 overflow-y-auto">
                <For each={props.progress.entries}>
                    {(entry) => {
                        const entryPct = () => percentOf(entry.transferredBytes, entry.sizeBytes);

                        return (
                            <div class="flex flex-col gap-2">
                                <div class="flex items-center justify-between gap-4">
                                    <EntryName
                                        name={entry.name}
                                        dir={entry.isDir}
                                        size="text-[15px]"
                                    />
                                    <span class="font-mono text-[12.5px] text-ink-dim shrink-0">
                                        {formatBytes(entry.transferredBytes)} /{" "}
                                        {formatBytes(entry.sizeBytes)}
                                    </span>
                                </div>
                                <div class="h-[3px] rounded-sm bg-track overflow-hidden">
                                    <div
                                        class={`h-full ${
                                            entry.transferredBytes >= entry.sizeBytes
                                                ? "bg-ok-bar"
                                                : "bg-azure"
                                        }`}
                                        style={{ width: `${entryPct()}%` }}
                                    />
                                </div>
                            </div>
                        );
                    }}
                </For>
            </div>

            <Show when={props.hint || props.actions}>
                <div class="flex items-center justify-between gap-4 pt-1.5">
                    <p class="text-[13px] text-ink-faint">{props.hint}</p>
                    <div class="flex gap-2.5 shrink-0">{props.actions}</div>
                </div>
            </Show>
        </Panel>
    );
}
