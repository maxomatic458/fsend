import { FiCheck, FiCopy } from "solid-icons/fi";
import { Button } from "./Button";
import { createCopy } from "../primitives/createCopy";

/** How long a button says "Copied!". */
const COPIED_MS = 2000;

export function CopyButton(props: { text: string; label: string }) {
    const { copied, copy } = createCopy(COPIED_MS);
    return (
        <Button tone="accent" onClick={() => copy(props.text)} class="whitespace-nowrap">
            <span class="flex items-center gap-2">
                {copied() ? <FiCheck class="w-4 h-4" /> : <FiCopy class="w-4 h-4" />}
                {/* Both labels share one grid cell, so the button keeps one width. */}
                <span class="grid justify-items-center">
                    <span class={`col-start-1 row-start-1 ${copied() ? "invisible" : ""}`}>
                        {props.label}
                    </span>
                    <span class={`col-start-1 row-start-1 ${copied() ? "" : "invisible"}`}>
                        Copied!
                    </span>
                </span>
            </span>
        </Button>
    );
}
