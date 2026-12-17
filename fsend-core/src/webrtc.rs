use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use fsend_proto::peer::limits::WINDOW;
use fsend_proto::relay::IceServer;
use rtc::peer_connection::configuration::setting_engine::SctpMaxMessageSize;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{Notify, mpsc, watch};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_util::io::StreamReader;
use webrtc::data_channel::{DataChannel, DataChannelEvent, RTCDataChannelState};
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder,
    RTCIceCandidateType, RTCIceGatheringState, RTCIceServer, RTCIceTransportPolicy,
    RTCPeerConnectionState, RTCSessionDescription, SettingEngineBuilder,
};
use webrtc::runtime::TokioRuntime;

use crate::transfer::{ByteStream, ConnectionKind, Transport};
use crate::{Error, Timeout};

const DEFAULT_STUN_SERVERS: &[&str] = &[
    "stun:stun.l.google.com:19302",
    "stun:stun1.l.google.com:19302",
];
const DEFAULT_BIND_ADDRS: [SocketAddr; 2] = [
    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
    SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
];
/// The offerer opens both, the answerer tells them apart by label.
const CONTROL_LABEL: &str = "control";
const DATA_LABEL: &str = "data";
/// Room for more channels than the offerer opens.
const PENDING_CHANNELS: usize = 4;
/// Every peer takes it, and Chromium takes it fastest.
const MAX_MESSAGE_BYTES: usize = 16 * 1024;
/// Browsers send larger messages faster.
const MAX_INCOMING_MESSAGE_BYTES: u32 = 256 * 1024;
const MAX_BUFFERED_BYTES: usize = 1024 * 1024;
/// The window keeps a well-behaved peer below it.
const MAX_QUEUED_BYTES: usize = 2 * WINDOW as usize;
const ICE_GATHERING_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);

/// Everything that can fail here happens while connecting.
impl From<webrtc::error::Error> for Error {
    fn from(e: webrtc::error::Error) -> Self {
        Self::Connect(format!("webrtc: {e}"))
    }
}

#[derive(Debug, Clone)]
pub struct WebRtcConfig {
    pub stun_servers: Vec<String>,
    /// TURN servers from the relay, to fall back on.
    pub turn_servers: Vec<IceServer>,
    /// Whether to connect only through TURN.
    pub relay_only: bool,
    pub bind_addrs: Vec<SocketAddr>,
    /// Whether to offer loopback candidates.
    pub loopback: bool,
    /// ICE `(disconnected, failed, keep-alive)` timeouts, or the defaults.
    pub ice_timeouts: Option<(Duration, Duration, Duration)>,
}

impl Default for WebRtcConfig {
    fn default() -> Self {
        Self {
            stun_servers: DEFAULT_STUN_SERVERS.iter().map(|s| s.to_string()).collect(),
            turn_servers: vec![],
            relay_only: false,
            bind_addrs: DEFAULT_BIND_ADDRS.to_vec(),
            loopback: false,
            ice_timeouts: None,
        }
    }
}

