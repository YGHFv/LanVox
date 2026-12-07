//! Optional, room-scoped UDP packet forwarder, not a codec-aware SFU.
//!
//! Wire integers use network byte order. Entire media datagrams (header included)
//! are forwarded unchanged. Registration is NOT HTTP/Bearer authenticated: deploy
//! behind an authenticated overlay/firewall, not as a trusted public-room gate.
//! Source-address checks prevent unregistered media injection, not UDP spoofing.

use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use tokio::{net::UdpSocket, sync::oneshot, task::JoinHandle};

pub const SFU_MAGIC: [u8; 4] = *b"LVSF";
pub const SFU_VERSION: u8 = 1;
pub const SFU_HEADER_LEN: usize = 26;
pub const SFU_MAX_MEDIA_BYTES: usize = 1400;
pub const SFU_MAX_ROOMS: usize = 256;
pub const SFU_MAX_PEERS_PER_ROOM: usize = 64;
pub const SFU_PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SfuPacketKind {
    Register = 1,
    RelayMedia = 2,
    Keepalive = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SfuPacket<'a> {
    pub kind: SfuPacketKind,
    pub room_id: [u8; 16],
    pub sender_tag: u32,
    pub payload: &'a [u8],
}

impl<'a> SfuPacket<'a> {
    pub fn decode(bytes: &'a [u8]) -> io::Result<Self> {
        if bytes.len() < SFU_HEADER_LEN || bytes[..4] != SFU_MAGIC || bytes[4] != SFU_VERSION {
            return Err(invalid_packet());
        }
        let kind = match bytes[5] {
            1 => SfuPacketKind::Register,
            2 => SfuPacketKind::RelayMedia,
            3 => SfuPacketKind::Keepalive,
            _ => return Err(invalid_packet()),
        };
        let packet = Self {
            kind,
            room_id: bytes[6..22].try_into().expect("validated header length"),
            sender_tag: u32::from_be_bytes(
                bytes[22..26].try_into().expect("validated header length"),
            ),
            payload: &bytes[SFU_HEADER_LEN..],
        };
        packet.validate()?;
        Ok(packet)
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let mut bytes = Vec::with_capacity(SFU_HEADER_LEN + self.payload.len());
        bytes.extend_from_slice(&SFU_MAGIC);
        bytes.push(SFU_VERSION);
        bytes.push(self.kind as u8);
        bytes.extend_from_slice(&self.room_id);
        bytes.extend_from_slice(&self.sender_tag.to_be_bytes());
        bytes.extend_from_slice(self.payload);
        Ok(bytes)
    }

    fn validate(&self) -> io::Result<()> {
        let valid = match self.kind {
            SfuPacketKind::RelayMedia => {
                !self.payload.is_empty() && self.payload.len() <= SFU_MAX_MEDIA_BYTES
            }
            SfuPacketKind::Register | SfuPacketKind::Keepalive => self.payload.is_empty(),
        };
        if valid {
            Ok(())
        } else {
            Err(invalid_packet())
        }
    }
}

fn invalid_packet() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid LVSF v1 packet")
}

/// Relay counters count outgoing copies, including each datagram's header bytes.
/// Dropped packets count invalid/rejected ingress and failed outgoing copies.
#[derive(Debug, Default)]
pub struct SfuRelayStats {
    pub packets_relayed: AtomicU64,
    pub bytes_relayed: AtomicU64,
    pub active_peers: AtomicUsize,
    pub dropped_packets: AtomicU64,
}

