import type { JSX } from "solid-js";

/** A value in a box, cut short to fit, with a button beside it. */
export function Field(props: { class?: string; action: JSX.Element; children: JSX.Element }) {
    return (
        <div class="flex gap-2.5">
            <div
                class={`flex-1 min-w-0 flex items-center px-4 py-3 border border-line rounded-lg bg-surface-2 truncate ${props.class ?? ""}`}
            >
                {props.children}
            </div>
            {props.action}
        </div>
    );
}
