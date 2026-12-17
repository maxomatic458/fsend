import type { JSX } from "solid-js";

/** `accent` follows the page's .theme-* class. */
type ButtonTone = "accent" | "neutral" | "ghost" | "danger";
type ButtonSize = "sm" | "md" | "lg";

const tones: Record<ButtonTone, string> = {
    accent: "font-bold border-accent-line bg-accent-soft text-accent-ink hover:bg-accent-soft-hi",
    neutral: "font-semibold border-line text-ink hover:bg-surface-2",
    ghost: "font-semibold border-line text-ink-muted hover:bg-surface-2 hover:text-ink",
    danger: "font-semibold border-danger-line bg-danger-soft text-danger-ink hover:bg-danger-soft-hi",
};

const sizes: Record<ButtonSize, string> = {
    sm: "px-5 py-2.5 text-sm",
    md: "px-5 py-3 text-[15px]",
    lg: "px-6 py-4 text-base",
};

interface ButtonProps {
    tone?: ButtonTone;
    size?: ButtonSize;
    onClick?: () => void;
    disabled?: boolean;
    class?: string;
    ref?: (el: HTMLButtonElement) => void;
    children: JSX.Element;
}

export function Button(props: ButtonProps) {
    return (
        <button
            ref={(el) => props.ref?.(el)}
            onClick={props.onClick}
            disabled={props.disabled}
            class={`rounded-lg border transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed ${
                tones[props.tone ?? "neutral"]
            } ${sizes[props.size ?? "md"]} ${props.class ?? ""}`}
        >
            {props.children}
        </button>
    );
}

/** A small underlined button for a secondary action. */
export function TextButton(props: {
    onClick: () => void;
    /** Of what it shows and hides, if anything. */
    expanded?: boolean;
    class?: string;
    children: JSX.Element;
}) {
    return (
        <button
            onClick={props.onClick}
            aria-expanded={props.expanded}
            class={`border-b border-line pb-0.5 hover:text-ink-muted transition-colors cursor-pointer ${props.class ?? ""}`}
        >
            {props.children}
        </button>
    );
}
