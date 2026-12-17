use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::post,
};
use fsend_server::{Config, TurnConfig};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};

mod support;
use support::{Client, ip_header, join, join_served, owner, start};

const POLL: Duration = Duration::from_millis(50);
const BUDGET: u64 = 1_000_000;
const KEY_ID: &str = "key";
const ACCOUNT_ID: &str = "account";
const GRAPHQL_PATH: &str = "/graphql";
/// How long the server may take to poll the usage `count` times.
const POLLS_TIMEOUT: Duration = Duration::from_secs(10);

/// Cloudflare's TURN and analytics APIs, as far as the server uses them.
#[derive(Default)]
struct Cloudflare {
    generated: AtomicUsize,
    revoked: Mutex<Vec<String>>,
    usage: AtomicU64,
    /// Added to the usage on each reading.
    usage_step: AtomicU64,
    polls: AtomicUsize,
    usage_fails: AtomicBool,
    generate_fails: AtomicBool,
}

impl Cloudflare {
    async fn start() -> (Arc<Self>, SocketAddr) {
        let cloudflare = Arc::new(Self::default());
        let router = Router::new()
            .route(
                "/turn/keys/{key}/credentials/generate-ice-servers",
                post(generate),
            )
            .route(
                "/turn/keys/{key}/credentials/{username}/revoke",
                post(revoke),
            )
            .route(GRAPHQL_PATH, post(usage))
            .with_state(cloudflare.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });

        (cloudflare, addr)
    }

    fn revoked(&self) -> Vec<String> {
        self.revoked.lock().unwrap().clone()
    }

    /// Waits until the server acted on `count` more usage readings. It asks for
    /// the next reading only once it acted on the last.
    /// # PANICS: if the server stops polling.
    async fn polled(&self, count: usize) {
        let until = self.polls.load(Ordering::SeqCst) + count + 1;
        let waiting = async {
            while self.polls.load(Ordering::SeqCst) < until {
                sleep(POLL / 5).await;
            }
        };
        timeout(POLLS_TIMEOUT, waiting)
            .await
            .expect("the server should keep polling");
    }
}

async fn generate(
    State(cloudflare): State<Arc<Cloudflare>>,
    Path(key): Path<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    assert_eq!(key, KEY_ID);
    assert!(body["ttl"].is_u64(), "{body}");
    if cloudflare.generate_fails.load(Ordering::SeqCst) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({})));
    }

    let n = cloudflare.generated.fetch_add(1, Ordering::SeqCst) + 1;
    let servers = json!({"iceServers": [
        {"urls": ["stun:stun.test:3478"]},
        {"urls": ["turn:turn.test:3478?transport=udp"], "username": format!("user-{n}"), "credential": "secret"},
    ]});

    (StatusCode::CREATED, Json(servers))
}

async fn revoke(
    State(cloudflare): State<Arc<Cloudflare>>,
    Path((_, username)): Path<(String, String)>,
) -> StatusCode {
    cloudflare.revoked.lock().unwrap().push(username);
    StatusCode::NO_CONTENT
}

async fn usage(
    State(cloudflare): State<Arc<Cloudflare>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    assert_eq!(body["variables"]["account"], ACCOUNT_ID);
    cloudflare.polls.fetch_add(1, Ordering::SeqCst);
    if cloudflare.usage_fails.load(Ordering::SeqCst) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({})));
    }

    let step = cloudflare.usage_step.load(Ordering::SeqCst);
    let egress = cloudflare.usage.fetch_add(step, Ordering::SeqCst) + step;
    let data = json!({"data": {"viewer": {"accounts": [
        {"callsTurnUsageAdaptiveGroups": [{"sum": {"egressBytes": egress}}]}
    ]}}, "errors": null});

    (StatusCode::OK, Json(data))
}

/// The relay URL of a server handing out TURN with `turn`, proxied.
async fn start_with(turn: TurnConfig) -> String {
    start(Config {
        ip_header: ip_header(),
        turn: Some(turn),
        ..Config::default()
    })
    .await
}

/// A server handing out TURN from the fake at `addr`, with limits changed by `limit`.
async fn server(addr: SocketAddr, limit: impl FnOnce(&mut TurnConfig)) -> String {
    let mut turn = TurnConfig {
        budget_bytes: BUDGET,
        poll_interval: POLL,
        turn_api: format!("http://{addr}"),
        graphql_api: format!("http://{addr}{GRAPHQL_PATH}"),
        ..TurnConfig::new(
            KEY_ID.into(),
            "token".into(),
            ACCOUNT_ID.into(),
            "token".into(),
        )
    };
    limit(&mut turn);

    start_with(turn).await
}

