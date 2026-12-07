use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use lanvox_proto::{NetworkMode, RoomTicket};
use tokio::net::{lookup_host, UdpSocket};
use tokio::sync::{broadcast, Mutex};
use tokio::time::timeout;

#[cfg(feature = "easytier-core")]
pub use crate::easytier::EasyTierAdapter;
pub use crate::tailscale::TailscaleSidecarAdapter;
use tracing::info;

use crate::{
    AsyncDatagramSocket, LocalEndpoint, NetError, NetworkAdapter, PeerNodeInfo, PeerTopologyEvent,
    TunnelPrivilegeMode,
};

/// 基于标准 `tokio::net::UdpSocket` 的数据报包装（用于 Docker 直连与本地联调）
pub struct StdUdpDatagramSocket {
    inner: UdpSocket,
}

impl StdUdpDatagramSocket {
    pub async fn bind(addr: SocketAddr) -> Result<Self, NetError> {
        let inner = UdpSocket::bind(addr).await?;
        configure_media_receive_buffer(&inner);
        Ok(Self { inner })
    }
}

/// A packetizable video frame can arrive as a burst of 255 MTU-sized packets.
/// Some Windows UDP defaults cannot hold even one such frame while the receive
/// task waits for a CPU slot. Keep a bounded 1 MiB request; OS caps may apply.
pub(crate) fn configure_media_receive_buffer(socket: &UdpSocket) {
    if let Err(error) = socket2::SockRef::from(socket).set_recv_buffer_size(1024 * 1024) {
        tracing::warn!(%error, "Could not enlarge media UDP receive buffer");
    }
}

#[async_trait]
impl AsyncDatagramSocket for StdUdpDatagramSocket {
    fn local_addr(&self) -> Result<SocketAddr, NetError> {
        Ok(self.inner.local_addr()?)
    }

    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> Result<usize, NetError> {
        Ok(self.inner.send_to(buf, target).await?)
    }

    async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
        Ok(self.inner.recv_from(buf).await?)
    }
}

/// Create a backend for each room instead of fixing the engine to a single network mode.
pub fn create_adapter(mode: NetworkMode) -> Result<Arc<dyn NetworkAdapter>, NetError> {
    match mode {
        NetworkMode::EasyTier => {
            #[cfg(feature = "easytier-core")]
            {
                Ok(Arc::new(EasyTierAdapter::default()))
            }
            #[cfg(not(feature = "easytier-core"))]
            {
                Err(NetError::Backend(
                    "lanvox-net was built without easytier-core".into(),
                ))
            }
        }
        NetworkMode::Tailscale => Ok(Arc::new(TailscaleSidecarAdapter::new("127.0.0.1:19444"))),
        NetworkMode::Docker => Err(NetError::Backend(
            "Docker-only media is not connected in this build: the server's LVSF relay and the client's QUIC room protocol are incompatible. Use EasyTier with the optional Docker account/room service; no media session was opened."
                .into(),
        )),
    }
}

struct DockerSession {
    endpoint: LocalEndpoint,
    relay: PeerNodeInfo,
}

const SFU_DNS_TIMEOUT: Duration = Duration::from_secs(5);

fn valid_relay_address(address: SocketAddr) -> bool {
    address.port() != 0
        && !address.ip().is_unspecified()
        && !address.ip().is_multicast()
        && !matches!(address.ip(), IpAddr::V4(ip) if ip.is_broadcast())
}

