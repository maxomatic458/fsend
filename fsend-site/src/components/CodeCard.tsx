import { createSignal, For, Show, type JSX } from "solid-js";
import qrcode from "qrcode-generator";
import { CODE_LENGTH, codeLink } from "../lib/proto";
import { TextButton } from "./Button";
import { CopyButton } from "./CopyButton";
import { Field } from "./Field";

/** Symbols a served code is shown in groups of. */
const GROUP = 4;
/** Picks the smallest QR version that fits. */
const QR_AUTO_VERSION = 0;
const QR_ERROR_CORRECTION = "M";
const QR_CELL_PX = 4;
const QR_MARGIN_CELLS = 2;

/** A code to hand on: the code, its link with a copy button, and a QR code on request. */
export function CodeCard(props: { code: string; caption: string; aside?: JSX.Element }) {
    const [showQr, setShowQr] = createSignal(false);

    // The current origin, so a link copied from a local build points at it.
    const shareUrl = () => codeLink(window.location.origin, props.code);
    const served = () => props.code.length > CODE_LENGTH;
    // Spaced apart by the layout, so the copied text has no spaces.
    const groups = () => props.code.match(new RegExp(`.{1,${GROUP}}`, "g")) ?? [];

    const qrSvg = () => {
        const qr = qrcode(QR_AUTO_VERSION, QR_ERROR_CORRECTION);
        qr.addData(shareUrl());
        qr.make();

        return qr.createSvgTag({ cellSize: QR_CELL_PX, margin: QR_MARGIN_CELLS });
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

            <Field
                class="font-mono text-[13.5px] text-ink-muted"
                action={<CopyButton text={shareUrl()} label="Copy Link" />}
            >
                {shareUrl()}
            </Field>

            <div class="flex items-center justify-between text-[13.5px] text-ink-faint px-0.5">
                <TextButton onClick={() => setShowQr(!showQr())} expanded={showQr()}>
                    {showQr() ? "Hide QR Code" : "Show QR Code"}
                </TextButton>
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
