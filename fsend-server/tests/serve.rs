use std::time::Duration;

use axum::http::HeaderName;
use fsend_proto::relay::{MAX_RECEIVERS, VERSION};
use fsend_server::Config;
use serde_json::json;
use tokio::time::timeout;

mod support;
use support::{Client, attach, join, owner, serve, start};

/// Joins the served `nameplate` and pairs with the server's new connection.
async fn join_and_attach(url: &str, server: &mut Client, nameplate: &str) -> (Client, Client) {
    let mut receiver = Client::join(url, nameplate, &["webrtc"]).await;
    let id = server.incoming().await;
    let mut attached = Client::attach(url, nameplate, &id).await;
    let paired = json!({"type": "paired", "transport": "webrtc"});
    assert_eq!(attached.recv().await, paired);
    assert_eq!(receiver.recv().await, paired);
    (receiver, attached)
}

#[tokio::test]
async fn each_receiver_pairs_with_a_server_connection_of_its_own() {
    let url = start(Config::default()).await;
    let (owner, nameplate) = owner();
    let mut server = Client::connect(&url).await;
    server.send(serve(&owner, &["iroh", "webrtc"])).await;
    assert_eq!(
        server.recv().await,
        json!({"type": "serving", "nameplate": nameplate, "expires_in": 72 * 60 * 60})
    );
    assert_eq!(nameplate.len(), 16);

    let mut first = Client::join(&url, &nameplate, &["webrtc"]).await;
    let first_id = server.incoming().await;
    let mut second = Client::join(&url, &nameplate, &["webrtc"]).await;
    let second_id = server.incoming().await;
    assert_ne!(first_id, second_id);
    // In any order.
    let mut second_server = Client::attach(&url, &nameplate, &second_id).await;
    let mut first_server = Client::attach(&url, &nameplate, &first_id).await;
    let paired = json!({"type": "paired", "transport": "webrtc"});
    for client in [
        &mut first,
        &mut second,
        &mut first_server,
        &mut second_server,
    ] {
        assert_eq!(client.recv().await, paired);
    }

    first.send_binary(&[1]).await;
    second.send_binary(&[2]).await;
    first_server.send_binary(&[3]).await;
    second_server.send_binary(&[4]).await;
    assert_eq!(first_server.recv_binary().await, [1]);
    assert_eq!(second_server.recv_binary().await, [2]);
    assert_eq!(first.recv_binary().await, [3]);
    assert_eq!(second.recv_binary().await, [4]);
}

#[tokio::test]
async fn the_server_may_turn_a_receiver_away() {
    let url = start(Config::default()).await;
    let (mut server, nameplate) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    let mut receiver = Client::join(&url, &nameplate, &["webrtc"]).await;
    let id = server.incoming().await;
    server.send(json!({"type": "decline", "id": id})).await;
    receiver.expect_error("sender_busy").await;
    Client::attach(&url, &nameplate, &id)
        .await
        .expect_error("not_found")
        .await;
    // The code is still served.
    join_and_attach(&url, &mut server, &nameplate).await;
}

#[tokio::test]
async fn only_an_announced_receiver_can_be_attached_to() {
    let url = start(Config::default()).await;
    let (mut server, nameplate) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    let mut receiver = Client::join(&url, &nameplate, &["webrtc"]).await;
    let id = server.incoming().await;

    let (_other, other) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    let (_sender, one_time) = Client::create(&url, &["webrtc"]).await;
    for (nameplate, id) in [
        (nameplate.as_str(), "00112233445566778899aabbccddeeff"),
        (&other, &id),
        (&one_time, &id),
    ] {
        Client::attach(&url, nameplate, id)
            .await
            .expect_error("not_found")
            .await;
    }

    let mut attached = Client::attach(&url, &nameplate, &id).await;
    assert_eq!(attached.recv().await["type"], "paired");
    assert_eq!(receiver.recv().await["type"], "paired");
    // Once.
    Client::attach(&url, &nameplate, &id)
        .await
        .expect_error("not_found")
        .await;
}

#[tokio::test]
async fn a_receiver_waits_only_so_long_for_the_server_to_attach() {
    let url = start(Config {
        attach_timeout: Duration::from_millis(100),
        ..Config::default()
    })
    .await;
    let (mut server, nameplate) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    let mut receiver = Client::join(&url, &nameplate, &["webrtc"]).await;
    let id = server.incoming().await;
    receiver.expect_error("peer_left").await;
    Client::attach(&url, &nameplate, &id)
        .await
        .expect_error("not_found")
        .await;
}

#[tokio::test]
async fn a_code_is_served_only_while_its_server_is_there() {
    let url = start(Config::default()).await;
    let (owner, nameplate) = owner();
    Client::join(&url, &nameplate, &["webrtc"])
        .await
        .expect_error("not_serving")
        .await;

    let (mut server, _) = Client::serve(&url, &owner, &["webrtc"]).await;
    let mut waiting = Client::join(&url, &nameplate, &["webrtc"]).await;
    server.incoming().await;
    server.0.close(None).await.unwrap();
    waiting.expect_error("peer_left").await;
    Client::join(&url, &nameplate, &["webrtc"])
        .await
        .expect_error("not_serving")
        .await;
}

#[tokio::test]
async fn serving_a_code_again_takes_it_over() {
    let url = start(Config::default()).await;
    let (owner, _) = owner();
    let (mut first, nameplate) = Client::serve(&url, &owner, &["webrtc"]).await;
    let (mut second, again) = Client::serve(&url, &owner, &["webrtc"]).await;
    assert_eq!(again, nameplate);
    first.expect_error("replaced").await;
    // The first one leaving did not take the code with it.
    join_and_attach(&url, &mut second, &nameplate).await;
}

