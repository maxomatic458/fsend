import { CONCURRENT_FILES } from "../../config";
import type { Bytes, Entry, Local, Node } from "../proto";
import { formatBytes } from "../format";
import type { BrowserStorage } from "../files/storage";
import { PATH_SEPARATOR, joinPath } from "../files/tree";
import { Checksums, zipName, zipOffer } from "../files/zip";
import { eachAtOnce } from "../parallel";
import { unref } from "./peer";

const STORAGE_ADVICE = "Clear the browser storage, or choose Download as Zip.";

/** Long enough for the browser to have started reading the blob. */
const REVOKE_DELAY_MS = 60_000;

/** How a sink asks the user for more room. */
export interface Asking {
    /** Called as the browser starts asking. */
    start(): void;
    /** Resolves once the user would rather not wait for the answer. */
    skipped: Promise<void>;
}

/** The sink has no room for the transfer, even after asking for more. */
export class NotEnoughRoom extends Error {}

export interface TransferSink {
    /** What the user can do about a file kept here that does not match its checksum. */
    mismatchAdvice?: string;
    /** Called once the offer of the top-level entries `tops` is accepted, before anything is probed. */
    prepare(tops: Node[]): Promise<void>;
    /** What is already at the path of `entry`. */
    probe(entry: Entry): Promise<Local>;
    /** The file at `path`, which `probe` found. */
    read(path: string[]): Promise<Blob>;
    /** Throws `NotEnoughRoom` unless `remaining` more bytes fit, asking for more room if that helps. */
    reserve(remaining: number, asking: Asking): Promise<void>;
    createDir(path: string[]): Promise<void>;
    /** Writes the rest of a file, from `offset` on, in one go. Several may run at once. */
    writeFile(path: string[], offset: number, data: Bytes): Promise<void>;
    /** Opens a partial file ahead of the transfer: browsers copy it first, which can take minutes. */
    reopen(path: string[], offset: number): Promise<void>;
    /** Opens a file to write from `offset` on. At 0 whatever was there is dropped. */
    open(path: string[], offset: number): Promise<void>;
    write(chunk: Bytes): Promise<void>;
    closeFile(): Promise<void>;
    /** Saves the transfer: downloads it, zipped if needed, unless it already sits in a picked folder. */
    finish(entries: Entry[], tops: Node[], onProgress?: (percent: number) => void): Promise<void>;
    abandon(): Promise<void>;
}

/**
 * Writes into a folder: the picked one, or `storage`'s incoming folder,
 * which is saved to Downloads at the end.
 */
