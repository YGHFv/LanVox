use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{mpsc, Arc, RwLock};
use std::time::{Duration, Instant};

use crate::easytier_datagram::DatagramBridge;
use async_trait::async_trait;
use easytier::common::config::{
    ConfigLoader, NetworkIdentity, PeerConfig, TomlConfigLoader, VpnPortalConfig,
};
use easytier::launcher::{NetworkInstance, NetworkInstanceRunningInfo};
use easytier::proto::cli::PeerInfo;
use easytier::utils::PeerRoutePair;
use lanvox_proto::{NetworkMode, RoomTicket};
use tokio::sync::{broadcast, oneshot, Mutex};
use tokio::task::JoinHandle;

use crate::{
    probe_local_ipv6, synthesize_ipv6_assist_urls, AsyncDatagramSocket, LocalEndpoint, NetError,
    NetworkAdapter, PeerNodeInfo, PeerTopologyEvent, TunnelPrivilegeMode,
};

const MEDIA_PORT: u16 = 19443;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct CachedState {
    endpoint: Option<LocalEndpoint>,
    peers: BTreeMap<String, PeerNodeInfo>,
    running_info: Option<Arc<NetworkInstanceRunningInfo>>,
}

/// The blocking watcher owns NetworkInstance so its Drop (which joins EasyTier's
/// runtime thread) never blocks a Tokio executor worker. Dropping this handle also
/// stops the watcher, including when connect is cancelled or the adapter is dropped.
struct Session {
    stop: mpsc::Sender<()>,
    task: Option<JoinHandle<()>>,
    bridge: Option<Arc<DatagramBridge>>,
}

impl Session {
    async fn shutdown(mut self) -> Result<(), NetError> {
        if let Some(bridge) = &self.bridge {
            bridge.close();
        }
        let _ = self.stop.send(());
        if let Some(task) = self.task.take() {
            task.await
                .map_err(|e| NetError::Backend(format!("EasyTier watcher failed: {e}")))?;
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(bridge) = &self.bridge {
            bridge.close();
        }
        let _ = self.stop.send(());
    }
}

/// Embedded EasyTier 2.0.3 overlay. No TUN device, Wintun DLL, administrator
/// privileges, system routes, or external easytier-core process are used.
pub struct EasyTierAdapter {
    privilege_mode: TunnelPrivilegeMode,
    session: Mutex<Option<Session>>,
    state: Arc<RwLock<CachedState>>,
    events_tx: broadcast::Sender<PeerTopologyEvent>,
}

impl Default for EasyTierAdapter {
    fn default() -> Self {
        Self::new(TunnelPrivilegeMode::UserspaceNoTun)
    }
}

impl EasyTierAdapter {
    pub fn new(privilege_mode: TunnelPrivilegeMode) -> Self {
        let (events_tx, _) = broadcast::channel(128);
        Self {
            privilege_mode,
            session: Mutex::new(None),
            state: Arc::new(RwLock::new(CachedState::default())),
            events_tx,
        }
    }

    /// Last real launcher sample, useful for diagnostics without exposing the
    /// network secret/configuration. None before connect and after shutdown.
    pub fn running_info(&self) -> Option<Arc<NetworkInstanceRunningInfo>> {
        self.state.read().unwrap().running_info.clone()
    }

    /// Dialable public IPv6 hints derived only from currently running listeners.
    /// Enumeration is local-only; a firewall can still block inbound connections.
    /// Returns no stale hints before connect or after the session has shut down.
    pub fn ipv6_assist_urls(&self) -> Vec<String> {
        let listen_urls = self
            .state
            .read()
            .unwrap()
            .endpoint
            .as_ref()
            .map(|endpoint| endpoint.listen_urls.clone())
            .unwrap_or_default();
        if listen_urls.is_empty() {
            return Vec::new();
        }
        let addresses: Vec<_> = probe_local_ipv6()
            .global_ipv6_addrs
            .iter()
            .filter_map(|addr| addr.parse().ok())
            .collect();
        synthesize_ipv6_assist_urls(&listen_urls, &addresses)
    }

