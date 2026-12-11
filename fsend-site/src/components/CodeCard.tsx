import { createSignal, For, Show, type JSX } from "solid-js";
import qrcode from "qrcode-generator";
import { CODE_LENGTH, codeLink } from "../lib/proto";
import { CopyButton } from "./CopyButton";

/// Symbols a served code is shown in groups of.
const GROUP = 4;

/** A code to hand on: the code, its link with a copy button, and a QR code on request. */
export function CodeCard(props: { code: string; caption: string; aside?: JSX.Element }) {
    const [showQr, setShowQr] = createSignal(false);

    // Built from the current origin so a link copied while running locally
    // points at the local server rather than production.
    const shareUrl = () => codeLink(window.location.origin, props.code);
    const served = () => props.code.length > CODE_LENGTH;
    // Spaced apart by the layout, so the copied text has no spaces.
    const groups = () => props.code.match(new RegExp(`.{1,${GROUP}}`, "g")) ?? [];

    const qrSvg = () => {
        const qr = qrcode(0, "M");
        qr.addData(shareUrl());
        qr.make();
        return qr.createSvgTag({ cellSize: 4, margin: 2 });
    };

    return (
        <>
            <div class="flex flex-col items-center gap-2">
                <p class="text-sm text-ink-dim">{props.caption}</p>
                <Show
                    when={served()}
                    fallback={
                        <div class="font-mono text-4xl sm:text-[52px] font-medium tracking-[0.14em] text-accent leading-tight break-all text-center">
                            {props.code}
                        </div>
                    }
                >
                    <div class="font-mono text-2xl sm:text-[28px] font-medium tracking-[0.1em] text-accent leading-tight grid grid-cols-3 sm:grid-cols-6 justify-items-center gap-x-4 gap-y-1">
                        <For each={groups()}>{(group) => <span>{group}</span>}</For>
                    </div>
                </Show>
            </div>

            <div class="flex gap-2.5">
                <div class="flex-1 min-w-0 flex items-center px-4 py-3 border border-line rounded-lg bg-surface-2 font-mono text-[13.5px] text-ink-muted overflow-hidden text-ellipsis whitespace-nowrap">
                    {shareUrl()}
                </div>
                <CopyButton text={shareUrl()} label="Copy Link" />
            </div>

            <div class="flex items-center justify-between text-[13.5px] text-ink-faint px-0.5">
                <button
                    onClick={() => setShowQr(!showQr())}
                    class="border-b border-line pb-0.5 hover:text-ink-muted transition-colors cursor-pointer"
                    aria-expanded={showQr()}
                >
                    {showQr() ? "Hide QR Code" : "Show QR Code"}
                </button>
                {props.aside}
            </div>

            <Show when={showQr()}>
                <div class="flex justify-center">
                    <div class="p-3 bg-white rounded-lg" innerHTML={qrSvg()} />
                </div>
            </Show>
        </>
    );
}
