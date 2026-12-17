use std::pin::Pin;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::transfer::test_support::{AbortFn, Peers, transport_suite};

/// To notice a hang-up.
const NOTICE_TIMEOUT: Duration = Duration::from_secs(10);
/// ICE `(disconnected, failed, keep-alive)`, loose enough for a test runtime
/// that stalls on a busy machine.
const ICE_TIMEOUTS: (Duration, Duration, Duration) = (
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_millis(500),
);

fn local_config() -> WebRtcConfig {
    WebRtcConfig {
        stun_servers: vec![],
        turn_servers: vec![],
        relay_only: false,
        bind_addrs: vec!["127.0.0.1:0".parse().unwrap()],
        loopback: true,
        ice_timeouts: Some(ICE_TIMEOUTS),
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
    let (sender, receiver) = connected.await;
    // A local close produces no events, so the link is marked gone.
    let abort = |pc: Arc<dyn PeerConnection>, link_tx: Arc<watch::Sender<LinkState>>| -> AbortFn {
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

// The transfer suite runs in full over memory. These depend on the transport.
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

const STUN: &str = "stun:127.0.0.1:3478";
const TURN_UDP: &str = "turn:127.0.0.1:3478?transport=udp";
const TURN_TCP: &str = "turns:127.0.0.1:5349?transport=tcp";
const TURN_USER: &str = "user";

fn turn(urls: &[&str]) -> IceServer {
    IceServer {
        urls: urls.iter().map(|url| url.to_string()).collect(),
        username: Some(TURN_USER.into()),
        credential: Some("secret".into()),
    }
}

async fn ice_config(config: &WebRtcConfig) -> webrtc::peer_connection::RTCConfiguration {
    let transfer = WebRtcTransfer::new(config, None, None).await.unwrap();

    transfer.pc.get_configuration().await
}

#[tokio::test]
async fn usable_turn_urls_are_offered_alongside_stun() {
    let config = WebRtcConfig {
        stun_servers: vec![STUN.into()],
        turn_servers: vec![turn(&[TURN_UDP, TURN_TCP]), turn(&[TURN_TCP])],
        ..local_config()
    };

    let configuration = ice_config(&config).await;

    let servers: Vec<_> = (configuration.ice_servers().iter())
        .map(|server| (server.urls.clone(), server.username.as_str()))
        .collect();
    let expected = [(vec![STUN.into()], ""), (vec![TURN_UDP.into()], TURN_USER)];
    assert_eq!(servers, expected, "no server left without URLs");
    assert_eq!(
        configuration.ice_transport_policy(),
        RTCIceTransportPolicy::All
    );
}

#[tokio::test]
async fn relay_only_connects_through_turn_alone() {
    let config = WebRtcConfig {
        turn_servers: vec![turn(&[TURN_UDP])],
        relay_only: true,
        ..local_config()
    };

    let configuration = ice_config(&config).await;

    assert_eq!(
        configuration.ice_transport_policy(),
        RTCIceTransportPolicy::Relay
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
        crate::client::use_ring();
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
    let (mut sender, mut receiver) = connected_pair().await;
    assert_eq!(*sender.link.borrow(), LinkState::Connected);
    assert_eq!(sender.connection_kind().await, ConnectionKind::Direct);
    let mut data = sender.data().await.unwrap();

    // The receiver hanging up reaches the sender as a lost connection.
    receiver.close(false).await;
    assert!(matches!(&*receiver.link.borrow(), LinkState::Closed(_)));
    tokio::time::timeout(NOTICE_TIMEOUT, sender.closed())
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
    let (mut sender, mut receiver) = connected_pair().await;
    let mut out = sender.data().await.unwrap();
    let mut inp = receiver.data().await.unwrap();

    // More than the peer takes in one message.
    let len = MAX_INCOMING_MESSAGE_BYTES as usize + 17;
    let payload: Vec<u8> = (0..len).map(|i| i as u8).collect();
    let write = async {
        let first = out.write(&payload).await.unwrap();
        assert_eq!(first, MAX_MESSAGE_BYTES);
        out.write_all(&payload[first..]).await.unwrap();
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
