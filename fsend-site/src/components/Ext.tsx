import type { JSX } from "solid-js";

export const LINK_CLASS =
    "text-azure underline underline-offset-2 decoration-azure/40 hover:text-azure-hi hover:decoration-azure-hi transition-colors";

/** A link that opens another site in a new tab, styled as inline text unless given a class. */
export function Ext(props: {
    href: string;
    class?: string;
    label?: string;
    children: JSX.Element;
}) {
    return (
        <a
            href={props.href}
            target="_blank"
            rel="noopener noreferrer"
            class={props.class ?? LINK_CLASS}
            aria-label={props.label}
        >
            {props.children}
        </a>
    );
}
