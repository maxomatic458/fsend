import { createSignal, createEffect, onCleanup } from "solid-js";
import { CodeCard } from "./CodeCard";
import { Panel, PanelFooter, Pulse } from "./Panel";

/** When the countdown turns to a warning. */
const WARN_SECS = 60;
const TICK_MS = 1000;

interface ShareCodeProps {
    code: string;
    expiresAtMs: number;
    onCancel: () => void;
}

export function ShareCode(props: ShareCodeProps) {
    const [secondsLeft, setSecondsLeft] = createSignal(0);

    createEffect(() => {
        const update = () =>
            setSecondsLeft(Math.max(0, Math.floor((props.expiresAtMs - Date.now()) / 1000)));
        update();
        const id = setInterval(update, TICK_MS);
        onCleanup(() => clearInterval(id));
    });

    const expiry = () => {
        const s = secondsLeft();

        return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
    };

    return (
        <Panel>
            <CodeCard
                code={props.code}
                caption="Give this code to the receiver"
                aside={
                    <span
                        class={`font-mono text-[12.5px] ${secondsLeft() <= WARN_SECS ? "text-warn-ink" : ""}`}
                    >
                        expires in {expiry()}
                    </span>
                }
            />

            <PanelFooter action="Cancel" onAction={props.onCancel}>
                <Pulse>Waiting for the receiver to connect</Pulse>
            </PanelFooter>
        </Panel>
    );
}
