import { BlockDecoder, Hasher, encodeBlock, type Algorithm, type Bytes } from "../proto";

/** What a batch of data stream bytes completed. */
export interface Decoded {
    blocks: Bytes[];
    /** File bytes of the block still arriving, in proportion to how much of it did. */
    partial: number;
    /** Whether no partial block is buffered. */
    empty: boolean;
}

/**
 * The data stream's block codec, and the checksums of the files in it: a worker
 * where there is one, else this thread. Requests run in order.
 */
export interface BlockCodec {
    /** The block frame of `bytes`, which are handed over and unusable afterwards. */
    encode(bytes: Uint8Array): Promise<Bytes>;
    /**
     * Takes `chunks` of the data stream, in order, handing them over too; throws
     * on a malformed block, or once its blocks hold more than `budget` file bytes.
     */
    decode(chunks: Uint8Array[], budget: number): Promise<Decoded>;
    /** Feeds `bytes`, handed over too, to the hasher of file `id`. */
    hash(id: number, algorithm: Algorithm, bytes: Uint8Array): Promise<void>;
    /** The checksum of what file `id` was fed; its hasher starts over. */
    digest(id: number, algorithm: Algorithm): Promise<string>;
    /** Whether it still takes requests. */
    readonly alive: boolean;
    close(): void;
}

/** Encodes data stream blocks for any number of transfers at once. */
export interface Encoders {
    /** The block frame of `bytes`, which are handed over and unusable afterwards. */
    encode(bytes: Uint8Array): Promise<Bytes>;
    /** Fails every block still waiting. */
    close(): void;
}

/**
 * Up to `size` codecs, each started once a block needs it. A block goes to
 * the least busy, and a codec whose worker died is replaced.
 */
export function createEncoders(size: number): Encoders {
    const codecs: (Promise<BlockCodec> | undefined)[] = Array(size).fill(undefined);
    const busy: number[] = Array(size).fill(0);
    let closed = false;
    return {
        async encode(bytes) {
            if (closed) throw new Error("The encoders were closed");
            const slot = busy.indexOf(Math.min(...busy));
            busy[slot]++;
            // Shared from the first request on, so a codec starts only once.
            const starting = (codecs[slot] ??= createCodec());
            try {
                const codec = await starting;
                try {
                    return await codec.encode(bytes);
                } catch (err) {
                    if (!codec.alive && codecs[slot] === starting) {
                        codecs[slot] = undefined;
                        codec.close();
                    }
                    throw err;
                }
            } finally {
                busy[slot]--;
            }
        },
        close() {
            closed = true;
            for (const codec of codecs) codec?.then((started) => started.close());
            codecs.fill(undefined);
        },
    };
}

export type CodecRequest =
    | { id: number; type: "encode"; bytes: Uint8Array }
    | { id: number; type: "decode"; chunks: Uint8Array[]; budget: number }
    | { id: number; type: "hash"; file: number; algorithm: Algorithm; bytes: Uint8Array }
    | { id: number; type: "digest"; file: number; algorithm: Algorithm };

export type CodecResponse =
    | { id: number; frame: Bytes }
    | ({ id: number } & Decoded)
    | { id: number; digest?: string }
    | { id: number; error: string };

/** What a codec keeps between requests; the worker and this thread share it. */
export interface CodecState {
    decoder: BlockDecoder;
    hashers: Map<number, Hasher>;
}

export const codecState = (): CodecState => ({ decoder: new BlockDecoder(), hashers: new Map() });

/** Runs a request against `state`. */
export function serve(request: CodecRequest, { decoder, hashers }: CodecState): CodecResponse {
    try {
        if (request.type === "encode") {
            return { id: request.id, frame: encodeBlock(request.bytes) };
        }
        if (request.type === "hash" || request.type === "digest") {
            const hasher = hashers.get(request.file) ?? new Hasher(request.algorithm);
            if (request.type === "digest") {
                hashers.delete(request.file);
                return { id: request.id, digest: hasher.finish() };
            }
            hasher.update(request.bytes);
            hashers.set(request.file, hasher);
            return { id: request.id };
        }
        for (const chunk of request.chunks) decoder.push(chunk);
        const blocks = [];
        let left = request.budget;
        for (let block = decoder.next(); block; block = decoder.next()) {
            left -= block.length;
            if (left < 0) throw new Error("the sender sent past the window");
            blocks.push(block);
        }
        return {
            id: request.id,
            blocks,
            partial: decoder.partial(),
            empty: decoder.isEmpty(),
        };
    } catch (err) {
        return {
            id: request.id,
            error: err instanceof Error ? err.message : String(err),
        };
    }
}

