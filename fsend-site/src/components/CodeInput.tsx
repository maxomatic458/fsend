import { createSignal, Index } from "solid-js";
import { codeOf } from "../lib/links";
import { CODE_LENGTH, SERVED_CODE_LENGTH } from "../lib/proto";

const isComplete = (code: string) =>
    code.length === CODE_LENGTH || code.length === SERVED_CODE_LENGTH;

/**
 * Boxes for a one-time code, which turn into boxes for a served code once
 * more is typed. A typed one-time code may go on into a served one, so it
 * waits for Enter. A pasted one, or a whole served code, completes at once.
 * A pasted share link gives its code.
 */
export function CodeInput(props: {
    value: string;
    onInput: (code: string) => void;
    onComplete?: () => void;
}) {
    const [focused, setFocused] = createSignal(false);
    const served = () => props.value.length > CODE_LENGTH;
    const length = () => (served() ? SERVED_CODE_LENGTH : CODE_LENGTH);
    const chars = () => props.value.padEnd(length(), " ").split("");
    const caret = () => Math.min(props.value.length, length() - 1);

    const set = (code: string, inputType: string) => {
        props.onInput(code);
        const typed = inputType === "insertText" || inputType.startsWith("delete");
        if (code.length === SERVED_CODE_LENGTH || (!typed && isComplete(code))) {
            props.onComplete?.();
        }
    };

    return (
        <div class="relative w-full">
            <input
                type="text"
                inputMode="text"
                autocomplete="one-time-code"
                autocapitalize="characters"
                spellcheck={false}
                aria-label="Share code"
                value={props.value}
                onInput={(e) => {
                    // No maxLength: it would cut a pasted link short before its code.
                    const code = codeOf(e.currentTarget.value).slice(0, SERVED_CODE_LENGTH);
                    e.currentTarget.value = code;
                    set(code, (e as InputEvent).inputType ?? "");
                }}
                onKeyDown={(e) => {
                    if (e.key === "Enter" && isComplete(props.value)) props.onComplete?.();
                }}
                onFocus={() => setFocused(true)}
                onBlur={() => setFocused(false)}
                class="absolute inset-0 w-full h-full opacity-0 cursor-text"
            />
            <div
                class={`pointer-events-none ${
                    served()
                        ? "grid grid-cols-12 gap-1 sm:gap-1.5"
                        : "flex justify-center gap-1.5 sm:gap-2"
                }`}
            >
                {/* Index, not For: each box stays put, so its colour can transition. */}
                <Index each={chars()}>
                    {(char, i) => {
                        const active = () =>
                            focused() && i === caret() && props.value.length < length();
                        return (
                            <div
                                class={`min-w-0 rounded-[9px] border grid place-items-center font-mono transition-colors ${
                                    served()
                                        ? "h-[40px] sm:h-[48px] text-base sm:text-xl"
                                        : "flex-1 max-w-[48px] h-[52px] sm:h-[60px] text-xl sm:text-2xl"
                                } ${
                                    active()
                                        ? "border-azure text-ink"
                                        : char().trim()
                                          ? "border-line text-ink"
                                          : "border-line text-transparent"
                                } bg-surface-2`}
                            >
                                {char().trim() || " "}
                            </div>
                        );
                    }}
                </Index>
            </div>
        </div>
    );
}
