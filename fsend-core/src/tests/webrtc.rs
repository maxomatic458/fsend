use std::pin::Pin;

use super::*;
use crate::transfer::test_support::{Peers, transport_suite};

fn local_config() -> WebRtcConfig {
    WebRtcConfig {
        stun_servers: vec![],
        turn_servers: vec![],
        relay_only: false,
        bind_addrs: vec!["127.0.0.1:0".parse().unwrap()],
        loopback: true,
        ice_timeouts: Some((
            Duration::from_secs(1),
            Duration::from_secs(3),
            Duration::from_millis(500),
        )),
    }
}

async fn connected_pair() -> (WebRtcTransfer, WebRtcTransfer) {
    connected_pair_with(&local_config()).await
}

async fn connected_pair_with(config: &WebRtcConfig) -> (WebRtcTransfer, WebRtcTransfer) {
    let (mut offerer, offer) = WebRtcTransfer::create_offerer_with(config).await.unwrap();
    let (mut answerer, answer) = WebRtcTransfer::create_answerer_with(&offer, config)
        .await
        .unwrap();
    offerer.set_answer(&answer).await.unwrap();
    let (a, b) = tokio::join!(offerer.wait_connected(), answerer.wait_connected());
    a.unwrap();
    b.unwrap();
    (offerer, answerer)
}

fn pair() -> Pin<Box<dyn Future<Output = Peers> + Send>> {
    Box::pin(peers(connected_pair()))
}

async fn peers(connected: impl Future<Output = (WebRtcTransfer, WebRtcTransfer)>) -> Peers {
    {
        let (sender, receiver) = connected.await;
        // A local close produces no events, so the link is marked gone.
        let abort = |pc: Arc<dyn PeerConnection>,
                     link_tx: Arc<watch::Sender<LinkState>>|
         -> Box<dyn Fn() + Send + Sync> {
            Box::new(move || {
                mark_closed(&link_tx, "test: plug pulled");
                let pc = pc.clone();
                tokio::spawn(async move {
                    let _ = pc.close().await;
                });
            })
        };
        Peers {
            abort_sender: abort(sender.pc.clone(), sender.link_tx.clone()),
            abort_receiver: abort(receiver.pc.clone(), receiver.link_tx.clone()),
            sender: Box::new(sender),
            receiver: Box::new(receiver),
        }
    }
}

// The transfer suite runs in full over memory; these depend on the transport.
transport_suite!(
    sends_a_file_larger_than_the_buffers,
    sends_a_directory_tree,
    interrupted_by_the_receiver_then_resumed,
    interrupted_by_the_sender_then_resumed,
    cancelled_by_the_receiver_then_resumed,
    cancelled_by_the_sender_then_resumed,
    a_file_changed_after_hashing_fails_verification,
    a_file_that_vanishes_fails_both_sides,
    messages_survive_the_wire,
    a_closed_peer_fails_the_control_stream,
);

#[tokio::test(flavor = "multi_thread")]
#[ignore = "timing: cargo test --release -p fsend-core -- --ignored --nocapture"]
async fn throughput() {
    crate::transfer::test_support::suite::throughput(pair).await
}

#[test]
fn default_config_uses_the_public_stun_servers() {
    let config = WebRtcConfig::default();
    assert_eq!(config.stun_servers, DEFAULT_STUN_SERVERS);
    assert_eq!(config.bind_addrs, DEFAULT_BIND_ADDRS);
    assert!(!config.loopback);
    assert!(config.ice_timeouts.is_none());
    assert!(config.turn_servers.is_empty() && !config.relay_only);
}

#[test]
fn only_turn_over_udp_is_used() {
    let urls = [
        ("stun:stun.cloudflare.com:3478", true),
        ("turn:turn.cloudflare.com:3478?transport=udp", true),
        ("turn:turn.cloudflare.com:3478", true),
        ("turn:turn.cloudflare.com:3478?transport=tcp", false),
        ("turns:turn.cloudflare.com:5349?transport=tcp", false),
    ];
    for (url, expected) in urls {
        assert_eq!(usable(url), expected, "{url}");
    }
}

#[tokio::test]
async fn turn_servers_are_offered_alongside_stun() {
    let config = WebRtcConfig {
        turn_servers: vec![IceServer {
            urls: vec![
                "turn:127.0.0.1:3478?transport=udp".into(),
                "turns:127.0.0.1:5349?transport=tcp".into(),
            ],
            username: Some("user".into()),
            credential: Some("secret".into()),
        }],
        ..local_config()
    };
    let (offerer, _) = WebRtcTransfer::create_offerer_with(&config).await.unwrap();
    let configuration = offerer.pc.get_configuration().await;
    let servers = configuration.ice_servers();
    assert_eq!(servers.len(), 1, "no empty STUN entry");
    assert_eq!(servers[0].urls, ["turn:127.0.0.1:3478?transport=udp"]);
    assert_eq!(
        (servers[0].username.as_str(), servers[0].credential.as_str()),
        ("user", "secret")
    );
}

/// Against Cloudflare with the TURN key in the environment, as in `.env`.
mod cloudflare {
    use super::*;

    const KEY_ID: &str = "CF_TURN_TOKEN_ID";
    const KEY_TOKEN: &str = "CF_TURN_API_TOKEN";
    const API: &str = "https://rtc.live.cloudflare.com/v1/turn/keys";
    /// Seconds the test credentials last.
    const TTL: u64 = 10 * 60;
    /// For Cloudflare to drop a revoked connection.
    const REVOKED_WITHIN: Duration = Duration::from_secs(120);

