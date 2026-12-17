import type { JSX } from "solid-js";
import { formatBytes } from "../lib/format";

/** A big number with its unit, and notes about it opposite. */
export function Headline(props: {
    value: JSX.Element;
    unit: string;
    class?: string;
    children: JSX.Element;
}) {
    return (
        <div class={`flex items-baseline justify-between gap-4 ${props.class ?? ""}`}>
            <div class="text-[34px] font-bold tracking-[-0.02em] leading-none">
                {props.value}
                <span class="text-[19px] text-ink-dim">{props.unit}</span>
            </div>
            <div class="text-sm text-ink-dim text-right leading-normal">{props.children}</div>
        </div>
    );
}

/** Two facts in small print, at either end of a row. */
export function Facts(props: { left: JSX.Element; right: JSX.Element; class?: string }) {
    return (
        <div
            class={`flex justify-between gap-4 font-mono text-xs text-ink-faint ${props.class ?? ""}`}
        >
            <span>{props.left}</span>
            <span class="text-right">{props.right}</span>
        </div>
    );
}

/** The row under a list of files: how many, and their size. */
export function Totals(props: { count: JSX.Element; bytes: number }) {
    return (
        <Facts class="py-3 px-1" left={props.count} right={`total ${formatBytes(props.bytes)}`} />
    );
}
