use std::collections::BTreeMap;
use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::{Bytes, BytesMut};
use lanvox_net::{adapters::StdUdpDatagramSocket, AsyncDatagramSocket};
use lanvox_proto::{MediaPacketHeader, MediaPacketType, SignalingMessage, MEDIA_HEADER_LEN};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, Mutex, Notify};
use tokio::task::JoinHandle;

use crate::send_fence::poll_fenced;
use crate::socket::{DatagramIo, UDP_MTU};
use crate::tls::{self, CertificateFingerprint, QuicIdentity};
use crate::{
    decode_nack_feedback, encode_nack_feedback, MediaRecoveryChannel, MediaSendFence,
    PrioritySendQueue, QueuedMediaPacket, RecoveryTelemetry, MAX_NACK_FEEDBACK_PAYLOAD,
    RETRANSMIT_HISTORY, VIDEO_STREAM_ID,
};

const CONTROL_LIMIT: usize = 64 * 1024;
const QUEUE_LIMIT: usize = 1024;
const CONTROL_PREFACE: &[u8; 4] = b"LVX1";
const SETUP_TIMEOUT: Duration = Duration::from_secs(15);
const PING_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("network error: {0}")]
    Network(#[from] lanvox_net::NetError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TLS configuration error: {0}")]
    Tls(String),
    #[error("QUIC error: {0}")]
    Quic(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("session is closed")]
    Closed,
    #[error("send queue is full")]
    QueueFull,
    #[error("operation timed out")]
    Timeout,
}

fn quic_error(error: impl std::fmt::Display) -> TransportError {
    TransportError::Quic(error.to_string())
}

/// TLS 1.3/ALPN lanvox/1, mutually pinned peer certificates and RFC 9221 media.
/// All pins must come from an authenticated room channel, never unauthenticated
/// discovery. The allowlist is shared by inbound and outbound handshakes. Inspect
/// session.peer_fingerprint() to associate an accepted connection with a member.
/// Construct inside a Tokio runtime. Dropping the endpoint closes its sessions.
pub struct QuicMediaEndpoint {
    endpoint: quinn::Endpoint,
    io: Arc<DatagramIo>,
    explicit_close: AtomicBool,
}

impl QuicMediaEndpoint {
    pub fn from_socket(
        socket: Arc<dyn AsyncDatagramSocket>,
        identity: &QuicIdentity,
        trusted_peers: Vec<CertificateFingerprint>,
    ) -> Result<Self, TransportError> {
        let (mut server, mut client) = tls::configs(identity, trusted_peers)?;
        let mut transport = quinn::TransportConfig::default();
        transport
            .initial_mtu(UDP_MTU as u16)
            .min_mtu(UDP_MTU as u16)
            .mtu_discovery_config(None)
            .keep_alive_interval(Some(Duration::from_secs(5)))
            .max_idle_timeout(Some(Duration::from_secs(15).try_into().unwrap()))
            .datagram_receive_buffer_size(Some(256 * UDP_MTU))
            .datagram_send_buffer_size(64 * UDP_MTU)
            .max_concurrent_bidi_streams(1u32.into())
            .max_concurrent_uni_streams(0u32.into());
        let transport = Arc::new(transport);
        server.transport_config(transport.clone());
        client.transport_config(transport);
        let mut config = quinn::EndpointConfig::default();
        config
            .max_udp_payload_size(UDP_MTU as u16)
            .map_err(quic_error)?;
        let io = DatagramIo::new(socket)?;
        let mut endpoint = quinn::Endpoint::new_with_abstract_socket(
            config,
            Some(server),
            io.clone(),
            Arc::new(quinn::TokioRuntime),
        )?;
        endpoint.set_default_client_config(client);
        Ok(Self {
            endpoint,
            io,
            explicit_close: AtomicBool::new(false),
        })
    }

    /// Direct Docker/LAN UDP uses exactly the same abstract socket and QUIC code.
    pub async fn bind_udp(
        address: SocketAddr,
        identity: &QuicIdentity,
        trusted_peers: Vec<CertificateFingerprint>,
    ) -> Result<Self, TransportError> {
        Self::from_socket(
            Arc::new(StdUdpDatagramSocket::bind(address).await?),
            identity,
            trusted_peers,
        )
    }

    pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
        Ok(self.endpoint.local_addr()?)
    }

    pub async fn connect(&self, remote: SocketAddr) -> Result<QuicPeerSession, TransportError> {
        tokio::time::timeout(SETUP_TIMEOUT, async {
            let connection = self
                .endpoint
                .connect(remote, tls::SERVER_NAME)
                .map_err(|error| self.connect_error("connect_create", error))?
                .await
                .map_err(|error| self.connect_error("handshake", error))?;
            let (mut send, recv) = connection
                .open_bi()
                .await
                .map_err(|error| self.connect_error("open_control", error))?;
            // Opening alone is lazy in Quinn; write a preface so accept_bi wakes
            // without requiring the application to send Hello concurrently.
            send.write_all(CONTROL_PREFACE)
                .await
                .map_err(|error| self.connect_error("write_preface", error))?;
            Ok(QuicPeerSession::start(connection, send, recv))
        })
        .await
        .map_err(|_| TransportError::Timeout)?
    }

    pub async fn accept(&self) -> Result<QuicPeerSession, TransportError> {
        let incoming = self.endpoint.accept().await.ok_or(TransportError::Closed)?;
        tokio::time::timeout(SETUP_TIMEOUT, async {
            let connection = incoming.await.map_err(quic_error)?;
            let (send, mut recv) = connection.accept_bi().await.map_err(quic_error)?;
            let mut preface = [0u8; 4];
            recv.read_exact(&mut preface).await.map_err(quic_error)?;
            if &preface != CONTROL_PREFACE {
                connection.close(1u32.into(), b"bad control preface");
                return Err(TransportError::Protocol(
                    "invalid control stream preface".into(),
                ));
            }
            Ok(QuicPeerSession::start(connection, send, recv))
        })
        .await
        .map_err(|_| TransportError::Timeout)?
    }

    pub fn close(&self) {
        self.explicit_close.store(true, Ordering::Release);
        self.endpoint.close(0u32.into(), b"endpoint closed");
    }

    fn connect_error(&self, stage: &'static str, error: impl std::fmt::Display) -> TransportError {
        let io = self.io.snapshot();
        let first_failure = io
            .first_failure
            .map(|failure| (failure.stage, failure.kind, failure.raw_os_error));
        TransportError::Quic(format!(
            "{stage}: {error}; explicit_close={}; io_closed={}; first_io_failure={first_failure:?}",
            self.explicit_close.load(Ordering::Acquire),
            io.closed,
        ))
    }
    pub async fn wait_idle(&self) {
        self.endpoint.wait_idle().await;
    }

    /// Revoke this endpoint's I/O synchronously, including held dial handles.
    /// Unlike QUIC close/wait_idle, this cancels the actual datagram pumps.
    pub fn close_io(&self) {
        self.close();
        self.io.close();
    }

    /// Wait until the pumps have dropped every backend reference they own.
    /// External owners of a caller-supplied socket remain the caller's concern.
    /// Canceling this wait does not undo close; a later call waits on the same
    /// durable acknowledgment, independently of Quinn's driver lifetime.
    pub async fn shutdown_io(&self) {
        self.close_io();
        self.io.shutdown().await;
    }
}

impl Drop for QuicMediaEndpoint {
    fn drop(&mut self) {
        self.close_io();
    }
}

/// Local connection identity, including reconnects with the same certificate.
/// Not serializable and not a remote identity or an authorization capability.
#[derive(Clone)]
pub struct MediaConnectionToken(Arc<()>);

impl PartialEq for MediaConnectionToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for MediaConnectionToken {}
impl std::fmt::Debug for MediaConnectionToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MediaConnectionToken(..)")
    }
}

/// Local pressure and QUIC activity, not bandwidth or video delivery estimates.
/// Quinn and the application queue are read sequentially, not atomically.
#[derive(Clone, Debug)]
pub struct MediaSendObservation {
    pub connection: MediaConnectionToken,
    pub observed_at: Instant,
    pub quic_sent_packets: u64,
    pub quic_lost_packets: u64,
    pub quic_congestion_events: u64,
    /// Quinn-generated UDP bytes, before the backend necessarily sends them.
    pub quic_tx_udp_bytes: u64,
    /// ACK frames received, including duplicates; not newly acknowledged packets.
    pub received_ack_frames: u64,
    pub quic_rtt: Option<Duration>,
    /// Includes the selected packet waiting for Quinn datagram buffer space.
    pub pending_packets: usize,
    /// LanVox media header plus payload, including that selected packet.
    pub pending_bytes: usize,
    pub oldest_pending_age: Option<Duration>,
    /// Whole-batch capacity rejection events containing Video or Fec.
    pub video_queue_full_events: u64,
    pub quic_datagram_buffer_available: usize,
    /// Original and repair Video/Fec packets accepted into Quinn, not delivered.
    pub video_quic_accepted_packets: u64,
    /// LanVox header plus payload bytes accepted into Quinn.
    pub video_quic_accepted_bytes: u64,
}

fn is_video(kind: MediaPacketType) -> bool {
    matches!(kind, MediaPacketType::Video | MediaPacketType::Fec)
}