    fn env(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
    }

    fn http() -> reqwest::Client {
        let _ = rustls::crypto::ring::default_provider().install_default();
        reqwest::Client::new()
    }

    /// Fresh TURN credentials.
    async fn turn() -> IceServer {
        let generated: serde_json::Value = http()
            .post(format!(
                "{API}/{}/credentials/generate-ice-servers",
                env(KEY_ID)
            ))
            .bearer_auth(env(KEY_TOKEN))
            .json(&serde_json::json!({ "ttl": TTL }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let servers: Vec<IceServer> =
            serde_json::from_value(generated["iceServers"].clone()).unwrap();
        (servers.into_iter())
            .find(|server| server.username.is_some())
            .expect("TURN credentials")
    }

    async fn revoke(server: &IceServer) {
        let username = server.username.as_deref().unwrap();
        http()
            .post(format!(
                "{API}/{}/credentials/{username}/revoke",
                env(KEY_ID)
            ))
            .bearer_auth(env(KEY_TOKEN))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }

    /// Only through Cloudflare, with the public STUN servers left out.
    fn relayed(turn: IceServer) -> WebRtcConfig {
        WebRtcConfig {
            stun_servers: vec![],
            turn_servers: vec![turn],
            relay_only: true,
            ..WebRtcConfig::default()
        }
    }

    fn relayed_pair() -> Pin<Box<dyn Future<Output = Peers> + Send>> {
        Box::pin(async {
            let config = relayed(turn().await);
            peers(connected_pair_with(&config)).await
        })
    }

    #[tokio::test]
    #[ignore = "Cloudflare: set -a; . ./.env; cargo test -p fsend-core cloudflare -- --ignored"]
    async fn relays_a_transfer() {
        let (mut sender, mut receiver) = connected_pair_with(&relayed(turn().await)).await;
        assert_eq!(sender.connection_kind().await, ConnectionKind::Relay);
        assert_eq!(receiver.connection_kind().await, ConnectionKind::Relay);
        sender.close(true).await;
        receiver.close(true).await;
        crate::transfer::test_support::suite::sends_a_directory_tree(relayed_pair).await;
    }

    #[tokio::test]
    #[ignore = "Cloudflare: set -a; . ./.env; cargo test -p fsend-core cloudflare -- --ignored"]
    async fn revoking_ends_a_relayed_connection() {
        let turn = turn().await;
        let (mut sender, mut receiver) = connected_pair_with(&relayed(turn.clone())).await;
        assert_eq!(sender.connection_kind().await, ConnectionKind::Relay);
        revoke(&turn).await;
        let started = tokio::time::Instant::now();
        tokio::time::timeout(REVOKED_WITHIN, sender.closed())
            .await
            .expect("Cloudflare must drop a revoked connection")
            .unwrap();
        eprintln!("dropped {:?} after revoking", started.elapsed());
        receiver.close(false).await;
    }
}

#[tokio::test]
async fn a_lost_link_fails_the_streams_instead_of_hanging() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut sender, mut receiver) = connected_pair().await;
    assert_eq!(*sender.link.borrow(), LinkState::Connected);
    assert_eq!(sender.connection_kind().await, ConnectionKind::Direct);
    let mut data = sender.data().await.unwrap();

    // The receiver hanging up reaches the sender as a lost connection.
    receiver.close(false).await;
    assert!(matches!(&*receiver.link.borrow(), LinkState::Closed(_)));
    tokio::time::timeout(Duration::from_secs(10), sender.closed())
        .await
        .expect("the sender must notice the close")
        .unwrap();

    // Which makes any further write or read an error rather than a hang.
    let result = async {
        data.write_all(b"more").await?;
        data.flush().await
    }
    .await;
    assert!(
        matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted),
        "{result:?}"
    );
    let mut buf = [0u8; 8];
    let result = data.read(&mut buf).await;
    assert!(
        matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted),
        "{result:?}"
    );
    sender.close(false).await;
}

#[tokio::test]
async fn peers_may_send_large_messages() {
    let (mut sender, mut receiver) = connected_pair().await;
    // Between two of us, the negotiated limit is what each one takes.
    let sctp = sender.pc.sctp().await.unwrap();
    assert_eq!(
        sctp.max_message_size().await.unwrap(),
        MAX_INCOMING_MESSAGE_BYTES
    );
    sender.close(true).await;
    receiver.close(true).await;
}

#[tokio::test]
async fn writes_are_split_into_channel_sized_messages() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut sender, mut receiver) = connected_pair().await;
    let mut out = sender.data().await.unwrap();
    let mut inp = receiver.data().await.unwrap();

    // More than one message
    let payload: Vec<u8> = (0..5 * MAX_MESSAGE_BYTES + 17).map(|i| i as u8).collect();
    let write = async {
        out.write_all(&payload).await.unwrap();
        out.flush().await.unwrap();
    };
    let read = async {
        let mut got = vec![0u8; payload.len()];
        inp.read_exact(&mut got).await.unwrap();
        got
    };
    let ((), got) = tokio::join!(write, read);
    assert_eq!(got, payload);

    sender.close(true).await;
    receiver.close(true).await;
}
