//! EasyTier 2.0.3's public, no-TUN IPv4 path is its WireGuard VPN portal.
//!
//! `instance`, `peers` and `gateway` are PRIVATE at the crate root; their `pub`
//! structs/filters and the TCP-only smoltcp/SOCKS interface are not usable here.
//! We run a BoringTun client against a loopback-only portal. Outbound UDP is
//! checksummed, unfragmented IPv4, injected by the portal into `send_msg_ipv4`.
//! A per-instance /32 client route is advertised by EasyTier's OSPF. The remote
//! portal's packet filter returns packets for that /32 to its registered client.
//! No media is sent directly to the remote host's localhost or physical socket.
//! The extra local WireGuard hop is required by the unmodified public 2.0.3 API.

use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use boringtun::{
    noise::{Tunn, TunnResult},
    x25519::{PublicKey, StaticSecret},
};
use easytier::common::config::{ConfigLoader, TomlConfigLoader};
use easytier::tunnel::wireguard::WgConfig;
use pnet_packet::{
    ip::IpNextHeaderProtocols,
    ipv4::{self, Ipv4Packet, MutableIpv4Packet},
    udp::{self, MutableUdpPacket, UdpPacket},
    MutablePacket,
};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, Mutex, Notify};
use tokio::task::JoinHandle;

use crate::{AsyncDatagramSocket, NetError};

/// Maximum UDP payload supported by the unfragmented userspace overlay bridge.
pub const OVERLAY_DATAGRAM_MTU: usize = 1200;
const RECEIVE_CAPACITY: usize = 256;
type Datagram = (Vec<u8>, SocketAddr);
type Bindings = Arc<StdMutex<BTreeMap<u16, mpsc::Sender<Datagram>>>>;

pub(crate) struct DatagramBridge {
    address: Ipv4Addr,
    socket: Arc<UdpSocket>,
    tunnel: Arc<Mutex<Tunn>>,
    bindings: Bindings,
    closed: Arc<AtomicBool>,
    shutdown: Arc<Notify>,
    tasks: StdMutex<Vec<JoinHandle<()>>>,
}

// Any worker failure invalidates sockets and wakes pending application receives.
// Workers share state, not an Arc<DatagramBridge>, so there is no ownership cycle.
struct WorkerGuard {
    closed: Arc<AtomicBool>,
    bindings: Bindings,
    shutdown: Arc<Notify>,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.bindings.lock().unwrap().clear();
        self.shutdown.notify_waiters();
    }
}