#[derive(Default)]
struct MediaQueue {
    queue: PrioritySendQueue,
    len: usize,
    bytes: usize,
    inflight: Option<Instant>,
    closed: bool,
    video_queue_full_events: u64,
    video_quic_accepted_packets: u64,
    video_quic_accepted_bytes: u64,
}

impl MediaQueue {
    fn admit(&mut self, packets: Vec<QueuedMediaPacket>) -> Result<(), TransportError> {
        self.admit_at(packets, Instant::now())
    }

    fn admit_at(
        &mut self,
        packets: Vec<QueuedMediaPacket>,
        now: Instant,
    ) -> Result<(), TransportError> {
        if self.closed {
            return Err(TransportError::Closed);
        }
        if packets.iter().any(|packet| {
            packet
                .fence
                .as_ref()
                .is_some_and(|fence| !fence.is_current())
        }) {
            return Err(TransportError::Closed);
        }
        if packets.len() > QUEUE_LIMIT.saturating_sub(self.len) {
            if packets
                .iter()
                .any(|packet| is_video(packet.header.packet_type))
            {
                self.video_queue_full_events = self.video_queue_full_events.saturating_add(1);
            }
            return Err(TransportError::QueueFull);
        }
        for mut packet in packets {
            // Admission order under this lock also orders each priority FIFO.
            packet.enqueued_at = now;
            self.bytes += MEDIA_HEADER_LEN + packet.payload.len();
            self.len += 1;
            self.queue.push_packet(packet);
        }
        Ok(())
    }

    fn pop(&mut self) -> Option<QueuedMediaPacket> {
        if self.closed {
            return None;
        }
        debug_assert!(self.inflight.is_none());
        while let Some(packet) = self.queue.pop_packet() {
            if packet
                .fence
                .as_ref()
                .is_some_and(|fence| !fence.is_current())
            {
                self.len -= 1;
                self.bytes -= MEDIA_HEADER_LEN + packet.payload.len();
                continue;
            }
            self.inflight = Some(packet.enqueued_at);
            return Some(packet);
        }
        None
    }

    fn reselect(&mut self, packet: QueuedMediaPacket) -> bool {
        if self.closed {
            return false;
        }
        debug_assert!(self.inflight.is_some());
        if packet
            .fence
            .as_ref()
            .is_some_and(|fence| !fence.is_current())
        {
            return self.complete(&packet, false);
        }
        self.queue.push_packet_front(packet);
        self.inflight = None;
        true
    }

    fn complete(&mut self, packet: &QueuedMediaPacket, accepted: bool) -> bool {
        if self.closed {
            return false;
        }
        debug_assert!(self.inflight.is_some());
        let bytes = MEDIA_HEADER_LEN + packet.payload.len();
        self.len -= 1;
        self.bytes -= bytes;
        self.inflight = None;
        if accepted && is_video(packet.header.packet_type) {
            self.video_quic_accepted_packets = self.video_quic_accepted_packets.saturating_add(1);
            self.video_quic_accepted_bytes =
                self.video_quic_accepted_bytes.saturating_add(bytes as u64);
        }
        true
    }

    fn oldest_pending_age(&self, now: Instant) -> Option<Duration> {
        self.queue
            .oldest_enqueued_at()
            .into_iter()
            .chain(self.inflight)
            .min()
            .map(|time| now.saturating_duration_since(time))
    }

    fn close(&mut self) {
        self.closed = true;
        self.queue = PrioritySendQueue::default();
        self.len = 0;
        self.bytes = 0;
        self.inflight = None;
    }
}

// Also clears accounting if a worker is aborted while holding a popped packet.
struct MediaSenderGuard(Arc<StdMutex<MediaQueue>>);
impl Drop for MediaSenderGuard {
    fn drop(&mut self) {
        self.0.lock().unwrap().close();
    }
}

struct PendingPing {
    started: Instant,
    sent_at_ms: u64,
    response: oneshot::Sender<Duration>,
}
type Pings = Arc<StdMutex<BTreeMap<u64, PendingPing>>>;

struct PingGuard {
    pings: Pings,
    seq: u64,
}
impl Drop for PingGuard {
    fn drop(&mut self) {
        self.pings.lock().unwrap().remove(&self.seq);
    }
}

/// One reliable bidirectional control stream, one strict-priority media sender,
/// and independent unreliable media reception. Ping/Pong is handled automatically
/// even when the application is waiting for media instead of reading control.
/// Drop/close cancels the owned workers; no background task owns the session.
pub struct QuicPeerSession {
    connection: quinn::Connection,
    observation_token: MediaConnectionToken,
    control_send: mpsc::Sender<SignalingMessage>,
    control_receive: Mutex<mpsc::Receiver<Result<SignalingMessage, TransportError>>>,
    media: Arc<StdMutex<MediaQueue>>,
    media_ready: Arc<Notify>,
    recovery: Arc<StdMutex<MediaRecoveryChannel>>,
    pings: Pings,
    ping_seq: AtomicU64,
    measured_rtt: Arc<StdMutex<Option<Duration>>>,
    tasks: Vec<JoinHandle<()>>,
}

impl QuicPeerSession {
    fn start(
        connection: quinn::Connection,
        mut send: quinn::SendStream,
        mut recv: quinn::RecvStream,
    ) -> Self {
        let (control_send, mut outgoing) = mpsc::channel::<SignalingMessage>(128);
        let (incoming, control_receive) = mpsc::channel(128);
        let pings: Pings = Arc::new(StdMutex::new(BTreeMap::new()));
        let measured_rtt = Arc::new(StdMutex::new(None));
        let writer = {
            let connection = connection.clone();
            tokio::spawn(async move {
                while let Some(message) = outgoing.recv().await {
                    if let Err(error) = write_control(&mut send, &message).await {
                        tracing::debug!(%error, "QUIC control writer stopped");
                        connection.close(1u32.into(), b"control write failed");
                        break;
                    }
                }
            })
        };
        let reader = {
            let connection = connection.clone();
            let control_send = control_send.clone();
            let pings = pings.clone();
            let measured_rtt = measured_rtt.clone();
            tokio::spawn(async move {
                loop {
                    match read_control(&mut recv).await {
                        Ok(message) => {
                            match &message {
                                SignalingMessage::Ping { seq, sent_at_ms } => {
                                    if control_send
                                        .send(SignalingMessage::Pong {
                                            seq: *seq,
                                            echoed_at_ms: *sent_at_ms,
                                        })
                                        .await
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                SignalingMessage::Pong { seq, echoed_at_ms } => {
                                    let mut pings = pings.lock().unwrap();
                                    if pings
                                        .get(seq)
                                        .is_some_and(|ping| ping.sent_at_ms == *echoed_at_ms)
                                    {
                                        let ping = pings.remove(seq).unwrap();
                                        let rtt = ping.started.elapsed();
                                        *measured_rtt.lock().unwrap() = Some(rtt);
                                        let _ = ping.response.send(rtt);
                                    }
                                }
                                _ => {}
                            }
                            if incoming.send(Ok(message)).await.is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            connection.close(1u32.into(), b"control read failed");
                            pings.lock().unwrap().clear();
                            let _ = incoming.send(Err(error)).await;
                            break;
                        }
                    }
                }
            })
        };
        let media = Arc::new(StdMutex::new(MediaQueue::default()));
        let media_ready = Arc::new(Notify::new());
        let recovery = Arc::new(StdMutex::new(MediaRecoveryChannel::default()));
        let sender = {
            let connection = connection.clone();
            let media = media.clone();
            let ready = media_ready.clone();
            let recovery = recovery.clone();
            let guard = MediaSenderGuard(media.clone());
            tokio::spawn(async move {
                let _guard = guard;
                loop {
                    ready.notified().await;
                    loop {
                        let packet = {
                            let mut queue = media.lock().unwrap();
                            // Keep the selected packet counted until accepted,
                            // reserving its slot if congestion causes reselection.
                            queue.pop()
                        };
                        let Some(packet) = packet else {
                            break;
                        };
                        let QueuedMediaPacket {
                            header,
                            payload,
                            retransmit_of,
                            ..
                        } = &packet;
                        let deadline = retransmit_of.map(|sent_at| sent_at + RETRANSMIT_HISTORY);
                        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                            if !media.lock().unwrap().complete(&packet, false) {
                                return;
                            }
                            recovery.lock().unwrap().record_expired_drop();
                            continue;
                        }
                        let mut wire = BytesMut::with_capacity(MEDIA_HEADER_LEN + payload.len());
                        wire.extend_from_slice(&header.encode());
                        wire.extend_from_slice(payload);
                        let send_fence = packet.fence.clone();
                        // Only this worker can send media. Reselect when a voice
                        // enqueue interrupts an unsent/congested video packet.
                        let expired = async {
                            match deadline {
                                Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                                None => std::future::pending::<()>().await,
                            }
                        };
                        let result = tokio::select! {
                            biased;
                            _ = ready.notified() => {
                                if !media.lock().unwrap().reselect(packet) { return; }
                                continue;
                            }
                            _ = expired => {
                                if !media.lock().unwrap().complete(&packet, false) { return; }
                                recovery.lock().unwrap().record_expired_drop();
                                continue;
                            }
                            result = poll_fenced(send_fence.as_ref(), connection.send_datagram_wait(wire.freeze())) => result,
                        };
                        let Some(result) = result else {
                            if !media.lock().unwrap().complete(&packet, false) {
                                return;
                            }
                            continue;
                        };
                        if let Err(error) = result {
                            tracing::debug!(%error, "QUIC media sender stopped");
                            connection.close(1u32.into(), b"media send failed");
                            return;
                        }
                        if !media.lock().unwrap().complete(&packet, true) {
                            return;
                        }
                        let mut recovery = recovery.lock().unwrap();
                        if packet.retransmit_of.is_some() {
                            recovery.record_retransmit_sent();
                        } else {
                            recovery.record_sent_fenced(
                                packet.header,
                                packet.payload,
                                Instant::now(),
                                packet.fence,
                            );
                        }
                    }
                }
            })
        };
        Self {
            connection,
            observation_token: MediaConnectionToken(Arc::new(())),
            control_send,
            control_receive: Mutex::new(control_receive),
            media,
            media_ready,
            recovery,
            pings,
            ping_seq: AtomicU64::new(0),
            measured_rtt,
            tasks: vec![writer, reader, sender],
        }
    }