    fn build_config(ticket: &RoomTicket) -> Result<TomlConfigLoader, NetError> {
        let keys = ticket
            .derive_keys()
            .map_err(|e| NetError::Backend(e.to_string()))?;
        let secret = keys
            .overlay_secret
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let config = TomlConfigLoader::default();
        config.set_network_identity(NetworkIdentity::new(
            format!("lanvox-{}", &ticket.room_id_hex()[..12]),
            secret,
        ));
        let id = config.get_id();
        config.set_inst_name(format!("lanvox-{id}"));
        config.set_hostname(Some(format!("lanvox-{}", &id.to_string()[..8])));

        // In 2.0.3 DHCP does not allocate until a route exists. Seed an actual
        // configured address for a listener-only host, deterministic per instance
        // UUID, while leaving DHCP enabled to resolve conflicts once peers arrive.
        let bytes = id.as_bytes();
        let ipv4 = format!("10.144.{}.{}/16", bytes[14], 1 + bytes[15] % 254);
        config.set_ipv4(Some(
            ipv4.parse()
                .map_err(|e| NetError::Backend(format!("invalid IPv4: {e}")))?,
        ));
        config.set_dhcp(true);
        // The public WireGuard VPN portal advertises this stable client /32.
        // Keep it separate from the primary DHCP subnet (10.144/16).
        let client_ip = Ipv4Addr::new(172, 16 + bytes[13] % 16, bytes[14], bytes[15]);
        // The launcher cannot report a port-0 VPN portal's actual port. Ask the OS
        // for an ephemeral loopback port, then release it before launcher startup.
        // A rare bind race is a startup error, never a localhost media fallback.
        let reservation = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        config.set_vpn_portal_config(VpnPortalConfig {
            client_cidr: format!("{client_ip}/32").parse().unwrap(),
            wireguard_listen: reservation.local_addr()?,
        });
        let mut flags = config.get_flags();
        flags.no_tun = true;
        flags.dev_name.clear();
        flags.use_smoltcp = true;
        // 2.0.3 adds this IPv6 UDP listener implicitly when enable_ipv6 is true.
        // Keep it ephemeral, and do not add a duplicate explicit UDP listener.
        flags.enable_ipv6 = true;
        flags.ipv6_listener = "udp://[::]:0".into();
        config.set_flags(flags);
        config.set_listeners(vec![
            "tcp://0.0.0.0:0".parse().unwrap(),
            "udp://0.0.0.0:0".parse().unwrap(),
            // 2.0.3 forcibly binds IPv4 connectors to non-loopback interfaces,
            // which Windows rejects when the destination is 127.0.0.1 (10049).
            // IPv6 TCP uses the OS-selected source address and works locally.
            "tcp://[::1]:0".parse().unwrap(),
            // Keep the loopback listener above for local peers/tests while also
            // accepting native public IPv6 connections on an OS-assigned port.
            "tcp://[::]:0".parse().unwrap(),
        ]);
        let peers = ticket
            .bootstrap_peers
            .iter()
            .map(|peer| {
                let peer = PeerConfig {
                    uri: peer
                        .parse()
                        .map_err(|e| NetError::Backend(format!("invalid bootstrap URL: {e}")))?,
                };
                if !matches!(
                    peer.uri.scheme(),
                    "tcp" | "udp" | "wg" | "quic" | "ws" | "wss"
                ) || peer.uri.host_str().is_none()
                    || peer.uri.port_or_known_default().unwrap_or_default() == 0
                {
                    return Err(NetError::Backend(
                        "bootstrap peers require a supported URL and nonzero port".into(),
                    ));
                }
                Ok(peer)
            })
            .collect::<Result<Vec<_>, NetError>>()?;
        config.set_peers(peers);
        Ok(config)
    }

    fn endpoint(
        info: &NetworkInstanceRunningInfo,
        instance_id: &str,
        datagram_ip: Ipv4Addr,
    ) -> Option<LocalEndpoint> {
        let ip: Ipv4Addr = info
            .my_node_info
            .virtual_ipv4
            .split('/')
            .next()?
            .parse()
            .ok()?;
        if ip.is_unspecified() {
            return None;
        }
        let listen_urls: Vec<_> = info
            .my_node_info
            .listeners
            .iter()
            .filter(|url| url.starts_with("tcp://") || url.starts_with("udp://"))
            .cloned()
            .collect();
        if !Self::listeners_ready(&listen_urls) {
            return None;
        }
        if !info
            .my_node_info
            .vpn_portal_cfg
            .as_deref()
            .is_some_and(|cfg| cfg.contains("[Interface]"))
        {
            return None;
        }
        Some(LocalEndpoint {
            // Use EasyTier's instance UUID, also advertised in remote Route.inst_id.
            peer_id: instance_id.to_owned(),
            virtual_addr: SocketAddr::from((datagram_ip, MEDIA_PORT)),
            mode: NetworkMode::EasyTier,
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls,
        })
    }