/// Resolve an explicit host:port authority without accepting URL decorations.
/// IPv6 literals must be bracketed. A UDP connect checks local route/family
/// support without sending packets; it cannot prove that the remote SFU accepts
/// QUIC or that an intervening firewall permits it.
async fn resolve_sfu_address(authority: &str) -> Result<SocketAddr, NetError> {
    if authority.len() > 261 || authority.contains('%') {
        return Err(NetError::Backend(
            "Docker sfu_addr requires an unscoped host:port or [IPv6]:port".into(),
        ));
    }
    let (hostname, port_text) = authority.rsplit_once(':').ok_or_else(|| {
        NetError::Backend("Docker sfu_addr requires host:port or [IPv6]:port".into())
    })?;
    let port = port_text
        .parse::<u16>()
        .ok()
        .filter(|port| {
            *port != 0
                && port_text.len() <= 5
                && port_text.bytes().all(|byte| byte.is_ascii_digit())
        })
        .ok_or_else(|| NetError::Backend("Docker sfu_addr requires a nonzero port".into()))?;
    if let Ok(address) = authority.parse::<SocketAddr>() {
        return valid_relay_address(address)
            .then_some(address)
            .ok_or_else(|| {
                NetError::Backend("Docker sfu_addr requires a unicast IP and nonzero port".into())
            });
    }
    let host_without_root = hostname.strip_suffix('.').unwrap_or(hostname);
    if hostname.len() > 253
        || host_without_root.is_empty()
        || !host_without_root.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return Err(NetError::Backend(
            "Docker sfu_addr accepts only host:port or [IPv6]:port, without scheme, credentials, path, query, or fragment".into(),
        ));
    }
    let resolved = timeout(SFU_DNS_TIMEOUT, lookup_host((hostname, port)))
        .await
        .map_err(|_| NetError::Backend("Docker SFU DNS lookup timed out after 5 seconds".into()))?
        .map_err(|error| NetError::Backend(format!("Docker SFU DNS lookup failed: {error}")))?;
    let mut addresses: Vec<_> = resolved
        .filter(|address| valid_relay_address(*address))
        .take(32)
        .collect();
    // Prefer native IPv6 when the OS has a route. An AAAA record on an IPv4-only
    // host must not prevent the usable A record from being considered.
    addresses.sort_unstable_by_key(|address| (!address.is_ipv6(), *address));
    addresses.dedup();
    for address in addresses {
        let local = if address.is_ipv6() {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
        } else {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        };
        let Ok(socket) = UdpSocket::bind(local).await else {
            continue;
        };
        if socket.connect(address).await.is_ok()
            && socket
                .local_addr()
                .is_ok_and(|local| !local.ip().is_unspecified())
        {
            return Ok(address);
        }
    }
    Err(NetError::Backend(
        "Docker SFU DNS returned no unicast endpoint with a usable local route".into(),
    ))
}

/// 模式 C：直连自建 Docker SFU/信令服务端适配器。
/// Discovery advertises the configured relay, not an authenticated QUIC session;
/// the transport must still authenticate its certificate using the room's pin.
pub struct DockerDirectAdapter {
    events_tx: broadcast::Sender<PeerTopologyEvent>,
    session: Mutex<Option<DockerSession>>,
}

impl DockerDirectAdapter {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(64);
        Self {
            events_tx,
            session: Mutex::new(None),
        }
    }
}

