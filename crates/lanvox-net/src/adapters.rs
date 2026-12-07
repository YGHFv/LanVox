use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use lanvox_proto::{NetworkMode, RoomTicket};
use tokio::net::UdpSocket;
use tokio::sync::broadcast;

#[cfg(feature = "easytier-core")]
pub use crate::easytier::EasyTierAdapter;
use tracing::info;

use crate::{
    AsyncDatagramSocket, LocalEndpoint, NetError, NetworkAdapter, PeerTopologyEvent,
    TunnelPrivilegeMode,
};

/// 基于标准 `tokio::net::UdpSocket` 的数据报包装（用于 Docker 直连与本地联调）
pub struct StdUdpDatagramSocket {
    inner: UdpSocket,
}

impl StdUdpDatagramSocket {
    pub async fn bind(addr: SocketAddr) -> Result<Self, NetError> {
        let inner = UdpSocket::bind(addr).await?;
        Ok(Self { inner })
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
        NetworkMode::Docker => Ok(Arc::new(DockerDirectAdapter::new())),
    }
}

/// 模式 B：Tailscale `tsnet` Sidecar 桥接适配器（纯用户态，零管理员权限）
pub struct TailscaleSidecarAdapter {
    sidecar_ipc_addr: String,
    events_tx: broadcast::Sender<PeerTopologyEvent>,
}

impl TailscaleSidecarAdapter {
    pub fn new(sidecar_ipc_addr: impl Into<String>) -> Self {
        let (events_tx, _) = broadcast::channel(64);
        Self {
            sidecar_ipc_addr: sidecar_ipc_addr.into(),
            events_tx,
        }
    }
}

#[async_trait]
impl NetworkAdapter for TailscaleSidecarAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::Tailscale
    }

    async fn connect(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        if ticket.mode != NetworkMode::Tailscale {
            return Err(NetError::ModeMismatch {
                expected: NetworkMode::Tailscale,
                actual: ticket.mode,
            });
        }
        info!(ipc = %self.sidecar_ipc_addr, "Tailscale tsnet sidecar adapter scaffold ready");
        Ok(LocalEndpoint {
            peer_id: format!("ts-{}", &ticket.room_id_hex()[..8]),
            virtual_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)), 19443),
            mode: NetworkMode::Tailscale,
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: Vec::new(),
        })
    }

    async fn disconnect(&self) -> Result<(), NetError> {
        Ok(())
    }

    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent> {
        self.events_tx.subscribe()
    }

    async fn bind_datagram_socket(
        &self,
        local_port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        let sock =
            StdUdpDatagramSocket::bind(SocketAddr::from(([127, 0, 0, 1], local_port))).await?;
        Ok(Arc::new(sock))
    }
}

/// 模式 C：直连自建 Docker SFU/信令服务端适配器
pub struct DockerDirectAdapter {
    events_tx: broadcast::Sender<PeerTopologyEvent>,
}

impl DockerDirectAdapter {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(64);
        Self { events_tx }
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
        if ticket.mode != NetworkMode::Docker {
            return Err(NetError::ModeMismatch {
                expected: NetworkMode::Docker,
                actual: ticket.mode,
            });
        }
        let sfu = ticket
            .sfu_addr
            .as_deref()
            .ok_or_else(|| NetError::Backend("docker mode ticket missing sfu_addr".into()))?;
        info!(sfu = %sfu, "Docker direct adapter initialized (scaffold)");
        Ok(LocalEndpoint {
            peer_id: format!("dk-{}", &ticket.room_id_hex()[..8]),
            virtual_addr: SocketAddr::from(([0, 0, 0, 0], 0)),
            mode: NetworkMode::Docker,
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: Vec::new(),
        })
    }

    async fn disconnect(&self) -> Result<(), NetError> {
        Ok(())
    }

    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent> {
        self.events_tx.subscribe()
    }

    async fn bind_datagram_socket(
        &self,
        local_port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        let sock = StdUdpDatagramSocket::bind(SocketAddr::from(([0, 0, 0, 0], local_port))).await?;
        Ok(Arc::new(sock))
    }
}