/// Whether the WebRTC stack here speaks `url`: STUN, or TURN over UDP.
fn usable(url: &str) -> bool {
    url.starts_with("stun:") || (url.starts_with("turn:") && !url.ends_with("transport=tcp"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LinkState {
    Connecting,
    Connected,
    Closed(String),
}

type Link = watch::Receiver<LinkState>;

fn mark_closed(tx: &watch::Sender<LinkState>, reason: impl Into<String>) {
    tx.send_if_modified(|state| {
        if matches!(state, LinkState::Closed(_)) {
            return false;
        }
        *state = LinkState::Closed(reason.into());
        true
    });
}

async fn closed(link: &mut Link) -> String {
    match link.wait_for(|s| matches!(s, LinkState::Closed(_))).await {
        Ok(state) => match &*state {
            LinkState::Closed(reason) => reason.clone(),
            _ => unreachable!("wait_for only yields closed states"),
        },
        Err(_) => "peer connection dropped".into(),
    }
}

fn lost(reason: String) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, reason)
}

/// A data channel as a byte stream.
struct DcStream {
    dc: Arc<dyn DataChannel>,
    link: Link,
    opened: Arc<Notify>,
    reader: StreamReader<UnboundedReceiverStream<io::Result<Bytes>>, Bytes>,
    queued: Arc<AtomicUsize>,
    inflight: Option<Pin<Box<dyn Future<Output = io::Result<()>> + Send>>>,
}

impl DcStream {
    /// Drains the channel's events into the read queue.
    fn attach(
        dc: Arc<dyn DataChannel>,
        link_tx: Arc<watch::Sender<LinkState>>,
        link: Link,
    ) -> Self {
        // A blocked poller stalls the channel for good, so it never waits on the reader.
        let (tx, rx) = mpsc::unbounded_channel::<io::Result<Bytes>>();
        let opened = Arc::new(Notify::new());
        let queued = Arc::new(AtomicUsize::new(0));

        let poller = dc.clone();
        let opened_tx = opened.clone();
        let queued_tx = queued.clone();
        let mut link_rx = link.clone();
        tokio::spawn(async move {
            let label = poller.label().await.unwrap_or_default();

            loop {
                let event = tokio::select! {
                    biased;
                    event = poller.poll() => event,
                    // The link can fail without the channel ever closing.
                    _ = closed(&mut link_rx) => break,
                };
                match event {
                    Some(DataChannelEvent::OnOpen) => opened_tx.notify_one(),
                    Some(DataChannelEvent::OnMessage(msg)) => {
                        let len = msg.data.len();
                        if queued_tx.fetch_add(len, Ordering::Relaxed) + len > MAX_QUEUED_BYTES {
                            mark_closed(&link_tx, format!("{label} channel overrun by the peer"));
                            break;
                        }

                        if tx.send(Ok(msg.data.freeze())).is_err() {
                            return;
                        }
                    }
                    Some(DataChannelEvent::OnClose) => {
                        mark_closed(&link_tx, format!("{label} channel closed by the peer"));
                        break;
                    }
                    Some(DataChannelEvent::OnError) => {
                        tracing::warn!("webrtc {label} channel error");
                    }
                    Some(_) => {}
                    None => {
                        mark_closed(&link_tx, format!("{label} channel went away"));
                        break;
                    }
                }
            }

            let _ = tx.send(Err(lost(closed(&mut link_rx).await)));
        });

        Self {
            dc,
            link,
            opened,
            reader: StreamReader::new(UnboundedReceiverStream::new(rx)),
            queued,
            inflight: None,
        }
    }

    async fn wait_open(&mut self) -> Result<(), Error> {
        if self.dc.ready_state().await == Ok(RTCDataChannelState::Open) {
            return Ok(());
        }

        tokio::select! {
            biased;
            _ = self.opened.notified() => Ok(()),
            reason = closed(&mut self.link) => Err(Error::Disconnected(reason)),
        }
    }
}

impl AsyncRead for DcStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        std::task::ready!(Pin::new(&mut self.reader).poll_read(cx, buf))?;
        let read = buf.filled().len() - before;
        self.queued.fetch_sub(read, Ordering::Relaxed);

        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for DcStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        std::task::ready!(self.as_mut().poll_flush(cx))?;

        let n = buf.len().min(MAX_MESSAGE_BYTES);
        let data = BytesMut::from(&buf[..n]);
        let dc = self.dc.clone();
        let mut link = self.link.clone();
        self.inflight = Some(Box::pin(async move {
            tokio::select! {
                biased;
                reason = closed(&mut link) => Err(lost(reason)),
                sent = dc.send(data) => sent.map_err(io::Error::other),
            }
        }));

        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(inflight) = self.inflight.as_mut() {
            let result = std::task::ready!(inflight.as_mut().poll(cx));
            self.inflight = None;
            result?;
        }

        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}

struct Events {
    link_tx: Arc<watch::Sender<LinkState>>,
    gathered: Arc<Notify>,
    incoming: Option<mpsc::Sender<Arc<dyn DataChannel>>>,
}

#[async_trait]
impl PeerConnectionEventHandler for Events {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        tracing::debug!("webrtc ice gathering state: {state:?}");
        if state == RTCIceGatheringState::Complete {
            self.gathered.notify_one();
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        tracing::info!("webrtc peer connection state: {state}");
        match state {
            RTCPeerConnectionState::Connected => {
                self.link_tx.send_if_modified(|s| {
                    if *s == LinkState::Connecting {
                        *s = LinkState::Connected;
                        true
                    } else {
                        false
                    }
                });
            }
            RTCPeerConnectionState::Failed
            | RTCPeerConnectionState::Disconnected
            | RTCPeerConnectionState::Closed => {
                mark_closed(&self.link_tx, format!("peer connection {state}"));
            }
            _ => {}
        }
    }