    fn listeners_ready(listen_urls: &[String]) -> bool {
        // A node sample can precede Instance::run. IPv6 listeners are started
        // after the IPv4 and loopback listeners: publishing the endpoint early
        // can mint an invite with only IPv4 hints and strand IPv6-only joiners.
        // Port zero is configuration, not proof of an actual bound listener.
        [
            "tcp://0.0.0.0:",
            "udp://0.0.0.0:",
            "tcp://[::1]:",
            "tcp://[::]:",
            "udp://[::]:",
        ]
        .iter()
        .all(|prefix| {
            listen_urls.iter().any(|url| {
                url.strip_prefix(*prefix)
                    .and_then(|port| port.parse::<u16>().ok())
                    .is_some_and(|port| port != 0)
            })
        })
    }

    fn map_peers(pairs: &[PeerRoutePair], peers: &[PeerInfo]) -> BTreeMap<String, PeerNodeInfo> {
        pairs
            .iter()
            .filter_map(|pair| {
                let route = &pair.route;
                let primary: Ipv4Addr = route.ipv4_addr.as_ref()?.address?.into();
                let ip = route
                    .proxy_cidrs
                    .iter()
                    .find_map(|cidr| {
                        // cidr 0.2's Display omits /32 for host routes.
                        let (address, prefix) = cidr.split_once('/').unwrap_or((cidr, "32"));
                        let ip: Ipv4Addr = address.parse().ok()?;
                        (prefix == "32").then_some(ip)
                    })
                    .unwrap_or(primary);
                if ip.is_unspecified() || route.cost <= 0 {
                    return None;
                }
                let id_for = |id: u32| {
                    pairs
                        .iter()
                        .find(|p| p.route.peer_id == id)
                        .map(|p| p.route.inst_id.clone())
                        .filter(|id| !id.is_empty())
                        .unwrap_or_else(|| id.to_string())
                };
                let peer_id = id_for(route.peer_id);
                let is_direct_p2p =
                    route.cost == 1 && pair.peer.as_ref().is_some_and(|p| !p.conns.is_empty());
                // EasyTier only measures connection RTT. For a relayed destination the
                // available measurement is the next hop, NOT an invented end-to-end RTT.
                let rtt_ms = pair
                    .get_latency_ms()
                    .or_else(|| {
                        peers
                            .iter()
                            .find(|p| p.peer_id == route.next_hop_peer_id)
                            .and_then(|p| {
                                p.conns
                                    .iter()
                                    .filter_map(|c| c.stats.as_ref())
                                    .map(|s| s.latency_us)
                                    .min()
                            })
                            .map(|us| us as f64 / 1000.0)
                    })
                    .unwrap_or_default() as f32;
                Some((
                    peer_id.clone(),
                    PeerNodeInfo {
                        peer_id,
                        virtual_addr: SocketAddr::from((ip, MEDIA_PORT)),
                        is_direct_p2p,
                        rtt_ms,
                        route_cost: route.cost,
                        next_hop_peer_id: (!is_direct_p2p).then(|| id_for(route.next_hop_peer_id)),
                    },
                ))
            })
            .collect()
    }

    fn publish_peers(
        state: &mut CachedState,
        peers: BTreeMap<String, PeerNodeInfo>,
        tx: &broadcast::Sender<PeerTopologyEvent>,
    ) {
        for (id, peer) in &peers {
            let event = match state.peers.get(id) {
                None => Some(PeerTopologyEvent::PeerJoined(peer.clone())),
                Some(old) if old != peer => Some(PeerTopologyEvent::PeerUpdated(peer.clone())),
                _ => None,
            };
            if let Some(event) = event {
                let _ = tx.send(event);
            }
        }
        for id in state.peers.keys().filter(|id| !peers.contains_key(*id)) {
            let _ = tx.send(PeerTopologyEvent::PeerLeft {
                peer_id: id.clone(),
            });
        }
        state.peers = peers;
    }