export function createFolderSink(
    dirHandle: FileSystemDirectoryHandle,
    storage?: BrowserStorage,
): TransferSink {
    let writable: FileSystemWritableFileStream | null = null;
    // Partial files opened by `reopen`, by path, until they are written to.
    const reopened = new Map<string, FileSystemWritableFileStream>();
    let abandoned = false;
    // Kept only for a zip of browser storage.
    let checksums: Checksums | undefined;

    // Handles of the directories reached so far, by path.
    const dirs = new Map<string, FileSystemDirectoryHandle>([["", dirHandle]]);
    const dirOf = async (path: string[], create: boolean): Promise<FileSystemDirectoryHandle> => {
        const cached = dirs.get(joinPath(path));
        if (cached) return cached;

        const parent = await dirOf(parentOf(path), create);
        const dir = await parent.getDirectoryHandle(nameOf(path), { create });
        dirs.set(joinPath(path), dir);

        return dir;
    };

    const fileAt = async (path: string[]) => {
        const dir = await dirOf(parentOf(path), false);

        return dir.getFileHandle(nameOf(path));
    };

    /** A writable for `path` from `offset` on, the one `reopen` made if there is one. */
    const writableAt = async (path: string[], offset: number) => {
        const ready = reopened.get(joinPath(path));
        if (ready) {
            reopened.delete(joinPath(path));
            return ready;
        }

        const dir = await dirOf(parentOf(path), true);
        const file = await dir.getFileHandle(nameOf(path), { create: true });
        const opened = await file.createWritable({ keepExistingData: offset > 0 });
        if (offset > 0) await opened.seek(offset);

        return opened;
    };

    // Some browsers, Chromium in private windows for one, report more storage than they allow.
    const writing = async (write: () => Promise<void>) => {
        try {
            await write();
        } catch (err) {
            if (storage && err instanceof DOMException && err.name === "QuotaExceededError") {
                throw new Error(
                    `Browser storage ran out, though the browser reported enough room. ${STORAGE_ADVICE}`,
                );
            }

            throw err;
        }
    };

    // What each directory held when first probed, so a path costs no call of its own.
    const listings = new Map<string, Promise<Map<string, FileSystemHandle> | null>>();
    const listingOf = (path: string[]) => {
        const key = joinPath(path);
        let listing = listings.get(key);
        if (!listing) {
            listing = (async () => {
                let dir: FileSystemDirectoryHandle;
                try {
                    dir = await dirOf(path, false);
                } catch {
                    return null;
                }

                const children = new Map<string, FileSystemHandle>();
                for await (const [name, handle] of dir.entries()) {
                    children.set(name, handle);
                }

                return children;
            })();
            listings.set(key, listing);
        }

        return listing;
    };

    return {
        mismatchAdvice: storage
            ? "Clear the browser storage to receive it again."
            : "Delete it to receive it again.",

        async prepare(tops) {
            if (storage && isZip(tops)) checksums = new Checksums();
            await storage?.keepOnly(tops);
        },

        async probe(entry) {
            const parent = parentOf(entry.path);
            const name = nameOf(entry.path);
            const handle = (await listingOf(parent))?.get(name);
            if (!handle) return { kind: "missing" };

            const kind = handle.kind === "directory" ? "dir" : "file";
            // Browser storage only holds earlier transfers, so whatever is in the way is stale.
            if (storage && kind !== entry.kind) {
                await (await dirOf(parent, false)).removeEntry(name, { recursive: true });
                const path = joinPath(entry.path);
                const below = `${path}${PATH_SEPARATOR}`;
                for (const key of dirs.keys()) {
                    if (key === path || key.startsWith(below)) dirs.delete(key);
                }

                return { kind: "missing" };
            }

            if (kind === "dir") return { kind };

            return {
                kind,
                size: (await (handle as FileSystemFileHandle).getFile()).size,
            };
        },

        async read(path) {
            return (await fileAt(path)).getFile();
        },

        async reserve(remaining, asking) {
            if (!storage) return;

            let free = await storage.free();
            if (free === undefined || remaining <= free) return;

            asking.start();
            const granted = await Promise.race([
                storage.persist(),
                asking.skipped.then(() => false),
            ]);
            if (granted) {
                free = await storage.free();
                if (free === undefined || remaining <= free) return;
            }

            throw new NotEnoughRoom(
                `Not enough browser storage: ${formatBytes(remaining)} needed, ${formatBytes(free)} free. ${STORAGE_ADVICE}`,
            );
        },

        async createDir(path) {
            await dirOf(path, true);
        },

        async writeFile(path, offset, data) {
            await writing(async () => {
                const writable = await writableAt(path, offset);
                await writable.write(data);
                await writable.close();
            });
            checksums?.whole(path, offset, data);
        },

        async reopen(path, offset) {
            await writing(async () => {
                const opened = await writableAt(path, offset);
                // The transfer may have stopped meanwhile.
                if (abandoned) await opened.close();
                else reopened.set(joinPath(path), opened);
            });
        },

        async open(path, offset) {
            await writing(async () => {
                writable = await writableAt(path, offset);
            });
            checksums?.begin(path, offset);
        },

        async write(chunk) {
            await writing(() => writable!.write(chunk));
            checksums?.update(chunk);
        },

        async closeFile() {
            if (!writable) return;

            await writing(() => writable!.close());
            writable = null;
            checksums?.end();
        },

        async finish(entries, tops, onProgress) {
            if (!storage) return;
            if (!checksums) {
                const file = await (await fileAt([tops[0].name])).getFile();
                triggerDownload(file, file.name);
                return;
            }

            // The zip is made of the stored files themselves, which stay until the next transfer.
            const blobs = new Map<string, Blob>();
            const files = entries.filter((entry) => entry.kind === "file");
            await eachAtOnce(files, CONCURRENT_FILES, async ({ path }) => {
                blobs.set(joinPath(path), await (await fileAt(path)).getFile());
            });

            const zip = await zipOffer(entries, blobs, checksums, onProgress);
            triggerDownload(zip, zipName(tops));
        },

        async abandon() {
            abandoned = true;
            // Closing flushes what arrived, which is what resume reads back.
            await writable?.close().catch(() => {});
            writable = null;
            for (const ready of reopened.values()) await ready.close().catch(() => {});
            reopened.clear();
        },
    };
}

