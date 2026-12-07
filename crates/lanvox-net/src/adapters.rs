use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use lanvox_proto::NetworkMode;
use tokio::net::UdpSocket;

#[cfg(feature = "easytier-core")]
pub use crate::easytier::EasyTierAdapter;
pub use crate::tailscale::TailscaleSidecarAdapter;

use crate::{AsyncDatagramSocket, NetError, NetworkAdapter};

/// 基于标准 `tokio::net::UdpSocket` 的数据报包装（用于原生 UDP 与本地联调）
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
        NetworkMode::Docker => Ok(Arc::new(DockerDirectAdapter::new())),
    }
}

pub use crate::docker::DockerDirectAdapter;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn production_factory_creates_disconnected_v2_relay() {
        assert_eq!(
            create_adapter(NetworkMode::Docker).unwrap().mode(),
            NetworkMode::Docker
        );
    }
}
