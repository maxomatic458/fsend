use std::{
    collections::{HashMap, VecDeque},
    fmt,
    net::IpAddr,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use fsend_proto::relay::IceServer;
use futures_util::{StreamExt, stream};
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::time::{Instant, MissedTickBehavior};
use tracing::{info, warn};

const TURN_API: &str = "https://rtc.live.cloudflare.com/v1";
const GRAPHQL_API: &str = "https://api.cloudflare.com/client/v4/graphql";
pub const GB: u64 = 1_000_000_000;
/// Of the 1000 GB Cloudflare gives each month, the rest covers usage it reports late.
pub const DEFAULT_BUDGET_GB: u64 = 900;

/// For each call to Cloudflare, which a pairing may wait on.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
/// How late Cloudflare's usage numbers may be.
const ANALYTICS_DELAY: Duration = Duration::from_secs(30);
/// How long Cloudflare takes to drop a revoked connection, measured at under two minutes.
const REVOKE_DELAY: Duration = Duration::from_secs(2 * 60);
/// Every billing cycle fits in this many days, so keeping each such window
/// under the budget keeps every cycle under it.
const WINDOW_DAYS: i64 = 31;
/// Issues per address are remembered for a day.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Revocations sent at once.
const REVOKING: usize = 16;
const CREDENTIAL_TTL: Duration = Duration::from_secs(4 * 60 * 60);
pub const LIVE_PER_IP: usize = 8;
pub const DAILY_PER_IP: usize = 50;
const MAX_LIVE: usize = 1000;
const POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);

const USAGE_QUERY: &str = "query ($account: string!, $since: Date!) {
    viewer {
        accounts(filter: {accountTag: $account}) {
            callsTurnUsageAdaptiveGroups(filter: {date_geq: $since}, limit: 1) {
                sum { egressBytes }
            }
        }
    }
}";

/// Cloudflare TURN, handed out to WebRTC pairings while its egress stays within budget.
#[derive(Clone)]
pub struct TurnConfig {
    pub key_id: String,
    pub key_token: String,
    pub account_id: String,
    /// An API token with Account Analytics read access.
    pub analytics_token: String,
    /// Egress TURN may use in any 31 days, across the account.
    pub budget_bytes: u64,
    /// Also how long a relayed connection may last.
    pub credential_ttl: Duration,
    /// Credentials alive at once for one address.
    pub live_per_ip: usize,
    pub daily_per_ip: usize,
    pub max_live: usize,
    pub poll_interval: Duration,
    pub turn_api: String,
    pub graphql_api: String,
}

impl TurnConfig {
    /// With the default limits.
    pub fn new(
        key_id: String,
        key_token: String,
        account_id: String,
        analytics_token: String,
    ) -> Self {
        Self {
            key_id,
            key_token,
            account_id,
            analytics_token,
            budget_bytes: DEFAULT_BUDGET_GB * GB,
            credential_ttl: CREDENTIAL_TTL,
            live_per_ip: LIVE_PER_IP,
            daily_per_ip: DAILY_PER_IP,
            max_live: MAX_LIVE,
            poll_interval: POLL_INTERVAL,
            turn_api: TURN_API.into(),
            graphql_api: GRAPHQL_API.into(),
        }
    }
}

impl fmt::Debug for TurnConfig {
    /// Leaves the secrets out.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnConfig")
            .field("key_id", &self.key_id)
            .field("account_id", &self.account_id)
            .field("budget_bytes", &self.budget_bytes)
            .field("credential_ttl", &self.credential_ttl)
            .field("live_per_ip", &self.live_per_ip)
            .field("daily_per_ip", &self.daily_per_ip)
            .field("max_live", &self.max_live)
            .field("poll_interval", &self.poll_interval)
            .field("turn_api", &self.turn_api)
            .field("graphql_api", &self.graphql_api)
            .finish_non_exhaustive()
    }
}

