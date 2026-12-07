pub mod adapters;

use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use lanvox_proto::{NetworkMode, RoomTicket};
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

/// 虚拟网络运行级别：默认无 TUN 用户态，按需开启游戏局域网联机 TUN
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelPrivilegeMode {
    /// 默认：纯用户态协议栈，零管理员权限、零路由污染、零宿主机端口暴露
    UserspaceNoTun,
    /// 可选：开启游戏局域网联机 TUN，并强制启用 WFP 端口白名单隔离
    GameLanTunWithFirewall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalEndpoint {
    pub peer_id: String,
    pub virtual_addr: SocketAddr,
    pub mode: NetworkMode,
    pub privilege_mode: TunnelPrivilegeMode,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PeerNodeInfo {
    pub peer_id: String,
    pub virtual_addr: SocketAddr,
    pub is_direct_p2p: bool,
    pub rtt_ms: f32,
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
    async fn bind_datagram_socket(
        &self,
        local_port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError>;
}
