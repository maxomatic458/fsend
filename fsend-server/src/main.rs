use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;

use axum::http::{HeaderName, header::InvalidHeaderName};
use clap::Parser;
use fsend_server::{Config, DAILY_PER_IP, DEFAULT_BUDGET_GB, GB, LIVE_PER_IP, TurnConfig};
use tokio::net::TcpListener;
use tracing::info;

const DEFAULT_BIND: &str = "0.0.0.0:3001";
const CLOUDFLARE_IP_HEADER: &str = "cf-connecting-ip";

#[derive(Parser)]
#[command(name = "fsend-server")]
#[command(about = "The fsend server: pairs peers and counts the bytes they transfer")]
struct Args {
    /// Address to listen on.
    #[arg(default_value = DEFAULT_BIND)]
    bind: SocketAddr,

    /// Sessions open at once. More are answered with `busy`.
    #[arg(long, default_value_t = Config::default().max_sessions)]
    max_sessions: usize,

    /// Connections open at once from one address.
    #[arg(long, default_value_t = Config::default().connections_per_ip)]
    connections_per_ip: usize,

    /// Sessions one address may create or join per minute.
    #[arg(long, default_value_t = Config::default().sessions_per_minute)]
    sessions_per_minute: u32,

    /// Header with the client's address, as Cloudflare sets it. Empty to use
    /// the connection's own when the server is reached directly.
    #[arg(long, default_value = CLOUDFLARE_IP_HEADER, value_parser = ip_header)]
    ip_header: std::option::Option<HeaderName>,

    /// SQLite database for transfer stats, created if missing. None are kept without one.
    #[arg(long)]
    database: Option<PathBuf>,

    /// Cloudflare TURN key id. TURN is handed out only with all four Cloudflare settings.
    #[arg(long, env = "CF_TURN_TOKEN_ID")]
    turn_key_id: Option<String>,

    /// Cloudflare TURN key API token.
    #[arg(long, env = "CF_TURN_API_TOKEN", hide_env_values = true)]
    turn_key_token: Option<String>,

    /// Cloudflare account id.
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

fn ip_header(input: &str) -> Result<Option<HeaderName>, InvalidHeaderName> {
    (!input.is_empty())
        .then(|| HeaderName::try_from(input))
        .transpose()
}

/// TURN from all four Cloudflare settings, or none without any.
fn turn(args: &Args) -> io::Result<Option<TurnConfig>> {
    let settings = (
        &args.turn_key_id,
        &args.turn_key_token,
        &args.cf_account_id,
        &args.cf_analytics_token,
    );
    match settings {
        (Some(key_id), Some(key_token), Some(account_id), Some(analytics_token)) => {
            Ok(Some(TurnConfig {
                budget_bytes: args.turn_budget_gb.saturating_mul(GB),
                live_per_ip: args.turn_live_per_ip,
                daily_per_ip: args.turn_daily_per_ip,
                ..TurnConfig::new(
                    key_id.clone(),
                    key_token.clone(),
                    account_id.clone(),
                    analytics_token.clone(),
                )
            }))
        }
        (None, None, None, None) => Ok(None),
        _ => Err(io::Error::other(
            "TURN needs the key id, its token, the account id and the analytics token",
        )),
    }
}

#[tokio::main]
async fn main() -> io::Result<()> {
    tracing_subscriber::fmt::init();

    let args = Args::parse();
    let config = Config {
        max_sessions: args.max_sessions,
        connections_per_ip: args.connections_per_ip,
        sessions_per_minute: args.sessions_per_minute,
        ip_header: args.ip_header.clone(),
        database: args.database.clone(),
        turn: turn(&args)?,
        ..Config::default()
    };

    let listener = TcpListener::bind(args.bind).await?;
    info!(addr = %listener.local_addr()?, turn = config.turn.is_some(), "listening");

    fsend_server::serve(listener, config).await
}
