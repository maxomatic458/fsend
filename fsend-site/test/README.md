# WebRTC Transfer test suite

> This test suite is pretty much completely ai generated atm.
>
> TODO: properly review and rewrite tests.

Runs the real `runSend` / `runReceive` / `runServe` and the page primitives against an in-process
fake browser. No headless browser, no network, no relay server.

```bash
bun run test                     # or: node test/run.mjs
node test/run.mjs --test-reporter=spec     # per-test output
node test/run.mjs --test-name-pattern=resume
```

## How it works

`test/run.mjs` builds the protocol wasm (`scripts/build-wasm.mjs`), bundles
`test/entry.ts` (a barrel over `src/`) into plain ESM with esbuild, then runs
Node's built-in test runner. The harness loads the wasm from disk. Bundling rather than
mocking means the code under test is the code that ships, with no reimplementation
to drift out of sync.

`test/harness/` provides the browser APIs the transfer code touches. `resetBrowserEnv()`
after each test also puts back every knob a test turned (`ice.outcome`, `sctpLimits`,
`storageLimit`, `reopening`, the relay's serve time and TURN servers).

| Module          | Stands in for                         | Notes                                                                                                                                                                                                                                     |
| --------------- | ------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `webrtc.mjs`    | `RTCPeerConnection`, `RTCDataChannel` | Loopback pair. Messages are copied and delivered asynchronously in order, `bufferedAmount` rises and falls so backpressure is real. `ice.outcome` makes ICE fail, stall or need TURN. `simulateAbruptDisconnect()` makes the peer vanish. |
| `relay.mjs`     | `WebSocket` + fsend-server            | Speaks relay protocol 2: one-time codes (create, join, paired with the receiver's stats token), served codes (serve, incoming, attach, decline), TURN servers and verbatim forwarding of binary signal frames.                            |
| `fs-access.mjs` | File System Access API                | In-memory directories and files. Writables commit only on close, as in a browser. `snapshot()` flattens a tree to `{ path: bytes }`.                                                                                                      |
| `dom.mjs`       | Object URLs, anchor download          | Captures what would have been downloaded and the stats beacons, `unzip` in `zip.mjs` reads the zips back.                                                                                                                                 |
| `worker.mjs`    | `Worker` (the codec worker)           | Runs the real codec in-process. Messages cross by structured clone, so buffers handed to the worker are emptied on the page's side, as in a browser.                                                                                      |

## Coverage

- **Complete transfers:** many small files into a folder, a zip and a slow sink,
  picker-handle sources, a lone empty file, an empty folder, progress per entry,
  a selection that breaks the offer rules. Downloads and zips without File System
  Access, browser storage (OPFS) including quota prompts, held-in-memory fallback
  and storage that runs out.
- **The offer:** it arrives before the peers connect, sorted by name, declining it
  connects nothing, one larger than a relay frame arrives whole.
- **Interrupted:** ICE that fails or is cancelled, either tab disappearing (also with a
  send buffer that never fills), cancels on either side.
- **Resume:** a cut-off download sends only the rest, complete files are skipped,
  differing files are skipped or replaced, entries of another kind are kept.
- **Checksums, compression and the window:** checksums match SHA-256 and catch changed
  files, also without a worker, compressible data crosses in fewer bytes, data messages
  follow the peer's SCTP limit, malformed blocks and a sender past the window fail.
- **Serving:** many receivers, keys and takeover, receiver limits, wrong-code throttling,
  stopping, relay loss, expiry, checksums, the send page, the shared encoders.
- **Relay, stats, TURN and links:** code errors, a wrong password, stats beacons, TURN
  servers from the relay, share links on an open receive page.
- **Units:** the wasm frame and block codecs and offer helpers, `watchDisconnect`,
  selection sizing, the progress summary, formatting and zips.

## Adding a scenario

`makeEntries(spec, mode)` builds the sender's input from a plain object:
`Uint8Array` values are files, nested objects are folders. `mode: "file"` gives
plain `File` entries (drag-and-drop or `<input>`), `mode: "handle"` gives File
System Access handles (the Chromium picker path). `expectedSnapshot(spec)`
produces the matching `{ path: bytes }` to assert against
`dirHandle.snapshot()` with `assertFiles`.

Use `bytes(n, seed)` for payloads. It is deterministic, so a failure
reproduces exactly.

## Bugs this suite has already caught

- Both receivers deadlocked on a zero-byte file: completion was only ever
  checked after a chunk arrived, and an empty file never produces one.
- The sender kept streaming after the receiver's tab closed, because a
  disconnect was only detected via the data channel's `close` event, which an
  abrupt departure never sends.
- A rejected offer reached the sender as "peer disconnected", because the
  receiver tore the connection down before the message drained.
- `watchDisconnect` treated the peer as healthy whenever _either_ transport
  still read `connected`, so a stale value masked a real drop.
- Mutation testing found the interruption test was passing only via the
  backpressure path: removing the sender's per-chunk disconnect check left the
  suite green. `instantDrain` on the fake channel closed that hole.