    fn watch(
        config: TomlConfigLoader,
        state: Arc<RwLock<CachedState>>,
        tx: broadcast::Sender<PeerTopologyEvent>,
        stop: mpsc::Receiver<()>,
        ready: oneshot::Sender<Result<LocalEndpoint, NetError>>,
    ) {
        let instance_id = config.get_id().to_string();
        let datagram_ip = config
            .get_vpn_portal_config()
            .unwrap()
            .client_cidr
            .first_address();
        let mut instance = NetworkInstance::new(config);
        let mut ready = Some(ready);
        let started = Instant::now();
        let result = (|| -> Result<(), NetError> {
            instance
                .start()
                .map_err(|e| NetError::Backend(format!("EasyTier start failed: {e}")))?;
            loop {
                if let Some(mut info) = instance.get_running_info() {
                    if let Some(error) = &info.error_msg {
                        return Err(NetError::Backend(format!("EasyTier: {error}")));
                    }
                    if !info.running {
                        return Err(NetError::Backend("EasyTier exited unexpectedly".into()));
                    }
                    let endpoint = Self::endpoint(&info, &instance_id, datagram_ip);
                    let peers = Self::map_peers(&info.peer_route_pairs, &info.peers);
                    // The launcher includes a ready-to-import WG client config
                    // with a private key. Never expose it through diagnostics.
                    info.my_node_info.vpn_portal_cfg = None;
                    {
                        let mut cache = state.write().unwrap();
                        cache.endpoint = endpoint.clone();
                        cache.running_info = Some(Arc::new(info));
                        Self::publish_peers(&mut cache, peers, &tx);
                    }
                    if let (Some(endpoint), Some(sender)) = (endpoint, ready.as_ref()) {
                        if sender.is_closed() {
                            return Ok(());
                        }
                        if ready.take().unwrap().send(Ok(endpoint)).is_err() {
                            return Ok(());
                        }
                    }
                }
                if ready.is_some() && started.elapsed() >= STARTUP_TIMEOUT {
                    return Err(NetError::Backend(
                        "EasyTier startup timed out waiting for running listeners".into(),
                    ));
                }
                let period = if ready.is_some() {
                    Duration::from_millis(100)
                } else {
                    Duration::from_secs(1)
                };
                match stop.recv_timeout(period) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        })();
        if let Err(error) = result {
            tracing::warn!(%error, "EasyTier instance stopped");
            if let Some(ready) = ready.take() {
                let _ = ready.send(Err(error));
            }
        }
        // NetworkInstance has no stop method in 2.0.3. Its launcher Drop signals
        // the private runtime and joins its thread, releasing all listener ports.
        drop(instance);
        let mut cache = state.write().unwrap();
        cache.endpoint = None;
        cache.running_info = None;
        Self::publish_peers(&mut cache, BTreeMap::new(), &tx);
    }
}

#[async_trait]
impl NetworkAdapter for EasyTierAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::EasyTier
    }

    async fn connect(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        if ticket.mode != self.mode() {
            return Err(NetError::ModeMismatch {
                expected: self.mode(),
                actual: ticket.mode,
            });
        }
        if self.privilege_mode != TunnelPrivilegeMode::UserspaceNoTun {
            return Err(NetError::Backend(
                "TUN/firewall mode is not supported by the no-TUN EasyTier build".into(),
            ));
        }
        let config = Self::build_config(ticket)?;
        let mut session = self.session.lock().await;
        if let Some(old) = session.take() {
            old.shutdown().await?;
        }
        let (stop, stop_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = oneshot::channel();
        let state = self.state.clone();
        let events = self.events_tx.clone();
        let watcher_config = config.clone();
        let task = tokio::task::spawn_blocking(move || {
            Self::watch(watcher_config, state, events, stop_rx, ready_tx)
        });
        // Keep startup ownership local until both launcher and bridge are ready.
        // Cancellation drops this guard and stops the watcher rather than leaving
        // a half-connected session stored in the adapter.
        let mut pending = Session {
            stop,
            task: Some(task),
            bridge: None,
        };
        let result = async {
            let endpoint = ready_rx.await.unwrap_or_else(|_| {
                Err(NetError::Backend(
                    "EasyTier watcher stopped before startup".into(),
                ))
            })?;
            let bridge = DatagramBridge::connect(&config).await?;
            Ok::<_, NetError>((endpoint, bridge))
        }
        .await;
        match result {
            Ok((endpoint, bridge)) => {
                pending.bridge = Some(bridge);
                *session = Some(pending);
                Ok(endpoint)
            }
            Err(error) => {
                pending.shutdown().await?;
                Err(error)
            }
        }
    }

    async fn disconnect(&self) -> Result<(), NetError> {
        let mut session = self.session.lock().await;
        if let Some(old) = session.take() {
            old.shutdown().await?;
        }
        Ok(())
    }

    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent> {
        self.events_tx.subscribe()
    }

    async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        self.state.read().unwrap().endpoint.clone()
    }