    async fn on_data_channel(&self, dc: Arc<dyn DataChannel>) {
        if let Some(incoming) = &self.incoming {
            let _ = incoming.send(dc).await;
        }
    }
}

pub struct WebRtcTransfer {
    pc: Arc<dyn PeerConnection>,
    link_tx: Arc<watch::Sender<LinkState>>,
    link: Link,
    gathered: Arc<Notify>,
    control: Option<DcStream>,
    data: Option<DcStream>,
    /// Answerer: the offerer's channels arrive here.
    pending: Option<mpsc::Receiver<Arc<dyn DataChannel>>>,
}

impl WebRtcTransfer {
    async fn new(
        config: &WebRtcConfig,
        pending: Option<mpsc::Receiver<Arc<dyn DataChannel>>>,
        incoming: Option<mpsc::Sender<Arc<dyn DataChannel>>>,
    ) -> Result<Self, Error> {
        let (link_tx, link) = watch::channel(LinkState::Connecting);
        let link_tx = Arc::new(link_tx);
        let gathered = Arc::new(Notify::new());

        let mut settings = SettingEngineBuilder::new()
            .with_include_loopback_candidate(config.loopback)
            .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(MAX_INCOMING_MESSAGE_BYTES));
        if let Some((disconnected, failed, keep_alive)) = config.ice_timeouts {
            settings =
                settings.with_ice_timeouts(Some(disconnected), Some(failed), Some(keep_alive));
        }

        let settings = settings.build();

        let stun = RTCIceServer {
            urls: config.stun_servers.clone(),
            ..Default::default()
        };
        let turn = config.turn_servers.iter().map(|server| RTCIceServer {
            urls: server
                .urls
                .iter()
                .filter(|url| usable(url))
                .cloned()
                .collect(),
            username: server.username.clone().unwrap_or_default(),
            credential: server.credential.clone().unwrap_or_default(),
        });
        let ice_servers = std::iter::once(stun)
            .chain(turn)
            .filter(|server| !server.urls.is_empty())
            .collect();
        let policy = if config.relay_only {
            RTCIceTransportPolicy::Relay
        } else {
            RTCIceTransportPolicy::All
        };
        let rtc_config = RTCConfigurationBuilder::new()
            .with_ice_servers(ice_servers)
            .with_ice_transport_policy(policy)
            .build();

        let pc = PeerConnectionBuilder::new()
            .with_configuration(rtc_config)
            .with_setting_engine(settings)
            .with_handler(Arc::new(Events {
                link_tx: link_tx.clone(),
                gathered: gathered.clone(),
                incoming,
            }))
            .with_runtime(Arc::new(TokioRuntime))
            .with_udp_addrs(config.bind_addrs.clone())
            .with_data_channel_send_buffer_limit(MAX_BUFFERED_BYTES)
            .build()
            .await?;

