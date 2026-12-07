pub mod adapters;
mod docker;
#[cfg(feature = "easytier-core")]
mod easytier;
#[cfg(feature = "easytier-core")]
mod easytier_datagram;
pub mod ipv6_assist;
mod lan_bootstrap;
pub use lan_bootstrap::local_lan_bootstrap_urls;
pub mod tailscale;
#[cfg(feature = "easytier-core")]
pub use easytier_datagram::OVERLAY_DATAGRAM_MTU;
#[cfg(target_os = "android")]
pub use ipv6_assist::{clear_platform_ipv6_addresses, set_platform_ipv6_addresses};
pub use ipv6_assist::{
    is_global_unicast_ipv6, merge_bootstrap_peers_with_ipv6_assist, probe_local_ipv6,
    synthesize_ipv6_assist_urls, validate_ipv6_assist_url, Ipv6Capabilities,
};

use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use lanvox_proto::{NetworkMode, RoomTicket};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::broadcast;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("network adapter is not connected")]
    NotConnected,
    #[error("adapter mode mismatch: expected {expected:?}, got {actual:?}")]
    ModeMismatch {
        expected: NetworkMode,
        actual: NetworkMode,
    },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("adapter backend error: {0}")]
    Backend(String),
}

/// 虚拟网络运行级别：默认无 TUN 用户态，不安装网卡或修改宿主机路由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TunnelPrivilegeMode {
    /// 普通用户权限运行；只开放显式配置的加密 overlay 监听端口。
    #[default]
    UserspaceNoTun,
    /// 保留给未来带防火墙隔离的 TUN 实现；当前用户态构建会拒绝此模式。
    GameLanTunWithFirewall,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalEndpoint {
    pub peer_id: String,
    /// Address usable by bind_datagram_socket/QUIC. EasyTier uses a stable VPN
    /// portal client /32, not the separate primary DHCP IP in running_info.
    pub virtual_addr: SocketAddr,
    pub mode: NetworkMode,
    pub privilege_mode: TunnelPrivilegeMode,
    /// Actual bound overlay URLs. Replace a wildcard host with the host's reachable IP
    /// before sharing with another machine (or with 127.0.0.1 for a local peer).
    #[serde(default)]
    pub listen_urls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerNodeInfo {
    pub peer_id: String,
    pub virtual_addr: SocketAddr,
    pub is_direct_p2p: bool,
    /// Measured direct-link RTT, or next-hop RTT for a relayed route; zero if unknown.
    pub rtt_ms: f32,
    #[serde(default)]
    pub route_cost: i32,
    #[serde(default)]
    pub next_hop_peer_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PeerTopologyEvent {
    PeerJoined(PeerNodeInfo),
    PeerUpdated(PeerNodeInfo),
    PeerLeft { peer_id: String },
}

/// 供 QUIC / 媒体传输层使用的统一异步数据报 Socket 抽象
#[async_trait]
pub trait AsyncDatagramSocket: Send + Sync {
    fn local_addr(&self) -> Result<SocketAddr, NetError>;
    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> Result<usize, NetError>;
    async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr), NetError>;
}

/// 屏蔽 EasyTier / Tailscale / 自建 Docker 底层差异的统一网络适配器
#[async_trait]
pub trait NetworkAdapter: Send + Sync {
    fn mode(&self) -> NetworkMode;
    async fn connect(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, NetError>;
    async fn disconnect(&self) -> Result<(), NetError>;
    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent>;
    /// Cached endpoint, including DHCP/listener changes after connect.
    async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        None
    }
    /// Authoritative cached peers for initial synchronization and broadcast-lag recovery.
    /// Backends without snapshot support can retain the default and only emit events.
    async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
        None
    }
    async fn bind_datagram_socket(
        &self,
        local_port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError>;
}
