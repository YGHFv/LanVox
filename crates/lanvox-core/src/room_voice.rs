//! Explicit application opt-in to authenticated voice discovery over the overlay.
//! Only room-PSK authenticated bindings matching live overlay peers enter TLS pins.
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use lanvox_net::AsyncDatagramSocket;
use lanvox_transport::QuicIdentity;

use super::{
    now_ms, voice_auth::VOICE_PEER_AUTH_MAX_SKEW_MS, CoreError, LanVoxEngine,
    VoicePeerAnnouncement, VoiceSessionConfig,
};

const SIGNAL_PORT: u16 = 19444;
const MAX_CONCURRENT_DIALS: usize = 4;
const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct RetryBackoff {
    failures: u32,
    retry_at: Option<Instant>,
}

impl RetryBackoff {
    fn ready(&self, now: Instant) -> bool {
        self.retry_at.is_none_or(|retry_at| now >= retry_at)
    }

    fn fail(&mut self, now: Instant) {
        let delay_ms = 750_u64.saturating_mul(1_u64 << self.failures.min(6));
        self.retry_at = Some(now + Duration::from_millis(delay_ms.min(30_000)));
        self.failures = self.failures.saturating_add(1);
    }
}

fn at_port(mut address: SocketAddr, port: u16) -> SocketAddr {
    // Preserve IPv6 scope IDs; reconstructing SocketAddr from ip() drops them.
    address.set_port(port);
    address
}

impl LanVoxEngine {
    /// Call only after the user joins and the platform grants microphone access.
    /// Library room-only callers continue to open no audio hardware.
    pub async fn start_room_voice(
        self: &Arc<Self>,
        config: VoiceSessionConfig,
    ) -> Result<(), CoreError> {
        if config.local_port != 19443 {
            return Err(
                super::VoiceSessionError::Trust("room voice requires media port 19443").into(),
            );
        }
        self.start_room_presence().await?;
        self.audio_controls.clear_device_error();
        let room = self.session.lock().await;
        let room = room.as_ref().ok_or(CoreError::NotInRoom)?;
        room.voice_config
            .as_ref()
            .ok_or(CoreError::NotInRoom)?
            .send_replace(Some(config));
        Ok(())
    }

    /// Presence works even when the user denies microphone access.
    pub async fn start_room_presence(self: &Arc<Self>) -> Result<(), CoreError> {
        let mut room = self.session.lock().await;
        let room = room.as_mut().ok_or(CoreError::NotInRoom)?;
        if room
            .voice_discovery
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return Ok(());
        }
        if let Some(task) = room.voice_discovery.take() {
            let _ = task.await;
        }
        let socket = room
            .adapter
            .as_ref()
            .ok_or(CoreError::NotInRoom)?
            .bind_datagram_socket(SIGNAL_PORT)
            .await?;
        let identity = QuicIdentity::generate().map_err(super::VoiceSessionError::from)?;
        let ticket = {
            let state = self.state.read().unwrap();
            state.ticket.clone().ok_or(CoreError::NotInRoom)?
        };
        let engine = Arc::downgrade(self);
        let (sender, receiver) = tokio::sync::watch::channel(None);
        room.voice_config = Some(sender);
        room.voice_discovery = Some(tokio::spawn(run(
            engine, socket, identity, ticket, receiver,
        )));
        Ok(())
    }
}

fn authenticated_binding(
    announcement: &VoicePeerAnnouncement,
    ticket: &lanvox_proto::RoomTicket,
    peers: &[lanvox_net::PeerNodeInfo],
    from: SocketAddr,
) -> bool {
    announcement
        .verify(ticket, now_ms(), VOICE_PEER_AUTH_MAX_SKEW_MS)
        .is_ok()
        && from.port() == SIGNAL_PORT
        && announcement
            .voice_addr
            .is_none_or(|addr| addr.ip() == from.ip() && addr.port() == 19443)
        && peers
            .iter()
            .any(|peer| peer.peer_id == announcement.peer_id && peer.virtual_addr.ip() == from.ip())
}

fn cached_binding_is_current(
    announcement: &VoicePeerAnnouncement,
    ticket: &lanvox_proto::RoomTicket,
    peers: &[lanvox_net::PeerNodeInfo],
    now_ms: u64,
) -> bool {
    announcement
        .verify(ticket, now_ms, VOICE_PEER_AUTH_MAX_SKEW_MS)
        .is_ok()
        && peers.iter().any(|peer| {
            peer.peer_id == announcement.peer_id
                && announcement
                    .voice_addr
                    .is_none_or(|address| address.ip() == peer.virtual_addr.ip())
        })
}

