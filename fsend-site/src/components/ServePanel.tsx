import { Show } from "solid-js";
import { formatBytes, formatTime } from "../lib/format";
import { createCopy } from "../primitives/createCopy";
import type { ServeSnapshot } from "../primitives/createSendSession";
import { TextButton } from "./Button";
import { CodeCard } from "./CodeCard";
import { Panel, PanelFooter, Pulse } from "./Panel";
import { Facts, Headline } from "./Stats";

interface ServePanelProps {
    code: string;
    serveKey: string;
    status: ServeSnapshot | null;
    onStop: () => void;
}

/** What went wrong, if anything, and the time left. */
const outlook = (status: ServeSnapshot) =>
    [
        status.failed > 0 && `${status.failed} failed`,
        status.turnedAway > 0 && `${status.turnedAway} turned away`,
        `${formatTime(status.leftMs / 1000)} left`,
    ]
        .filter(Boolean)
        .join(", ");

/** A serve under way: its code, how it is going, and its key. */
export function ServePanel(props: ServePanelProps) {
    const { copied, copy } = createCopy();

    return (
        <Panel>
            <CodeCard
                code={props.code}
                caption="Give this code to anyone who should get the files"
            />

            <Show when={props.status}>
                {(status) => (
                    <>
                        <Headline
                            value={formatBytes(status().rate)}
                            unit="/s"
                            class="border-t border-line pt-5 mt-1.5"
                        >
                            <div>{status().receiving} receiving now</div>
                            <div>{status().done} got everything</div>
                        </Headline>
                        <Facts
                            left={`${formatBytes(status().sent)} sent`}
                            right={outlook(status())}
                        />
                    </>
                )}
            </Show>

            <div class="flex items-center justify-between gap-4 text-[13px] text-ink-faint">
                <span class="min-w-0">
                    Key <span class="font-mono text-ink-muted break-all">{props.serveKey}</span>, to
                    serve under this code again later
                </span>
                <TextButton onClick={() => copy(props.serveKey)} class="shrink-0">
                    {copied() ? "Copied!" : "Copy Key"}
                </TextButton>
            </div>

            <PanelFooter action="Stop Serving" onAction={props.onStop}>
                <Show
                    when={props.status?.reconnecting}
                    fallback={<Pulse>Serving. Keep this tab open.</Pulse>}
                >
                    <p class="text-sm text-warn-ink">Reconnecting to the relay...</p>
                </Show>
            </PanelFooter>
        </Panel>
    );
}