/** The codec for one transfer, in a worker unless the browser has none or it fails to start. */
export async function createCodec(): Promise<BlockCodec> {
    if (typeof Worker !== "function") return inThread();
    let worker: Worker;
    try {
        worker = new Worker(new URL("./codec.worker.ts", import.meta.url), {
            type: "module",
        });
    } catch {
        return inThread();
    }
    const ready = await new Promise<boolean>((resolve) => {
        worker.onmessage = () => resolve(true);
        worker.onerror = () => resolve(false);
    });
    if (!ready) {
        worker.terminate();
        return inThread();
    }
    return inWorker(worker);
}

function inThread(): BlockCodec {
    const state = codecState();
    let id = 0;
    const run = <T>(request: CodecRequest): Promise<T> => {
        const response = serve(request, state);
        return "error" in response
            ? Promise.reject(new Error(response.error))
            : Promise.resolve(response as T);
    };
    return {
        encode: (bytes) =>
            run<{ frame: Bytes }>({ id: ++id, type: "encode", bytes }).then((r) => r.frame),
        decode: (chunks, budget) => run<Decoded>({ id: ++id, type: "decode", chunks, budget }),
        hash: (file, algorithm, bytes) =>
            run<object>({ id: ++id, type: "hash", file, algorithm, bytes }).then(() => {}),
        digest: (file, algorithm) =>
            run<{ digest: string }>({ id: ++id, type: "digest", file, algorithm }).then(
                (r) => r.digest,
            ),
        alive: true,
        close: () => {},
    };
}

function inWorker(worker: Worker): BlockCodec {
    const waiting = new Map<
        number,
        { resolve: (response: CodecResponse) => void; reject: (e: Error) => void }
    >();
    let id = 0;
    // Once set, the worker is gone and every request fails with it.
    let failed: Error | undefined;
    const fail = (error: Error) => {
        failed ??= error;
        for (const { reject } of waiting.values()) reject(failed);
        waiting.clear();
    };
    worker.onmessage = (event: MessageEvent<CodecResponse>) => {
        const response = event.data;
        const pending = waiting.get(response.id);
        waiting.delete(response.id);
        if (!pending) return;
        if ("error" in response) pending.reject(new Error(response.error));
        else pending.resolve(response);
    };
    worker.onerror = () => fail(new Error("The transfer worker failed"));

    const run = <T>(request: CodecRequest, transfer: Transferable[]) =>
        new Promise<T>((resolve, reject) => {
            if (failed) return reject(failed);
            waiting.set(request.id, {
                resolve: (response) => resolve(response as T),
                reject,
            });
            worker.postMessage(request, transfer);
        });
    return {
        encode: (bytes) =>
            run<{ frame: Bytes }>({ id: ++id, type: "encode", bytes }, [bytes.buffer]).then(
                (r) => r.frame,
            ),
        decode: (chunks, budget) =>
            run<Decoded>(
                { id: ++id, type: "decode", chunks, budget },
                chunks.map((chunk) => chunk.buffer),
            ),
        hash: (file, algorithm, bytes) =>
            run<object>({ id: ++id, type: "hash", file, algorithm, bytes }, [bytes.buffer]).then(
                () => {},
            ),
        digest: (file, algorithm) =>
            run<{ digest: string }>({ id: ++id, type: "digest", file, algorithm }, []).then(
                (r) => r.digest,
            ),
        get alive() {
            return failed === undefined;
        },
        close: () => {
            worker.terminate();
            fail(new Error("The transfer worker was closed"));
        },
    };
}