#[tokio::test]
async fn a_server_that_stops_answering_pings_loses_its_code() {
    let url = start(Config {
        ping_interval: Duration::from_millis(50),
        ..Config::default()
    })
    .await;
    // A client that reads answers pings, one that has gone quiet does not.
    let (mut alive, alive_plate) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    let (_gone, gone_plate) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    let reading = timeout(Duration::from_millis(400), alive.frame()).await;
    assert!(
        reading.is_err(),
        "the answering server is kept: {reading:?}"
    );

    Client::join(&url, &gone_plate, &["webrtc"])
        .await
        .expect_error("not_serving")
        .await;
    let _receiver = Client::join(&url, &alive_plate, &["webrtc"]).await;
    alive.incoming().await;
}

#[tokio::test]
async fn a_served_code_expires() {
    let url = start(Config {
        serve_ttl: Duration::from_millis(100),
        ..Config::default()
    })
    .await;
    let (mut server, nameplate) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    server.expect_error("expired").await;
    Client::join(&url, &nameplate, &["webrtc"])
        .await
        .expect_error("not_serving")
        .await;
}

#[tokio::test]
async fn a_served_code_pairs_at_most_max_receivers_at_once() {
    let url = start(Config {
        connections_per_ip: 2 * MAX_RECEIVERS,
        sessions_per_minute: 2 * MAX_RECEIVERS as u32,
        ..Config::default()
    })
    .await;
    let (mut server, nameplate) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    let mut receivers = Vec::new();
    let mut ids = Vec::new();
    for _ in 0..MAX_RECEIVERS {
        receivers.push(Client::join(&url, &nameplate, &["webrtc"]).await);
        ids.push(server.incoming().await);
    }
    Client::join(&url, &nameplate, &["webrtc"])
        .await
        .expect_error("sender_busy")
        .await;

    // A seat frees once its receiver is gone.
    server.send(json!({"type": "decline", "id": ids[0]})).await;
    receivers[0].expect_error("sender_busy").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let _next = Client::join(&url, &nameplate, &["webrtc"]).await;
    server.incoming().await;
}

#[tokio::test]
async fn served_receivers_count_toward_the_session_cap() {
    let url = start(Config {
        max_sessions: 2,
        ..Config::default()
    })
    .await;
    let (mut server, nameplate) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    let _receiver = Client::join(&url, &nameplate, &["webrtc"]).await;
    server.incoming().await;
    Client::join(&url, &nameplate, &["webrtc"])
        .await
        .expect_error("busy")
        .await;
}

#[tokio::test]
async fn attaches_take_nothing_from_the_servers_address_once_paired() {
    let url = start(Config {
        connections_per_ip: 2,
        sessions_per_minute: 1,
        ip_header: Some(HeaderName::from_static("cf-connecting-ip")),
        ..Config::default()
    })
    .await;
    let server_ip = "203.0.113.7";
    let mut server = Client::connect_as(&url, server_ip).await;
    server.send(serve(&owner().0, &["webrtc"])).await;
    let nameplate = server.recv().await["nameplate"]
        .as_str()
        .unwrap()
        .to_owned();

    // Serving spent the address's budget, and each attach would be a third
    // connection if the paired ones still counted.
    let mut held = Vec::new();
    for receiver_ip in ["198.51.100.1", "198.51.100.2"] {
        let mut receiver = Client::connect_as(&url, receiver_ip).await;
        receiver.send(join(&nameplate, &["webrtc"])).await;
        let id = server.incoming().await;
        let mut attached = Client::connect_as(&url, server_ip).await;
        attached.send(attach(&nameplate, &id)).await;
        assert_eq!(attached.recv().await["type"], "paired");
        assert_eq!(receiver.recv().await["type"], "paired");
        held.push((receiver, attached));
    }
}

#[tokio::test]
async fn a_receiver_without_a_common_transport_never_reaches_the_server() {
    let url = start(Config::default()).await;
    let (mut server, nameplate) = Client::serve(&url, &owner().0, &["iroh"]).await;
    Client::join(&url, &nameplate, &["webrtc"])
        .await
        .expect_error("no_common_transport")
        .await;
    let mut receiver = Client::join(&url, &nameplate, &["webrtc", "iroh"]).await;
    // The first announcement is this receiver's.
    let id = server.incoming().await;
    let mut attached = Client::attach(&url, &nameplate, &id).await;
    let paired = json!({"type": "paired", "transport": "iroh"});
    assert_eq!(attached.recv().await, paired);
    assert_eq!(receiver.recv().await, paired);
}

#[tokio::test]
async fn a_serving_connection_takes_only_declines() {
    let url = start(Config::default()).await;
    let (mut server, _) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    server.send_binary(&[0]).await;
    server.expect_error("protocol").await;

    let (mut server, _) = Client::serve(&url, &owner().0, &["webrtc"]).await;
    server.send(join("ZZZZ", &["webrtc"])).await;
    server.expect_error("protocol").await;

    // Nor does a connection start with one, or serve without a valid owner.
    for frame in [
        json!({"type": "decline", "version": VERSION, "id": "00"}),
        serve("ab", &["webrtc"]),
    ] {
        let mut client = Client::connect(&url).await;
        client.send(frame).await;
        client.expect_error("protocol").await;
    }
}
