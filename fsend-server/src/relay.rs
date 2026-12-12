use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Bytes,
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message, Utf8Bytes, WebSocket},
    },
    http::HeaderMap,
    response::Response,
    routing::get,
};
use fsend_proto::{
    code::{Nameplate, Owner},
    relay::{
        ClientMessage, Error, IceServer, MAX_FRAME_BYTES, MAX_RECEIVERS, MAX_SIGNAL_BYTES, PATH,
        ServerMessage, Transport, VERSION,
    },
};
use serde::Deserialize;
use tokio::{
    sync::{Notify, mpsc, oneshot},
    time::{Instant, Interval, MissedTickBehavior, sleep_until, timeout},
};
use tracing::info;

use crate::limits::{Connected, Limits, client_ip};
use crate::stats::Stats;
use crate::turn::Turn;
use crate::{Config, random_token};

/// Signals queued for a peer that is still reading earlier ones.
const QUEUED_SIGNALS: usize = 4;
/// Nameplates tried before a nearly full relay reports itself busy.
const NAMEPLATE_TRIES: usize = 64;
/// Time for any single write to a client.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// Time for a client to say `create` or `join` after connecting.
const FIRST_MESSAGE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn router(config: Config, stats: Option<Arc<Stats>>) -> Router {
    let limits = Arc::new(Limits::new(
        config.connections_per_ip,
        config.sessions_per_minute,
    ));
    let turn = config.turn.clone().map(Turn::new);
    let relay = Arc::new(Relay {
        config,
        slots: Mutex::default(),
        active: AtomicUsize::new(0),
        limits,
        stats,
        turn,
    });
    Router::new().route(PATH, get(upgrade)).with_state(relay)
}

struct Relay {
    config: Config,
    slots: Mutex<HashMap<Nameplate, Slot>>,
    active: AtomicUsize,
    limits: Arc<Limits>,
    stats: Option<Arc<Stats>>,
    turn: Option<Arc<Turn>>,
}

enum Slot {
    Open {
        transports: Vec<Transport>,
        ip: IpAddr,
        join: oneshot::Sender<Result<Peer, Error>>,
        expires_at: Instant,
    },
    /// Kept for a while so a late receiver hears `expired`, not `not_found`.
    Expired { until: Instant },
    /// Takes any number of joins while its server stays.
    Served(Arc<Served>),
}

/// A served code's side in the relay.
struct Served {
    transports: Vec<Transport>,
    /// Tells the serving connection about each join.
    incoming: mpsc::Sender<String>,
    /// Joins waiting for the server to attach, by id.
    waiting: Mutex<HashMap<String, Waiting>>,
    /// Receivers pairing now.
    seats: AtomicUsize,
    /// Wakes the serving connection once another took the code over.
    replaced: Notify,
}

struct Waiting {
    transport: Transport,
    ip: IpAddr,
    attached: oneshot::Sender<Result<Peer, Error>>,
}

/// A receiver's place at a served code while it pairs.
struct Seat(Arc<Served>);

