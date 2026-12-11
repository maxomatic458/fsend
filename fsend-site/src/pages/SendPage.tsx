import { onMount, Show } from "solid-js";
import { useNavigate } from "@solidjs/router";
import { Title, Meta, Link } from "@solidjs/meta";
import { FiSend } from "solid-icons/fi";
import { SITE_URL } from "../lib/links";
import { ALGORITHM_NAMES, MAX_RECEIVERS } from "../lib/proto";
import { formatBytes, plural } from "../lib/format";
import { pickFiles, pickDirectory, handleDrop } from "../lib/files/source";
import { takePendingDrop } from "../lib/pendingDrop";
import { createSendSession } from "../primitives/createSendSession";
import { createWindowDropTarget } from "../primitives/createWindowDropTarget";
import { createExitGuard } from "../primitives/createExitGuard";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { TransferHeader } from "../components/TransferHeader";
import { Logo } from "../components/Logo";
import { FileList } from "../components/FileList";
import { ShareCode } from "../components/ShareCode";
import { ServePanel } from "../components/ServePanel";
import { TransferProgress } from "../components/TransferProgress";
import { ErrorCard } from "../components/ErrorCard";
import { Button } from "../components/Button";
import { Busy } from "../components/Busy";

export function SendPage() {
    const navigate = useNavigate();
    const send = createSendSession();

    onMount(() => {
        const pending = takePendingDrop();
        if (pending?.length) send.add(pending);
    });

    const dragActive = createWindowDropTarget(async (data) => {
        if (send.state() !== "selecting") return;
        const dropped = await handleDrop(data);
        if (dropped.length > 0) send.add(dropped);
    });
    const isDragging = () => dragActive() && send.state() === "selecting";

    const exitGuard = createExitGuard(send.isTransferring);

    const addFiles = async () => {
        try {
            const picked = await pickFiles();
            if (picked.length > 0) send.add(picked);
        } catch {}
    };

    const addFolder = async () => {
        try {
            const folder = await pickDirectory();
            if (folder) send.add([folder]);
        } catch {}
    };

    const goBack = () => navigate("/");

    return (
        <div class="theme-flame flex-1 bg-canvas py-8 px-4">
            <ConfirmDialog
                open={exitGuard.isPrompting()}
                title="Leave While Sending?"
                message="The transfer is still running. Leaving this page cancels it, and the receiver will have to start over."
                confirmLabel="Leave and Cancel"
                cancelLabel="Keep Sending"
                onConfirm={exitGuard.confirm}
                onCancel={exitGuard.cancel}
            />

            <Title>Send Files - fsend</Title>
            <Meta
                name="description"
                content="Drag and drop files or folders to send them directly to another device. Nothing is uploaded to a server. The transfer runs peer-to-peer over WebRTC and is end-to-end encrypted."
            />
            <Link rel="canonical" href={`${SITE_URL}/send`} />

            <div class="max-w-2xl mx-auto flex flex-col gap-6">
                <TransferHeader
                    title="Send Files"
                    steps={["Choose", "Share Code", "Transfer"]}
                    current={send.step()}
                    onBack={goBack}
                />

                <Show when={send.state() === "selecting"}>
                    <div class="flex flex-col items-center gap-3 pt-10 pb-2">
                        <Show when={send.entries().length === 0}>
                            <Logo
                                tint="flame"
                                class={`w-14 mb-1.5 transition-opacity duration-150 ${
                                    isDragging() ? "opacity-100" : "opacity-80"
                                }`}
                            />
                            <h2
                                class={`text-2xl font-bold text-center transition-colors duration-150 ${
                                    isDragging() ? "text-accent" : ""
                                }`}
                            >
                                {isDragging()
                                    ? "Drop to Add Them"
                                    : "Drop Files Anywhere on This Page"}
                            </h2>
                            <p class="text-[14.5px] text-ink-dim text-center">No size limits</p>
                        </Show>

                        <Show when={send.entries().length > 0}>
                            <div class="w-full max-w-[620px]">
                                <FileList
                                    items={send.items()}
                                    onRemove={send.remove}
                                    totalSizeBytes={send.selectionSizeBytes()}
                                />
                            </div>
                            <p
                                class={`text-sm transition-colors duration-150 ${
                                    isDragging() ? "text-accent" : "text-ink-faint"
                                }`}
                            >
                                {isDragging()
                                    ? "Drop to add them"
                                    : "or drop more files anywhere on this page"}
                            </p>
                        </Show>

                        <div class="flex flex-wrap justify-center gap-2.5 mt-4">
                            {/* Primary until something is selected. */}
                            <Button
                                tone={send.entries().length === 0 ? "accent" : "neutral"}
                                onClick={addFiles}
                            >
                                Browse Files
                            </Button>
                            <Button onClick={addFolder}>Browse Folder</Button>
                        </div>

                        <Show when={send.entries().length > 0}>
                            <label class="w-full max-w-[620px] mt-2 flex items-start gap-2.5 text-sm text-ink-dim cursor-pointer">
                                <input
                                    type="checkbox"
                                    checked={send.checksums()}
                                    onChange={(e) => send.setChecksums(e.currentTarget.checked)}
                                    class="mt-0.5 w-4 h-4 shrink-0 accent-accent cursor-pointer"
                                />
                                <span>
                                    <span class="font-semibold text-ink">Include Checksums</span> -
                                    Compute {ALGORITHM_NAMES[send.algorithm]} checksums for each
                                    file. This may take some time for larger files.
                                </span>
                            </label>
                            <label class="w-full max-w-[620px] flex items-start gap-2.5 text-sm text-ink-dim cursor-pointer">
                                <input
                                    type="checkbox"
                                    checked={send.serve()}
                                    onChange={(e) => send.setServe(e.currentTarget.checked)}
                                    class="mt-0.5 w-4 h-4 shrink-0 accent-accent cursor-pointer"
                                />
                                <span>
                                    <span class="font-semibold text-ink">Keep Serving</span> - Keep
                                    the files available under one code for up to 72 hours, so anyone
                                    with it can download them, up to {MAX_RECEIVERS} at once. They
                                    also see your IP address. This tab has to stay open while
                                    serving.
                                </span>
                            </label>
                            <Show when={send.serve()}>
                                <input
                                    type="text"
                                    spellcheck={false}
                                    autocapitalize="characters"
                                    aria-label="Serve Key"
                                    placeholder="Key of an earlier serve, to use its code again (optional)"
                                    value={send.key()}
                                    onInput={(e) => send.setKey(e.currentTarget.value)}
                                    class="w-full max-w-[620px] px-4 py-3 border border-line rounded-lg bg-surface-2 font-mono text-[13.5px] text-ink placeholder:text-ink-faint placeholder:font-sans"
                                />
                            </Show>
                            <Button
                                tone="accent"
                                size="lg"
                                class="w-full max-w-[620px]"
                                onClick={send.start}
                            >
                                <span class="flex items-center justify-center gap-2">
                                    <FiSend class="w-5 h-5" />
                                    {send.serve() ? "Start Serving" : "Generate Share Code"}
                                </span>
                            </Button>
                        </Show>
                    </div>
                </Show>

                <Show when={send.state() === "hashing"}>
                    <Busy
                        label={`Computing checksums... ${Math.floor(send.hashed())}%`}
                        onCancel={send.cancel}
                    />
                </Show>

                <Show when={send.state() === "connecting"}>
                    <Busy label="Creating session..." onCancel={send.cancel} />
                </Show>

                <Show when={send.state() === "waiting"}>
                    <ShareCode
                        code={send.shareCode()}
                        expiresAtMs={send.expiresAtMs()}
                        onCancel={send.cancel}
                    />
                </Show>

                <Show when={send.state() === "serving"}>
                    <ServePanel
                        code={send.shareCode()}
                        serveKey={send.servedKey()}
                        status={send.status()}
                        onStop={send.stop}
                    />
                </Show>

                <Show when={send.state() === "served"}>
                    <div class="text-center flex flex-col items-center gap-3 pt-6">
                        <p class="text-ok font-semibold text-lg">Serving Ended</p>
                        <p class="text-sm text-ink-dim max-w-[520px]">
                            The time is up.{" "}
                            {plural(send.status()?.done ?? 0, "receiver", "receivers")} got the
                            files, {formatBytes(send.status()?.sent ?? 0)} sent. To serve under the
                            same code again, use the key{" "}
                            <span class="font-mono text-ink">{send.servedKey()}</span>.
                        </p>
                        <Button tone="accent" onClick={goBack}>
                            Back to Home
                        </Button>
                    </div>
                </Show>

                <Show when={send.state() === "handshaking"}>
                    <Busy label="Establishing connection..." />
                </Show>

                <Show when={send.state() === "waitingAccept"}>
                    <Busy label="Waiting for receiver to accept..." />
                </Show>

                <Show when={send.state() === "transferring" || send.state() === "completed"}>
                    <TransferProgress
                        progress={send.progress}
                        verb="sent"
                        connection={send.connection()}
                        hint={
                            send.state() === "transferring"
                                ? "Keep this tab open until the transfer finishes."
                                : undefined
                        }
                    />

                    <Show when={send.state() === "completed"}>
                        <div class="text-center">
                            <p class="text-ok font-semibold text-lg mb-4">
                                All files sent successfully!
                            </p>
                            <Button tone="accent" onClick={goBack}>
                                Back to Home
                            </Button>
                        </div>
                    </Show>
                </Show>

                <Show when={send.state() === "error"}>
                    <ErrorCard class="text-center" message={send.error()} onRetry={send.reset} />
                </Show>
            </div>
        </div>
    );
}
