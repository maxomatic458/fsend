import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { FakePeerConnection, FakeDataChannel } from "./harness/webrtc.mjs";

const { watchDisconnect, DISCONNECT_GRACE_MS } = await import("./.build/app.mjs");

describe("watchDisconnect", () => {
    function setup() {
        const pc = new FakePeerConnection();
        pc.connectionState = "connected";
        pc.iceConnectionState = "connected";
        const ch = new FakeDataChannel("data", 0);
        ch.readyState = "open";
        const peer = watchDisconnect(pc, [ch]);

        return { pc, ch, peer };
    }

    function setState(pc, { connection, ice }) {
        if (connection !== undefined) pc.connectionState = connection;
        if (ice !== undefined) pc.iceConnectionState = ice;
        pc._emit("connectionstatechange", {});
        pc._emit("iceconnectionstatechange", {});
    }

    test("a graceful channel close is reported", () => {
        const { ch, peer } = setup();
        ch.close();
        assert.equal(peer.isDown(), true);
    });

    test("connectionState=failed is reported at once, rejecting the promise", async () => {
        const { pc, peer } = setup();
        setState(pc, { connection: "failed" });
        assert.equal(peer.isDown(), true);
        await assert.rejects(peer.promise, /Peer disconnected/);
    });

    test("iceConnectionState=failed is reported at once", () => {
        const { pc, peer } = setup();
        setState(pc, { ice: "failed" });
        assert.equal(peer.isDown(), true);
    });

    test("a blip that recovers inside the grace window is not reported", (t) => {
        t.mock.timers.enable({ apis: ["setTimeout"] });
        const { pc, peer } = setup();
        setState(pc, { connection: "disconnected" });
        t.mock.timers.tick(DISCONNECT_GRACE_MS - 1);
        assert.equal(peer.isDown(), false, "must not fire during the grace period");

        setState(pc, { connection: "connected" });
        t.mock.timers.tick(DISCONNECT_GRACE_MS);
        assert.equal(peer.isDown(), false, "recovery must cancel the pending fail");
    });

    test("a stale 'connected' on the other transport does not mask a drop", (t) => {
        // Regression: the peer once counted as healthy while either state read "connected".
        t.mock.timers.enable({ apis: ["setTimeout"] });
        const { pc, peer } = setup();
        setState(pc, { connection: "disconnected" });
        t.mock.timers.tick(DISCONNECT_GRACE_MS);
        assert.equal(peer.isDown(), true, "should fire once the grace expires");
    });

    test("stop() silences the watcher for a normal teardown", () => {
        const { pc, ch, peer } = setup();
        peer.stop();
        setState(pc, { connection: "failed" });
        ch.close();
        assert.equal(peer.isDown(), false);
    });
});