    async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
        Some(self.state.read().unwrap().peers.values().cloned().collect())
    }

    async fn bind_datagram_socket(
        &self,
        local_port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        let session = self.session.lock().await;
        session
            .as_ref()
            .and_then(|s| s.bridge.as_ref())
            .ok_or(NetError::NotConnected)?
            .bind(local_port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use easytier::proto::cli::{PeerConnInfo, PeerConnStats, Route};
    use tokio::time::timeout;

    async fn exchange_udp_probe(
        sender: &dyn AsyncDatagramSocket,
        receiver: &dyn AsyncDatagramSocket,
        target: SocketAddr,
        expected_source: SocketAddr,
        payload: &[u8],
    ) {
        // EasyTier 2.0.3 rebuilds its IP route maps by clearing and refilling
        // them. A cached peer snapshot does not exclude that brief empty-map
        // window; send_msg_ipv4 silently drops UDP when no route is found.
        // UDP never guarantees the first packet, so retry only this test probe.
        // Production media retains UDP semantics and is not retransmitted here.
        timeout(Duration::from_secs(10), async {
            let mut interval = tokio::time::interval(Duration::from_millis(200));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut attempts = 0;
            let mut buffer = [0u8; 1201];
            loop {
                tokio::select! {
                    _ = interval.tick(), if attempts < 50 => {
                        assert_eq!(sender.send_to(payload, target).await.unwrap(), payload.len());
                        attempts += 1;
                    }
                    received = receiver.recv_from(&mut buffer) => {
                        let (length, source) = received.unwrap();
                        if source == expected_source && &buffer[..length] == payload {
                            break;
                        }
                        // Delayed/duplicate probes from a prior exchange must
                        // never satisfy the next payload or 1200-byte check.
                    }
                }
            }
        })
        .await
        .expect("exact UDP probe payload and source arrive within 10 seconds");
    }

    #[test]
    fn config_is_isolated_no_tun_with_ephemeral_listeners() {
        let ticket = RoomTicket::generate(NetworkMode::EasyTier, "config test");
        let config = EasyTierAdapter::build_config(&ticket).unwrap();
        assert!(config.get_flags().no_tun);
        assert!(config.get_flags().dev_name.is_empty());
        assert!(config.get_flags().use_smoltcp);
        assert!(config.get_flags().enable_ipv6);
        assert_eq!(config.get_flags().ipv6_listener, "udp://[::]:0");
        assert!(config
            .get_listeners()
            .iter()
            .any(|listener| listener.as_str() == "tcp://[::]:0"));
        assert!(config
            .get_listeners()
            .iter()
            .any(|listener| listener.as_str() == "tcp://[::1]:0"));
        assert!(config.get_dhcp());
        assert!(config
            .get_ipv4()
            .unwrap()
            .address()
            .to_string()
            .starts_with("10.144."));
        assert!(config.get_listeners().iter().all(|l| l.port() == Some(0)));
        assert!(config.get_peers().is_empty());
        let identity = config.get_network_identity();
        assert_eq!(
            identity.network_name,
            format!("lanvox-{}", &ticket.room_id_hex()[..12])
        );
        let expected: String = ticket
            .derive_keys()
            .unwrap()
            .overlay_secret
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(identity.network_secret.as_deref(), Some(expected.as_str()));
        assert!(config.get_rpc_portal().is_none());
    }

    #[test]
    fn config_accepts_validated_public_ipv6_bootstrap_peers() {
        let mut ticket = RoomTicket::generate(NetworkMode::EasyTier, "IPv6 assist config");
        ticket.bootstrap_peers = [
            "udp://[240E:0001:0000:0000:0000:0000:0000:ABCD]:54321",
            "tcp://[2606:4700::1111]:12345",
        ]
        .into_iter()
        .map(|url| crate::validate_ipv6_assist_url(url).unwrap())
        .collect();
        // build_config only reserves an ephemeral loopback portal port; no
        // EasyTier instance or overlay/wildcard listener is started in this test.
        let config = EasyTierAdapter::build_config(&ticket).unwrap();
        assert_eq!(
            config
                .get_peers()
                .iter()
                .map(|peer| peer.uri.to_string())
                .collect::<Vec<_>>(),
            ticket.bootstrap_peers
        );
    }

    #[test]
    fn ipv6_assist_uses_only_live_listener_endpoints() {
        let adapter = EasyTierAdapter::default();
        assert!(adapter.ipv6_assist_urls().is_empty());
        adapter.state.write().unwrap().endpoint = Some(LocalEndpoint {
            peer_id: "unit-test".into(),
            virtual_addr: "172.16.0.1:19443".parse().unwrap(),
            mode: NetworkMode::EasyTier,
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: vec![
                "udp://[240e::1]:54321".into(),
                "tcp://[2606:4700::1111]:12345".into(),
                "tcp://[::1]:9876".into(),
                "udp://0.0.0.0:54321".into(),
            ],
        });
        assert_eq!(
            adapter.ipv6_assist_urls(),
            vec!["udp://[240e::1]:54321", "tcp://[2606:4700::1111]:12345"]
        );
        adapter.state.write().unwrap().endpoint = None;
        assert!(adapter.ipv6_assist_urls().is_empty());
    }

    #[test]
    fn readiness_waits_for_both_public_ipv6_transports_and_actual_ports() {
        let mut listeners: Vec<String> = [
            "tcp://0.0.0.0:10001",
            "udp://0.0.0.0:10002",
            "tcp://[::1]:10003",
        ]
        .map(str::to_owned)
        .into();
        assert!(!EasyTierAdapter::listeners_ready(&listeners));
        listeners.push("tcp://[::]:10004".into());
        assert!(!EasyTierAdapter::listeners_ready(&listeners));
        listeners.push("udp://[::]:0".into());
        assert!(!EasyTierAdapter::listeners_ready(&listeners));
        *listeners.last_mut().unwrap() = "udp://[::]:10005".into();
        assert!(EasyTierAdapter::listeners_ready(&listeners));
    }

    #[test]
    fn translates_direct_and_relay_routes_and_emits_deltas() {
        let peer = PeerInfo {
            peer_id: 2,
            conns: vec![PeerConnInfo {
                stats: Some(PeerConnStats {
                    latency_us: 12_500,
                    ..Default::default()
                }),
                ..Default::default()
            }],
        };
        let mut pairs = vec![
            PeerRoutePair {
                route: Route {
                    peer_id: 2,
                    inst_id: "direct".into(),
                    ipv4_addr: Some("10.144.0.2/16".parse().unwrap()),
                    next_hop_peer_id: 2,
                    cost: 1,
                    ..Default::default()
                },
                peer: Some(peer.clone()),
            },
            PeerRoutePair {
                route: Route {
                    peer_id: 3,
                    inst_id: "relayed".into(),
                    ipv4_addr: Some("10.144.0.3/16".parse().unwrap()),
                    next_hop_peer_id: 2,
                    cost: 2,
                    ..Default::default()
                },
                peer: None,
            },
        ];
        let mapped = EasyTierAdapter::map_peers(&pairs, &[peer]);
        assert!(mapped["direct"].is_direct_p2p);
        assert_eq!(mapped["direct"].rtt_ms, 12.5);
        assert!(!mapped["relayed"].is_direct_p2p);
        assert_eq!(mapped["relayed"].route_cost, 2);
        assert_eq!(
            mapped["relayed"].next_hop_peer_id.as_deref(),
            Some("direct")
        );
        assert_eq!(mapped["relayed"].rtt_ms, 12.5);
        let (tx, mut rx) = broadcast::channel(16);
        let mut cache = CachedState::default();
        EasyTierAdapter::publish_peers(&mut cache, mapped.clone(), &tx);
        assert!(matches!(
            rx.try_recv().unwrap(),
            PeerTopologyEvent::PeerJoined(_)
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            PeerTopologyEvent::PeerJoined(_)
        ));
        EasyTierAdapter::publish_peers(&mut cache, mapped, &tx);
        assert!(rx.try_recv().is_err());
        pairs[0].route.ipv4_addr = Some("10.144.0.4/16".parse().unwrap());
        EasyTierAdapter::publish_peers(
            &mut cache,
            EasyTierAdapter::map_peers(&pairs[..1], &[]),
            &tx,
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            PeerTopologyEvent::PeerUpdated(_)
        ));
        assert_eq!(
            rx.try_recv().unwrap(),
            PeerTopologyEvent::PeerLeft {
                peer_id: "relayed".into()
            }
        );
    }

    #[test]
    fn maps_bare_and_explicit_portal_host_routes() {
        for host_route in ["172.18.1.2", "172.18.1.2/32"] {
            let pairs = [PeerRoutePair {
                route: Route {
                    peer_id: 2,
                    inst_id: "remote".into(),
                    ipv4_addr: Some("10.144.0.2/16".parse().unwrap()),
                    proxy_cidrs: vec!["192.168.0.0/24".into(), host_route.into()],
                    next_hop_peer_id: 2,
                    cost: 1,
                    ..Default::default()
                },
                peer: None,
            }];
            assert_eq!(
                EasyTierAdapter::map_peers(&pairs, &[])["remote"].virtual_addr,
                "172.18.1.2:19443".parse().unwrap()
            );
        }
    }

    #[tokio::test]
    async fn real_no_tun_instances_connect_poll_and_shutdown() {
        let host = EasyTierAdapter::default();
        let client = EasyTierAdapter::default();
        let ticket = RoomTicket::generate(NetworkMode::EasyTier, "real local no-TUN test");
        let mut events = host.subscribe_peers();
        let endpoint = host
            .connect(&ticket)
            .await
            .expect("start real EasyTier host without TUN");
        let info = host
            .running_info()
            .expect("real NetworkInstance running sample");
        assert!(info.running);
        assert!(info.error_msg.is_none());
        assert!(info.dev_name.is_empty());
        assert!(
            info.my_node_info.vpn_portal_cfg.is_none(),
            "portal private keys are redacted"
        );
        assert_eq!(endpoint.privilege_mode, TunnelPrivilegeMode::UserspaceNoTun);
        assert!(endpoint.virtual_addr.ip().is_ipv4());
        assert_ne!(
            endpoint.virtual_addr.ip().to_string(),
            info.my_node_info.virtual_ipv4.split('/').next().unwrap()
        );
        let listener = endpoint
            .listen_urls
            .iter()
            .find(|url| url.starts_with("tcp://[::1]:"))
            .unwrap();
        let host_port: u16 = listener.rsplit(':').next().unwrap().parse().unwrap();
        assert_ne!(host_port, 0);
        let mut join_ticket = ticket.clone();
        join_ticket.bootstrap_peers = vec![listener.clone()];
        let client_endpoint = client
            .connect(&join_ticket)
            .await
            .expect("start second real EasyTier instance");
        assert_ne!(endpoint.peer_id, client_endpoint.peer_id);
        assert!(!client_endpoint.listen_urls.contains(listener));
        let joined = timeout(Duration::from_secs(30), async {
            loop {
                if let PeerTopologyEvent::PeerJoined(peer) = events.recv().await.unwrap() {
                    break peer;
                }
            }
        })
        .await
        .unwrap_or_else(|error| {
            panic!(
                "host observes live peer join: {error}; host={:?}; client={:?}",
                host.running_info(),
                client.running_info()
            )
        });
        assert_eq!(joined.peer_id, client_endpoint.peer_id);
        assert!(joined.is_direct_p2p);
        assert_eq!(joined.route_cost, 1);
        assert!(!host.running_info().unwrap().peer_route_pairs.is_empty());
        assert!(host
            .peer_snapshot()
            .await
            .unwrap()
            .iter()
            .any(|p| p.peer_id == client_endpoint.peer_id));
        let socket = host.bind_datagram_socket(MEDIA_PORT).await.unwrap();
        let remote = client.bind_datagram_socket(MEDIA_PORT).await.unwrap();
        assert_eq!(socket.local_addr().unwrap(), endpoint.virtual_addr);
        assert_eq!(remote.local_addr().unwrap(), client_endpoint.virtual_addr);
        assert!(host.bind_datagram_socket(MEDIA_PORT).await.is_err());
        let ephemeral = host.bind_datagram_socket(0).await.unwrap();
        assert_ne!(ephemeral.local_addr().unwrap().port(), MEDIA_PORT);
        assert_eq!(joined.virtual_addr, remote.local_addr().unwrap());
        // OSPF must advertise both portal /32 routes before the bidirectional exchange.
        timeout(Duration::from_secs(30), async {
            loop {
                let peers = client.peer_snapshot().await.unwrap();
                let host_ready = host
                    .peer_snapshot()
                    .await
                    .unwrap()
                    .iter()
                    .any(|p| p.virtual_addr == client_endpoint.virtual_addr);
                if host_ready
                    && peers
                        .iter()
                        .any(|p| p.virtual_addr == endpoint.virtual_addr)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        exchange_udp_probe(
            socket.as_ref(),
            remote.as_ref(),
            client_endpoint.virtual_addr,
            endpoint.virtual_addr,
            b"real overlay UDP",
        )
        .await;
        exchange_udp_probe(
            remote.as_ref(),
            socket.as_ref(),
            endpoint.virtual_addr,
            client_endpoint.virtual_addr,
            b"overlay reply",
        )
        .await;
        let from = client_endpoint.virtual_addr;
        assert!(socket.send_to(&[0u8; 1201], from).await.is_err());
        assert!(socket
            .send_to(b"bad target", "[::1]:19443".parse().unwrap())
            .await
            .is_err());
        assert!(socket
            .send_to(b"bad port", SocketAddr::new(from.ip(), 0))
            .await
            .is_err());
        exchange_udp_probe(
            socket.as_ref(),
            remote.as_ref(),
            from,
            endpoint.virtual_addr,
            &[42u8; 1200],
        )
        .await;
        let waiting_receive = tokio::spawn({
            let remote = remote.clone();
            let expected_source = endpoint.virtual_addr;
            async move {
                let mut buffer = [0u8; 1201];
                loop {
                    match remote.recv_from(&mut buffer).await {
                        Ok((length, source)) => {
                            // A retransmitted probe may still be in flight.
                            // Consume it and keep waiting for shutdown to wake recv.
                            assert_eq!(source, expected_source);
                            assert!(
                                &buffer[..length] == b"real overlay UDP"
                                    || (length == 1200 && buffer[..length] == [42u8; 1200])
                            );
                        }
                        Err(error) => return Err::<(), _>(error),
                    }
                }
            }
        });
        tokio::task::yield_now().await;
        timeout(Duration::from_secs(15), client.disconnect())
            .await
            .unwrap()
            .unwrap();
        timeout(Duration::from_secs(30), async {
            loop {
                if let PeerTopologyEvent::PeerLeft { peer_id } = events.recv().await.unwrap() {
                    if peer_id == client_endpoint.peer_id {
                        break;
                    }
                }
            }
        })
        .await
        .expect("host observes live peer departure");
        assert!(timeout(Duration::from_secs(1), waiting_receive)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        assert!(remote.local_addr().is_err());
        assert!(remote
            .send_to(b"closed", endpoint.virtual_addr)
            .await
            .is_err());
        timeout(Duration::from_secs(15), host.disconnect())
            .await
            .unwrap()
            .unwrap();
        assert!(host.running_info().is_none());
        assert!(host.local_endpoint().await.is_none());
        assert!(host.peer_snapshot().await.unwrap().is_empty());
        let _rebound = std::net::TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, host_port))
            .expect("launcher releases listener on disconnect");
        host.disconnect().await.unwrap();
    }

    #[tokio::test]
    async fn real_ipv6_udp_bootstrap_exchanges_overlay_datagrams() {
        let host = EasyTierAdapter::default();
        let client = EasyTierAdapter::default();
        let ticket = RoomTicket::generate(NetworkMode::EasyTier, "IPv6 UDP overlay");
        let host_endpoint = host.connect(&ticket).await.unwrap();
        assert!(EasyTierAdapter::listeners_ready(&host_endpoint.listen_urls));
        let listener = host_endpoint
            .listen_urls
            .iter()
            .find(|url| url.starts_with("udp://[::]:"))
            .unwrap()
            .replace("[::]", "[::1]");
        let mut join_ticket = ticket;
        // No IPv4 or relay bootstrap can mask a broken native IPv6 UDP path.
        join_ticket.bootstrap_peers = vec![listener];
        let client_endpoint = client.connect(&join_ticket).await.unwrap();
        timeout(Duration::from_secs(30), async {
            loop {
                let host_ready = host
                    .peer_snapshot()
                    .await
                    .unwrap()
                    .iter()
                    .any(|peer| peer.virtual_addr == client_endpoint.virtual_addr);
                let client_ready = client
                    .peer_snapshot()
                    .await
                    .unwrap()
                    .iter()
                    .any(|peer| peer.virtual_addr == host_endpoint.virtual_addr);
                if host_ready && client_ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("both portal routes propagate over IPv6 UDP");
        let sending = host.bind_datagram_socket(MEDIA_PORT).await.unwrap();
        let receiving = client.bind_datagram_socket(MEDIA_PORT).await.unwrap();
        exchange_udp_probe(
            sending.as_ref(),
            receiving.as_ref(),
            client_endpoint.virtual_addr,
            host_endpoint.virtual_addr,
            b"IPv6 overlay media",
        )
        .await;
        exchange_udp_probe(
            receiving.as_ref(),
            sending.as_ref(),
            host_endpoint.virtual_addr,
            client_endpoint.virtual_addr,
            b"IPv6 reply",
        )
        .await;
        client.disconnect().await.unwrap();
        host.disconnect().await.unwrap();
    }

    #[tokio::test]
    async fn refuses_tun_mode_wrong_mode_and_invalid_bootstrap() {
        let adapter = EasyTierAdapter::default();
        assert!(matches!(
            adapter
                .connect(&RoomTicket::generate(NetworkMode::Docker, "wrong"))
                .await,
            Err(NetError::ModeMismatch { .. })
        ));
        let mut ticket = RoomTicket::generate(NetworkMode::EasyTier, "invalid peer");
        ticket.bootstrap_peers.push("not a URL".into());
        assert!(adapter.connect(&ticket).await.is_err());
        let tun = EasyTierAdapter::new(TunnelPrivilegeMode::GameLanTunWithFirewall);
        assert!(tun.connect(&ticket).await.is_err());
        assert!(adapter.running_info().is_none());
    }
}