impl Default for DockerDirectAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NetworkAdapter for DockerDirectAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::Docker
    }

    async fn connect(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        if ticket.mode != self.mode() {
            return Err(NetError::ModeMismatch {
                expected: self.mode(),
                actual: ticket.mode,
            });
        }
        let sfu = ticket.sfu_addr.as_deref().ok_or_else(|| {
            NetError::Backend("Docker room ticket is missing sfu_addr (expected host:port)".into())
        })?;
        let sfu = resolve_sfu_address(sfu).await?;
        let mut session = self.session.lock().await;
        if session.is_some() {
            return Err(NetError::Backend(
                "Docker adapter is already connected; disconnect before joining another room"
                    .into(),
            ));
        }
        // Loopback relays never open a LAN listener. Remote relays need a local
        // wildcard socket in the same address family; port 0 is OS-assigned.
        let local_ip = match sfu.ip() {
            ip if ip.is_loopback() => ip,
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let endpoint = LocalEndpoint {
            peer_id: format!("dk-{}", &ticket.room_id_hex()[..8]),
            virtual_addr: SocketAddr::new(local_ip, 0),
            mode: self.mode(),
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: Vec::new(),
        };
        let relay = PeerNodeInfo {
            peer_id: "docker-sfu".into(),
            virtual_addr: sfu,
            is_direct_p2p: false,
            rtt_ms: 0.0,
            route_cost: 1,
            next_hop_peer_id: None,
        };
        *session = Some(DockerSession {
            endpoint: endpoint.clone(),
            relay: relay.clone(),
        });
        let _ = self.events_tx.send(PeerTopologyEvent::PeerJoined(relay));
        info!(%sfu, "Docker direct adapter connected");
        Ok(endpoint)
    }

    async fn disconnect(&self) -> Result<(), NetError> {
        let mut session = self.session.lock().await;
        if let Some(old) = session.take() {
            let _ = self.events_tx.send(PeerTopologyEvent::PeerLeft {
                peer_id: old.relay.peer_id,
            });
        }
        Ok(())
    }

    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent> {
        self.events_tx.subscribe()
    }

    async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        self.session
            .lock()
            .await
            .as_ref()
            .map(|s| s.endpoint.clone())
    }

    async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
        Some(
            self.session
                .lock()
                .await
                .iter()
                .map(|s| s.relay.clone())
                .collect(),
        )
    }

    async fn bind_datagram_socket(
        &self,
        local_port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        let mut session = self.session.lock().await;
        let session = session.as_mut().ok_or(NetError::NotConnected)?;
        let sock = StdUdpDatagramSocket::bind(SocketAddr::new(
            session.endpoint.virtual_addr.ip(),
            local_port,
        ))
        .await?;
        session.endpoint.virtual_addr = sock.local_addr()?;
        session.endpoint.listen_urls = vec![format!("udp://{}", session.endpoint.virtual_addr)];
        // Socket ownership belongs to the transport. Dropping the transport before
        // disconnect releases it; the adapter retains no socket or worker handles.
        Ok(Arc::new(sock))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{timeout, Duration};

    #[test]
    fn production_factory_rejects_unwired_docker_media_without_a_fake_session() {
        let error = match create_adapter(NetworkMode::Docker) {
            Ok(_) => panic!("incompatible LVSF/QUIC protocols must not report a session"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("LVSF"));
        assert!(error.to_string().contains("EasyTier"));
    }

    #[tokio::test]
    async fn docker_validates_tickets_and_tracks_session_lifecycle() {
        let adapter = DockerDirectAdapter::default();
        let mut events = adapter.subscribe_peers();
        assert!(matches!(
            adapter.bind_datagram_socket(0).await,
            Err(NetError::NotConnected)
        ));
        let mut ticket = RoomTicket::generate(NetworkMode::Tailscale, "wrong mode");
        assert!(matches!(
            adapter.connect(&ticket).await,
            Err(NetError::ModeMismatch { .. })
        ));
        ticket.mode = NetworkMode::Docker;
        assert!(matches!(
            adapter.connect(&ticket).await,
            Err(NetError::Backend(_))
        ));
        for address in [
            "garbage",
            "127.0.0.1",
            "127.0.0.1:0",
            "0.0.0.0:19443",
            "224.0.0.1:19443",
            "[::]:19443",
            "[ff02::1]:19443",
            "https://localhost:19443",
            "user@localhost:19443",
            "localhost:19443/path",
            "localhost:19443?query",
            "localhost:19443#fragment",
            "localhost:+19443",
            "localhost:0",
            "localhost:65536",
            "localhost: 19443",
            "localhost\n:19443",
            "[localhost]:19443",
            "::1:19443",
        ] {
            ticket.sfu_addr = Some(address.into());
            assert!(matches!(
                adapter.connect(&ticket).await,
                Err(NetError::Backend(_))
            ));
            assert!(adapter.local_endpoint().await.is_none());
        }
        ticket.sfu_addr = Some("127.0.0.1:19443".into());
        let endpoint = adapter.connect(&ticket).await.unwrap();
        assert_eq!(endpoint.mode, NetworkMode::Docker);
        assert_eq!(adapter.local_endpoint().await, Some(endpoint));
        let peers = adapter.peer_snapshot().await.unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].peer_id, "docker-sfu");
        assert_eq!(peers[0].virtual_addr, "127.0.0.1:19443".parse().unwrap());
        assert!(!peers[0].is_direct_p2p);
        assert_eq!(
            events.try_recv().unwrap(),
            PeerTopologyEvent::PeerJoined(peers[0].clone())
        );
        assert!(adapter.connect(&ticket).await.is_err());
        assert!(events.try_recv().is_err());
        adapter.disconnect().await.unwrap();
        assert_eq!(
            events.try_recv().unwrap(),
            PeerTopologyEvent::PeerLeft {
                peer_id: "docker-sfu".into()
            }
        );
        assert!(adapter.local_endpoint().await.is_none());
        assert!(adapter.peer_snapshot().await.unwrap().is_empty());
        adapter.disconnect().await.unwrap();
        assert!(events.try_recv().is_err());
        adapter.connect(&ticket).await.unwrap();
        adapter.disconnect().await.unwrap();
    }

    #[tokio::test]
    async fn docker_binds_real_loopback_udp_and_refreshes_endpoint() {
        let relay = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let adapter = DockerDirectAdapter::new();
        let mut ticket = RoomTicket::generate(NetworkMode::Docker, "loopback");
        ticket.sfu_addr = Some(relay.local_addr().unwrap().to_string());
        adapter.connect(&ticket).await.unwrap();
        let socket = adapter.bind_datagram_socket(0).await.unwrap();
        let local = socket.local_addr().unwrap();
        assert_eq!(local.ip(), Ipv4Addr::LOCALHOST);
        assert_ne!(local.port(), 0);
        assert_eq!(adapter.local_endpoint().await.unwrap().virtual_addr, local);
        socket
            .send_to(b"media", relay.local_addr().unwrap())
            .await
            .unwrap();
        let mut buf = [0; 32];
        let (n, source) = timeout(Duration::from_secs(2), relay.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"media");
        assert_eq!(source, local);
        relay.send_to(b"reply", source).await.unwrap();
        let (n, source) = timeout(Duration::from_secs(2), socket.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"reply");
        assert_eq!(source, relay.local_addr().unwrap());
        drop(socket);
        adapter.disconnect().await.unwrap();
        assert!(matches!(
            adapter.bind_datagram_socket(0).await,
            Err(NetError::NotConnected)
        ));
    }

    #[tokio::test]
    async fn docker_resolves_localhost_and_rejects_invalid_dns_authorities() {
        let resolved = resolve_sfu_address("localhost:19443").await.unwrap();
        assert!(resolved.ip().is_loopback());
        assert_eq!(resolved.port(), 19443);
        let adapter = DockerDirectAdapter::new();
        let mut ticket = RoomTicket::generate(NetworkMode::Docker, "local DNS");
        ticket.sfu_addr = Some("localhost:19443".into());
        let endpoint = adapter.connect(&ticket).await.unwrap();
        let peers = adapter.peer_snapshot().await.unwrap();
        assert_eq!(endpoint.virtual_addr.ip(), peers[0].virtual_addr.ip());
        assert!(peers[0].virtual_addr.ip().is_loopback());
        let socket = adapter.bind_datagram_socket(0).await.unwrap();
        assert_eq!(
            socket.local_addr().unwrap().ip(),
            endpoint.virtual_addr.ip()
        );
        drop(socket);
        adapter.disconnect().await.unwrap();
        for authority in [
            "localhost",
            ":19443",
            "-host:19443",
            "host-:19443",
            "host..invalid:19443",
            "localhost:000001",
            "localhost.:0",
            "[fe80::1%12]:19443",
        ] {
            assert!(resolve_sfu_address(authority).await.is_err(), "{authority}");
        }
    }

    #[tokio::test]
    async fn docker_ipv6_literal_exchanges_real_loopback_udp() {
        let relay = UdpSocket::bind("[::1]:0").await.unwrap();
        let adapter = DockerDirectAdapter::new();
        let mut ticket = RoomTicket::generate(NetworkMode::Docker, "native IPv6");
        ticket.sfu_addr = Some(relay.local_addr().unwrap().to_string());
        adapter.connect(&ticket).await.unwrap();
        let socket = adapter.bind_datagram_socket(0).await.unwrap();
        assert_eq!(socket.local_addr().unwrap().ip(), Ipv6Addr::LOCALHOST);
        socket
            .send_to(b"IPv6 SFU", relay.local_addr().unwrap())
            .await
            .unwrap();
        let mut buffer = [0u8; 32];
        let (length, source) = timeout(Duration::from_secs(2), relay.recv_from(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..length], b"IPv6 SFU");
        relay.send_to(b"IPv6 reply", source).await.unwrap();
        let (length, source) = timeout(Duration::from_secs(2), socket.recv_from(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..length], b"IPv6 reply");
        assert_eq!(source, relay.local_addr().unwrap());
        drop(socket);
        adapter.disconnect().await.unwrap();
    }
}