    pub fn remote_addr(&self) -> SocketAddr {
        self.connection.remote_address()
    }

    pub fn peer_fingerprint(&self) -> Option<CertificateFingerprint> {
        let identity = self
            .connection
            .peer_identity()?
            .downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
            .ok()?;
        use sha2::Digest;
        Some(sha2::Sha256::digest(identity.first()?.as_ref()).into())
    }

    pub async fn send_control(&self, message: SignalingMessage) -> Result<(), TransportError> {
        validate_control(&message)?;
        if self.connection.close_reason().is_some() {
            return Err(TransportError::Closed);
        }
        self.control_send
            .send(message)
            .await
            .map_err(|_| TransportError::Closed)
    }

    pub async fn recv_control(&self) -> Result<SignalingMessage, TransportError> {
        self.control_receive
            .lock()
            .await
            .recv()
            .await
            .ok_or(TransportError::Closed)?
    }

    /// RTT is measured with a monotonic local clock and a matched Ping/Pong, not
    /// by subtracting clocks from different machines. Echoed wall time is only a
    /// correlation field. Caller cancellation removes the pending probe.
    pub async fn ping(&self) -> Result<Duration, TransportError> {
        let seq = self.ping_seq.fetch_add(1, Ordering::Relaxed);
        let sent_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let (response, receiver) = oneshot::channel();
        {
            let mut pings = self.pings.lock().unwrap();
            if pings.len() >= 128 {
                return Err(TransportError::QueueFull);
            }
            pings.insert(
                seq,
                PendingPing {
                    started: Instant::now(),
                    sent_at_ms,
                    response,
                },
            );
        }
        let _guard = PingGuard {
            pings: self.pings.clone(),
            seq,
        };
        tokio::time::timeout(PING_TIMEOUT, async {
            self.send_control(SignalingMessage::Ping { seq, sent_at_ms })
                .await?;
            receiver.await.map_err(|_| TransportError::Closed)
        })
        .await
        .map_err(|_| TransportError::Timeout)?
    }

    pub fn measured_rtt(&self) -> Option<Duration> {
        *self.measured_rtt.lock().unwrap()
    }
    pub fn quic_rtt(&self) -> Duration {
        self.connection.rtt()
    }

    /// A bounded, synchronous snapshot of this connection's local pressure.
    /// The caller must still check its authenticated/current peer binding.
    pub fn media_send_observation(&self) -> Option<MediaSendObservation> {
        if self.connection.close_reason().is_some() {
            return None;
        }
        // Never hold the application queue mutex while taking Quinn's locks.
        let stats = self.connection.stats();
        let available = self.connection.datagram_send_buffer_space();
        let observed_at = Instant::now();
        let observation = {
            let queue = self.media.lock().unwrap();
            if queue.closed {
                return None;
            }
            MediaSendObservation {
                connection: self.observation_token.clone(),
                observed_at,
                quic_sent_packets: stats.path.sent_packets,
                quic_lost_packets: stats.path.lost_packets,
                quic_congestion_events: stats.path.congestion_events,
                quic_tx_udp_bytes: stats.udp_tx.bytes,
                received_ack_frames: stats.frame_rx.acks,
                quic_rtt: (!stats.path.rtt.is_zero()).then_some(stats.path.rtt),
                pending_packets: queue.len,
                pending_bytes: queue.bytes,
                oldest_pending_age: queue.oldest_pending_age(observed_at),
                video_queue_full_events: queue.video_queue_full_events,
                quic_datagram_buffer_available: available,
                video_quic_accepted_packets: queue.video_quic_accepted_packets,
                video_quic_accepted_bytes: queue.video_quic_accepted_bytes,
            }
        };
        self.connection
            .close_reason()
            .is_none()
            .then_some(observation)
    }

    /// Maximum media *payload*, after QUIC framing and the 16-byte LanVox header.
    pub fn max_media_payload(&self) -> usize {
        self.connection
            .max_datagram_size()
            .unwrap_or(0)
            .saturating_sub(MEDIA_HEADER_LEN)
    }

    pub fn enqueue_media(
        &self,
        header: MediaPacketHeader,
        payload: Bytes,
    ) -> Result<(), TransportError> {
        self.enqueue_media_batch(vec![(header, payload)])
    }

    /// Atomically enqueue a burst before draining it by strict QoS priority.
    /// Queue overflow is explicit; already queued media is never silently evicted.
    pub fn enqueue_media_batch(
        &self,
        packets: Vec<(MediaPacketHeader, Bytes)>,
    ) -> Result<(), TransportError> {
        self.enqueue_media_batch_inner(packets, None)
    }

    pub fn enqueue_media_batch_fenced(
        &self,
        packets: Vec<(MediaPacketHeader, Bytes)>,
        fence: MediaSendFence,
    ) -> Result<(), TransportError> {
        self.enqueue_media_batch_inner(packets, Some(fence))
    }

    fn enqueue_media_batch_inner(
        &self,
        packets: Vec<(MediaPacketHeader, Bytes)>,
        fence: Option<MediaSendFence>,
    ) -> Result<(), TransportError> {
        if self.connection.close_reason().is_some() {
            return Err(TransportError::Closed);
        }
        for (header, payload) in &packets {
            validate_media(header, payload)?;
            if payload.len() > self.max_media_payload() {
                return Err(TransportError::Protocol(
                    "media exceeds negotiated QUIC datagram capacity".into(),
                ));
            }
        }
        let mut queue = self.media.lock().unwrap();
        queue.admit(
            packets
                .into_iter()
                .map(|(header, payload)| QueuedMediaPacket {
                    fence: fence.clone(),
                    header,
                    payload,
                    retransmit_of: None,
                    enqueued_at: Instant::now(),
                })
                .collect(),
        )?;
        drop(queue);
        self.media_ready.notify_one();
        Ok(())
    }

    pub async fn recv_media(&self) -> Result<(MediaPacketHeader, Bytes), TransportError> {
        let packet = self.connection.read_datagram().await.map_err(quic_error)?;
        let header = MediaPacketHeader::decode(&packet)
            .map_err(|e| TransportError::Protocol(e.to_string()))?;
        let payload = packet.slice(MEDIA_HEADER_LEN..);
        validate_media(&header, &payload)?;
        self.recovery
            .lock()
            .unwrap()
            .observe(&header, Instant::now());
        Ok((header, payload))
    }

    pub fn nacks_due(&self) -> Vec<(u8, u16)> {
        self.recovery
            .lock()
            .unwrap()
            .nacks_due(Instant::now(), self.connection.rtt())
    }

    pub fn nacks_due_preview(&self) -> Vec<(u8, u16)> {
        self.recovery
            .lock()
            .unwrap()
            .nacks_due_preview(Instant::now(), self.connection.rtt())
    }

    pub fn commit_nacks(&self, nacks: &[(u8, u16)]) -> usize {
        self.recovery
            .lock()
            .unwrap()
            .commit_nacks(nacks, Instant::now())
    }

    pub fn recovery_telemetry(&self) -> RecoveryTelemetry {
        self.recovery.lock().unwrap().telemetry()
    }

    /// Queue one bounded video NACK batch through the normal control-feedback
    /// priority class. The batch is deliberately a media datagram so it shares
    /// the same authenticated QUIC session and cannot block the voice stream.
    pub fn enqueue_nack_feedback(&self, nacks: &[(u8, u16)]) -> Result<(), TransportError> {
        let payload = encode_nack_feedback(nacks).map_err(|error| {
            TransportError::Protocol(format!("invalid NACK feedback: {error:?}"))
        })?;
        let payload_len = u16::try_from(payload.len()).map_err(|_| {
            TransportError::Protocol("NACK feedback exceeds media payload length".into())
        })?;
        debug_assert!(payload.len() <= MAX_NACK_FEEDBACK_PAYLOAD);
        self.enqueue_media(
            MediaPacketHeader {
                version: lanvox_proto::media::MEDIA_PROTO_VERSION,
                packet_type: MediaPacketType::Feedback,
                flags: lanvox_proto::MediaFlags::default(),
                stream_id: VIDEO_STREAM_ID,
                packet_seq: 0,
                frame_id: 0,
                timestamp: 0,
                frag_index: 0,
                frag_count: 1,
                payload_len,
            },
            payload,
        )
    }

