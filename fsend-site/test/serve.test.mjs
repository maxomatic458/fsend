import { test, describe, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";

import {
    installBrowserEnv,
    resetBrowserEnv,
    MemoryDirectoryHandle,
    makeEntries,
    expectedSnapshot,
    makeRecorder,
    bytes,
    waitFor,
    sleep,
    workers,
    dropServer,
    setServeSecs,
    inRoot,
} from "./harness/index.mjs";

const {
    runServe,
    runReceive,
    createFolderSink,
    createEncoders,
    ServeStatus,
    BlockDecoder,
    newServeKey,
    servedCode,
    MAX_RECEIVERS,
    WRONG_CODES,
    WRONG_CODES_PER_SEC,
    createSendSession,
    createRoot,
} = await import("./.build/app.mjs");

const SPEC = { "a.bin": bytes(300_000, 1), dir: { "b.txt": bytes(1000, 2) } };
const SPEC_BYTES = 301_000;

beforeEach(() => installBrowserEnv({ latencyMs: 0 }));
afterEach(() => resetBrowserEnv());

/** Serves `entries` until `stop` aborts, recording what happens. */
function serving(entries, options = {}) {
    const events = [];
    const status = new ServeStatus();
    const stop = new AbortController();
    const done = runServe(
        entries,
        (event) => {
            events.push(event);
            status.record(event);
        },
        stop.signal,
        { maxReceivers: MAX_RECEIVERS, ...options },
    );
    const started = () =>
        waitFor(() => events.find((event) => event.type === "serving"), { label: "serving" });
    const error = () => events.find((event) => event.type === "error")?.message;
    return { events, status, stop, done, started, error };
}

/** Receives `code` into a fresh folder. */
async function receive(code, { onOffered } = {}) {
    const dir = new MemoryDirectoryHandle();
    const recv = makeRecorder({ onOffered });
    await runReceive(code, createFolderSink(dir), "skip", recv.emit, new AbortController().signal);
    return { dir, record: recv.record };
}

function assertReceived({ dir, record }) {
    assert.equal(record.error, null);
    const expected = expectedSnapshot(SPEC);
    const actual = dir.snapshot();
    assert.deepEqual(Object.keys(actual).sort(), Object.keys(expected).sort());
    for (const path of Object.keys(expected)) {
        assert.deepEqual(Array.from(actual[path]), Array.from(expected[path]), path);
    }
}

describe("serving", () => {
    test("each receiver gets a transfer of its own", async () => {
        const serve = serving(makeEntries(SPEC));
        const { code } = await serve.started();
        const received = await Promise.all([1, 2, 3].map(() => receive(code)));
        received.forEach(assertReceived);

        await waitFor(() => serve.status.done === 3, { label: "three done" });
        serve.stop.abort();
        await serve.done;
        assert.equal(serve.status.sent, 3 * SPEC_BYTES);
        assert.equal(serve.status.receiving, 0);
        assert.equal(serve.error(), undefined);
    });

    test("a key always serves the same code, and only a valid key serves", async () => {
        const key = newServeKey();
        const first = serving(makeEntries(SPEC), { key: key.toLowerCase() });
        const { code, key: shown } = await first.started();
        assert.equal(shown, key);
        assert.equal(code, servedCode(key).code);
        first.stop.abort();
        await first.done;

        const again = serving(makeEntries(SPEC), { key });
        assert.equal((await again.started()).code, code);
        assertReceived(await receive(code));
        again.stop.abort();
        await again.done;

        const invalid = serving(makeEntries(SPEC), { key: "not a key" });
        await invalid.done;
        assert.match(invalid.error() ?? "", /^Invalid key/);
    });

    test("serving a key again elsewhere takes its code over", async () => {
        const key = newServeKey();
        const first = serving(makeEntries(SPEC), { key });
        await first.started();
        const second = serving(makeEntries(SPEC), { key });
        await second.started();
        await first.done;
        assert.match(first.error() ?? "", /served from somewhere else/);
        assertReceived(await receive(servedCode(key).code));
        second.stop.abort();
        await second.done;
    });

    test("receivers past the limit are turned away", async () => {
        const serve = serving(makeEntries(SPEC), { maxReceivers: 1 });
        const { code } = await serve.started();
        let accept;
        const first = receive(code, { onOffered: (event) => (accept = event.accept) });
        await waitFor(() => accept, { label: "the first offer" });

        const second = await receive(code);
        assert.match(second.record.error ?? "", /serving as many receivers/);
        accept();
        assertReceived(await first);
        assert.equal(serve.status.turnedAway, 1);
        serve.stop.abort();
        await serve.done;
    });

    test("a flood of wrong codes turns receivers away for a while", async () => {
        const serve = serving(makeEntries(SPEC));
        const { code } = await serve.started();
        const guess = `${code.slice(0, -1)}${code.endsWith("0") ? "1" : "0"}`;
        let wrong = 0;
        let error;
        for (;;) {
            error = (await receive(guess)).record.error ?? "";
            if (!/did not match/.test(error) || wrong === 2 * WRONG_CODES) break;
            wrong++;
            // The server counts it once its side ends too.
            await waitFor(() => serve.status.failed === wrong, { label: `${wrong} failed` });
        }
        assert.match(error, /serving as many receivers/);
        // A burst gets through, and little more while it refills.
        assert.ok(wrong >= WRONG_CODES && wrong < 2 * WRONG_CODES, `${wrong} wrong codes`);

        await sleep((1.5 * 1000) / WRONG_CODES_PER_SEC);
        assertReceived(await receive(code));
        serve.stop.abort();
        await serve.done;
    });

    test("stopping ends the running transfers, without an error", async () => {
        const serve = serving(makeEntries(SPEC));
        const { code } = await serve.started();
        let accept;
        const receiving = receive(code, { onOffered: (event) => (accept = event.accept) });
        await waitFor(() => accept, { label: "the offer" });

        serve.stop.abort();
        await serve.done;
        assert.deepEqual(
            serve.events.map((event) => event.type),
            ["serving", "joined", "finished"],
        );
        assert.equal(serve.status.failed, 0, "a stop is no failure");
        accept();
        assert.notEqual((await receiving).record.error, null);
    });

    test("serving goes on after losing the relay", async () => {
        const serve = serving(makeEntries(SPEC));
        const { code } = await serve.started();
        dropServer(code.slice(0, 16));
        await waitFor(() => serve.events.some((event) => event.type === "reconnected"), {
            label: "serving again",
        });
        const types = serve.events.map((event) => event.type);
        assert.deepEqual(types, ["serving", "reconnecting", "reconnected"]);
        assertReceived(await receive(code));
        serve.stop.abort();
        await serve.done;
    });

    test("serving ends when its time is up and its transfers are done", async () => {
        setServeSecs(1);
        const serve = serving(makeEntries(SPEC));
        const { code } = await serve.started();
        let accept;
        const late = receive(code, { onOffered: (event) => (accept = event.accept) });
        await waitFor(() => accept, { label: "the offer" });
        await sleep(1200);
        accept();
        assertReceived(await late);
        await serve.done;
        assert.equal(serve.events.at(-1).type, "ended");
        assert.equal(serve.status.done, 1);
        assert.match((await receive(code)).record.error ?? "", /Nobody is serving this code/);
    });

    test("a receiver that turns the offer down is no failure", async () => {
        const serve = serving(makeEntries(SPEC));
        const { code } = await serve.started();
        await receive(code, { onOffered: (event) => event.reject() });
        await waitFor(() => serve.events.some((event) => event.type === "finished"), {
            label: "the receiver gone",
        });
        assert.deepEqual(
            [serve.status.failed, serve.status.done, serve.status.receiving],
            [0, 0, 0],
        );
        serve.stop.abort();
        await serve.done;
    });

    test("the files can be served with checksums, which every receiver checks", async () => {
        const serve = serving(makeEntries(SPEC), { checksums: "sha256" });
        const { code } = await serve.started();
        for (const received of await Promise.all([receive(code), receive(code)])) {
            assertReceived(received);
            assert.equal(received.record.offered.checksums, "sha256");
        }
        serve.stop.abort();
        await serve.done;
    });

    test("the send page serves, shows how it goes, and stops", async () => {
        await inRoot(createRoot, createSendSession, async (send) => {
            send.add(makeEntries(SPEC));
            send.setServe(true);
            send.start();
            await waitFor(() => send.state() === "serving", { label: "serving" });
            const code = send.shareCode();
            assert.equal(code.length, 24);
            assert.equal(code, servedCode(send.servedKey()).code);

            assertReceived(await receive(code));
            await waitFor(() => send.status()?.done === 1, { timeout: 3000, label: "one done" });
            assert.equal(send.status().sent, SPEC_BYTES);
            assert.ok(send.isTransferring(), "leaving is guarded while serving");

            send.stop();
            assert.equal(send.state(), "selecting");
            assert.equal(send.entries().length, 2, "the selection is kept");
            await sleep(50);
            assert.match((await receive(code)).record.error ?? "", /Nobody is serving/);
        });
    });

    test("a file that changed ends serving", async () => {
        const file = new File([bytes(1000, 9)], "a.bin");
        file.slice = () => ({
            arrayBuffer: () => Promise.reject(new DOMException("changed", "NotReadableError")),
        });
        const serve = serving([{ kind: "file", name: "a.bin", file }]);
        const { code } = await serve.started();
        const { record } = await receive(code);
        await serve.done;
        assert.match(serve.error() ?? "", /changed or can no longer be read/);
        assert.match(record.error ?? "", /changed or can no longer be read/);
    });
});

describe("encoders", () => {
    test("keep each transfer's blocks in order, however many share them", async () => {
        const encoders = createEncoders(2);
        const transfers = [1, 2, 3].map((seed) =>
            Array.from({ length: 6 }, (_, i) => bytes(50_000 + i, seed * 10 + i)),
        );
        const encoded = await Promise.all(
            transfers.map((blocks) =>
                Promise.all(blocks.map((block) => encoders.encode(block.slice()))),
            ),
        );
        for (const [i, frames] of encoded.entries()) {
            const decoder = new BlockDecoder();
            for (const frame of frames) decoder.push(frame);
            for (const block of transfers[i]) assert.deepEqual(decoder.next(), block);
        }
        assert.equal(workers.length, 2, "no more workers than asked for");

        encoders.close();
        await assert.rejects(encoders.encode(bytes(10)), /closed/);
    });

    test("replace a worker that died", async () => {
        const encoders = createEncoders(1);
        await encoders.encode(bytes(100, 1));
        workers[0].crash();
        await sleep(5);
        await assert.rejects(encoders.encode(bytes(100, 2)));
        const block = bytes(100, 3);
        const decoder = new BlockDecoder();
        decoder.push(await encoders.encode(block.slice()));
        assert.deepEqual(decoder.next(), block);
        assert.equal(workers.length, 2);
        encoders.close();
    });
});

test("a serve's status counts receivers by how they ended, and the recent rate", () => {
    const status = new ServeStatus();
    assert.equal(status.left(0), undefined);
    status.record({ type: "serving", code: "", key: "", expiresInSecs: 60 }, 0);
    assert.equal(status.left(1000), 59_000);

    for (let i = 0; i < 4; i++) status.record({ type: "joined" });
    status.record({ type: "declined" });
    for (const outcome of ["done", "failed", "stopped"]) {
        status.record({ type: "finished", outcome });
    }
    const counts = [status.receiving, status.done, status.failed, status.turnedAway];
    assert.deepEqual(counts, [1, 1, 1, 1]);

    assert.equal(status.rate(0), 0);
    status.record({ type: "progress", bytes: 4000 });
    assert.equal(status.rate(2000), 2000);
    // The first sample falls out of the window.
    assert.equal(status.rate(8000), 0);

    status.record({ type: "reconnecting" });
    assert.ok(status.reconnecting);
    status.record({ type: "reconnected" });
    assert.ok(!status.reconnecting);
});
