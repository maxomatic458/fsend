/** The fsend server: it pairs the peers and counts the bytes receivers got. */
const API_URL = (import.meta.env.VITE_API_URL ?? "https://api.fsend.sh").replace(/\/+$/, "");
export const RELAY_URL = `${API_URL.replace(/^http/, "ws")}/relay`;
export const STATS_URL = `${API_URL}/stats`;

export const STUN_SERVERS = ["stun:stun.l.google.com:19302", "stun:stun1.l.google.com:19302"];

export const ICE_GATHERING_TIMEOUT_MS = 5_000;
export const CONNECT_TIMEOUT_MS = 30_000;
/** Largest data channel message every browser takes. */
export const MAX_MESSAGE_BYTES = 16 * 1024;
/** Data stream message cap, where the peer's SCTP allows it. */
export const MAX_DATA_MESSAGE_BYTES = 256 * 1024;
/** Bytes queued on the data channel before the sender waits for it to drain. */
export const MAX_BUFFERED_BYTES = 1024 * 1024;
/** Files read or written at once. */
export const CONCURRENT_FILES = 8;
/** Workers encoding the blocks of a serve, shared by its transfers. */
export const MAX_ENCODERS = 8;