    /// Enqueue a video retransmission through the SAME priority queue. False means
    /// the sequence is unknown/expired or belongs to voice (which never NACKs).
    pub fn retransmit(&self, stream_id: u8, seq: u16) -> Result<bool, TransportError> {
        Ok(self.retransmit_nacks(&[(stream_id, seq)])? != 0)
    }

    /// Deduplicate one feedback list and atomically queue its available video
    /// packets. Overflow is explicit; originals and repairs are never evicted.
    pub fn retransmit_nacks(&self, nacks: &[(u8, u16)]) -> Result<usize, TransportError> {
        if self.connection.close_reason().is_some() {
            return Err(TransportError::Closed);
        }
        let packets = self
            .recovery
            .lock()
            .unwrap()
            .select_retransmissions(nacks, Instant::now());
        let count = packets.len();
        if count == 0 {
            return Ok(0);
        }
        let mut queue = self.media.lock().unwrap();
        queue.admit(
            packets
                .into_iter()
                .map(|packet| QueuedMediaPacket {
                    fence: packet.fence,
                    header: packet.header,
                    payload: packet.payload,
                    retransmit_of: Some(packet.sent_at),
                    enqueued_at: Instant::now(),
                })
                .collect(),
        )?;
        drop(queue);
        self.media_ready.notify_one();
        Ok(count)
    }

