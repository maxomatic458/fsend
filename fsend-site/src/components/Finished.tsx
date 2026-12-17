import type { JSX } from "solid-js";
import { Button } from "./Button";

/** The end of a transfer: how it went, and the way back home. */
export function Finished(props: {
    title: string;
    onHome: () => void;
    class?: string;
    children?: JSX.Element;
}) {
    return (
        <div class={`flex flex-col items-center gap-4 text-center ${props.class ?? ""}`}>
            <p class="text-ok font-semibold text-lg">{props.title}</p>
            {props.children}
            <Button tone="accent" onClick={props.onHome}>
                Back to Home
            </Button>
        </div>
    );
}
