import { createSignal, onCleanup } from "solid-js";

/** How long a copy is confirmed for. */
const COPIED_MS = 2000;

/** Copies text to the clipboard. `copied` stays true for a moment after each copy. */
export function createCopy() {
    const [copied, setCopied] = createSignal(false);
    let timer: ReturnType<typeof setTimeout> | undefined;
    onCleanup(() => clearTimeout(timer));

    /** False when the clipboard refused, or there is none outside a secure context. */
    const copy = async (text: string) => {
        try {
            await navigator.clipboard.writeText(text);
        } catch {
            return false;
        }

        setCopied(true);
        clearTimeout(timer);
        timer = setTimeout(() => setCopied(false), COPIED_MS);

        return true;
    };

    return { copied, copy };
}
