use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;

use axum::http::HeaderName;
use clap::Parser;
use fsend_server::{Config, DAILY_PER_IP, DEFAULT_BUDGET_GB, GB, LIVE_PER_IP, TurnConfig};
use tokio::net::TcpListener;
use tracing::info;

#[derive(Parser)]
#[command(name = "fsend-server")]
#[command(about = "The fsend server: pairs peers and counts the bytes they transfer")]
struct Args {
    #[arg(default_value = "0.0.0.0:3001")]
    bind: SocketAddr,

    /// Sessions open at once; more are answered with `busy`.
    #[arg(long, default_value_t = Config::default().max_sessions)]
    max_sessions: usize,

    /// Connections open at once from one address.
    #[arg(long, default_value_t = Config::default().connections_per_ip)]
    connections_per_ip: usize,

    /// Sessions one address may create or join per minute.
    #[arg(long, default_value_t = Config::default().sessions_per_minute)]
    sessions_per_minute: u32,

    /// Header with the client's address, as Cloudflare sets it; empty to use
    /// the connection's own when the server is reached directly.
    #[arg(long, default_value = "cf-connecting-ip")]
    ip_header: String,

    /// SQLite database for transfer stats, created if missing; none are kept without one.
    #[arg(long)]
    database: Option<PathBuf>,

    /// Cloudflare TURN key id. TURN is handed out only with all four Cloudflare settings.
    #[arg(long, env = "CF_TURN_TOKEN_ID")]
    turn_key_id: Option<String>,

    /// Cloudflare TURN key API token.
    #[arg(long, env = "CF_TURN_API_TOKEN", hide_env_values = true)]
    turn_key_token: Option<String>,

    #[arg(long, env = "CF_ACCOUNT_ID")]
    cf_account_id: Option<String>,

    /// Cloudflare API token with Account Analytics read access, to keep TURN within budget.
    #[arg(long, env = "CF_ANALYTICS_TOKEN", hide_env_values = true)]
    cf_analytics_token: Option<String>,

    /// TURN egress in GB allowed in any 31 days.
    #[arg(long, default_value_t = DEFAULT_BUDGET_GB)]
    turn_budget_gb: u64,

    /// TURN credentials alive at once for one address.
    #[arg(long, default_value_t = LIVE_PER_IP)]
    turn_live_per_ip: usize,

    /// TURN credentials one address gets a day.
    #[arg(long, default_value_t = DAILY_PER_IP)]
    turn_daily_per_ip: usize,
}

#[tokio::main]
async fn main() -> io::Result<()> {
    tracing_subscriber::fmt::init();

    let args = Args::parse();
    let listener = TcpListener::bind(args.bind).await?;
    info!("listening on {}", args.bind);
    let ip_header = (!args.ip_header.is_empty())
        .then(|| HeaderName::try_from(args.ip_header))
        .transpose()
        .map_err(io::Error::other)?;
    let turn = match (
        args.turn_key_id,
        args.turn_key_token,
        args.cf_account_id,
        args.cf_analytics_token,
    ) {
        (Some(key_id), Some(key_token), Some(account_id), Some(analytics_token)) => {
            let turn = TurnConfig::new(key_id, key_token, account_id, analytics_token);
            Some(TurnConfig {
                budget_bytes: args.turn_budget_gb * GB,
                live_per_ip: args.turn_live_per_ip,
                daily_per_ip: args.turn_daily_per_ip,
                ..turn
            })
        }
        (None, None, None, None) => None,
        _ => {
            return Err(io::Error::other(
                "TURN needs the key id, its token, the account id and the analytics token",
            ));
        }
    };
    info!(turn = turn.is_some(), "starting");
    let config = Config {
        max_sessions: args.max_sessions,
        connections_per_ip: args.connections_per_ip,
        sessions_per_minute: args.sessions_per_minute,
        ip_header,
        database: args.database,
        turn,
        ..Config::default()
    };
    fsend_server::serve(listener, config).await
}