        Ok(Self {
            pc: Arc::new(pc),
            link_tx,
            link,
            gathered,
            control: None,
            data: None,
            pending,
        })
    }

    fn attach(&self, dc: Arc<dyn DataChannel>) -> DcStream {
        DcStream::attach(dc, self.link_tx.clone(), self.link.clone())
    }

    /// The local SDP once ICE gathering is done.
    async fn local_sdp(pc: &Arc<dyn PeerConnection>, gathered: &Notify) -> Result<String, Error> {
        if tokio::time::timeout(ICE_GATHERING_TIMEOUT, gathered.notified())
            .await
            .is_err()
        {
            tracing::warn!("ice gathering did not finish in time, going with what there is");
        }

        pc.local_description()
            .await
            .map(|d| d.sdp)
            .ok_or(Error::Internal("no local description"))
    }

    pub async fn create_offerer_with(config: &WebRtcConfig) -> Result<(Self, String), Error> {
        let mut this = Self::new(config, None, None).await?;

        let control = this.pc.create_data_channel(CONTROL_LABEL, None).await?;
        let data = this.pc.create_data_channel(DATA_LABEL, None).await?;
        this.control = Some(this.attach(control));
        this.data = Some(this.attach(data));

        let offer = this.pc.create_offer(None).await?;
        this.pc.set_local_description(offer).await?;
        let sdp = Self::local_sdp(&this.pc, &this.gathered).await?;

        Ok((this, sdp))
    }

    pub async fn set_answer(&mut self, answer_sdp: &str) -> Result<(), Error> {
        let answer = RTCSessionDescription::answer(answer_sdp.to_string())?;
        self.pc.set_remote_description(answer).await?;
        Ok(())
    }

    pub async fn create_answerer_with(
        offer_sdp: &str,
        config: &WebRtcConfig,
    ) -> Result<(Self, String), Error> {
        let (dc_tx, dc_rx) = mpsc::channel::<Arc<dyn DataChannel>>(PENDING_CHANNELS);
        let this = Self::new(config, Some(dc_rx), Some(dc_tx)).await?;

        let offer = RTCSessionDescription::offer(offer_sdp.to_string())?;
        this.pc.set_remote_description(offer).await?;
        let answer = this.pc.create_answer(None).await?;
        this.pc.set_local_description(answer).await?;
        let sdp = Self::local_sdp(&this.pc, &this.gathered).await?;

        Ok((this, sdp))
    }

    /// Also waits for both data channels.
    pub async fn wait_connected(&mut self) -> Result<(), Error> {
        tokio::time::timeout(CONNECT_TIMEOUT, self.connected())
            .await
            .map_err(|_| Error::Timeout(Timeout::Connect))?
    }

    async fn connected(&mut self) -> Result<(), Error> {
        let state = self
            .link
            .wait_for(|s| *s != LinkState::Connecting)
            .await
            .map_err(|_| Error::Internal("state watcher dropped"))?
            .clone();
        if let LinkState::Closed(reason) = state {
            return Err(Error::Disconnected(reason));
        }

        if let Some(mut pending) = self.pending.take() {
            let (mut control, mut data) = (None, None);

            while control.is_none() || data.is_none() {
                let dc = tokio::select! {
                    biased;
                    dc = pending.recv() => dc.ok_or(Error::Internal("data channels never arrived"))?,
                    reason = closed(&mut self.link) => return Err(Error::Disconnected(reason)),
                };

                match dc.label().await.as_deref() {
                    Ok(CONTROL_LABEL) if control.is_none() => control = Some(dc),
                    Ok(DATA_LABEL) if data.is_none() => data = Some(dc),
                    _ => return Err(Error::Protocol("an unexpected data channel".into())),
                }
            }

            self.control = control.map(|dc| self.attach(dc));
            self.data = data.map(|dc| self.attach(dc));
        }

        for stream in [&mut self.control, &mut self.data] {
            stream
                .as_mut()
                .expect("channels resolved above")
                .wait_open()
                .await?;
        }

        Ok(())
    }
}

#[async_trait]
impl Transport for WebRtcTransfer {
    async fn connection_kind(&mut self) -> ConnectionKind {
        let Some(sctp) = self.pc.sctp().await else {
            return ConnectionKind::Unknown;
        };
        let ice = sctp.transport().ice_transport();

        match ice.get_selected_candidate_pair().await {
            Ok(Some(pair))
                if [pair.local(), pair.remote()]
                    .iter()
                    .any(|candidate| candidate.typ == RTCIceCandidateType::Relay) =>
            {
                ConnectionKind::Relay
            }
            Ok(Some(_)) => ConnectionKind::Direct,
            _ => ConnectionKind::Unknown,
        }
    }

    async fn control(&mut self) -> Result<Box<dyn ByteStream>, Error> {
        let stream = self
            .control
            .take()
            .ok_or(Error::Internal("control stream already taken"))?;
        Ok(Box::new(stream))
    }

    async fn data(&mut self) -> Result<Box<dyn ByteStream>, Error> {
        let stream = self
            .data
            .take()
            .ok_or(Error::Internal("data stream already taken"))?;
        Ok(Box::new(stream))
    }

    /// Always Ok: WebRTC cannot tell a hang-up from a lost link.
    async fn closed(&mut self) -> Result<(), Error> {
        let reason = closed(&mut self.link).await;
        tracing::debug!("peer hung up: {reason}");
        Ok(())
    }

    async fn close(&mut self, _ok: bool) {
        mark_closed(&self.link_tx, "closed locally");
        if let Err(e) = self.pc.close().await {
            tracing::debug!("webrtc close: {e}");
        }
    }
}

#[cfg(test)]
#[path = "tests/webrtc.rs"]
mod tests;
