use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::code::{Nameplate, Owner};
use crate::peer::limits;

/// The protocol version. The relay pairs only clients that speak it.
pub const VERSION: u32 = 2;
pub const PATH: &str = "/relay";
/// Largest frame a client sends, text or binary.
pub const MAX_FRAME_BYTES: usize = 32 * 1024;
/// Binary bytes a client may send in a session: the largest sealed offer, and room to spare.
pub const MAX_SIGNAL_BYTES: usize = limits::MAX_FRAME_BYTES + 64 * 1024;
/// How long the relay serves a code.
pub const SERVE_TIME: Duration = Duration::from_secs(72 * 60 * 60);
/// Receivers the relay pairs with a served code at once.
pub const MAX_RECEIVERS: usize = 64;
/// For a receiver of a served code to answer each question before the data.
/// Nobody is there to cancel one that never does.
pub const DECIDE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Wrong codes a server takes at once, then per second. The password is only
/// ever guessed through its server.
pub const WRONG_CODES: u32 = 10;
pub const WRONG_CODES_PER_SEC: u32 = 1;
/// Between attempts to serve again after losing the relay, doubling from the
/// first to the last.
pub const FIRST_RETRY: Duration = Duration::from_secs(1);
pub const LAST_RETRY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Iroh,
    Webrtc,
}

/// Control messages are text frames, signals after `paired` are binary frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum ClientMessage {
    Create {
        version: u32,
        transports: Vec<Transport>,
    },
    Join {
        version: u32,
        nameplate: Nameplate,
        transports: Vec<Transport>,
    },
    /// Serves the code of the key `owner` comes from, until the connection closes.
    Serve {
        version: u32,
        transports: Vec<Transport>,
        owner: Owner,
    },
    /// The server's own connection for the receiver `incoming` announced.
    Attach {
        version: u32,
        nameplate: Nameplate,
        id: String,
    },
    /// Over the serving connection: turns that receiver away as `sender_busy`.
    Decline { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum ServerMessage {
    Created {
        nameplate: Nameplate,
        /// Seconds until an unjoined session expires.
        expires_in: u32,
    },
    Serving {
        nameplate: Nameplate,
        /// Seconds until the relay stops serving the code.
        expires_in: u32,
    },
    /// A receiver joined the served code and waits for an `attach` with `id`.
    Incoming {
        id: String,
    },
    /// Sent to both sides once the receiver joined.
    Paired {
        transport: Transport,
        /// The receiver's one-time token for its stats report, if the server keeps stats.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        stats_token: Option<String>,
        /// For a WebRTC connection, TURN servers to fall back on, if the server hands them out.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<IceServer>>", optional))]
        ice_servers: Vec<IceServer>,
    },
    Error {
        code: Error,
    },
}

/// A STUN or TURN server, as WebRTC takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub credential: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(rename = "RelayError"))]
#[serde(rename_all = "snake_case")]
pub enum Error {
    #[error("the relay speaks another protocol version; update fsend")]
    Version,
    #[error("no session with this code")]
    NotFound,
    #[error("the code expired")]
    Expired,
    #[error("the two sides have no connection type in common; update fsend on both sides")]
    NoCommonTransport,
    #[error("the other side left")]
    PeerLeft,
    #[error("the relay is busy; try again later")]
    Busy,
    #[error("nobody is serving this code right now")]
    NotServing,
    #[error("the sender has as many receivers as it takes; try again later")]
    SenderBusy,
    #[error("the code is now served from somewhere else")]
    Replaced,
    #[error("the relay refused a message")]
    Protocol,
}
