// Each test file uses only some of these.
#![allow(dead_code)]

use std::{net::SocketAddr, time::Duration};

use axum::http::HeaderName;
use fsend_proto::relay::{PATH, VERSION};
use fsend_server::Config;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{net::TcpListener, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

/// How long the relay may take to answer.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// A lifetime or timeout short enough to wait out.
pub const SHORT: Duration = Duration::from_millis(100);
/// A ping interval short enough to wait out several.
pub const PING: Duration = Duration::from_millis(50);
const IP_HEADER: &str = "cf-connecting-ip";

/// The header naming the client's address, as Cloudflare sets it.
pub fn ip_header() -> Option<HeaderName> {
    Some(HeaderName::from_static(IP_HEADER))
}

/// Gives the relay time to notice a closed connection.
pub async fn settle() {
    tokio::time::sleep(SHORT).await;
}

/// The address of a server started with `config`.
pub async fn start_at(config: Config) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(fsend_server::serve(listener, config));

    addr
}

/// The relay URL of a server started with `config`.
pub async fn start(config: Config) -> String {
    relay_url(start_at(config).await)
}

pub fn relay_url(addr: SocketAddr) -> String {
    format!("ws://{addr}{PATH}")
}

pub struct Client(pub WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>);

impl Client {
    pub async fn connect(url: &str) -> Self {
        Self(connect_async(url).await.unwrap().0)
    }

    /// Connects as Cloudflare would for a client at `ip`.
    pub async fn connect_as(url: &str, ip: &str) -> Self {
        let mut request = url.into_client_request().unwrap();
        (request.headers_mut()).insert(IP_HEADER, ip.parse().unwrap());

        Self(connect_async(request).await.unwrap().0)
    }

    /// Sends `create` for WebRTC. The relay answers `created` or an error.
    pub async fn try_create(&mut self) -> Value {
        self.send(create(&["webrtc"])).await;
        self.recv().await
    }

    pub async fn send(&mut self, message: Value) {
        self.0
            .send(Message::text(message.to_string()))
            .await
            .unwrap();
    }

    pub async fn send_binary(&mut self, data: &[u8]) {
        self.0.send(Message::binary(data.to_vec())).await.unwrap();
    }

    /// The next text or binary frame, or `None` once the relay closed.
    /// # PANICS: if the relay does not answer in time.
    pub async fn frame(&mut self) -> Option<Message> {
        loop {
            let frame = timeout(ANSWER_TIMEOUT, self.0.next())
                .await
                .expect("the relay should answer");
            match frame {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return None,
                Some(Ok(other)) => return Some(other),
            }
        }
    }

    /// The next JSON frame, or `None` once the relay closed.
    pub async fn next(&mut self) -> Option<Value> {
        match self.frame().await? {
            Message::Text(text) => Some(serde_json::from_str(&text).unwrap()),
            other => panic!("expected a text frame, got {other:?}"),
        }
    }

    pub async fn recv(&mut self) -> Value {
        self.next().await.expect("a frame, not a close")
    }

    pub async fn recv_binary(&mut self) -> Vec<u8> {
        match self.frame().await {
            Some(Message::Binary(data)) => data.to_vec(),
            other => panic!("expected a binary frame, got {other:?}"),
        }
    }

    /// Asserts the relay answers with `code` and closes.
    pub async fn expect_error(&mut self, code: &str) {
        assert_eq!(self.recv().await, json!({"type": "error", "code": code}));
        assert_eq!(self.next().await, None, "the relay closes after an error");
    }

    /// Creates a session on this connection. Returns its nameplate.
    pub async fn create_session(&mut self, transports: &[&str]) -> String {
        self.send(create(transports)).await;
        let created = self.recv().await;
        assert_eq!(created["type"], "created", "{created}");

        created["nameplate"].as_str().unwrap().to_owned()
    }

    /// Serves the code `owner` stands for on this connection. Returns its nameplate.
    pub async fn serve_code(&mut self, owner: &str, transports: &[&str]) -> String {
        self.send(serve(owner, transports)).await;
        let serving = self.recv().await;
        assert_eq!(serving["type"], "serving", "{serving}");

        serving["nameplate"].as_str().unwrap().to_owned()
    }

    /// A new connection with a session. Returns it and the session's nameplate.
    pub async fn create(url: &str, transports: &[&str]) -> (Self, String) {
        let mut client = Self::connect(url).await;
        let nameplate = client.create_session(transports).await;

        (client, nameplate)
    }

    pub async fn join(url: &str, nameplate: &str, transports: &[&str]) -> Self {
        let mut client = Self::connect(url).await;
        client.send(join(nameplate, transports)).await;

        client
    }

    /// A new connection serving the code `owner` stands for. Returns it and the code's nameplate.
    pub async fn serve(url: &str, owner: &str, transports: &[&str]) -> (Self, String) {
        let mut client = Self::connect(url).await;
        let nameplate = client.serve_code(owner, transports).await;

        (client, nameplate)
    }

    /// The id the relay announced for the next receiver.
    pub async fn incoming(&mut self) -> String {
        let incoming = self.recv().await;
        assert_eq!(incoming["type"], "incoming", "{incoming}");

        incoming["id"].as_str().unwrap().to_owned()
    }

    pub async fn attach(url: &str, nameplate: &str, id: &str) -> Self {
        let mut client = Self::connect(url).await;
        client.send(attach(nameplate, id)).await;

        client
    }
}

pub fn create(transports: &[&str]) -> Value {
    json!({"type": "create", "version": VERSION, "transports": transports})
}

pub fn join(nameplate: &str, transports: &[&str]) -> Value {
    json!({"type": "join", "version": VERSION, "nameplate": nameplate, "transports": transports})
}

pub fn serve(owner: &str, transports: &[&str]) -> Value {
    json!({"type": "serve", "version": VERSION, "transports": transports, "owner": owner})
}

pub fn attach(nameplate: &str, id: &str) -> Value {
    json!({"type": "attach", "version": VERSION, "nameplate": nameplate, "id": id})
}

/// A fresh owner, and the nameplate of its code.
pub fn owner() -> (String, String) {
    let owner = fsend_proto::code::ServeKey::random().owner();

    (owner.to_string(), owner.nameplate().to_string())
}

/// A sender and receiver paired over iroh, which both offer.
pub async fn paired(url: &str) -> (Client, Client) {
    let (mut sender, nameplate) = Client::create(url, &["iroh", "webrtc"]).await;
    let mut receiver = Client::join(url, &nameplate, &["webrtc", "iroh"]).await;
    let expected = json!({"type": "paired", "transport": "iroh"});
    assert_eq!(sender.recv().await, expected);
    assert_eq!(receiver.recv().await, expected);

    (sender, receiver)
}

/// `receiver` joins the WebRTC code `server` serves and `attached` attaches for it.
/// Returns their `paired` messages, the receiver's first.
pub async fn join_served(
    server: &mut Client,
    nameplate: &str,
    receiver: &mut Client,
    attached: &mut Client,
) -> (Value, Value) {
    receiver.send(join(nameplate, &["webrtc"])).await;
    let id = server.incoming().await;
    attached.send(attach(nameplate, &id)).await;

    (receiver.recv().await, attached.recv().await)
}
