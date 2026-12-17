mod limits;
mod relay;
mod stats;
mod turn;

use std::{io, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use axum::{http::HeaderName, routing::get};
use fsend_proto::relay::SERVE_TIME;
use tokio::net::TcpListener;

use crate::stats::Stats;

pub use crate::turn::{DAILY_PER_IP, DEFAULT_BUDGET_GB, GB, LIVE_PER_IP, TurnConfig};

const HEALTH_PATH: &str = "/health";
/// Random bytes in each token handed to clients.
const TOKEN_BYTES: usize = 16;

#[derive(Debug, Clone)]
pub struct Config {
    /// How long a session waits for its receiver.
    pub session_ttl: Duration,
    /// How long the two sides may signal after the join, the receiver's decision included.
    pub pair_timeout: Duration,
    /// Sessions open at once, waiting or pairing.
    pub max_sessions: usize,
    pub ping_interval: Duration,
    /// Connections open at once from one address.
    pub connections_per_ip: usize,
    /// Sessions one address may create or join per minute, all at once if it likes.
    pub sessions_per_minute: u32,
    /// The header a proxy in front sets to the client's address.
    pub ip_header: Option<HeaderName>,
    /// The SQLite database for transfer stats.
    pub database: Option<PathBuf>,
    /// How long a receiver may take to report its transfer after pairing.
    pub stats_token_ttl: Duration,
    /// How long one connection may serve a code.
    pub serve_ttl: Duration,
    /// How long a receiver of a served code waits for its server to attach.
    pub attach_timeout: Duration,
    /// TURN for WebRTC pairings, none without it.
    pub turn: Option<TurnConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            session_ttl: Duration::from_secs(5 * 60),
            pair_timeout: Duration::from_secs(10 * 60),
            max_sessions: 10_000,
            ping_interval: Duration::from_secs(20),
            connections_per_ip: 32,
            sessions_per_minute: 30,
            ip_header: None,
            database: None,
            stats_token_ttl: Duration::from_secs(48 * 60 * 60),
            serve_ttl: SERVE_TIME,
            attach_timeout: Duration::from_secs(10),
            turn: None,
        }
    }
}

pub async fn serve(listener: TcpListener, config: Config) -> io::Result<()> {
    let stats = match &config.database {
        Some(path) => Some(Arc::new(Stats::open(path, config.stats_token_ttl).await?)),
        None => None,
    };

    let mut router =
        relay::router(config, stats.clone()).route(HEALTH_PATH, get(|| async { "ok" }));
    if let Some(stats) = stats {
        router = router.merge(stats::router(stats));
    }

    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// A random token in hex.
/// # PANICS: if the system random number generator is unavailable.
fn random_token() -> String {
    let mut bytes = [0; TOKEN_BYTES];
    getrandom::fill(&mut bytes).expect("the system random number generator is unavailable");

    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
