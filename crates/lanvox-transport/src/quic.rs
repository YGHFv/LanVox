use std::collections::BTreeMap;
use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::{Bytes, BytesMut};
use lanvox_net::{adapters::StdUdpDatagramSocket, AsyncDatagramSocket};
use lanvox_proto::{MediaPacketHeader, SignalingMessage, MEDIA_HEADER_LEN};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, Mutex, Notify};
use tokio::task::JoinHandle;

use crate::socket::{DatagramIo, UDP_MTU};
use crate::tls::{self, CertificateFingerprint, QuicIdentity};
use crate::{
    MediaRecoveryChannel, PrioritySendQueue, QueuedMediaPacket, RecoveryTelemetry,
    RETRANSMIT_HISTORY,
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
        let mut endpoint = quinn::Endpoint::new_with_abstract_socket(
            config,
            Some(server),
            DatagramIo::new(socket)?,
            Arc::new(quinn::TokioRuntime),
        )?;
        endpoint.set_default_client_config(client);
        Ok(Self { endpoint })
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
                .map_err(quic_error)?
                .await
                .map_err(quic_error)?;
            let (mut send, recv) = connection.open_bi().await.map_err(quic_error)?;
            // Opening alone is lazy in Quinn; write a preface so accept_bi wakes
            // without requiring the application to send Hello concurrently.
            send.write_all(CONTROL_PREFACE).await.map_err(quic_error)?;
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
        self.endpoint.close(0u32.into(), b"endpoint closed");
    }
    pub async fn wait_idle(&self) {
        self.endpoint.wait_idle().await;
    }
}

impl Drop for QuicMediaEndpoint {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Default)]
struct MediaQueue {
    queue: PrioritySendQueue,
    len: usize,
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
            tokio::spawn(async move {
                loop {
                    ready.notified().await;
                    loop {
                        let packet = {
                            let mut queue = media.lock().unwrap();
                            // Keep the selected packet counted until accepted,
                            // reserving its slot if congestion causes reselection.
                            queue.queue.pop_packet()
                        };
                        let Some(packet) = packet else {
                            break;
                        };
                        let QueuedMediaPacket {
                            header,
                            payload,
                            retransmit_of,
                        } = &packet;
                        let deadline = retransmit_of.map(|sent_at| sent_at + RETRANSMIT_HISTORY);
                        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                            media.lock().unwrap().len -= 1;
                            recovery.lock().unwrap().record_expired_drop();
                            continue;
                        }
                        let mut wire = BytesMut::with_capacity(MEDIA_HEADER_LEN + payload.len());
                        wire.extend_from_slice(&header.encode());
                        wire.extend_from_slice(payload);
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
                                media.lock().unwrap().queue.push_packet_front(packet);
                                continue;
                            }
                            _ = expired => {
                                media.lock().unwrap().len -= 1;
                                recovery.lock().unwrap().record_expired_drop();
                                continue;
                            }
                            result = connection.send_datagram_wait(wire.freeze()) => result,
                        };
                        if let Err(error) = result {
                            tracing::debug!(%error, "QUIC media sender stopped");
                            connection.close(1u32.into(), b"media send failed");
                            return;
                        }
                        media.lock().unwrap().len -= 1;
                        let mut recovery = recovery.lock().unwrap();
                        if packet.retransmit_of.is_some() {
                            recovery.record_retransmit_sent();
                        } else {
                            recovery.record_sent(packet.header, packet.payload, Instant::now());
                        }
                    }
                }
            })
        };
        Self {
            connection,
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
        if packets.len() > QUEUE_LIMIT.saturating_sub(queue.len) {
            return Err(TransportError::QueueFull);
        }
        for (header, payload) in packets {
            queue.queue.push(header, payload);
            queue.len += 1;
        }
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

    pub fn recovery_telemetry(&self) -> RecoveryTelemetry {
        self.recovery.lock().unwrap().telemetry()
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
        if count > QUEUE_LIMIT.saturating_sub(queue.len) {
            return Err(TransportError::QueueFull);
        }
        for packet in packets {
            queue.queue.push_packet(QueuedMediaPacket {
                header: packet.header,
                payload: packet.payload,
                retransmit_of: Some(packet.sent_at),
            });
            queue.len += 1;
        }
        drop(queue);
        self.media_ready.notify_one();
        Ok(count)
    }

    pub fn close(&self) {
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

    fn header(kind: MediaPacketType, seq: u16) -> MediaPacketHeader {
        MediaPacketHeader {
            version: MEDIA_PROTO_VERSION,
            packet_type: kind,
            flags: MediaFlags::default(),
            stream_id: kind as u8,
            packet_seq: seq,
            frame_id: 1,
            timestamp: 42,
            frag_index: 0,
            frag_count: 1,
            payload_len: 4,
        }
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
        };
        outgoing.send_control(hello.clone()).await.unwrap();
        assert_eq!(incoming.recv_control().await.unwrap(), hello);
        let reply = SignalingMessage::Hello {
            peer_id: "bob".into(),
            display_name: "Bob".into(),
            protocol_version: 1,
            member_state_v2: false,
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
                    let mut payload = Vec::new();
                    ciborium::into_writer(&nacks, &mut payload).unwrap();
                    let mut feedback = header(MediaPacketType::Feedback, 0);
                    feedback.payload_len = payload.len() as u16;
                    incoming
                        .enqueue_media(feedback, Bytes::from(payload))
                        .unwrap();
                    let (received, payload) = outgoing.recv_media().await.unwrap();
                    assert_eq!(received.packet_type, MediaPacketType::Feedback);
                    let decoded: Vec<(u8, u16)> = ciborium::from_reader(payload.as_ref()).unwrap();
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