pub(crate) struct Turn {
    config: TurnConfig,
    http: reqwest::Client,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    /// Credentials not expired yet.
    live: HashMap<u64, Live>,
    /// When each address got its credentials over the last day, oldest first.
    issued: HashMap<IpAddr, VecDeque<(Instant, u64)>>,
    /// Issuing stops then, unless a usage reading within budget moves it on.
    open_until: Option<Instant>,
}

struct Live {
    expires: Instant,
    /// `None` while Cloudflare makes it.
    username: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Generated {
    ice_servers: Vec<IceServer>,
}

impl State {
    fn prune(&mut self, now: Instant) {
        self.live.retain(|_, live| live.expires > now);
        self.issued.retain(|_, times| {
            while times.front().is_some_and(|(at, _)| *at + DAY <= now) {
                times.pop_front();
            }

            !times.is_empty()
        });
    }

    fn forget(&mut self, id: u64) {
        self.live.remove(&id);
        for times in self.issued.values_mut() {
            times.retain(|(_, issued)| *issued != id);
        }
    }
}

impl Turn {
    /// Starts watching the usage.
    /// # PANICS: if the HTTP client cannot be built.
    pub(crate) fn new(config: TurnConfig) -> Arc<Self> {
        // Deprecated for lacking post-quantum key exchange, kept as for fsend-core.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("the TLS setup is static");

        let turn = Arc::new(Self {
            config,
            http,
            state: Mutex::default(),
        });
        tokio::spawn(turn.clone().watch());

        turn
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// TURN servers for a pairing of `ips`, or none when a limit says no or Cloudflare fails.
    pub(crate) async fn issue(&self, ips: &[IpAddr]) -> Vec<IceServer> {
        let Some(id) = self.reserve(ips) else {
            return vec![];
        };

        match self.generate().await {
            Ok((servers, username)) => {
                match self.state().live.get_mut(&id) {
                    Some(live) => live.username = Some(username),
                    // Revoked as a whole while Cloudflare made it.
                    None => return vec![],
                }

                servers
            }
            Err(error) => {
                warn!(%error, "generating TURN credentials failed");
                self.state().forget(id);
                vec![]
            }
        }
    }

    /// Counts a credential for `ips`, if the budget and limits allow one.
    fn reserve(&self, ips: &[IpAddr]) -> Option<u64> {
        let config = &self.config;
        let now = Instant::now();
        let mut state = self.state();
        state.prune(now);
        if !state.open_until.is_some_and(|until| until > now) || state.live.len() >= config.max_live
        {
            return None;
        }

        let live_since = now.checked_sub(config.credential_ttl);
        let full = ips.iter().any(|ip| {
            let Some(times) = state.issued.get(ip) else {
                return false;
            };
            let live = times
                .iter()
                .filter(|(at, _)| live_since.is_none_or(|since| *at > since))
                .count();
            times.len() >= config.daily_per_ip || live >= config.live_per_ip
        });
        if full {
            return None;
        }

        let id = state.next_id;
        state.next_id += 1;
        let expires = now + config.credential_ttl;
        state.live.insert(
            id,
            Live {
                expires,
                username: None,
            },
        );

        let mut seen = Vec::with_capacity(ips.len());
        for ip in ips {
            if !seen.contains(ip) {
                seen.push(*ip);
                state.issued.entry(*ip).or_default().push_back((now, id));
            }
        }

        Some(id)
    }

    /// New credentials from Cloudflare, and their username.
    async fn generate(&self) -> Result<(Vec<IceServer>, String), String> {
        let config = &self.config;
        let url = format!(
            "{}/turn/keys/{}/credentials/generate-ice-servers",
            config.turn_api, config.key_id
        );
        let body = json!({ "ttl": config.credential_ttl.as_secs() });
        let generated: Generated =
            (self.post(&url, &config.key_token, &body).await).map_err(|e| e.to_string())?;
        let username = generated
            .ice_servers
            .iter()
            .find_map(|server| server.username.clone())
            .ok_or("credentials without a username")?;

        Ok((generated.ice_servers, username))
    }

    /// Reads the usage every poll interval and opens or closes issuing by it.
    async fn watch(self: Arc<Self>) {
        let config = &self.config;
        let mut tick = tokio::time::interval(config.poll_interval);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut last: Option<(Instant, u64)> = None;

        loop {
            tick.tick().await;
            let used = match self.usage().await {
                Ok(used) => used,
                Err(error) => {
                    // Issuing stops once the last good reading is too old.
                    warn!(%error, "reading the TURN usage failed");
                    continue;
                }
            };
            let now = Instant::now();
            // What relayed connections may move before the next reading can stop them.
            let ahead = last.map_or(0.0, |(at, before)| {
                let secs = now.duration_since(at).as_secs_f64();
                let rate = used.saturating_sub(before) as f64 / secs;
                rate * (config.poll_interval + ANALYTICS_DELAY + REVOKE_DELAY).as_secs_f64()
            });

            last = Some((now, used));
            info!(used, budget = config.budget_bytes, "TURN usage");
            if used as f64 + ahead >= config.budget_bytes as f64 {
                self.state().open_until = None;
                self.revoke_all().await;
            } else {
                // One reading may fail before issuing stops.
                self.state().open_until = Some(now + 2 * config.poll_interval);
            }
        }
    }

    /// Egress over the last 31 days, as Cloudflare bills it.
    async fn usage(&self) -> Result<u64, String> {
        #[derive(Deserialize)]
        struct Response {
            data: Option<Data>,
            errors: Option<Vec<Value>>,
        }

        #[derive(Deserialize)]
        struct Data {
            viewer: Viewer,
        }

        #[derive(Deserialize)]
        struct Viewer {
            accounts: Vec<Account>,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Account {
            calls_turn_usage_adaptive_groups: Vec<Group>,
        }

        #[derive(Deserialize)]
        struct Group {
            sum: Sum,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Sum {
            egress_bytes: u64,
        }

        let config = &self.config;
        let since = Timestamp::now()
            .to_zoned_datetime(TimeZone::UTC)
            .date()
            .checked_sub(WINDOW_DAYS.days())
            .map_err(|e| e.to_string())?;
        let body = json!({
            "query": USAGE_QUERY,
            "variables": { "account": config.account_id, "since": since.to_string() },
        });
        let response: Response = (self.post(&config.graphql_api, &config.analytics_token, &body))
            .await
            .map_err(|e| e.to_string())?;
        if let Some(errors) = response.errors.filter(|errors| !errors.is_empty()) {
            return Err(Value::from(errors).to_string());
        }

        let account = response
            .data
            .and_then(|data| data.viewer.accounts.into_iter().next())
            .ok_or("no such account")?;

        Ok(account
            .calls_turn_usage_adaptive_groups
            .iter()
            .map(|group| group.sum.egress_bytes)
            .sum())
    }

    /// Ends every credential still alive.
    async fn revoke_all(&self) {
        let usernames: Vec<String> = {
            let mut state = self.state();
            state
                .live
                .drain()
                .filter_map(|(_, live)| live.username)
                .collect()
        };
        if usernames.is_empty() {
            return;
        }

        warn!(count = usernames.len(), "TURN budget reached, revoking");
        stream::iter(usernames)
            .for_each_concurrent(REVOKING, |username| async move {
                if let Err(error) = self.revoke(&username).await {
                    warn!(%error, "revoking TURN credentials failed");
                }
            })
            .await;
    }

    async fn revoke(&self, username: &str) -> reqwest::Result<()> {
        let config = &self.config;
        let url = format!(
            "{}/turn/keys/{}/credentials/{username}/revoke",
            config.turn_api, config.key_id
        );
        self.http
            .post(url)
            .bearer_auth(&config.key_token)
            .send()
            .await?
            .error_for_status()?;

        Ok(())
    }

    /// Posts `body` to `url` and reads the JSON answer.
    async fn post<T: DeserializeOwned>(
        &self,
        url: &str,
        token: &str,
        body: &Value,
    ) -> reqwest::Result<T> {
        (self
            .http
            .post(url)
            .bearer_auth(token)
            .json(body)
            .send()
            .await?)
            .error_for_status()?
            .json()
            .await
    }
}