impl DatagramBridge {
    pub(crate) async fn connect(config: &TomlConfigLoader) -> Result<Arc<Self>, NetError> {
        let portal = config
            .get_vpn_portal_config()
            .ok_or(NetError::NotConnected)?;
        let identity = config.get_network_identity();
        // Match vpn_portal/wireguard.rs::get_wg_config_for_portal exactly.
        let seed = format!(
            "{}{}",
            identity.network_name,
            identity.network_secret.unwrap_or_default()
        );
        let keys = WgConfig::new_for_portal(&seed, &seed);
        let secret: [u8; 32] = keys.peer_secret_key().try_into().unwrap();
        let public: [u8; 32] = keys.my_public_key().try_into().unwrap();
        let tunnel = Tunn::new(
            StaticSecret::from(secret),
            PublicKey::from(public),
            None,
            Some(5),
            1,
            None,
        );
        let socket = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?);
        crate::adapters::configure_media_receive_buffer(&socket);
        socket.connect(portal.wireguard_listen).await?;
        let bridge = Arc::new(Self {
            address: portal.client_cidr.first_address(),
            socket,
            tunnel: Arc::new(Mutex::new(tunnel)),
            bindings: Arc::new(StdMutex::new(BTreeMap::new())),
            closed: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(Notify::new()),
            tasks: StdMutex::new(Vec::new()),
        });
        let socket = bridge.socket.clone();
        let tunnel = bridge.tunnel.clone();
        let bindings = bridge.bindings.clone();
        let address = bridge.address;
        let worker = WorkerGuard {
            closed: bridge.closed.clone(),
            bindings: bridge.bindings.clone(),
            shutdown: bridge.shutdown.clone(),
        };
        let receive_task = tokio::spawn(async move {
            let guard = worker;
            let mut input = [0u8; 4096];
            let mut output = [0u8; 4096];
            loop {
                let stopped = guard.shutdown.notified();
                if guard.closed.load(Ordering::Acquire) {
                    break;
                }
                let n = tokio::select! {
                    result = socket.recv(&mut input) => match result { Ok(n) => n, Err(_) => break },
                    _ = stopped => break,
                };
                let mut engine = tunnel.lock().await;
                let mut packet = &input[..n];
                loop {
                    match engine.decapsulate(None, packet, &mut output) {
                        TunnResult::WriteToNetwork(data) => {
                            if socket.send(data).await.is_err() {
                                return;
                            }
                        }
                        TunnResult::WriteToTunnelV4(data, _) => {
                            if let Some((port, payload, source)) = parse_udp(data, address) {
                                if let Some(tx) = bindings.lock().unwrap().get(&port) {
                                    // UDP semantics: bounded queues drop on overflow, never block OSPF/media.
                                    let _ = tx.try_send((payload.to_vec(), source));
                                }
                            }
                        }
                        _ => break,
                    }
                    packet = &[]; // Drain packets queued while the handshake was pending.
                }
            }
            bindings.lock().unwrap().clear();
        });
        let socket = bridge.socket.clone();
        let tunnel = bridge.tunnel.clone();
        let worker = WorkerGuard {
            closed: bridge.closed.clone(),
            bindings: bridge.bindings.clone(),
            shutdown: bridge.shutdown.clone(),
        };
        let timer_task = tokio::spawn(async move {
            let guard = worker;
            let mut interval = tokio::time::interval(Duration::from_millis(250));
            let mut output = [0u8; 4096];
            loop {
                let stopped = guard.shutdown.notified();
                if guard.closed.load(Ordering::Acquire) {
                    break;
                }
                tokio::select! { _ = interval.tick() => {}, _ = stopped => break }
                let mut engine = tunnel.lock().await;
                match engine.update_timers(&mut output) {
                    TunnResult::WriteToNetwork(data) => {
                        if socket.send(data).await.is_err() {
                            break;
                        }
                    }
                    TunnResult::Err(_) => break,
                    _ => {}
                }
            }
        });
        bridge
            .tasks
            .lock()
            .unwrap()
            .extend([receive_task, timer_task]);
        let mut output = [0u8; 4096];
        {
            let mut tunnel = bridge.tunnel.lock().await;
            match tunnel.format_handshake_initiation(&mut output, false) {
                TunnResult::WriteToNetwork(data) => {
                    bridge.socket.send(data).await?;
                }
                _ => {
                    return Err(NetError::Backend(
                        "WireGuard portal handshake could not start".into(),
                    ))
                }
            }
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if bridge.closed.load(Ordering::Acquire) {
                    return Err(NetError::NotConnected);
                }
                if bridge.tunnel.lock().await.stats().0.is_some() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|_| {
            NetError::Backend("EasyTier loopback VPN portal handshake timed out".into())
        })??;
        // The portal learns its client /32 from the first IPv4 packet, not the WG handshake.
        let primary = config.get_ipv4().ok_or(NetError::NotConnected)?.address();
        bridge
            .send_ip(&compose_udp(
                bridge.address,
                0,
                SocketAddrV4::new(primary, 9),
                &[],
            ))
            .await?;
        Ok(bridge)
    }

    pub(crate) fn bind(
        self: &Arc<Self>,
        requested_port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        let mut bindings = self.bindings.lock().unwrap();
        if self.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        let port = if requested_port == 0 {
            (49152..=65535)
                .find(|p| !bindings.contains_key(p))
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::AddrNotAvailable, "overlay ports exhausted")
                })?
        } else {
            requested_port
        };
        if bindings.contains_key(&port) {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "overlay UDP port is already bound",
            )
            .into());
        }
        let (tx, rx) = mpsc::channel(RECEIVE_CAPACITY);
        bindings.insert(port, tx);
        Ok(Arc::new(OverlayDatagramSocket {
            bridge: self.clone(),
            port,
            receiver: Mutex::new(rx),
        }))
    }

    async fn send_ip(&self, packet: &[u8]) -> Result<(), NetError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        let mut engine = self.tunnel.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        let mut output = [0u8; 4096];
        match engine.encapsulate(packet, &mut output) {
            TunnResult::WriteToNetwork(data) => {
                self.socket.send(data).await?;
                Ok(())
            }
            TunnResult::Done => Ok(()),
            result => Err(NetError::Backend(format!(
                "WireGuard encapsulation failed: {result:?}"
            ))),
        }
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.shutdown.notify_waiters();
        for task in self.tasks.lock().unwrap().drain(..) {
            task.abort();
        }
        self.bindings.lock().unwrap().clear();
    }
}

impl Drop for DatagramBridge {
    fn drop(&mut self) {
        self.close();
    }
}

struct OverlayDatagramSocket {
    bridge: Arc<DatagramBridge>,
    port: u16,
    receiver: Mutex<mpsc::Receiver<Datagram>>,
}

