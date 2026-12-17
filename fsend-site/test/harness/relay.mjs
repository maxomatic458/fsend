import { createHash, randomBytes } from "node:crypto";

const ALPHABET = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const TRANSPORTS = ["iroh", "webrtc"];
const NAMEPLATE_LENGTH = 4;
const SERVED_NAMEPLATE_LENGTH = 16;
const CODE_SECS = 5 * 60;
const SERVE_SECS = 72 * 60 * 60;
let serveSecs = SERVE_SECS;
const sessions = new Map(); // nameplate -> { sender, transports }
const served = new Map(); // nameplate -> { server, transports, waiting: id -> receiver }
let counter = 0;
let iceServers = [];

/** TURN servers the relay hands to WebRTC pairings from now on. */
export function setIceServers(servers) {
    iceServers = servers;
}

/** The nameplate of a served code, as the relay derives it from the owner. */
function servedNameplate(owner) {
    const hash = createHash("sha256")
        .update("fsend nameplate")
        .update(Buffer.from(owner, "hex"))
        .digest();
    let n = BigInt(`0x${hash.subarray(0, 16).toString("hex")}`);
    let nameplate = "";
    const base = BigInt(ALPHABET.length);
    for (let i = 0; i < SERVED_NAMEPLATE_LENGTH; i++, n /= base) {
        nameplate += ALPHABET[Number(n % base)];
    }

    return nameplate;
}

function nextNameplate() {
    let n = ++counter;
    let nameplate = "";
    for (let i = 0; i < NAMEPLATE_LENGTH; i++, n = Math.floor(n / ALPHABET.length)) {
        nameplate = ALPHABET[n % ALPHABET.length] + nameplate;
    }

    return nameplate;
}

class FakeWebSocket {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSED = 3;

    constructor(url) {
        this.url = url;
        this.readyState = FakeWebSocket.CONNECTING;
        this.onopen = null;
        this.onmessage = null;
        this.onerror = null;
        this.onclose = null;
        this._peer = null;
        this._nameplate = null;
        this._served = null;
        this._transport = null;
        setTimeout(() => {
            if (this.readyState !== FakeWebSocket.CONNECTING) return;
            if (!url.endsWith("/relay")) return this.close();
            this.readyState = FakeWebSocket.OPEN;
            this.onopen?.({});
        }, 0);
    }

    _deliver(data) {
        setTimeout(() => {
            if (this.readyState === FakeWebSocket.OPEN) this.onmessage?.({ data });
        }, 0);
    }

    _json(message) {
        this._deliver(JSON.stringify(message));
    }

    _fail(code) {
        this._json({ type: "error", code });
        setTimeout(() => this.close(), 0);
    }

    send(frame) {
        if (typeof frame !== "string") {
            if (!this._peer) return this._fail("protocol");
            // A copy, as an ArrayBuffer for binaryType "arraybuffer".
            return this._peer._deliver(new Uint8Array(frame).buffer);
        }
        const msg = JSON.parse(frame);
        // A serving connection only declines.
        if (this._served) {
            if (msg.type !== "decline") return this._fail("protocol");
            const receiver = served.get(this._served)?.waiting.get(msg.id);
            served.get(this._served)?.waiting.delete(msg.id);
            receiver?._fail("sender_busy");

            return;
        }
        // Only the first message is a text frame.
        if (this._nameplate || this._peer) return this._fail("protocol");

        if (msg.version !== 2) return this._fail("version");
        // The only first message without transports.
        if (msg.type === "attach") {
            const code = served.get(msg.nameplate);
            const receiver = code?.waiting.get(msg.id);
            if (!receiver) return this._fail("not_found");
            code.waiting.delete(msg.id);
            this._pair(receiver, receiver._transport, msg.nameplate);

            return;
        }
        if (!msg.transports?.every((t) => TRANSPORTS.includes(t))) {
            return this._fail("protocol");
        }

        if (msg.type === "create") {
            const nameplate = nextNameplate();
            sessions.set(nameplate, { sender: this, transports: msg.transports });
            this._nameplate = nameplate;
            this._json({ type: "created", nameplate, expires_in: CODE_SECS });

            return;
        }

        if (msg.type === "serve") {
            const nameplate = servedNameplate(msg.owner);
            served.get(nameplate)?.server._fail("replaced");
            served.set(nameplate, { server: this, transports: msg.transports, waiting: new Map() });
            this._served = nameplate;
            this._json({ type: "serving", nameplate, expires_in: serveSecs });

            return;
        }

        if (msg.type === "join" && served.has(msg.nameplate)) {
            const code = served.get(msg.nameplate);
            const transport = code.transports.find((t) => msg.transports.includes(t));
            if (!transport) return this._fail("no_common_transport");
            const id = randomBytes(16).toString("hex");
            this._transport = transport;
            code.waiting.set(id, this);
            code.server._json({ type: "incoming", id });

            return;
        }

        if (msg.type === "join" && msg.nameplate.length === SERVED_NAMEPLATE_LENGTH) {
            return this._fail("not_serving");
        }

        if (msg.type === "join") {
            const session = sessions.get(msg.nameplate);
            sessions.delete(msg.nameplate);
            if (!session) return this._fail("not_found");
            const transport = session.transports.find((t) => msg.transports.includes(t));
            if (!transport) {
                session.sender._fail("no_common_transport");
                return this._fail("no_common_transport");
            }
            session.sender._pair(this, transport, msg.nameplate);

            return;
        }

        this._fail("protocol");
    }

    /** Pairs this sender with `receiver`. */
    _pair(receiver, transport, nameplate) {
        this._peer = receiver;
        receiver._peer = this;
        const turn = transport === "webrtc" && iceServers.length ? { ice_servers: iceServers } : {};
        // Only the receiver reports stats.
        receiver._json({ type: "paired", transport, stats_token: `token-${nameplate}`, ...turn });
        this._json({ type: "paired", transport, ...turn });
    }

    close() {
        if (this.readyState === FakeWebSocket.CLOSED) return;
        this.readyState = FakeWebSocket.CLOSED;
        if (this._nameplate) sessions.delete(this._nameplate);
        const code = served.get(this._served);
        if (code?.server === this) {
            served.delete(this._served);
            for (const receiver of code.waiting.values()) receiver._fail("peer_left");
        }
        const peer = this._peer;
        this._peer = null;
        if (peer?._peer === this) {
            peer._peer = null;
            peer._fail("peer_left");
        }
        this.onclose?.({});
    }
}

export function installRelay(globals) {
    globals.WebSocket = FakeWebSocket;
}

/** How many seconds the relay serves codes from now on. */
export function setServeSecs(secs) {
    serveSecs = secs;
}

const nameplateOf = (code) => code.slice(0, SERVED_NAMEPLATE_LENGTH);

/** Drops the connection serving `code`, as a lost network would. */
export function dropServer(code) {
    served.get(nameplateOf(code))?.server.close();
}

/** Whether anyone serves `code`. */
export const isServed = (code) => served.has(nameplateOf(code));

export function resetRelay() {
    sessions.clear();
    for (const { server } of served.values()) server.close();
    serveSecs = SERVE_SECS;
    counter = 0;
    iceServers = [];
}