/** How much of a streamed file the zip sink holds as chunks before adding them to its blob. */
const BLOB_STEP_BYTES = 64 * 1024 * 1024;

/** Buffers in memory and saves the files at the end, zipped if more than one. */
export function createZipSink(): TransferSink {
    const files = new Map<string, Blob>();
    const checksums = new Checksums();
    // The file being streamed: its blob so far, and the chunks not yet in it.
    let current: {
        path: string;
        blob: Blob;
        chunks: Bytes[];
        pending: number;
    } | null = null;
    // A blob lets the browser keep the bytes outside the JS heap, and adding to
    // one refers to it rather than copying, so the file is never held twice.
    // (Measured: one blob per step joined at the end costs Firefox more memory.)
    const addChunks = () => {
        if (!current || current.chunks.length === 0) return;

        current.blob = new Blob([current.blob, ...current.chunks]);
        current.chunks = [];
        current.pending = 0;
    };

    return {
        async prepare() {},

        async probe() {
            // Nothing is kept between attempts, so there is never anything to skip.
            return { kind: "missing" };
        },

        async read() {
            throw new Error("Nothing is stored before the transfer");
        },

        async reserve() {
            // The browser says nothing reliable about free memory.
        },

        async createDir() {
            // Folders are part of the offer, which the zip is made from.
        },

        async writeFile(path, offset, data) {
            files.set(joinPath(path), new Blob([data]));
            checksums.whole(path, offset, data);
        },

        async reopen() {
            // Nothing it holds survives a transfer, so nothing is partial.
        },

        async open(path, offset) {
            current = { path: joinPath(path), blob: new Blob(), chunks: [], pending: 0 };
            checksums.begin(path, offset);
        },

        async write(chunk) {
            current!.chunks.push(chunk);
            current!.pending += chunk.length;
            if (current!.pending >= BLOB_STEP_BYTES) addChunks();
            checksums.update(chunk);
        },

        async closeFile() {
            addChunks();
            if (current) files.set(current.path, current.blob);
            current = null;
            checksums.end();
        },

        async finish(entries, tops, onProgress) {
            if (!isZip(tops)) {
                const [[path, blob]] = files;
                triggerDownload(blob, path);
                return;
            }

            triggerDownload(await zipOffer(entries, files, checksums, onProgress), zipName(tops));
        },

        async abandon() {
            files.clear();
            current = null;
        },
    };
}

/** Whether a transfer of `tops` is saved as a zip: anything but a single file. */
const isZip = (tops: Node[]) => tops.length !== 1 || tops[0].kind === "dir";

const parentOf = (path: string[]) => path.slice(0, -1);
const nameOf = (path: string[]) => path[path.length - 1];

function triggerDownload(blob: Blob, filename: string): void {
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = filename;
    document.body.appendChild(anchor);
    anchor.click();
    document.body.removeChild(anchor);

    // The browser reads the blob after this task, so revoking now would cut the download short.
    unref(setTimeout(() => URL.revokeObjectURL(url), REVOKE_DELAY_MS));
}