impl Drop for OverlayDatagramSocket {
    fn drop(&mut self) {
        self.bridge.bindings.lock().unwrap().remove(&self.port);
    }
}

#[async_trait]
impl AsyncDatagramSocket for OverlayDatagramSocket {
    fn local_addr(&self) -> Result<SocketAddr, NetError> {
        if self.bridge.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        Ok(SocketAddr::from((self.bridge.address, self.port)))
    }

    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> Result<usize, NetError> {
        let SocketAddr::V4(target) = target else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "EasyTier overlay datagrams require IPv4",
            )
            .into());
        };
        if buf.len() > OVERLAY_DATAGRAM_MTU
            || target.port() == 0
            || target.ip().is_unspecified()
            || target.ip().is_multicast()
            || target.ip().is_broadcast()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid overlay UDP target or payload exceeds 1200 bytes",
            )
            .into());
        }
        self.bridge
            .send_ip(&compose_udp(self.bridge.address, self.port, target, buf))
            .await?;
        Ok(buf.len())
    }

    async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
        if self.bridge.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        let (payload, source) = self
            .receiver
            .lock()
            .await
            .recv()
            .await
            .ok_or(NetError::NotConnected)?;
        if self.bridge.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        let n = buf.len().min(payload.len());
        buf[..n].copy_from_slice(&payload[..n]);
        Ok((n, source))
    }
}

fn compose_udp(source: Ipv4Addr, port: u16, target: SocketAddrV4, payload: &[u8]) -> Vec<u8> {
    let mut data = vec![0u8; 28 + payload.len()];
    let mut udp = MutableUdpPacket::new(&mut data[20..]).unwrap();
    udp.set_source(port);
    udp.set_destination(target.port());
    udp.set_length((8 + payload.len()) as u16);
    udp.payload_mut().copy_from_slice(payload);
    let checksum = udp::ipv4_checksum(&udp.to_immutable(), &source, target.ip());
    udp.set_checksum(if checksum == 0 { u16::MAX } else { checksum });
    let total_len = data.len() as u16;
    let mut ip = MutableIpv4Packet::new(&mut data).unwrap();
    ip.set_version(4);
    ip.set_header_length(5);
    ip.set_total_length(total_len);
    ip.set_flags(2); // Don't fragment; QUIC's UDP MTU is capped at 1200.
    ip.set_ttl(64);
    ip.set_next_level_protocol(IpNextHeaderProtocols::Udp);
    ip.set_source(source);
    ip.set_destination(*target.ip());
    ip.set_checksum(ipv4::checksum(&ip.to_immutable()));
    data
}

fn parse_udp(data: &[u8], address: Ipv4Addr) -> Option<(u16, &[u8], SocketAddr)> {
    let ip = Ipv4Packet::new(data)?;
    let header_len = usize::from(ip.get_header_length()) * 4;
    let total = usize::from(ip.get_total_length());
    if ip.get_version() != 4
        || header_len < 20
        || total < header_len + 8
        || total > data.len()
        || ip.get_destination() != address
        || ip.get_next_level_protocol() != IpNextHeaderProtocols::Udp
        || ip.get_fragment_offset() != 0
        || ip.get_flags() & 1 != 0
        || ipv4::checksum(&ip) != ip.get_checksum()
    {
        return None;
    }
    let udp = UdpPacket::new(&data[header_len..total])?;
    let length = usize::from(udp.get_length());
    if length < 8 || length != total - header_len {
        return None;
    }
    if udp.get_checksum() != 0 {
        let checksum = udp::ipv4_checksum(&udp, &ip.get_source(), &address);
        if udp.get_checksum() != if checksum == 0 { u16::MAX } else { checksum } {
            return None;
        }
    }
    Some((
        udp.get_destination(),
        &data[header_len + 8..total],
        SocketAddr::from((ip.get_source(), udp.get_source())),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_udp_checksums_lengths_and_fragments_are_validated() {
        let source = Ipv4Addr::new(10, 145, 1, 2);
        let dest = Ipv4Addr::new(10, 145, 3, 4);
        let mut data = compose_udp(source, 1234, SocketAddrV4::new(dest, 5678), b"overlay");
        let (port, payload, from) = parse_udp(&data, dest).unwrap();
        assert_eq!(port, 5678);
        assert_eq!(payload, b"overlay");
        assert_eq!(from, SocketAddr::from((source, 1234)));
        assert!(parse_udp(&data[..27], dest).is_none());
        assert!(parse_udp(&data, source).is_none());
        data[28] ^= 1;
        assert!(parse_udp(&data, dest).is_none());
        data[28] ^= 1;
        data[6] |= 0x20;
        assert!(parse_udp(&data, dest).is_none());
    }
}
