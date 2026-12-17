import type { JSX } from "solid-js";
import { Button } from "./Button";

/** The column a code or a transfer is shown in. */
export function Panel(props: { children: JSX.Element }) {
    return (
        <div class="w-full max-w-[620px] mx-auto flex flex-col gap-4 pt-5">{props.children}</div>
    );
}

/** A panel's last row: how it is going, and a button to end it. */
export function PanelFooter(props: {
    action: string;
    onAction: () => void;
    children: JSX.Element;
}) {
    return (
        <div class="flex items-center justify-between gap-4 border-t border-line pt-4 mt-1.5">
            {props.children}
            <Button tone="ghost" size="sm" onClick={props.onAction}>
                {props.action}
            </Button>
        </div>
    );
}

/** What is being waited on, after a pulsing dot. */
export function Pulse(props: { children: JSX.Element }) {
    return (
        <div class="flex items-center gap-2.5 text-sm text-ink-muted">
            <span class="w-2 h-2 rounded-full bg-accent animate-pulse" />
            {props.children}
        </div>
    );
}