async fn run(
    engine: Weak<LanVoxEngine>,
    socket: Arc<dyn AsyncDatagramSocket>,
    identity: QuicIdentity,
    ticket: lanvox_proto::RoomTicket,
    mut config_rx: tokio::sync::watch::Receiver<Option<VoiceSessionConfig>>,
) {
    let mut known = BTreeMap::<String, VoicePeerAnnouncement>::new();
    let mut installed = None;
    let mut dials = tokio::task::JoinSet::<(String, Result<(), String>)>::new();
    let mut dialing = BTreeSet::new();
    let mut retries = BTreeMap::<String, RetryBackoff>::new();
    let mut startup_retry = RetryBackoff::default();
    let mut tick = tokio::time::interval(Duration::from_millis(750));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buffer = [0_u8; 2048];
    loop {
        tokio::select! {
            result = dials.join_next(), if !dials.is_empty() => {
                if let Some(Ok((id, result))) = result {
                    dialing.remove(&id);
                    if let Err(error) = result {
                        let retry = retries.entry(id.clone()).or_default();
                        retry.fail(Instant::now());
                        if retry.failures == 1 {
                            if let Some(engine) = engine.upgrade() {
                                let mut state = engine.state.write().unwrap();
                                state.log("warn", format!("Voice connection to {id} failed; retrying with backoff: {error}"));
                                state.publish(&engine.snapshots_tx);
                            }
                        }
                    } else {
                        retries.remove(&id);
                    }
                }
            }
            result = socket.recv_from(&mut buffer) => {
                let Ok((length, from)) = result else { break };
                let Some(engine) = engine.upgrade() else { break };
                let Ok(announcement) = serde_json::from_slice::<VoicePeerAnnouncement>(&buffer[..length]) else { continue };
                if authenticated_binding(&announcement, &ticket, &engine.snapshot().peers, from)
                    && announcement.fingerprint != identity.fingerprint()
                    && known.get(&announcement.peer_id).is_none_or(|old| old.issued_at_ms <= announcement.issued_at_ms)
                    && !known.values().any(|peer| peer.peer_id != announcement.peer_id && peer.fingerprint == announcement.fingerprint)
                    && (known.contains_key(&announcement.peer_id) || known.len() < 64)
                {
                    if let Some(name) = &announcement.display_name {
                        let mut state = engine.state.write().unwrap();
                        if let Some(member) = state.room_state.members.get_mut(&announcement.peer_id) {
                            if member.display_name != *name {
                                member.display_name.clone_from(name);
                                state.publish(&engine.snapshots_tx);
                            }
                        }
                    }
                    known.insert(announcement.peer_id.clone(), announcement);
                }
            }
            _ = tick.tick() => {
                let Some(engine) = engine.upgrade() else { break };
                let snapshot = engine.snapshot();
                if snapshot.ticket.as_ref().map(|t| t.room_id) != Some(ticket.room_id) { break }
                let Some(endpoint) = snapshot.local_endpoint.as_ref() else { break };
                let config_updated = config_rx.has_changed().unwrap_or(false);
                let config = config_rx.borrow_and_update().clone();
                let local = if config.is_some() {
                    VoicePeerAnnouncement::sign_with_address(&ticket, endpoint.peer_id.clone(),
                        at_port(endpoint.virtual_addr, 19443), identity.fingerprint(), now_ms())
                } else { VoicePeerAnnouncement::sign(&ticket, endpoint.peer_id.clone(), identity.fingerprint(), now_ms()) };
                let name = snapshot.room_state.members.get(&endpoint.peer_id).map(|m| m.display_name.clone()).unwrap_or_else(|| endpoint.peer_id.clone());
                let local = local.with_display_name(&ticket, name);
                let Ok(bytes) = serde_json::to_vec(&local) else { break };
                for peer in &snapshot.peers {
                    let _ = socket.send_to(&bytes, at_port(peer.virtual_addr, SIGNAL_PORT)).await;
                }
                let received_at_ms = now_ms();
                known.retain(|_, peer| cached_binding_is_current(peer, &ticket, &snapshot.peers, received_at_ms));
                let Some(config) = config else { continue };
                let pins: BTreeMap<_, _> = known.iter().filter(|(_, peer)| peer.voice_addr.is_some()).map(|(id, peer)| (id.clone(), (peer.fingerprint, peer.voice_addr))).collect();
                retries.retain(|id, _| pins.contains_key(id));
                if pins.is_empty() {
                    if installed.take().is_some() {
                        dials.shutdown().await;
                        dialing.clear();
                        let mut room = engine.session.lock().await;
                        if let Some(mut voice) = room.as_mut().and_then(|r| r.voice.take()) { voice.stop().await; }
                    }
                    continue;
                }
                let current = (endpoint.peer_id.clone(), endpoint.virtual_addr, pins);
                if config_updated {
                    startup_retry = RetryBackoff::default();
                }
                if config_updated || installed.as_ref() != Some(&current) {
                    if !startup_retry.ready(Instant::now()) { continue }
                    dials.shutdown().await;
                    dialing.clear();
                    retries.clear();
                    installed = None;
                    let peers = known.values().filter(|ann| ann.voice_addr.is_some()).filter_map(|ann| ann.verify(&ticket, now_ms(), VOICE_PEER_AUTH_MAX_SKEW_MS).ok()).collect();
                    if let Err(error) = engine.start_voice_session(&identity, peers, config).await {
                        engine.audio_controls.record_device_error(error.to_string());
                        startup_retry.fail(Instant::now());
                        if startup_retry.failures == 1 {
                            let mut state = engine.state.write().unwrap();
                            state.log("error", format!("Voice startup failed; presence remains active and startup will retry: {error}"));
                            state.publish(&engine.snapshots_tx);
                        }
                        continue;
                    }
                    startup_retry = RetryBackoff::default();
                    engine.audio_controls.clear_device_error();
                    installed = Some(current);
                    let mut state = engine.state.write().unwrap();
                    state.log("info", "Voice I/O started with authenticated room peers");
                    state.publish(&engine.snapshots_tx);
                }
                let connected = {
                    let room = engine.session.lock().await;
                    room.as_ref().and_then(|r| r.voice.as_ref()).map(|v| v.connected_peers()).unwrap_or_default()
                };
                for (id, peer) in &known {
                    if dialing.len() >= MAX_CONCURRENT_DIALS { break }
                    if connected.contains(id) || dialing.contains(id)
                        || !installed.as_ref().is_some_and(|(_, _, pins)| pins.contains_key(id))
                        || retries.get(id).is_some_and(|retry| !retry.ready(Instant::now())) { continue }
                    if let Some(address) = peer.voice_addr {
                        dialing.insert(id.clone());
                        let id = id.clone();
                        let engine = engine.clone();
                        dials.spawn(async move {
                            let result = match tokio::time::timeout(DIAL_TIMEOUT, engine.connect_voice_peer(&id, address)).await {
                                Ok(result) => result.map_err(|error| error.to_string()),
                                Err(_) => Err("QUIC handshake timed out".into()),
                            };
                            (id, result)
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_dials_back_off_and_remain_bounded() {
        let now = Instant::now();
        let mut retry = RetryBackoff::default();
        assert!(retry.ready(now));
        retry.fail(now);
        assert!(!retry.ready(now + Duration::from_millis(749)));
        assert!(retry.ready(now + Duration::from_millis(750)));
        retry.fail(now);
        assert!(!retry.ready(now + Duration::from_millis(1499)));
        for _ in 0..100 {
            retry.fail(now);
        }
        assert!(!retry.ready(now + Duration::from_millis(29_999)));
        assert!(retry.ready(now + Duration::from_secs(30)));
    }

    #[test]
    fn changing_ports_retains_ipv6_scope_for_signaling_and_media() {
        let scoped: SocketAddr = "[fe80::1234%17]:19443".parse().unwrap();
        assert_eq!(
            at_port(scoped, SIGNAL_PORT),
            "[fe80::1234%17]:19444".parse().unwrap()
        );
        assert_eq!(at_port(at_port(scoped, SIGNAL_PORT), 19443), scoped);
    }

    #[test]
    fn address_migration_evicts_old_media_binding_and_keeps_current_binding() {
        let ticket =
            lanvox_proto::RoomTicket::generate(lanvox_proto::NetworkMode::EasyTier, "migration");
        let now = 1_000_000;
        let old_address = "[fd7a:115c:a1e0::42]:19443".parse().unwrap();
        let new_address = "[fd7a:115c:a1e0::43]:19443".parse().unwrap();
        let mut peer = lanvox_net::PeerNodeInfo {
            peer_id: "phone".into(),
            virtual_addr: old_address,
            is_direct_p2p: true,
            rtt_ms: 1.0,
            route_cost: 1,
            next_hop_peer_id: None,
        };
        let old =
            VoicePeerAnnouncement::sign_with_address(&ticket, "phone", old_address, [7; 32], now);
        let mut known = BTreeMap::from([("phone".to_owned(), old)]);
        known.retain(|_, announcement| {
            cached_binding_is_current(announcement, &ticket, std::slice::from_ref(&peer), now)
        });
        assert_eq!(known.len(), 1);

        peer.virtual_addr = new_address;
        known.retain(|_, announcement| {
            cached_binding_is_current(announcement, &ticket, std::slice::from_ref(&peer), now)
        });
        assert!(
            known.is_empty(),
            "the same peer ID must not retain its old media IP"
        );

        let current =
            VoicePeerAnnouncement::sign_with_address(&ticket, "phone", new_address, [7; 32], now);
        known.insert("phone".into(), current);
        known.retain(|_, announcement| {
            cached_binding_is_current(announcement, &ticket, std::slice::from_ref(&peer), now)
        });
        assert_eq!(known.len(), 1);
        assert_eq!(known["phone"].voice_addr, Some(new_address));
    }

    #[test]
    fn presence_without_media_remains_valid_after_address_migration() {
        let ticket =
            lanvox_proto::RoomTicket::generate(lanvox_proto::NetworkMode::EasyTier, "presence");
        let now = 1_000_000;
        let mut peer = lanvox_net::PeerNodeInfo {
            peer_id: "phone".into(),
            virtual_addr: "172.20.1.2:19443".parse().unwrap(),
            is_direct_p2p: true,
            rtt_ms: 1.0,
            route_cost: 1,
            next_hop_peer_id: None,
        };
        let presence = VoicePeerAnnouncement::sign(&ticket, "phone", [7; 32], now);
        assert!(cached_binding_is_current(
            &presence,
            &ticket,
            std::slice::from_ref(&peer),
            now
        ));
        peer.virtual_addr = "172.20.1.3:19443".parse().unwrap();
        assert!(cached_binding_is_current(
            &presence,
            &ticket,
            std::slice::from_ref(&peer),
            now
        ));
        assert!(presence.voice_addr.is_none());
        assert!(!cached_binding_is_current(&presence, &ticket, &[], now));
        assert!(!cached_binding_is_current(
            &presence,
            &ticket,
            &[peer],
            now + VOICE_PEER_AUTH_MAX_SKEW_MS + 1
        ));
    }

    #[test]
    fn ipv6_signaling_authenticates_exact_peer_address_and_media_port() {
        let ticket =
            lanvox_proto::RoomTicket::generate(lanvox_proto::NetworkMode::EasyTier, "ipv6");
        let address: SocketAddr = "[fd7a:115c:a1e0::42]:19443".parse().unwrap();
        let peer = lanvox_net::PeerNodeInfo {
            peer_id: "phone".into(),
            virtual_addr: address,
            is_direct_p2p: true,
            rtt_ms: 1.0,
            route_cost: 1,
            next_hop_peer_id: None,
        };
        let announcement =
            VoicePeerAnnouncement::sign_with_address(&ticket, "phone", address, [7; 32], now_ms());
        assert!(authenticated_binding(
            &announcement,
            &ticket,
            std::slice::from_ref(&peer),
            at_port(address, SIGNAL_PORT)
        ));
        assert!(!authenticated_binding(
            &announcement,
            &ticket,
            std::slice::from_ref(&peer),
            "[fd7a:115c:a1e0::43]:19444".parse().unwrap()
        ));
        let wrong_port = VoicePeerAnnouncement::sign_with_address(
            &ticket,
            "phone",
            at_port(address, 9999),
            [7; 32],
            now_ms(),
        );
        assert!(!authenticated_binding(
            &wrong_port,
            &ticket,
            &[peer],
            at_port(address, SIGNAL_PORT)
        ));
    }

    #[test]
    fn signaling_requires_room_mac_live_peer_id_and_exact_overlay_address() {
        let ticket =
            lanvox_proto::RoomTicket::generate(lanvox_proto::NetworkMode::EasyTier, "voice");
        let address = "172.20.1.2:19443".parse().unwrap();
        let peer = lanvox_net::PeerNodeInfo {
            peer_id: "peer".into(),
            virtual_addr: address,
            is_direct_p2p: true,
            rtt_ms: 1.0,
            route_cost: 1,
            next_hop_peer_id: None,
        };
        let announcement =
            VoicePeerAnnouncement::sign_with_address(&ticket, "peer", address, [7; 32], now_ms());
        let from = "172.20.1.2:19444".parse().unwrap();
        let named = announcement
            .clone()
            .with_display_name(&ticket, "手机队友".into());
        assert!(authenticated_binding(
            &named,
            &ticket,
            std::slice::from_ref(&peer),
            from
        ));
        let mut renamed = named;
        renamed.display_name = Some("冒名".into());
        assert!(!authenticated_binding(
            &renamed,
            &ticket,
            std::slice::from_ref(&peer),
            from
        ));
        assert!(authenticated_binding(
            &announcement,
            &ticket,
            std::slice::from_ref(&peer),
            from
        ));
        assert!(!authenticated_binding(&announcement, &ticket, &[], from));
        assert!(!authenticated_binding(
            &announcement,
            &ticket,
            std::slice::from_ref(&peer),
            "172.20.1.3:19444".parse().unwrap()
        ));
        let mut tampered = announcement.clone();
        tampered.mac[0] ^= 1;
        assert!(!authenticated_binding(&tampered, &ticket, &[peer], from));
    }
}
