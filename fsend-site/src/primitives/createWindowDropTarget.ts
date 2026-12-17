import { createSignal, onCleanup, onMount } from "solid-js";

/** Drag types that carry files, the second from Firefox. */
const FILE_TYPES = ["Files", "application/x-moz-file"];

function isEditable(target: EventTarget | null): boolean {
    return (
        target instanceof HTMLElement &&
        (target.isContentEditable || target.tagName === "INPUT" || target.tagName === "TEXTAREA")
    );
}

function looksLikeFiles(e: DragEvent): boolean {
    const types = e.dataTransfer?.types;
    if (!types) return true;
    const list = Array.from(types);

    return list.length === 0 || list.some((type) => FILE_TYPES.includes(type));
}

export function createWindowDropTarget(onFiles: (data: DataTransfer) => void) {
    const [isDragging, setIsDragging] = createSignal(false);
    // dragenter/dragleave fire per element crossed, so track depth rather than
    // clearing on the first leave.
    let depth = 0;

    const clear = () => {
        depth = 0;
        setIsDragging(false);
    };

    // A plain text drag lands in an input as usual. Anything carrying files is
    // ours, wherever it is dropped.
    const passThrough = (e: DragEvent) => !looksLikeFiles(e) && isEditable(e.target);

    const handleEnter = (e: DragEvent) => {
        if (passThrough(e)) return;
        e.preventDefault();
        depth++;
        if (looksLikeFiles(e)) setIsDragging(true);
    };

    const handleOver = (e: DragEvent) => {
        if (passThrough(e)) return;
        e.preventDefault();
    };

    const handleLeave = (e: DragEvent) => {
        if (passThrough(e)) return;
        e.preventDefault();
        depth--;
        if (depth <= 0) clear();
    };

    const handleDrop = (e: DragEvent) => {
        if (passThrough(e)) return;
        e.preventDefault();
        clear();

        const data = e.dataTransfer;
        if (data && data.files.length > 0) onFiles(data);
    };

    const handleMouseOver = () => {
        if (isDragging()) clear();
    };

    // No window during prerender.
    onMount(() => {
        const listeners = new AbortController();
        const options = { signal: listeners.signal };
        window.addEventListener("dragenter", handleEnter, options);
        window.addEventListener("dragover", handleOver, options);
        window.addEventListener("dragleave", handleLeave, options);
        window.addEventListener("dragend", clear, options);
        window.addEventListener("drop", handleDrop, options);
        window.addEventListener("mouseover", handleMouseOver, options);
        onCleanup(() => listeners.abort());
    });

    return isDragging;
}