impl Drop for Seat {
    fn drop(&mut self) {
        self.0.seats.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Served {
    fn waiting(&self) -> MutexGuard<'_, HashMap<String, Waiting>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn seat(self: &Arc<Self>) -> Option<Seat> {
        if self.seats.fetch_add(1, Ordering::Relaxed) >= MAX_RECEIVERS {
            self.seats.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Seat(self.clone()))
    }
}

/// The receiver's answer to the waiting sender.
type Joined = oneshot::Receiver<Result<Peer, Error>>;

struct Peer {
    transport: Transport,
    ice_servers: Vec<IceServer>,
    link: Link,
    /// When pairing must be done, shared by both sides.
    deadline: Instant,
}

/// One side of the channel pair between the two connections.
struct Link {
    to_peer: mpsc::Sender<Bytes>,
    from_peer: mpsc::Receiver<Bytes>,
}

impl Link {
    fn pair() -> (Self, Self) {
        let (a_tx, a_rx) = mpsc::channel(QUEUED_SIGNALS);
        let (b_tx, b_rx) = mpsc::channel(QUEUED_SIGNALS);
        (
            Self {
                to_peer: a_tx,
                from_peer: b_rx,
            },
            Self {
                to_peer: b_tx,
                from_peer: a_rx,
            },
        )
    }
}

/// Counts a session as active while it lives.
struct Active(Arc<Relay>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Relay {
    fn slots(&self) -> MutexGuard<'_, HashMap<Nameplate, Slot>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts a session until it ends, or `None` when full.
    fn reserve(self: &Arc<Self>) -> Option<Active> {
        if self.active.fetch_add(1, Ordering::Relaxed) >= self.config.max_sessions {
            self.active.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Active(self.clone()))
    }

    /// Opens a session under a fresh nameplate, or `None` when full.
    fn open(
        self: &Arc<Self>,
        transports: Vec<Transport>,
        ip: IpAddr,
    ) -> Option<(Nameplate, Joined, Active)> {
        let active = self.reserve()?;
        let now = Instant::now();
        let (join, joined) = oneshot::channel();
        let mut slots = self.slots();
        slots.retain(|_, slot| !matches!(slot, Slot::Expired { until } if *until <= now));
        let nameplate = std::iter::repeat_with(Nameplate::random)
            .take(NAMEPLATE_TRIES)
            .find(|nameplate| !slots.contains_key(nameplate))?;
        slots.insert(
            nameplate.clone(),
            Slot::Open {
                transports,
                ip,
                join,
                expires_at: now + self.config.session_ttl,
            },
        );
        Some((nameplate, joined, active))
    }

    /// Drops a session nobody joined; false if it was joined meanwhile.
    fn close(&self, nameplate: &Nameplate, expired: bool) -> bool {
        let mut slots = self.slots();
        if !matches!(slots.get(nameplate), Some(Slot::Open { .. })) {
            return false;
        }
        if expired {
            let until = Instant::now() + self.config.session_ttl;
            slots.insert(nameplate.clone(), Slot::Expired { until });
        } else {
            slots.remove(nameplate);
        }
        true
    }

    /// TURN servers for a pairing of `ips` over `transport`, if any.
    async fn ice_servers(&self, transport: Transport, ips: &[IpAddr]) -> Vec<IceServer> {
        match &self.turn {
            Some(turn) if transport == Transport::Webrtc => turn.issue(ips).await,
            _ => vec![],
        }
    }

    /// Takes the code over from any earlier server.
    fn serve(&self, nameplate: &Nameplate, served: &Arc<Served>) {
        let earlier = self
            .slots()
            .insert(nameplate.clone(), Slot::Served(served.clone()));
        if let Some(Slot::Served(earlier)) = earlier {
            earlier.replaced.notify_one();
        }
    }

    /// Stops serving unless another server took over. Waiting joins hear `peer_left`.
    fn unserve(&self, nameplate: &Nameplate, served: &Arc<Served>) {
        let mut slots = self.slots();
        if matches!(slots.get(nameplate), Some(Slot::Served(current)) if Arc::ptr_eq(current, served))
        {
            slots.remove(nameplate);
        }
        drop(slots);
        served.waiting().clear();
    }
}

async fn upgrade(
    ws: WebSocketUpgrade,
    State(relay): State<Arc<Relay>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let ip = client_ip(relay.config.ip_header.as_ref(), &headers, addr);
    let connected = relay.limits.connect(ip);
    ws.max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(move |ws| async move {
            let ws = Socket::new(ws);
            match connected {
                Some(connected) => connection(ws, relay, connected).await,
                None => ws.fail(Error::Busy).await,
            }
        })
}

async fn connection(mut ws: Socket, relay: Arc<Relay>, connected: Connected) {
    let text = match timeout(FIRST_MESSAGE_TIMEOUT, ws.recv()).await {
        Ok(Some(Frame::Text(text))) => text,
        Ok(Some(Frame::Binary(_))) => return ws.fail(Error::Protocol).await,
        Ok(None) | Err(_) => return,
    };
    if !has_supported_version(&text) {
        return ws.fail(Error::Version).await;
    }
    let Ok(message) = serde_json::from_str::<ClientMessage>(&text) else {
        return ws.fail(Error::Protocol).await;
    };
    // Invited by its server's connection, which spent the attempt.
    if let ClientMessage::Attach { nameplate, id, .. } = message {
        return attach(ws, relay, connected, nameplate, id).await;
    }
    if !relay.limits.attempt(&connected) {
        return ws.fail(Error::Busy).await;
    }
    let ip = connected.ip();
    match message {
        ClientMessage::Create { transports, .. } => create(ws, relay, transports, ip).await,
        ClientMessage::Join {
            nameplate,
            transports,
            ..
        } => join(ws, relay, nameplate, transports, ip).await,
        ClientMessage::Serve {
            transports, owner, ..
        } => serve(ws, relay, transports, owner).await,
        ClientMessage::Attach { .. } | ClientMessage::Decline { .. } => {
            ws.fail(Error::Protocol).await
        }
    }
}

fn has_supported_version(text: &str) -> bool {
    #[derive(Deserialize)]
    struct Versioned {
        version: Option<serde_json::Value>,
    }
    serde_json::from_str::<Versioned>(text).is_ok_and(|v| v.version == Some(VERSION.into()))
}

async fn create(mut ws: Socket, relay: Arc<Relay>, transports: Vec<Transport>, ip: IpAddr) {
    let Some((nameplate, mut joined, _active)) = relay.open(transports, ip) else {
        return ws.fail(Error::Busy).await;
    };
    info!(%nameplate, "session created");
    let ttl = relay.config.session_ttl;
    let created = ServerMessage::Created {
        nameplate: nameplate.clone(),
        expires_in: ttl.as_secs().try_into().unwrap_or(u32::MAX),
    };
    if !ws.send_json(&created).await {
        relay.close(&nameplate, false);
        return;
    }

    let expiry = sleep_until(Instant::now() + ttl);
    tokio::pin!(expiry);
    let mut ping = pinger(relay.config.ping_interval);
    let outcome = loop {
        tokio::select! {
            biased;
            outcome = &mut joined => break outcome,
            _ = &mut expiry => {
                if relay.close(&nameplate, true) {
                    return ws.fail(Error::Expired).await;
                }
                // Joined just now; the peer is on its way.
                break joined.await;
            }
            _ = ping.tick() => {
                if !ws.ping().await {
                    relay.close(&nameplate, false);
                    return;
                }
            }
            incoming = ws.recv() => {
                relay.close(&nameplate, false);
                if incoming.is_some() {
                    ws.fail(Error::Protocol).await;
                }
                return;
            }
        }
    };
    match outcome {
        Ok(Ok(peer)) => forward(ws, &relay.config, peer, None).await,
        Ok(Err(code)) => ws.fail(code).await,
        // `join` always answers before dropping the slot.
        Err(_) => {}
    }
}

async fn join(
    ws: Socket,
    relay: Arc<Relay>,
    nameplate: Nameplate,
    transports: Vec<Transport>,
    ip: IpAddr,
) {
    // A one-time nameplate is consumed by the first attempt, whatever happens next.
    let slot = {
        let mut slots = relay.slots();
        match slots.get(&nameplate) {
            Some(Slot::Served(served)) => Some(Slot::Served(served.clone())),
            _ => slots.remove(&nameplate),
        }
    };
    let (offered, sender_ip, join) = match slot {
        Some(Slot::Served(served)) => {
            return join_served(ws, relay, served, transports, ip).await;
        }
        Some(Slot::Open {
            transports,
            ip,
            join,
            expires_at,
        }) if expires_at > Instant::now() => (transports, ip, join),
        Some(Slot::Open { join, .. }) => {
            let _ = join.send(Err(Error::Expired));
            return ws.fail(Error::Expired).await;
        }
        Some(Slot::Expired { .. }) => return ws.fail(Error::Expired).await,
        None if nameplate.is_served() => return ws.fail(Error::NotServing).await,
        None => return ws.fail(Error::NotFound).await,
    };
    let Some(transport) = offered.into_iter().find(|t| transports.contains(t)) else {
        let _ = join.send(Err(Error::NoCommonTransport));
        return ws.fail(Error::NoCommonTransport).await;
    };
    info!(%nameplate, ?transport, "session joined");

    let ice_servers = relay.ice_servers(transport, &[sender_ip, ip]).await;
    let (theirs, ours) = Link::pair();
    let deadline = Instant::now() + relay.config.pair_timeout;
    let peer = Peer {
        transport,
        ice_servers: ice_servers.clone(),
        link: theirs,
        deadline,
    };
    if join.send(Ok(peer)).is_err() {
        return ws.fail(Error::PeerLeft).await;
    }
    let peer = Peer {
        transport,
        ice_servers,
        link: ours,
        deadline,
    };
    let stats_token = relay.stats.as_ref().and_then(|stats| stats.issue());
    forward(ws, &relay.config, peer, stats_token).await;
}

/// Serves the code of `owner` until the connection closes, the code expires or
/// another connection takes it over. Each join is announced as `incoming`.
async fn serve(mut ws: Socket, relay: Arc<Relay>, transports: Vec<Transport>, owner: Owner) {
    let Some(_active) = relay.reserve() else {
        return ws.fail(Error::Busy).await;
    };
    let nameplate = owner.nameplate();
    let (incoming, mut joins) = mpsc::channel(MAX_RECEIVERS);
    let served = Arc::new(Served {
        transports,
        incoming,
        waiting: Mutex::default(),
        seats: AtomicUsize::new(0),
        replaced: Notify::new(),
    });
    relay.serve(&nameplate, &served);
    info!(%nameplate, "serving");
    let ttl = relay.config.serve_ttl;
    let serving = ServerMessage::Serving {
        nameplate: nameplate.clone(),
        expires_in: ttl.as_secs().try_into().unwrap_or(u32::MAX),
    };

    let expiry = sleep_until(Instant::now() + ttl);
    tokio::pin!(expiry);
    let mut ping = pinger(relay.config.ping_interval);
    let mut ended = None;
    if ws.send_json(&serving).await {
        ended = loop {
            tokio::select! {
                biased;
                () = served.replaced.notified() => break Some(Error::Replaced),
                () = &mut expiry => break Some(Error::Expired),
                Some(id) = joins.recv() => {
                    if !ws.send_json(&ServerMessage::Incoming { id }).await {
                        break None;
                    }
                }
                _ = ping.tick() => {
                    if !ws.ping().await {
                        break None;
                    }
                }
                incoming = ws.recv() => match incoming {
                    Some(Frame::Text(text)) => match serde_json::from_str(&text) {
                        Ok(ClientMessage::Decline { id }) => {
                            let waiting = served.waiting().remove(&id);
                            if let Some(waiting) = waiting {
                                let _ = waiting.attached.send(Err(Error::SenderBusy));
                            }
                        }
                        _ => break Some(Error::Protocol),
                    },
                    Some(Frame::Binary(_)) => break Some(Error::Protocol),
                    None => break None,
                },
            }
        };
    }
    // Joins that come now find the code gone.
    joins.close();
    relay.unserve(&nameplate, &served);
    info!(%nameplate, "stopped serving");
    if let Some(code) = ended {
        ws.fail(code).await;
    }
}

/// Waits for the code's server to attach for this receiver, then relays
/// between the two.
async fn join_served(
    ws: Socket,
    relay: Arc<Relay>,
    served: Arc<Served>,
    transports: Vec<Transport>,
    ip: IpAddr,
) {
    let mut offered = served.transports.iter().copied();
    let Some(transport) = offered.find(|t| transports.contains(t)) else {
        return ws.fail(Error::NoCommonTransport).await;
    };
    let Some(_seat) = served.seat() else {
        return ws.fail(Error::SenderBusy).await;
    };
    let Some(_active) = relay.reserve() else {
        return ws.fail(Error::Busy).await;
    };
    // Whoever has it can pair with this receiver, so it must not be guessable.
    let id = random_token();
    let (attached, on_attach) = oneshot::channel();
    served.waiting().insert(
        id.clone(),
        Waiting {
            transport,
            ip,
            attached,
        },
    );
    if served.incoming.try_send(id.clone()).is_err() {
        served.waiting().remove(&id);
        return ws.fail(Error::NotServing).await;
    }
    info!(?transport, "served code joined");
    let peer = match timeout(relay.config.attach_timeout, on_attach).await {
        Ok(Ok(Ok(peer))) => peer,
        Ok(Ok(Err(code))) => return ws.fail(code).await,
        // The server stopped serving.
        Ok(Err(_)) => return ws.fail(Error::PeerLeft).await,
        Err(_) => {
            served.waiting().remove(&id);
            return ws.fail(Error::PeerLeft).await;
        }
    };
    let stats_token = relay.stats.as_ref().and_then(|stats| stats.issue());
    forward(ws, &relay.config, peer, stats_token).await;
}

/// The server's own connection for a receiver of its code.
async fn attach(
    ws: Socket,
    relay: Arc<Relay>,
    connected: Connected,
    nameplate: Nameplate,
    id: String,
) {
    let served = match relay.slots().get(&nameplate) {
        Some(Slot::Served(served)) => Some(served.clone()),
        _ => None,
    };
    let waiting = served.and_then(|served| served.waiting().remove(&id));
    let Some(Waiting {
        transport,
        ip,
        attached,
    }) = waiting
    else {
        return ws.fail(Error::NotFound).await;
    };
    let sender_ip = connected.ip();
    // From here the code's seats bound these connections, not the address.
    drop(connected);
    let ice_servers = relay.ice_servers(transport, &[sender_ip, ip]).await;
    let (theirs, ours) = Link::pair();
    let deadline = Instant::now() + relay.config.pair_timeout;
    let peer = Peer {
        transport,
        ice_servers: ice_servers.clone(),
        link: theirs,
        deadline,
    };
    if attached.send(Ok(peer)).is_err() {
        return ws.fail(Error::PeerLeft).await;
    }
    let peer = Peer {
        transport,
        ice_servers,
        link: ours,
        deadline,
    };
    forward(ws, &relay.config, peer, None).await;
}

/// Relays signal frames both ways until a side leaves or the deadline passes;
/// a slow peer holds back a fast one.
async fn forward(mut ws: Socket, config: &Config, peer: Peer, stats_token: Option<String>) {
    let Peer {
        transport,
        ice_servers,
        mut link,
        deadline,
    } = peer;
    let paired = ServerMessage::Paired {
        transport,
        stats_token,
        ice_servers,
    };
    if !ws.send_json(&paired).await {
        return;
    }
    let deadline = sleep_until(deadline);
    tokio::pin!(deadline);
    let mut ping = pinger(config.ping_interval);
    let mut signal_bytes = 0;
    loop {
        let room = link.to_peer.capacity() > 0;
        if !room {
            // Unread frames hold the client's pong back while the peer catches up.
            ws.excuse();
            ping.reset();
        }
        tokio::select! {
            // Report `expired`, not `peer_left`, when both fire.
            biased;
            _ = &mut deadline => {
                return ws.fail(Error::Expired).await;
            }
            _ = ping.tick(), if room => {
                if !ws.ping().await {
                    return;
                }
                // A ping can wait behind frames; the client gets a full period to answer.
                ping.reset();
            }
            forwarded = link.from_peer.recv() => match forwarded {
                Some(data) => {
                    if !ws.send(Message::Binary(data)).await {
                        return;
                    }
                    // Its pong queues behind the frames; that they go out shows it is there.
                    ws.excuse();
                }
                None => {
                    return ws.fail(Error::PeerLeft).await;
                }
            },
            // Wakes once the peer has taken a signal, to read the next.
            _ = link.to_peer.reserve(), if !room => {}
            incoming = ws.recv(), if room => {
                let Some(frame) = incoming else { return };
                let data = match frame {
                    Frame::Binary(data) if signal_bytes + data.len() <= MAX_SIGNAL_BYTES => data,
                    _ => return ws.fail(Error::Protocol).await,
                };
                signal_bytes += data.len();
                // There is room; fails only once the peer is gone, which `from_peer` reports.
                let _ = link.to_peer.try_send(data);
            }
        }
    }
}

fn pinger(period: Duration) -> Interval {
    let mut ping = tokio::time::interval_at(Instant::now() + period, period);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping
}

struct Socket {
    ws: WebSocket,
    answered: bool,
}

impl Socket {
    fn new(ws: WebSocket) -> Self {
        Self { ws, answered: true }
    }

    /// Counts the last ping as answered, for a client whose pong is held up.
    fn excuse(&mut self) {
        self.answered = true;
    }

    /// Pings, unless the last ping went unanswered: the client is gone.
    async fn ping(&mut self) -> bool {
        if !std::mem::replace(&mut self.answered, false) {
            return false;
        }
        self.send(Message::Ping(Default::default())).await
    }

    async fn send(&mut self, message: Message) -> bool {
        matches!(
            timeout(SEND_TIMEOUT, self.ws.send(message)).await,
            Ok(Ok(()))
        )
    }

    async fn send_json(&mut self, message: &ServerMessage) -> bool {
        let text = serde_json::to_string(message).expect("server messages serialize");
        self.send(Message::text(text)).await
    }

    async fn fail(mut self, code: Error) {
        if self.send_json(&ServerMessage::Error { code }).await {
            self.send(Message::Close(None)).await;
        }
    }

    /// Anything the client sends counts as a pong.
    async fn recv(&mut self) -> Option<Frame> {
        loop {
            let message = self.ws.recv().await?;
            self.answered = true;
            match message {
                Ok(Message::Text(text)) => return Some(Frame::Text(text)),
                Ok(Message::Binary(data)) => return Some(Frame::Binary(data)),
                Ok(Message::Pong(_) | Message::Ping(_)) => {}
                Ok(Message::Close(_)) | Err(_) => return None,
            }
        }
    }
}

enum Frame {
    Text(Utf8Bytes),
    Binary(Bytes),
}
