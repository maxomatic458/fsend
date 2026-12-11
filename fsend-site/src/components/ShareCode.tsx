import { createSignal, createEffect, onCleanup, Show } from "solid-js";
import { Button } from "./Button";
import { CodeCard } from "./CodeCard";

/// When the countdown turns to a warning.
const WARN_SECS = 60;

interface ShareCodeProps {
    code: string;
    expiresAtMs: number;
    onCancel?: () => void;
}

export function ShareCode(props: ShareCodeProps) {
    const [secondsLeft, setSecondsLeft] = createSignal(0);

    createEffect(() => {
        const update = () =>
            setSecondsLeft(Math.max(0, Math.floor((props.expiresAtMs - Date.now()) / 1000)));
        update();
        const id = setInterval(update, 1000);
        onCleanup(() => clearInterval(id));
    });

    const expiry = () => {
        const s = secondsLeft();
        return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
    };

    return (
        <div class="w-full max-w-[620px] mx-auto flex flex-col gap-4 pt-5">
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

            <div class="flex items-center justify-between gap-4 border-t border-line pt-4 mt-1.5">
                <div class="flex items-center gap-2.5 text-sm text-ink-muted">
                    <span class="w-2 h-2 rounded-full bg-accent animate-pulse" />
                    Waiting for the receiver to connect
                </div>
                <Show when={props.onCancel}>
                    <Button tone="ghost" size="sm" onClick={props.onCancel}>
                        Cancel
                    </Button>
                </Show>
            </div>
        </div>
    );
}
