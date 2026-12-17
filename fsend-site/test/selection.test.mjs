import { test, describe } from "node:test";
import assert from "node:assert/strict";

import { inRoot, waitFor } from "./harness/index.mjs";

const { createSendSession, createRoot } = await import("./.build/app.mjs");

const FILE_SIZE = 1000;
const FOLDER_FILES = 12;
const FOLDER_SIZE = FOLDER_FILES * FILE_SIZE;

/**
 * A picked folder whose files resolve only once `open()` is called, standing
 * in for a slow File System Access walk.
 */
function gatedFolder(name) {
    let open;
    const gate = new Promise((resolve) => (open = resolve));
    const children = Array.from({ length: FOLDER_FILES }, (_, i) => ({
        kind: "file",
        name: `f${i}.bin`,
        async getFile() {
            await gate;
            return { size: FILE_SIZE };
        },
    }));
    const handle = {
        kind: "directory",
        name,
        async *entries() {
            for (const child of children) yield [child.name, child];
        },
    };

    return { entry: { kind: "directory", name, handle }, open };
}

/** A plain File entry, whose size is known at once. */
const file = (name, size) => ({ kind: "file", name, file: { size } });

/** Every row's name paired with the size shown next to it. */
const labelled = (session) => session.items().map((item) => [item.entry.name, item.sizeBytes]);

/** Lets every measurement that can finish do so. */
const settle = () => new Promise(setImmediate);

const withSession = (body) => inRoot(createRoot, createSendSession, body);

describe("selection sizing", () => {
    test("a slow tree walk cannot mislabel a newer selection", async () => {
        await withSession(async (session) => {
            const folder = gatedFolder("big");
            session.add([folder.entry]);
            session.add([file("quick.txt", 500)]);
            await waitFor(() => labelled(session)[1][1] !== null, { label: "quick.txt" });
            assert.deepEqual(labelled(session), [
                ["big", null],
                ["quick.txt", 500],
            ]);
            assert.equal(session.selectionSizeBytes(), 500, "an unmeasured row adds nothing");

            folder.open();
            await settle();
            assert.deepEqual(labelled(session), [
                ["big", FOLDER_SIZE],
                ["quick.txt", 500],
            ]);
            assert.equal(session.selectionSizeBytes(), FOLDER_SIZE + 500);
        });
    });

    test("a removal is not undone by an in-flight measurement", async () => {
        await withSession(async (session) => {
            const folder = gatedFolder("big");
            session.add([folder.entry, file("quick.txt", 500)]);
            session.add([file("second.txt", 700)]);
            session.remove(0);

            folder.open();
            await settle();
            assert.deepEqual(labelled(session), [
                ["quick.txt", 500],
                ["second.txt", 700],
            ]);
            assert.equal(session.selectionSizeBytes(), 500 + 700);
        });
    });

    test("going back keeps the selection, which is still measured", async () => {
        await withSession(async (session) => {
            const folder = gatedFolder("big");
            session.add([folder.entry]);
            session.reset();

            folder.open();
            await settle();
            assert.deepEqual(labelled(session), [["big", FOLDER_SIZE]]);
            assert.equal(session.selectionSizeBytes(), FOLDER_SIZE);
        });
    });
});