/// Pairs a sender at `from` with a receiver at `to`. Returns both `paired` messages.
async fn pair(url: &str, from: &str, to: &str, transports: &[&str]) -> (Value, Value) {
    let mut sender = Client::connect_as(url, from).await;
    let nameplate = sender.create_session(transports).await;
    let mut receiver = Client::connect_as(url, to).await;
    receiver.send(join(&nameplate, transports)).await;

    (sender.recv().await, receiver.recv().await)
}

/// The TURN username handed to a side, if any.
fn username(paired: &Value) -> Option<&str> {
    assert_eq!(paired["type"], "paired", "{paired}");
    paired["ice_servers"]
        .as_array()?
        .iter()
        .find_map(|s| s["username"].as_str())
}

#[tokio::test]
async fn webrtc_pairings_get_turn_servers_to_share() {
    let (cloudflare, addr) = Cloudflare::start().await;
    let url = server(addr, |_| {}).await;
    cloudflare.polled(1).await;

    let (sender, receiver) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    assert_eq!(sender, receiver);
    assert_eq!(username(&sender), Some("user-1"));
    assert_eq!(
        sender["ice_servers"][1]["urls"],
        json!(["turn:turn.test:3478?transport=udp"])
    );

    // iroh needs no TURN.
    let (sender, receiver) = pair(&url, "10.0.0.1", "10.0.0.2", &["iroh", "webrtc"]).await;
    assert_eq!(sender, json!({"type": "paired", "transport": "iroh"}));
    assert_eq!(sender, receiver);
    assert_eq!(cloudflare.generated.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn each_receiver_of_a_served_code_gets_credentials_of_its_own() {
    let (cloudflare, addr) = Cloudflare::start().await;
    let url = server(addr, |_| {}).await;
    cloudflare.polled(1).await;

    let server_ip = "10.0.0.1";
    let mut server = Client::connect_as(&url, server_ip).await;
    let nameplate = server.serve_code(&owner().0, &["webrtc"]).await;
    let mut names = vec![];
    for receiver_ip in ["10.0.0.2", "10.0.0.3"] {
        let mut receiver = Client::connect_as(&url, receiver_ip).await;
        let mut attached = Client::connect_as(&url, server_ip).await;
        let (theirs, ours) =
            join_served(&mut server, &nameplate, &mut receiver, &mut attached).await;
        assert_eq!(theirs, ours);
        names.push(username(&theirs).unwrap().to_owned());
    }

    assert_eq!(names, ["user-1", "user-2"]);
}

#[tokio::test]
async fn an_address_gets_only_so_many_credentials_alive() {
    let (cloudflare, addr) = Cloudflare::start().await;
    let url = server(addr, |turn| turn.live_per_ip = 2).await;
    cloudflare.polled(1).await;

    for (to, expected) in [("10.0.1.1", true), ("10.0.1.2", true), ("10.0.1.3", false)] {
        let (sender, receiver) = pair(&url, "10.0.0.1", to, &["webrtc"]).await;
        assert_eq!(username(&sender).is_some(), expected, "to {to}");
        assert_eq!(sender, receiver);
    }

    // The receivers' side counts too.
    let (sender, _) = pair(&url, "10.0.0.2", "10.0.1.1", &["webrtc"]).await;
    assert!(username(&sender).is_some());
    let (sender, _) = pair(&url, "10.0.0.3", "10.0.1.1", &["webrtc"]).await;
    assert_eq!(username(&sender), None);
    let (sender, _) = pair(&url, "10.0.0.4", "10.0.0.5", &["webrtc"]).await;
    assert!(username(&sender).is_some());
}

#[tokio::test]
async fn an_address_gets_only_so_many_credentials_a_day() {
    let (cloudflare, addr) = Cloudflare::start().await;
    let url = server(addr, |turn| {
        turn.daily_per_ip = 2;
        // Expired at once, so only the daily limit holds.
        turn.credential_ttl = Duration::ZERO;
    })
    .await;
    cloudflare.polled(1).await;

    for (n, expected) in [(1, true), (2, true), (3, false)] {
        let (sender, _) = pair(&url, "10.0.0.1", &format!("10.0.1.{n}"), &["webrtc"]).await;
        assert_eq!(username(&sender).is_some(), expected, "pairing {n}");
    }
}

#[tokio::test]
async fn only_so_many_credentials_are_alive_at_once() {
    let (cloudflare, addr) = Cloudflare::start().await;
    let url = server(addr, |turn| turn.max_live = 1).await;
    cloudflare.polled(1).await;

    let (first, _) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    let (second, _) = pair(&url, "10.0.0.3", "10.0.0.4", &["webrtc"]).await;
    assert!(username(&first).is_some());
    assert_eq!(username(&second), None);
}

#[tokio::test]
async fn reaching_the_budget_revokes_every_credential_alive() {
    let (cloudflare, addr) = Cloudflare::start().await;
    let url = server(addr, |_| {}).await;
    cloudflare.polled(1).await;
    let (first, _) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    let (second, _) = pair(&url, "10.0.0.3", "10.0.0.4", &["webrtc"]).await;
    assert!(username(&first).is_some() && username(&second).is_some());

    cloudflare.usage.store(BUDGET, Ordering::SeqCst);
    cloudflare.polled(1).await;
    let mut revoked = cloudflare.revoked();
    revoked.sort();
    assert_eq!(revoked, ["user-1", "user-2"]);
    let (sender, receiver) = pair(&url, "10.0.0.5", "10.0.0.6", &["webrtc"]).await;
    assert_eq!(sender, json!({"type": "paired", "transport": "webrtc"}));
    assert_eq!(sender, receiver);

    // Within budget again, as old usage leaves the window.
    cloudflare.usage.store(0, Ordering::SeqCst);
    cloudflare.polled(1).await;
    let (sender, _) = pair(&url, "10.0.0.5", "10.0.0.6", &["webrtc"]).await;
    assert!(username(&sender).is_some());
    assert_eq!(cloudflare.revoked().len(), 2, "revoked once");
}

#[tokio::test]
async fn usage_rising_towards_the_budget_stops_turn_early() {
    let (cloudflare, addr) = Cloudflare::start().await;
    let url = server(addr, |_| {}).await;
    cloudflare.polled(1).await;
    let (first, _) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    assert_eq!(username(&first), Some("user-1"));

    // Far below the budget, but rising so fast it would be gone before later readings could stop it.
    cloudflare.usage_step.store(BUDGET / 100, Ordering::SeqCst);
    cloudflare.polled(1).await;
    assert_eq!(cloudflare.revoked(), ["user-1"]);
    let (sender, _) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    assert_eq!(username(&sender), None);

    // Steady usage below the budget opens it again.
    cloudflare.usage_step.store(0, Ordering::SeqCst);
    cloudflare.polled(1).await;
    let (sender, _) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    assert!(username(&sender).is_some());
}

#[tokio::test]
async fn without_usage_readings_nothing_is_issued() {
    let (cloudflare, addr) = Cloudflare::start().await;
    cloudflare.usage_fails.store(true, Ordering::SeqCst);
    let url = server(addr, |_| {}).await;
    cloudflare.polled(1).await;
    let (sender, _) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    assert_eq!(username(&sender), None);

    cloudflare.usage_fails.store(false, Ordering::SeqCst);
    cloudflare.polled(1).await;
    let (sender, _) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    assert!(username(&sender).is_some());

    // One failed reading is let pass, not more.
    cloudflare.usage_fails.store(true, Ordering::SeqCst);
    cloudflare.polled(3).await;
    let (sender, _) = pair(&url, "10.0.0.3", "10.0.0.4", &["webrtc"]).await;
    assert_eq!(username(&sender), None);
}

#[tokio::test]
async fn a_failed_credential_request_still_pairs() {
    let (cloudflare, addr) = Cloudflare::start().await;
    cloudflare.generate_fails.store(true, Ordering::SeqCst);
    let url = server(addr, |turn| turn.live_per_ip = 1).await;
    cloudflare.polled(1).await;
    let (sender, receiver) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    assert_eq!(sender, json!({"type": "paired", "transport": "webrtc"}));
    assert_eq!(sender, receiver);

    // The failure took nothing from the address.
    cloudflare.generate_fails.store(false, Ordering::SeqCst);
    let (sender, _) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
    assert!(username(&sender).is_some());
}

/// Against Cloudflare, with the four settings in the environment as in `.env`.
#[tokio::test]
#[ignore = "Cloudflare: set -a; . ./.env; cargo test -p fsend-server --test turn -- --ignored"]
async fn cloudflare_hands_out_turn_within_budget() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let url = start_with(TurnConfig::new(
        env("CF_TURN_TOKEN_ID"),
        env("CF_TURN_API_TOKEN"),
        env("CF_ACCOUNT_ID"),
        env("CF_ANALYTICS_TOKEN"),
    ))
    .await;
    // Handed out once the first usage reading is in.
    let mut tries = 0;
    let paired = loop {
        let (sender, receiver) = pair(&url, "10.0.0.1", "10.0.0.2", &["webrtc"]).await;
        if username(&sender).is_some() {
            assert_eq!(sender, receiver);
            break sender;
        }

        tries += 1;
        assert!(tries < 20, "no TURN servers, see the server's log");
        sleep(Duration::from_secs(1)).await;
    };
    let urls = paired["ice_servers"].to_string();
    assert!(urls.contains("turn:turn.cloudflare.com"), "{urls}");
}