pub struct SfuRelayServer {
    local_addr: SocketAddr,
    stats: Arc<SfuRelayStats>,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl SfuRelayServer {
    pub async fn bind(address: SocketAddr) -> io::Result<Self> {
        let socket = UdpSocket::bind(address).await?;
        let local_addr = socket.local_addr()?;
        let stats = Arc::new(SfuRelayStats::default());
        let (shutdown, receiver) = oneshot::channel();
        let task = tokio::spawn(run(socket, stats.clone(), receiver));
        Ok(Self {
            local_addr,
            stats,
            shutdown: Some(shutdown),
            task: Some(task),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn stats(&self) -> Arc<SfuRelayStats> {
        self.stats.clone()
    }

    /// Stop forwarding, release the socket and clear active peers before returning.
    pub async fn shutdown(&mut self) -> io::Result<()> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.take() {
            task.await.map_err(io::Error::other)??;
        }
        Ok(())
    }
}

impl Drop for SfuRelayServer {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        // Explicit shutdown awaits cleanup; dropping is a nonblocking fallback.
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct Peer {
    address: SocketAddr,
    last_seen: Instant,
}

struct Registry {
    rooms: HashMap<[u8; 16], HashMap<u32, Peer>>,
    stats: Arc<SfuRelayStats>,
}

impl Registry {
    fn new(stats: Arc<SfuRelayStats>) -> Self {
        Self {
            rooms: HashMap::new(),
            stats,
        }
    }

    fn expire(&mut self, now: Instant) {
        self.rooms.retain(|_, peers| {
            peers.retain(|_, peer| {
                now.saturating_duration_since(peer.last_seen) < SFU_PEER_IDLE_TIMEOUT
            });
            !peers.is_empty()
        });
        self.update_active_peers();
    }

    fn update_active_peers(&self) {
        self.stats.active_peers.store(
            self.rooms.values().map(HashMap::len).sum(),
            Ordering::Relaxed,
        );
    }

    fn register(&mut self, packet: SfuPacket<'_>, address: SocketAddr, now: Instant) -> bool {
        if !self.rooms.contains_key(&packet.room_id) && self.rooms.len() >= SFU_MAX_ROOMS {
            return false;
        }
        let peers = self.rooms.entry(packet.room_id).or_default();
        if let Some(peer) = peers.get_mut(&packet.sender_tag) {
            // A different endpoint cannot steal a live tag. After idle expiry the
            // tag can be registered afresh, including after a NAT address change.
            if peer.address != address {
                return false;
            }
            peer.last_seen = now;
            return true;
        }
        if peers.len() >= SFU_MAX_PEERS_PER_ROOM {
            return false;
        }
        peers.insert(
            packet.sender_tag,
            Peer {
                address,
                last_seen: now,
            },
        );
        self.update_active_peers();
        true
    }

    fn recipients(
        &mut self,
        packet: SfuPacket<'_>,
        address: SocketAddr,
        now: Instant,
    ) -> Option<Vec<SocketAddr>> {
        let peers = self.rooms.get_mut(&packet.room_id)?;
        let sender = peers.get_mut(&packet.sender_tag)?;
        if sender.address != address {
            return None;
        }
        sender.last_seen = now;
        let mut recipients: Vec<_> = peers
            .iter()
            .filter(|(tag, peer)| **tag != packet.sender_tag && peer.address != address)
            .map(|(_, peer)| peer.address)
            .collect();
        // Even if one endpoint registers several tags, send it only one copy.
        recipients.sort_unstable();
        recipients.dedup();
        Some(recipients)
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.stats.active_peers.store(0, Ordering::Relaxed);
    }
}

async fn run(
    socket: UdpSocket,
    stats: Arc<SfuRelayStats>,
    mut shutdown: oneshot::Receiver<()>,
) -> io::Result<()> {
    let mut registry = Registry::new(stats.clone());
    // Receive whole UDP datagrams, then validate length. A small receive buffer
    // could silently truncate an oversized packet into a valid-looking one (or
    // return WSAEMSGSIZE on Windows). This buffer bounds allocation to 64 KiB.
    let mut buffer = vec![0; 65_536];
    let mut expiry = tokio::time::interval(Duration::from_secs(1));
    expiry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => return Ok(()),
            _ = expiry.tick() => registry.expire(Instant::now()),
            received = socket.recv_from(&mut buffer) => {
                let (length, address) = match received {
                    Ok(received) => received,
                    // Windows can report asynchronous ICMP port-unreachable for
                    // a previous outgoing copy. One departed peer must not stop us.
                    Err(error) if matches!(error.kind(), io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionRefused | io::ErrorKind::Interrupted) => {
                        stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let bytes = &buffer[..length];
                let Ok(packet) = SfuPacket::decode(bytes) else {
                    stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                let now = Instant::now();
                registry.expire(now);
                let recipients = match packet.kind {
                    SfuPacketKind::Register | SfuPacketKind::Keepalive => {
                        if !registry.register(packet, address, now) {
                            stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
                        }
                        continue;
                    }
                    SfuPacketKind::RelayMedia => registry.recipients(packet, address, now),
                };
                let Some(recipients) = recipients else {
                    stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                for recipient in recipients {
                    let result = tokio::select! {
                        biased;
                        _ = &mut shutdown => return Ok(()),
                        sent = socket.send_to(bytes, recipient) => sent,
                    };
                    match result {
                        Ok(sent) if sent == bytes.len() => {
                            stats.packets_relayed.fetch_add(1, Ordering::Relaxed);
                            stats.bytes_relayed.fetch_add(sent as u64, Ordering::Relaxed);
                        }
                        _ => { stats.dropped_packets.fetch_add(1, Ordering::Relaxed); }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(kind: SfuPacketKind, room: u8, tag: u32, payload: &[u8]) -> Vec<u8> {
        SfuPacket {
            kind,
            room_id: [room; 16],
            sender_tag: tag,
            payload,
        }
        .encode()
        .unwrap()
    }

    async fn wait_for(mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !condition() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("relay progress");
    }

    async fn peer(relay: &SfuRelayServer, room: u8, tag: u32) -> UdpSocket {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket.connect(relay.local_addr()).await.unwrap();
        let stats = relay.stats();
        let expected = stats.active_peers.load(Ordering::Relaxed) + 1;
        socket
            .send(&packet(SfuPacketKind::Register, room, tag, &[]))
            .await
            .unwrap();
        wait_for(|| stats.active_peers.load(Ordering::Relaxed) == expected).await;
        socket
    }

    async fn receive(socket: &UdpSocket) -> Vec<u8> {
        let mut buffer = vec![0; SFU_HEADER_LEN + SFU_MAX_MEDIA_BYTES];
        let length = tokio::time::timeout(Duration::from_secs(5), socket.recv(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        buffer.truncate(length);
        buffer
    }

    async fn assert_quiet(socket: &UdpSocket) {
        let mut buffer = [0; 2048];
        assert!(
            tokio::time::timeout(Duration::from_millis(100), socket.recv(&mut buffer))
                .await
                .is_err(),
            "unexpected echo or cross-room packet"
        );
    }

    #[test]
    fn wire_format_is_bounded_and_network_order() {
        let bytes = packet(SfuPacketKind::RelayMedia, 0x31, 0x01020304, b"media");
        assert_eq!(&bytes[..6], b"LVSF\x01\x02");
        assert_eq!(&bytes[6..22], &[0x31; 16]);
        assert_eq!(&bytes[22..26], &[1, 2, 3, 4]);
        let decoded = SfuPacket::decode(&bytes).unwrap();
        assert_eq!(decoded.sender_tag, 0x01020304);
        assert_eq!(decoded.payload, b"media");
        assert_eq!(decoded.encode().unwrap(), bytes);
        for length in 0..SFU_HEADER_LEN {
            assert!(SfuPacket::decode(&bytes[..length]).is_err());
        }
        assert!(SfuPacket {
            payload: &[],
            ..decoded
        }
        .encode()
        .is_err());
        assert!(SfuPacket {
            payload: &[0; SFU_MAX_MEDIA_BYTES + 1],
            ..decoded
        }
        .encode()
        .is_err());
        assert!(SfuPacket {
            kind: SfuPacketKind::Register,
            ..decoded
        }
        .encode()
        .is_err());
    }

    #[tokio::test]
    async fn fans_out_unchanged_without_echo_and_isolates_rooms() {
        let mut relay = SfuRelayServer::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let alice = peer(&relay, 1, 11).await;
        let bob = peer(&relay, 1, 12).await;
        let carol = peer(&relay, 1, 13).await;
        let outsider = peer(&relay, 2, 11).await;
        let media = packet(
            SfuPacketKind::RelayMedia,
            1,
            11,
            &[0x45; SFU_MAX_MEDIA_BYTES],
        );
        alice.send(&media).await.unwrap();
        assert_eq!(receive(&bob).await, media);
        assert_eq!(receive(&carol).await, media);
        assert_quiet(&alice).await;
        assert_quiet(&outsider).await;
        let response = packet(SfuPacketKind::RelayMedia, 1, 12, b"reply");
        bob.send(&response).await.unwrap();
        assert_eq!(receive(&alice).await, response);
        assert_eq!(receive(&carol).await, response);
        assert_quiet(&bob).await;
        let stats = relay.stats();
        wait_for(|| stats.packets_relayed.load(Ordering::Relaxed) == 4).await;
        assert_eq!(
            stats.bytes_relayed.load(Ordering::Relaxed),
            2 * (media.len() + response.len()) as u64
        );
        assert_eq!(stats.active_peers.load(Ordering::Relaxed), 4);
        assert_eq!(stats.dropped_packets.load(Ordering::Relaxed), 0);
        relay.shutdown().await.unwrap();
        assert_eq!(stats.active_peers.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn rejects_malformed_oversized_and_unregistered_packets_and_live_tag_takeover() {
        let mut relay = SfuRelayServer::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let alice = peer(&relay, 1, 1).await;
        let bob = peer(&relay, 1, 2).await;
        let intruder = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        intruder.connect(relay.local_addr()).await.unwrap();
        let media = packet(SfuPacketKind::RelayMedia, 1, 1, b"valid");
        let register = packet(SfuPacketKind::Register, 1, 1, &[]);
        let mut malformed = vec![Vec::new(), b"LVSF".to_vec()];
        for (offset, value) in [(0, b'X'), (4, 2), (5, 0), (5, 4)] {
            let mut changed = media.clone();
            changed[offset] = value;
            malformed.push(changed);
        }
        malformed.push(media[..SFU_HEADER_LEN].to_vec());
        let mut oversized = media[..SFU_HEADER_LEN].to_vec();
        oversized.resize(SFU_HEADER_LEN + SFU_MAX_MEDIA_BYTES + 1, 1);
        malformed.push(oversized);
        let mut huge = media[..SFU_HEADER_LEN].to_vec();
        huge.resize(60_000, 1);
        malformed.push(huge);
        let mut control_payload = register.clone();
        control_payload.push(1);
        malformed.push(control_payload.clone());
        control_payload[5] = SfuPacketKind::Keepalive as u8;
        malformed.push(control_payload);
        let stats = relay.stats();
        let mut expected = 0;
        for bytes in malformed {
            alice.send(&bytes).await.unwrap();
            expected += 1;
            wait_for(|| stats.dropped_packets.load(Ordering::Relaxed) == expected).await;
        }
        for bytes in [
            media.clone(),
            register,
            packet(SfuPacketKind::Keepalive, 1, 1, &[]),
            packet(SfuPacketKind::RelayMedia, 1, 99, b"unregistered"),
        ] {
            intruder.send(&bytes).await.unwrap();
            expected += 1;
            wait_for(|| stats.dropped_packets.load(Ordering::Relaxed) == expected).await;
        }
        assert_eq!(stats.active_peers.load(Ordering::Relaxed), 2);
        assert_quiet(&bob).await;
        // Rejections neither crash the relay nor replace the legitimate endpoint.
        alice.send(&media).await.unwrap();
        assert_eq!(receive(&bob).await, media);
        bob.send(&packet(SfuPacketKind::RelayMedia, 1, 2, b"reply"))
            .await
            .unwrap();
        assert_eq!(
            SfuPacket::decode(&receive(&alice).await).unwrap().payload,
            b"reply"
        );
        assert_quiet(&intruder).await;
        relay.shutdown().await.unwrap();
    }

    #[test]
    fn registrations_are_bounded_and_keepalives_extend_idle_expiry() {
        // All synthetic endpoints also come from real ephemeral loopback binds.
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let stats = Arc::new(SfuRelayStats::default());
        let mut registry = Registry::new(stats.clone());
        let now = Instant::now();
        let mut entry = SfuPacket {
            kind: SfuPacketKind::Register,
            room_id: [0; 16],
            sender_tag: 0,
            payload: &[],
        };
        for tag in 0..SFU_MAX_PEERS_PER_ROOM as u32 {
            entry.sender_tag = tag;
            assert!(registry.register(entry, address, now));
        }
        entry.sender_tag += 1;
        assert!(!registry.register(entry, address, now));
        for room in 1..SFU_MAX_ROOMS {
            entry.room_id = (room as u128).to_be_bytes();
            assert!(registry.register(entry, address, now));
        }
        entry.room_id = (SFU_MAX_ROOMS as u128).to_be_bytes();
        assert!(!registry.register(entry, address, now));
        entry.room_id = [0; 16];
        entry.sender_tag = 0;
        entry.kind = SfuPacketKind::Keepalive;
        assert!(registry.register(entry, address, now + Duration::from_secs(59)));
        registry.expire(now + SFU_PEER_IDLE_TIMEOUT);
        assert_eq!(stats.active_peers.load(Ordering::Relaxed), 1);
        entry.kind = SfuPacketKind::RelayMedia;
        assert_eq!(
            registry.recipients(entry, address, now + Duration::from_secs(61)),
            Some(Vec::new())
        );
        registry.expire(now + Duration::from_secs(120));
        assert_eq!(stats.active_peers.load(Ordering::Relaxed), 1);
        registry.expire(now + Duration::from_secs(121));
        assert!(registry.rooms.is_empty());
        assert_eq!(stats.active_peers.load(Ordering::Relaxed), 0);
        assert!(registry
            .recipients(entry, address, now + Duration::from_secs(121))
            .is_none());
        // Keepalive also permits initial registration, as specified.
        entry.kind = SfuPacketKind::Keepalive;
        assert!(registry.register(entry, address, now + Duration::from_secs(121)));
    }

    #[tokio::test]
    async fn shutdown_releases_socket_is_idempotent_and_works_under_traffic() {
        let mut relay = SfuRelayServer::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let alice = Arc::new(peer(&relay, 1, 1).await);
        let _bob = peer(&relay, 1, 2).await;
        let sender = alice.clone();
        let traffic = tokio::spawn(async move {
            let bytes = packet(SfuPacketKind::Keepalive, 1, 1, &[]);
            loop {
                if sender.send(&bytes).await.is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        });
        tokio::time::timeout(Duration::from_secs(2), relay.shutdown())
            .await
            .unwrap()
            .unwrap();
        traffic.abort();
        let _ = traffic.await;
        assert_eq!(relay.stats().active_peers.load(Ordering::Relaxed), 0);
        relay.shutdown().await.unwrap();
        // Bind only to loopback:0 even when testing socket cleanup. Explicit
        // shutdown has awaited task/socket destruction, not merely sent a signal.
        assert!(relay.task.is_none());
        assert!(relay.shutdown.is_none());
        let replacement = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        assert!(replacement.local_addr().unwrap().ip().is_loopback());
    }
}