    pub fn close(&self) {
        // Serialize against admission/reselection without holding a Quinn lock.
        self.media.lock().unwrap().close();
        self.connection.close(0u32.into(), b"session closed");
        self.pings.lock().unwrap().clear();
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Drop for QuicPeerSession {
    fn drop(&mut self) {
        self.close();
    }
}

fn validate_media(header: &MediaPacketHeader, payload: &[u8]) -> Result<(), TransportError> {
    MediaPacketHeader::decode(&header.encode())
        .map_err(|e| TransportError::Protocol(e.to_string()))?;
    if header.version != lanvox_proto::media::MEDIA_PROTO_VERSION
        || usize::from(header.payload_len) != payload.len()
        || header.frag_count == 0
        || header.frag_index >= header.frag_count
    {
        return Err(TransportError::Protocol(
            "invalid media version, payload length or fragment index".into(),
        ));
    }
    if header.packet_type == MediaPacketType::Feedback {
        if header.stream_id != VIDEO_STREAM_ID
            || header.frag_index != 0
            || header.frag_count != 1
            || payload.len() > MAX_NACK_FEEDBACK_PAYLOAD
        {
            return Err(TransportError::Protocol(
                "invalid video feedback stream, fragment or payload size".into(),
            ));
        }
    }
    Ok(())
}

fn validate_control(message: &SignalingMessage) -> Result<Vec<u8>, TransportError> {
    let mut data = Vec::new();
    ciborium::into_writer(message, &mut data)
        .map_err(|e| TransportError::Protocol(e.to_string()))?;
    if data.len() > CONTROL_LIMIT {
        return Err(TransportError::Protocol(
            "control frame exceeds 64KiB".into(),
        ));
    }
    Ok(data)
}

async fn write_control(
    send: &mut quinn::SendStream,
    message: &SignalingMessage,
) -> Result<(), TransportError> {
    let data = validate_control(message)?;
    send.write_all(&(data.len() as u32).to_be_bytes())
        .await
        .map_err(quic_error)?;
    send.write_all(&data).await.map_err(quic_error)
}

async fn read_control(recv: &mut quinn::RecvStream) -> Result<SignalingMessage, TransportError> {
    let mut length = [0u8; 4];
    recv.read_exact(&mut length).await.map_err(quic_error)?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > CONTROL_LIMIT {
        return Err(TransportError::Protocol(
            "invalid control frame length".into(),
        ));
    }
    let mut data = vec![0u8; length];
    recv.read_exact(&mut data).await.map_err(quic_error)?;
    let mut cursor = Cursor::new(data.as_slice());
    let message =
        ciborium::from_reader(&mut cursor).map_err(|e| TransportError::Protocol(e.to_string()))?;
    if cursor.position() != length as u64 {
        return Err(TransportError::Protocol(
            "trailing bytes in control frame".into(),
        ));
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanvox_proto::{
        media::MEDIA_PROTO_VERSION, MediaFlags, MediaPacketType, NetworkMode, RoomTicket,
    };
    use tokio::time::timeout;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_send_eperm_loses_one_packet_then_same_backend_completes_real_quic() {
        struct FirstSendDenied {
            inner: StdUdpDatagramSocket,
            sends: AtomicU64,
        }
        #[async_trait::async_trait]
        impl AsyncDatagramSocket for FirstSendDenied {
            fn local_addr(&self) -> Result<SocketAddr, lanvox_net::NetError> {
                self.inner.local_addr()
            }
            async fn send_to(
                &self,
                buf: &[u8],
                target: SocketAddr,
            ) -> Result<usize, lanvox_net::NetError> {
                if self.sends.fetch_add(1, Ordering::Relaxed) == 0 {
                    return Err(std::io::Error::from_raw_os_error(1).into());
                }
                self.inner.send_to(buf, target).await
            }
            async fn recv_from(
                &self,
                buf: &mut [u8],
            ) -> Result<(usize, SocketAddr), lanvox_net::NetError> {
                self.inner.recv_from(buf).await
            }
        }
        let alice_id = QuicIdentity::generate().unwrap();
        let bob_id = QuicIdentity::generate().unwrap();
        let backend = Arc::new(FirstSendDenied {
            inner: StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap(),
            sends: AtomicU64::new(0),
        });
        let weak = Arc::downgrade(&backend);
        let alice =
            QuicMediaEndpoint::from_socket(backend.clone(), &alice_id, vec![bob_id.fingerprint()])
                .unwrap();
        drop(backend);
        let bob = QuicMediaEndpoint::bind_udp(
            "127.0.0.1:0".parse().unwrap(),
            &bob_id,
            vec![alice_id.fingerprint()],
        )
        .await
        .unwrap();
        timeout(Duration::from_secs(5), async {
            let (outgoing, incoming) =
                tokio::join!(alice.connect(bob.local_addr().unwrap()), bob.accept());
            let outgoing = outgoing.unwrap();
            let incoming = incoming.unwrap();
            let ping = SignalingMessage::Ping {
                seq: 7,
                sent_at_ms: 42,
            };
            outgoing.send_control(ping.clone()).await.unwrap();
            assert_eq!(incoming.recv_control().await.unwrap(), ping);
            assert!(weak.upgrade().unwrap().sends.load(Ordering::Relaxed) > 1);
            assert_eq!(alice.io.snapshot().first_failure, None);
            assert!(!alice.io.snapshot().closed);
            outgoing.close();
            incoming.close();
            tokio::join!(alice.shutdown_io(), bob.shutdown_io());
        })
        .await
        .expect("one EPERM is packet loss, not a dead shared endpoint");
        assert!(
            weak.upgrade().is_none(),
            "shutdown releases the original backend"
        );
    }

    #[tokio::test]
    async fn connect_diagnostics_distinguish_fatal_send_from_explicit_close() {
        struct SendDeniedSocket;
        #[async_trait::async_trait]
        impl AsyncDatagramSocket for SendDeniedSocket {
            fn local_addr(&self) -> Result<SocketAddr, lanvox_net::NetError> {
                Ok("127.0.0.1:12345".parse().unwrap())
            }
            async fn send_to(
                &self,
                _: &[u8],
                _: SocketAddr,
            ) -> Result<usize, lanvox_net::NetError> {
                Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into())
            }
            async fn recv_from(
                &self,
                _: &mut [u8],
            ) -> Result<(usize, SocketAddr), lanvox_net::NetError> {
                std::future::pending().await
            }
        }
        let identity = QuicIdentity::generate().unwrap();
        let peer = QuicIdentity::generate().unwrap();
        let endpoint = QuicMediaEndpoint::from_socket(
            Arc::new(SendDeniedSocket),
            &identity,
            vec![peer.fingerprint()],
        )
        .unwrap();
        let result = timeout(
            Duration::from_secs(2),
            endpoint.connect("127.0.0.1:12346".parse().unwrap()),
        )
        .await
        .expect("fatal send wakes Quinn handshake");
        let error = match result {
            Err(TransportError::Quic(error)) => error,
            _ => panic!("expected a diagnosed QUIC handshake failure"),
        };
        assert!(error.starts_with("handshake:"), "{error}");
        assert!(error.contains("explicit_close=false"), "{error}");
        assert!(error.contains("SendBackend"), "{error}");
        assert!(error.contains("PermissionDenied"), "{error}");
        assert!(
            !error.contains("12346"),
            "diagnostics do not add remote addresses"
        );
        endpoint.shutdown_io().await;

        let endpoint = QuicMediaEndpoint::from_socket(
            Arc::new(SendDeniedSocket),
            &identity,
            vec![peer.fingerprint()],
        )
        .unwrap();
        endpoint.close_io();
        let error = match endpoint.connect("127.0.0.1:12346".parse().unwrap()).await {
            Err(TransportError::Quic(error)) => error,
            _ => panic!("expected an explicitly closed endpoint to reject connect"),
        };
        assert!(error.starts_with("connect_create:"), "{error}");
        assert!(error.contains("explicit_close=true"), "{error}");
        assert!(error.contains("io_closed=true"), "{error}");
        assert!(error.contains("first_io_failure=None"), "{error}");
        endpoint.shutdown_io().await;
    }

    fn header(kind: MediaPacketType, seq: u16) -> MediaPacketHeader {
        MediaPacketHeader {
            version: MEDIA_PROTO_VERSION,
            packet_type: kind,
            flags: MediaFlags::default(),
            stream_id: match kind {
                MediaPacketType::Video | MediaPacketType::Feedback => VIDEO_STREAM_ID,
                _ => kind as u8,
            },
            packet_seq: seq,
            frame_id: 1,
            timestamp: 42,
            frag_index: 0,
            frag_count: 1,
            payload_len: 4,
        }
    }

    #[test]
    fn feedback_requires_one_complete_unfragmented_datagram() {
        let payload = b"nack";
        let mut fragmented = header(MediaPacketType::Feedback, 1);
        fragmented.frag_count = 2;
        assert!(validate_media(&fragmented, payload).is_err());

        let mut nonzero_index = header(MediaPacketType::Feedback, 1);
        nonzero_index.frag_index = 1;
        assert!(validate_media(&nonzero_index, payload).is_err());

        let complete = header(MediaPacketType::Feedback, 1);
        assert!(validate_media(&complete, payload).is_ok());
    }

    fn queued(kind: MediaPacketType, seq: u16, now: Instant) -> QueuedMediaPacket {
        QueuedMediaPacket {
            fence: None,
            header: header(kind, seq),
            payload: Bytes::from_static(b"test"),
            retransmit_of: None,
            enqueued_at: now,
        }
    }

    #[test]
    fn retired_queued_selected_and_reselected_packets_release_capacity() {
        let now = Instant::now();
        let root = crate::MediaSendAuthority::new();
        let child = root.child().unwrap();
        let mut queue = MediaQueue::default();
        let mut guarded = queued(MediaPacketType::Video, 1, now);
        guarded.fence = Some(child.fence());
        queue.admit(vec![guarded.clone(), guarded.clone()]).unwrap();
        let selected = queue.pop().unwrap();
        assert!(queue.reselect(selected));
        let selected = queue.pop().unwrap();
        child.revoke();
        assert!(queue.reselect(selected)); // drops selected instead of restoring it
        assert_eq!(queue.len, 1);
        assert!(queue.pop().is_none()); // drops queued without an inflight leak
        assert_eq!((queue.len, queue.bytes, queue.inflight), (0, 0, None));
        assert!(matches!(
            queue.admit(vec![guarded]),
            Err(TransportError::Closed)
        ));
        queue
            .admit(
                (0..QUEUE_LIMIT)
                    .map(|n| queued(MediaPacketType::Voice, n as u16, now))
                    .collect(),
            )
            .unwrap();
        assert_eq!(queue.len, QUEUE_LIMIT);
        assert_eq!(
            queue.pop().unwrap().header.packet_type,
            MediaPacketType::Voice
        );
    }

    #[test]
    fn media_observation_counts_popped_packets_and_preserves_priority_age() {
        let start = Instant::now();
        let later = start + Duration::from_millis(20);
        let unit = MEDIA_HEADER_LEN + 4;
        let mut queue = MediaQueue::default();
        queue
            .admit_at(vec![queued(MediaPacketType::Video, 1, start)], start)
            .unwrap();
        let video = queue.pop().unwrap();
        assert_eq!((queue.len, queue.bytes), (1, unit));
        assert_eq!(
            queue.oldest_pending_age(later),
            Some(Duration::from_millis(20))
        );
        queue
            .admit_at(vec![queued(MediaPacketType::Voice, 2, later)], later)
            .unwrap();
        assert!(queue.reselect(video));
        assert_eq!((queue.len, queue.bytes), (2, 2 * unit));
        let voice = queue.pop().unwrap();
        assert_eq!(voice.header.packet_type, MediaPacketType::Voice);
        assert!(queue.complete(&voice, true));
        assert_eq!(queue.video_quic_accepted_packets, 0);
        let video = queue.pop().unwrap();
        assert_eq!(video.enqueued_at, start);
        assert!(queue.complete(&video, true));
        assert_eq!((queue.len, queue.bytes), (0, 0));
        assert_eq!(queue.oldest_pending_age(later), None);
        assert_eq!(
            (
                queue.video_quic_accepted_packets,
                queue.video_quic_accepted_bytes
            ),
            (1, unit as u64)
        );
    }

    #[test]
    fn media_capacity_rejects_whole_batches_and_only_counts_video_capacity_events() {
        let now = Instant::now();
        let mut queue = MediaQueue::default();
        queue
            .admit_at(
                (0..QUEUE_LIMIT)
                    .map(|seq| queued(MediaPacketType::Voice, seq as u16, now))
                    .collect(),
                now,
            )
            .unwrap();
        let selected = queue.pop().unwrap();
        assert!(matches!(
            queue.admit(vec![queued(MediaPacketType::Voice, 0, now)]),
            Err(TransportError::QueueFull)
        ));
        assert_eq!(queue.video_queue_full_events, 0);
        for kind in [MediaPacketType::Video, MediaPacketType::Fec] {
            assert!(matches!(
                queue.admit(vec![queued(kind, 0, now), queued(kind, 1, now)]),
                Err(TransportError::QueueFull)
            ));
        }
        assert_eq!(queue.video_queue_full_events, 2);
        assert_eq!(queue.len, QUEUE_LIMIT);
        assert_eq!(queue.bytes, QUEUE_LIMIT * (MEDIA_HEADER_LEN + 4));
        assert!(queue.complete(&selected, true));
        assert_eq!(queue.len, QUEUE_LIMIT - 1);
        queue.close();
        assert_eq!((queue.len, queue.bytes), (0, 0));
        assert!(queue.inflight.is_none() && queue.queue.pop_packet().is_none());
        assert_eq!(queue.oldest_pending_age(now), None);
        assert!(matches!(
            queue.admit(vec![queued(MediaPacketType::Video, 0, now)]),
            Err(TransportError::Closed)
        ));
        assert_eq!(queue.video_queue_full_events, 2);

        let mut saturated = MediaQueue {
            video_queue_full_events: u64::MAX,
            ..Default::default()
        };
        saturated
            .admit_at(
                (0..QUEUE_LIMIT)
                    .map(|seq| queued(MediaPacketType::Voice, seq as u16, now))
                    .collect(),
                now,
            )
            .unwrap();
        assert!(matches!(
            saturated.admit(vec![queued(MediaPacketType::Fec, 0, now)]),
            Err(TransportError::QueueFull)
        ));
        assert_eq!(saturated.video_queue_full_events, u64::MAX);
    }

    #[test]
    fn repair_reselection_preserves_deadline_and_counts_only_quinn_acceptance() {
        let now = Instant::now();
        let original = now - Duration::from_millis(10);
        let mut packet = queued(MediaPacketType::Video, 1, now);
        packet.retransmit_of = Some(original);
        let mut queue = MediaQueue::default();
        queue.admit_at(vec![packet], now).unwrap();
        for _ in 0..3 {
            let repair = queue.pop().unwrap();
            assert_eq!(repair.retransmit_of, Some(original));
            assert_eq!(repair.enqueued_at, now);
            assert!(queue.reselect(repair));
        }
        let repair = queue.pop().unwrap();
        assert!(queue.complete(&repair, false)); // expired, not accepted
        assert_eq!(queue.video_quic_accepted_packets, 0);
        let mut repair = queued(MediaPacketType::Fec, 2, now);
        repair.retransmit_of = Some(original);
        queue.admit_at(vec![repair], now).unwrap();
        let repair = queue.pop().unwrap();
        assert!(queue.complete(&repair, true));
        assert_eq!(queue.video_quic_accepted_packets, 1);
        assert_eq!(
            queue.video_quic_accepted_bytes,
            (MEDIA_HEADER_LEN + 4) as u64
        );
        queue.video_quic_accepted_packets = u64::MAX;
        queue.video_quic_accepted_bytes = u64::MAX;
        queue
            .admit(vec![queued(MediaPacketType::Video, 3, now)])
            .unwrap();
        let packet = queue.pop().unwrap();
        queue.complete(&packet, true);
        assert_eq!(queue.video_quic_accepted_packets, u64::MAX);
        assert_eq!(queue.video_quic_accepted_bytes, u64::MAX);
    }

    #[test]
    fn closed_or_aborted_sender_cannot_restore_an_inflight_packet() {
        let now = Instant::now();
        let media = Arc::new(StdMutex::new(MediaQueue::default()));
        let guard = MediaSenderGuard(media.clone());
        media
            .lock()
            .unwrap()
            .admit(vec![queued(MediaPacketType::Video, 1, now)])
            .unwrap();
        let packet = media.lock().unwrap().pop().unwrap();
        drop(guard);
        let mut queue = media.lock().unwrap();
        assert!(queue.closed);
        assert_eq!((queue.len, queue.bytes), (0, 0));
        assert!(!queue.complete(&packet, true));
        assert!(!queue.reselect(packet));
        assert_eq!(queue.video_quic_accepted_packets, 0);
    }

    #[tokio::test]
    async fn real_quic_fenced_pending_send_cancels_without_backend_release_or_repair() {
        use std::sync::atomic::AtomicBool;
        struct GatedSocket {
            inner: StdUdpDatagramSocket,
            blocked: AtomicBool,
            entered: Notify,
            release: Notify,
        }
        #[async_trait::async_trait]
        impl AsyncDatagramSocket for GatedSocket {
            fn local_addr(&self) -> Result<SocketAddr, lanvox_net::NetError> {
                self.inner.local_addr()
            }
            async fn send_to(
                &self,
                buf: &[u8],
                target: SocketAddr,
            ) -> Result<usize, lanvox_net::NetError> {
                while self.blocked.load(Ordering::Acquire) {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
                self.inner.send_to(buf, target).await
            }
            async fn recv_from(
                &self,
                buf: &mut [u8],
            ) -> Result<(usize, SocketAddr), lanvox_net::NetError> {
                self.inner.recv_from(buf).await
            }
        }
        timeout(Duration::from_secs(15), async {
            let alice = QuicIdentity::generate().unwrap();
            let bob = QuicIdentity::generate().unwrap();
            let backend = Arc::new(GatedSocket {
                inner: StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                    .await
                    .unwrap(),
                blocked: AtomicBool::new(false),
                entered: Notify::new(),
                release: Notify::new(),
            });
            let a =
                QuicMediaEndpoint::from_socket(backend.clone(), &alice, vec![bob.fingerprint()])
                    .unwrap();
            let b = QuicMediaEndpoint::bind_udp(
                "127.0.0.1:0".parse().unwrap(),
                &bob,
                vec![alice.fingerprint()],
            )
            .await
            .unwrap();
            let (outgoing, incoming) = tokio::join!(a.connect(b.local_addr().unwrap()), b.accept());
            let outgoing = outgoing.unwrap();
            let incoming = incoming.unwrap();
            outgoing.ping().await.unwrap();
            backend.blocked.store(true, Ordering::Release);
            let root = crate::MediaSendAuthority::new();
            let child = root.child().unwrap();
            let payload = Bytes::from(vec![8; 1000]);
            outgoing
                .enqueue_media_batch_fenced(
                    (0..QUEUE_LIMIT)
                        .map(|seq| {
                            let mut h = header(MediaPacketType::Video, seq as u16);
                            h.payload_len = payload.len() as u16;
                            (h, payload.clone())
                        })
                        .collect(),
                    child.fence(),
                )
                .unwrap();
            backend.entered.notified().await;
            timeout(Duration::from_secs(3), async {
                loop {
                    let observation = outgoing.media_send_observation().unwrap();
                    if outgoing.media.lock().unwrap().inflight.is_some()
                        && observation.pending_packets > 0
                        && observation.video_quic_accepted_packets > 0
                        && observation.quic_datagram_buffer_available
                            < MEDIA_HEADER_LEN + payload.len()
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("real Quinn congestion reaches pending fenced send");
            root.revoke();
            // The backend is STILL blocked. Only fence cancellation can finish
            // the selected future and drain the now-retired application queue.
            let accepted = timeout(Duration::from_secs(3), async {
                loop {
                    let observation = outgoing.media_send_observation().unwrap();
                    if observation.pending_packets == 0 {
                        assert_eq!(observation.pending_bytes, 0);
                        break observation.video_quic_accepted_packets;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("revoke wakes real pending send without socket progress");
            assert!(accepted > 0 && accepted < QUEUE_LIMIT as u64);
            assert!(!outgoing
                .retransmit(MediaPacketType::Video as u8, 0)
                .unwrap());
            backend.blocked.store(false, Ordering::Release);
            backend.release.notify_one();
            outgoing
                .enqueue_media(
                    header(MediaPacketType::Voice, 6000),
                    Bytes::from_static(b"live"),
                )
                .unwrap();
            loop {
                let (h, bytes) = incoming.recv_media().await.unwrap();
                if h.packet_type == MediaPacketType::Voice {
                    assert_eq!(bytes.as_ref(), b"live");
                    break;
                }
                // Packets accepted BEFORE revoke may remain in Quinn/kernel.
            }
            assert_eq!(
                outgoing
                    .media_send_observation()
                    .unwrap()
                    .video_quic_accepted_packets,
                accepted
            );
            outgoing.close();
            incoming.close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn real_quic_observation_includes_blocked_inflight_and_rejects_closed_admission() {
        use std::sync::atomic::AtomicBool;

        struct GatedSocket {
            inner: StdUdpDatagramSocket,
            blocked: AtomicBool,
            entered: Notify,
            release: Notify,
        }
        #[async_trait::async_trait]
        impl AsyncDatagramSocket for GatedSocket {
            fn local_addr(&self) -> Result<SocketAddr, lanvox_net::NetError> {
                self.inner.local_addr()
            }
            async fn send_to(
                &self,
                buf: &[u8],
                target: SocketAddr,
            ) -> Result<usize, lanvox_net::NetError> {
                while self.blocked.load(Ordering::Acquire) {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
                self.inner.send_to(buf, target).await
            }
            async fn recv_from(
                &self,
                buf: &mut [u8],
            ) -> Result<(usize, SocketAddr), lanvox_net::NetError> {
                self.inner.recv_from(buf).await
            }
        }

        timeout(Duration::from_secs(15), async {
            let alice = QuicIdentity::generate().unwrap();
            let bob = QuicIdentity::generate().unwrap();
            let backend = Arc::new(GatedSocket {
                inner: StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                    .await
                    .unwrap(),
                blocked: AtomicBool::new(false),
                entered: Notify::new(),
                release: Notify::new(),
            });
            let a =
                QuicMediaEndpoint::from_socket(backend.clone(), &alice, vec![bob.fingerprint()])
                    .unwrap();
            let b = QuicMediaEndpoint::bind_udp(
                "127.0.0.1:0".parse().unwrap(),
                &bob,
                vec![alice.fingerprint()],
            )
            .await
            .unwrap();
            let (outgoing, incoming) = tokio::join!(a.connect(b.local_addr().unwrap()), b.accept());
            let outgoing = outgoing.unwrap();
            let incoming = incoming.unwrap();
            outgoing.ping().await.unwrap();
            let before = outgoing.media_send_observation().unwrap();
            assert!(before.quic_rtt.is_some());
            assert_eq!(before.pending_packets, 0);
            assert_eq!(before.oldest_pending_age, None);
            assert_eq!(before.connection, before.connection.clone());
            assert_ne!(
                before.connection,
                incoming.media_send_observation().unwrap().connection
            );

            backend.blocked.store(true, Ordering::Release);
            let payload = Bytes::from(vec![7; 1000]);
            let batch: Vec<_> = (0..QUEUE_LIMIT)
                .map(|seq| {
                    let mut header = header(MediaPacketType::Video, seq as u16);
                    header.payload_len = payload.len() as u16;
                    (header, payload.clone())
                })
                .collect();
            outgoing.enqueue_media_batch(batch).unwrap();
            backend.entered.notified().await;
            let blocked = timeout(Duration::from_secs(3), async {
                loop {
                    let observation = outgoing.media_send_observation().unwrap();
                    let inflight = outgoing.media.lock().unwrap().inflight.is_some();
                    if inflight
                        && observation.pending_packets > 0
                        && observation.video_quic_accepted_packets > 0
                        && observation.quic_datagram_buffer_available
                            < MEDIA_HEADER_LEN + payload.len()
                    {
                        break observation;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("real backend gate must fill Quinn and leave a popped media packet waiting");
            assert_eq!(
                blocked.pending_bytes,
                blocked.pending_packets * (MEDIA_HEADER_LEN + payload.len())
            );
            assert!(blocked.oldest_pending_age.is_some());
            assert_eq!(
                blocked.pending_packets as u64 + blocked.video_quic_accepted_packets,
                QUEUE_LIMIT as u64
            );
            assert!(matches!(
                outgoing.enqueue_media_batch(
                    (0..QUEUE_LIMIT)
                        .map(|_| (header(MediaPacketType::Fec, 0), Bytes::from_static(b"test")))
                        .collect()
                ),
                Err(TransportError::QueueFull)
            ));
            assert_eq!(
                outgoing
                    .media_send_observation()
                    .unwrap()
                    .video_queue_full_events,
                1
            );
            let mut oversized = header(MediaPacketType::Video, 0);
            oversized.payload_len = 1200;
            assert!(matches!(
                outgoing.enqueue_media(oversized, Bytes::from(vec![0; 1200])),
                Err(TransportError::Protocol(_))
            ));
            assert_eq!(
                outgoing
                    .media_send_observation()
                    .unwrap()
                    .video_queue_full_events,
                1
            );

            backend.blocked.store(false, Ordering::Release);
            backend.release.notify_one();
            let (received, bytes) = incoming.recv_media().await.unwrap();
            assert_eq!(received.packet_type, MediaPacketType::Video);
            assert_eq!(bytes.len(), payload.len());
            let after = timeout(Duration::from_secs(6), async {
                loop {
                    let observation = outgoing.media_send_observation().unwrap();
                    if observation.pending_packets == 0 {
                        break observation;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("release must drain the application queue");
            assert_eq!(after.connection, before.connection);
            assert_eq!((after.pending_bytes, after.oldest_pending_age), (0, None));
            assert_eq!(after.video_quic_accepted_packets, QUEUE_LIMIT as u64);
            assert_eq!(
                after.video_quic_accepted_bytes,
                (QUEUE_LIMIT * (MEDIA_HEADER_LEN + payload.len())) as u64
            );
            assert!(after.quic_tx_udp_bytes >= before.quic_tx_udp_bytes);
            assert!(after.quic_sent_packets >= before.quic_sent_packets);
            outgoing.close();
            assert!(outgoing.media_send_observation().is_none());
            assert!(matches!(
                outgoing.enqueue_media(
                    header(MediaPacketType::Video, 0),
                    Bytes::from_static(b"test")
                ),
                Err(TransportError::Closed)
            ));
            {
                let queue = outgoing.media.lock().unwrap();
                assert_eq!((queue.len, queue.bytes), (0, 0));
            }
            incoming.close();
            // A same-address, same-certificate reconnect gets a fresh identity.
            let (replacement, accepted) =
                tokio::join!(a.connect(b.local_addr().unwrap()), b.accept());
            let replacement = replacement.unwrap();
            let accepted = accepted.unwrap();
            assert_eq!(replacement.peer_fingerprint(), outgoing.peer_fingerprint());
            assert_ne!(
                replacement.media_send_observation().unwrap().connection,
                before.connection
            );
            // Actual worker cancellation, even before its first poll, closes
            // accounting through the captured guard and rejects new admission.
            replacement.tasks[2].abort();
            timeout(Duration::from_secs(1), async {
                while !replacement.media.lock().unwrap().closed {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("aborted sender must release its queue");
            assert!(replacement.media_send_observation().is_none());
            assert!(matches!(
                replacement.enqueue_media(
                    header(MediaPacketType::Video, 0),
                    Bytes::from_static(b"test")
                ),
                Err(TransportError::Closed)
            ));
            replacement.close();
            accepted.close();
            a.close();
            b.close();
        })
        .await
        .expect("bounded real QUIC pressure observation");
    }

    async fn exercise(
        a: &QuicMediaEndpoint,
        b: &QuicMediaEndpoint,
        a_pin: CertificateFingerprint,
        b_pin: CertificateFingerprint,
    ) {
        let (outgoing, incoming) = timeout(Duration::from_secs(20), async {
            tokio::join!(a.connect(b.local_addr().unwrap()), b.accept())
        })
        .await
        .expect("real QUIC handshake and bidirectional stream");
        let outgoing = outgoing.unwrap();
        let incoming = incoming.unwrap();
        assert_eq!(outgoing.peer_fingerprint(), Some(b_pin));
        assert_eq!(incoming.peer_fingerprint(), Some(a_pin));
        for session in [&outgoing, &incoming] {
            let handshake = session
                .connection
                .handshake_data()
                .unwrap()
                .downcast::<quinn::crypto::rustls::HandshakeData>()
                .unwrap();
            assert_eq!(handshake.protocol.as_deref(), Some(tls::ALPN));
            assert_eq!(session.connection.stats().path.current_mtu, UDP_MTU as u16);
        }
        assert!(outgoing.max_media_payload() > 1000);
        assert!(outgoing.max_media_payload() < UDP_MTU - MEDIA_HEADER_LEN);
        let hello = SignalingMessage::Hello {
            peer_id: "alice".into(),
            display_name: "Alice".into(),
            protocol_version: 1,
            member_state_v2: false,
            opus_voice_v1: false,
            opus_voice_fec_v1: false,
            game_audio_stereo_v1: false,
        };
        outgoing.send_control(hello.clone()).await.unwrap();
        assert_eq!(incoming.recv_control().await.unwrap(), hello);
        let reply = SignalingMessage::Hello {
            peer_id: "bob".into(),
            display_name: "Bob".into(),
            protocol_version: 1,
            member_state_v2: false,
            opus_voice_v1: false,
            opus_voice_fec_v1: false,
            game_audio_stereo_v1: false,
        };
        incoming.send_control(reply.clone()).await.unwrap();
        assert_eq!(outgoing.recv_control().await.unwrap(), reply);
        let rtt = outgoing.ping().await.unwrap();
        assert!(rtt > Duration::ZERO && rtt < PING_TIMEOUT);
        assert_eq!(outgoing.measured_rtt(), Some(rtt));
        let SignalingMessage::Ping { seq, sent_at_ms } = incoming.recv_control().await.unwrap()
        else {
            panic!("expected actual Ping")
        };
        assert_eq!(
            outgoing.recv_control().await.unwrap(),
            SignalingMessage::Pong {
                seq,
                echoed_at_ms: sent_at_ms
            }
        );
        assert!(incoming.ping().await.unwrap() < PING_TIMEOUT);

        // One atomic burst deliberately starts with video. The actual QUIC
        // datagrams must leave the priority queue in the opposite QoS order.
        outgoing
            .enqueue_media_batch(vec![
                (
                    header(MediaPacketType::Video, 1),
                    Bytes::from_static(b"vid1"),
                ),
                (
                    header(MediaPacketType::GameAudio, 1),
                    Bytes::from_static(b"game"),
                ),
                (
                    header(MediaPacketType::Feedback, 1),
                    Bytes::from_static(b"nack"),
                ),
                (
                    header(MediaPacketType::Voice, 1),
                    Bytes::from_static(b"vox1"),
                ),
            ])
            .unwrap();
        for (kind, payload) in [
            (MediaPacketType::Voice, b"vox1"),
            (MediaPacketType::Feedback, b"nack"),
            (MediaPacketType::GameAudio, b"game"),
            (MediaPacketType::Video, b"vid1"),
        ] {
            let (received, bytes) = timeout(Duration::from_secs(5), incoming.recv_media())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(received, header(kind, 1));
            assert_eq!(bytes.as_ref(), payload);
        }
        // Recovery requests use the same QoS queue, not a bypass send path.
        assert!(!outgoing
            .retransmit(MediaPacketType::Voice as u8, 1)
            .unwrap());
        assert!(outgoing
            .retransmit(MediaPacketType::Video as u8, 1)
            .unwrap());
        assert_eq!(incoming.recv_media().await.unwrap().1.as_ref(), b"vid1");
        assert!(!outgoing.retransmit(255, 999).unwrap());
        incoming
            .enqueue_media(
                header(MediaPacketType::Voice, 1),
                Bytes::from_static(b"vox2"),
            )
            .unwrap();
        incoming
            .enqueue_media(
                header(MediaPacketType::Video, 1),
                Bytes::from_static(b"vid2"),
            )
            .unwrap();
        assert_eq!(outgoing.recv_media().await.unwrap().1.as_ref(), b"vox2");
        assert_eq!(outgoing.recv_media().await.unwrap().1.as_ref(), b"vid2");
        assert!(outgoing
            .enqueue_media(
                header(MediaPacketType::Voice, 2),
                Bytes::from_static(b"bad length")
            )
            .is_err());
        let mut oversized = header(MediaPacketType::Video, 2);
        oversized.payload_len = 1200;
        assert!(outgoing
            .enqueue_media(oversized, Bytes::from(vec![0; 1200]))
            .is_err());
        outgoing.close();
        assert!(outgoing.send_control(hello).await.is_err());
        assert!(timeout(Duration::from_secs(5), incoming.recv_media())
            .await
            .unwrap()
            .is_err());
    }

    #[tokio::test]
    async fn real_ipv4_and_ipv6_udp_quic_hello_ping_pong_and_priority_media() {
        timeout(Duration::from_secs(30), async {
            for address in ["127.0.0.1:0", "[::1]:0"] {
                let alice = QuicIdentity::generate().unwrap();
                let bob = QuicIdentity::generate().unwrap();
                let a = QuicMediaEndpoint::bind_udp(
                    address.parse().unwrap(),
                    &alice,
                    vec![bob.fingerprint()],
                )
                .await
                .unwrap();
                let b = QuicMediaEndpoint::bind_udp(
                    address.parse().unwrap(),
                    &bob,
                    vec![alice.fingerprint()],
                )
                .await
                .unwrap();
                exercise(&a, &b, alice.fingerprint(), bob.fingerprint()).await;
                a.close();
                b.close();
                tokio::join!(a.wait_idle(), b.wait_idle());
            }
        })
        .await
        .expect("real UDP integration deadline");
    }

    #[tokio::test]
    async fn real_loopback_quic_prioritizes_voice_under_video_bursts_and_recovers_nacked_video() {
        const VIDEO_BURST: u16 = 192;
        const VOICE_BURST: u16 = 12;
        const ROUNDS: u16 = 4;
        const REPAIR_VOICE: u16 = 1000;

        fn load_packet(kind: MediaPacketType, seq: u16) -> (MediaPacketHeader, Bytes) {
            let payload =
                Bytes::from(seq.to_be_bytes().repeat(if kind == MediaPacketType::Video {
                    512
                } else {
                    12
                }));
            let mut header = header(kind, seq);
            header.stream_id = if kind == MediaPacketType::Voice {
                crate::VOICE_STREAM_ID
            } else {
                2
            };
            header.frame_id = u32::from(seq) + 100;
            header.timestamp = u32::from(seq) * 3000;
            header.flags = MediaFlags::new(MediaFlags::END_OF_FRAME);
            header.payload_len = payload.len() as u16;
            (header, payload)
        }

        timeout(Duration::from_secs(20), async {
            let alice = QuicIdentity::generate().unwrap();
            let bob = QuicIdentity::generate().unwrap();
            let a = QuicMediaEndpoint::bind_udp(
                "127.0.0.1:0".parse().unwrap(),
                &alice,
                vec![bob.fingerprint()],
            )
            .await
            .unwrap();
            let b = QuicMediaEndpoint::bind_udp(
                "127.0.0.1:0".parse().unwrap(),
                &bob,
                vec![alice.fingerprint()],
            )
            .await
            .unwrap();
            let (outgoing, incoming) = tokio::join!(a.connect(b.local_addr().unwrap()), b.accept());
            let outgoing = outgoing.unwrap();
            let incoming = incoming.unwrap();

            // 768 x 1024-byte video payloads, sharing the real QUIC send path with
            // 49 voice packets. Each burst starts with video and appends voice LAST.
            // Atomic enqueue makes the queued-priority assertion deterministic;
            // already-submitted QUIC/UDP datagrams are deliberately not preempted.
            for round in 0..ROUNDS {
                let mut burst: Vec<_> = (0..VIDEO_BURST)
                    .map(|seq| load_packet(MediaPacketType::Video, round * VIDEO_BURST + seq))
                    .collect();
                burst.extend((0..VOICE_BURST).map(|seq| {
                    load_packet(MediaPacketType::Voice, (round * VOICE_BURST + seq) * 2)
                }));
                outgoing.enqueue_media_batch(burst).unwrap();
                for seq in 0..VOICE_BURST {
                    assert_eq!(
                        incoming.recv_media().await.unwrap(),
                        load_packet(MediaPacketType::Voice, (round * VOICE_BURST + seq) * 2),
                        "queued voice must precede every video burst"
                    );
                }
                if round != 0 {
                    for seq in 0..VIDEO_BURST {
                        assert_eq!(
                            incoming.recv_media().await.unwrap(),
                            load_packet(MediaPacketType::Video, round * VIDEO_BURST + seq)
                        );
                    }
                    continue;
                }
                assert_eq!(
                    incoming.recv_media().await.unwrap(),
                    load_packet(MediaPacketType::Video, 0)
                );
                // Deterministic loss injection at decrypted media ingress, BEFORE
                // the recovery tracker. All media still traverses real loopback
                // UDP + mutually pinned QUIC; no fabricated packet/history entry.
                let lost = incoming.connection.read_datagram().await.unwrap();
                assert_eq!(
                    MediaPacketHeader::decode(&lost).unwrap(),
                    load_packet(MediaPacketType::Video, 1).0
                );
                assert_eq!(
                    &lost[MEDIA_HEADER_LEN..],
                    load_packet(MediaPacketType::Video, 1).1.as_ref()
                );
                drop(lost);
                assert_eq!(
                    incoming.recv_media().await.unwrap(),
                    load_packet(MediaPacketType::Video, 2)
                );

                let feedback = async {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    let nacks = incoming.nacks_due();
                    assert_eq!(nacks, vec![(2, 1)]);
                    assert!(
                        incoming.nacks_due().is_empty(),
                        "no duplicate NACK before the retry interval"
                    );
                    incoming.enqueue_nack_feedback(&nacks).unwrap();
                    let (received, payload) = outgoing.recv_media().await.unwrap();
                    assert_eq!(received.packet_type, MediaPacketType::Feedback);
                    let decoded = decode_nack_feedback(payload.as_ref()).unwrap();
                    // Even duplicated wire requests select only one repair.
                    let duplicated = [decoded.as_slice(), decoded.as_slice()].concat();
                    assert_eq!(outgoing.retransmit_nacks(&duplicated).unwrap(), 1);
                    let (voice, payload) = load_packet(MediaPacketType::Voice, REPAIR_VOICE);
                    outgoing.enqueue_media(voice, payload).unwrap();
                };
                let receive = async {
                    let mut next_original = 3;
                    let mut voice_seen = false;
                    let mut repaired = false;
                    for _ in 0..(VIDEO_BURST - 3 + 2) {
                        let (received, payload) = incoming.recv_media().await.unwrap();
                        if received.packet_type == MediaPacketType::Voice {
                            assert!(!voice_seen);
                            assert_eq!(
                                (received, payload),
                                load_packet(MediaPacketType::Voice, REPAIR_VOICE)
                            );
                            voice_seen = true;
                        } else if received.packet_seq == 1 {
                            assert!(voice_seen, "voice must also preempt a queued video repair");
                            assert!(!repaired);
                            assert_eq!(
                                (received, payload),
                                load_packet(MediaPacketType::Video, 1),
                                "NACK repair preserves the entire header and payload"
                            );
                            repaired = true;
                        } else {
                            assert_eq!(
                                (received, payload),
                                load_packet(MediaPacketType::Video, next_original)
                            );
                            next_original += 1;
                        }
                    }
                    assert_eq!(next_original, VIDEO_BURST);
                    assert!(voice_seen && repaired);
                };
                tokio::join!(feedback, receive);
            }
            assert!(
                incoming.nacks_due().is_empty(),
                "no voice NACKs despite deliberate voice sequence gaps"
            );
            assert_eq!(
                incoming.recovery_telemetry(),
                RecoveryTelemetry {
                    nacks_sent: 1,
                    retransmits_recovered: 1,
                    ..Default::default()
                }
            );
            assert_eq!(
                outgoing.recovery_telemetry(),
                RecoveryTelemetry {
                    retransmits_sent: 1,
                    ..Default::default()
                }
            );
            assert!(!outgoing.retransmit(crate::VOICE_STREAM_ID, 0).unwrap());
            assert!(!outgoing.retransmit(2, u16::MAX).unwrap());
            assert_eq!(outgoing.recovery_telemetry().expired_drops, 1);
            outgoing.close();
            incoming.close();
            a.close();
            b.close();
            tokio::join!(a.wait_idle(), b.wait_idle());
        })
        .await
        .expect("heavy real-loopback QoS and NACK recovery deadline");
    }

    #[tokio::test]
    async fn real_tls_rejects_unpinned_servers_and_clients() {
        timeout(Duration::from_secs(30), async {
            for reject_server in [true, false] {
                let alice = QuicIdentity::generate().unwrap();
                let bob = QuicIdentity::generate().unwrap();
                let stranger = QuicIdentity::generate().unwrap();
                let a = QuicMediaEndpoint::bind_udp(
                    "127.0.0.1:0".parse().unwrap(),
                    &alice,
                    vec![if reject_server {
                        stranger.fingerprint()
                    } else {
                        bob.fingerprint()
                    }],
                )
                .await
                .unwrap();
                let b = QuicMediaEndpoint::bind_udp(
                    "127.0.0.1:0".parse().unwrap(),
                    &bob,
                    vec![if reject_server {
                        alice.fingerprint()
                    } else {
                        stranger.fingerprint()
                    }],
                )
                .await
                .unwrap();
                let (client, server) = tokio::join!(a.connect(b.local_addr().unwrap()), b.accept());
                assert!(
                    server.is_err(),
                    "server must not establish an unauthenticated session"
                );
                if reject_server {
                    assert!(client.is_err());
                } else if let Ok(client) = client {
                    assert!(client.recv_control().await.is_err());
                }
                a.close();
                b.close();
            }
        })
        .await
        .expect("mutual TLS rejection deadline");
    }

    #[tokio::test]
    async fn real_quic_over_two_easytier_no_tun_adapters() {
        use lanvox_net::{adapters::EasyTierAdapter, NetworkAdapter};
        timeout(Duration::from_secs(75), async {
            let host = EasyTierAdapter::default();
            let client = EasyTierAdapter::default();
            let ticket =
                RoomTicket::generate(NetworkMode::EasyTier, "QUIC over real userspace overlay");
            let host_endpoint = host.connect(&ticket).await.unwrap();
            let mut join = ticket.clone();
            join.bootstrap_peers = vec![host_endpoint
                .listen_urls
                .iter()
                .find(|url| url.starts_with("tcp://[::1]:"))
                .unwrap()
                .clone()];
            let client_endpoint = client.connect(&join).await.unwrap();
            timeout(Duration::from_secs(30), async {
                loop {
                    let host_ready = host
                        .peer_snapshot()
                        .await
                        .unwrap()
                        .iter()
                        .any(|p| p.virtual_addr == client_endpoint.virtual_addr);
                    let client_ready = client
                        .peer_snapshot()
                        .await
                        .unwrap()
                        .iter()
                        .any(|p| p.virtual_addr == host_endpoint.virtual_addr);
                    if host_ready && client_ready {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("actual OSPF portal routes");
            let alice = QuicIdentity::generate().unwrap();
            let bob = QuicIdentity::generate().unwrap();
            let a = QuicMediaEndpoint::from_socket(
                host.bind_datagram_socket(19443).await.unwrap(),
                &alice,
                vec![bob.fingerprint()],
            )
            .unwrap();
            let b = QuicMediaEndpoint::from_socket(
                client.bind_datagram_socket(19443).await.unwrap(),
                &bob,
                vec![alice.fingerprint()],
            )
            .unwrap();
            assert_eq!(a.local_addr().unwrap(), host_endpoint.virtual_addr);
            assert_eq!(b.local_addr().unwrap(), client_endpoint.virtual_addr);
            exercise(&a, &b, alice.fingerprint(), bob.fingerprint()).await;
            a.close();
            b.close();
            tokio::join!(a.wait_idle(), b.wait_idle());
            host.disconnect().await.unwrap();
            client.disconnect().await.unwrap();
        })
        .await
        .expect("QUIC over EasyTier integration deadline");
    }
}
