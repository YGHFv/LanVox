//! Explicit application opt-in to authenticated voice discovery over the overlay.
//! Only room-PSK authenticated bindings matching live overlay peers enter TLS pins.
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use std::time::Duration;

use lanvox_net::AsyncDatagramSocket;
use lanvox_transport::QuicIdentity;

use super::{
    now_ms, voice_auth::VOICE_PEER_AUTH_MAX_SKEW_MS, CoreError, LanVoxEngine,
    VoicePeerAnnouncement, VoiceSessionConfig,
};

const SIGNAL_PORT: u16 = 19444;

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
        let (ticket, endpoint) = {
            let state = self.state.read().unwrap();
            (
                state.ticket.clone().ok_or(CoreError::NotInRoom)?,
                state.endpoint.clone().ok_or(CoreError::NotInRoom)?,
            )
        };
        let engine = Arc::downgrade(self);
        let (sender, receiver) = tokio::sync::watch::channel(None);
        room.voice_config = Some(sender);
        room.voice_discovery = Some(tokio::spawn(run(
            engine, socket, identity, ticket, endpoint, receiver,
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

async fn run(
    engine: Weak<LanVoxEngine>,
    socket: Arc<dyn AsyncDatagramSocket>,
    identity: QuicIdentity,
    ticket: lanvox_proto::RoomTicket,
    endpoint: lanvox_net::LocalEndpoint,
    mut config_rx: tokio::sync::watch::Receiver<Option<VoiceSessionConfig>>,
) {
    let mut known = BTreeMap::<String, VoicePeerAnnouncement>::new();
    let mut installed = None;
    let mut tick = tokio::time::interval(Duration::from_millis(750));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buffer = [0_u8; 2048];
    loop {
        tokio::select! {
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
                let config_updated = config_rx.has_changed().unwrap_or(false);
                let config = config_rx.borrow_and_update().clone();
                let local = if config.is_some() {
                    VoicePeerAnnouncement::sign_with_address(&ticket, endpoint.peer_id.clone(),
                        SocketAddr::new(endpoint.virtual_addr.ip(), 19443), identity.fingerprint(), now_ms())
                } else { VoicePeerAnnouncement::sign(&ticket, endpoint.peer_id.clone(), identity.fingerprint(), now_ms()) };
                let name = snapshot.room_state.members.get(&endpoint.peer_id).map(|m| m.display_name.clone()).unwrap_or_else(|| endpoint.peer_id.clone());
                let local = local.with_display_name(&ticket, name);
                let Ok(bytes) = serde_json::to_vec(&local) else { break };
                for peer in &snapshot.peers {
                    let _ = socket.send_to(&bytes, SocketAddr::new(peer.virtual_addr.ip(), SIGNAL_PORT)).await;
                }
                known.retain(|id, peer| snapshot.peers.iter().any(|p| &p.peer_id == id)
                    && peer.verify(&ticket, now_ms(), VOICE_PEER_AUTH_MAX_SKEW_MS).is_ok());
                let Some(config) = config else { continue };
                let pins: BTreeMap<_, _> = known.iter().filter(|(_, peer)| peer.voice_addr.is_some()).map(|(id, peer)| (id.clone(), peer.fingerprint)).collect();
                if pins.is_empty() {
                    if installed.take().is_some() {
                        let mut room = engine.session.lock().await;
                        if let Some(mut voice) = room.as_mut().and_then(|r| r.voice.take()) { voice.stop().await; }
                    }
                    continue;
                }
                if config_updated || installed.as_ref() != Some(&pins) {
                    let peers = known.values().filter(|ann| ann.voice_addr.is_some()).filter_map(|ann| ann.verify(&ticket, now_ms(), VOICE_PEER_AUTH_MAX_SKEW_MS).ok()).collect();
                    if let Err(error) = engine.start_voice_session(&identity, peers, config).await {
                        engine.audio_controls.record_device_error(error.to_string());
                        let mut state = engine.state.write().unwrap();
                        state.log("error", format!("Voice startup failed: {error}"));
                        state.publish(&engine.snapshots_tx);
                        break;
                    }
                    installed = Some(pins);
                    let mut state = engine.state.write().unwrap();
                    state.log("info", "Voice I/O started with authenticated room peers");
                    state.publish(&engine.snapshots_tx);
                }
                let connected = {
                    let room = engine.session.lock().await;
                    room.as_ref().and_then(|r| r.voice.as_ref()).map(|v| v.connected_peers()).unwrap_or_default()
                };
                for (id, peer) in &known {
                    if connected.contains(id) || !installed.as_ref().is_some_and(|pins| pins.contains_key(id)) { continue }
                    if let Some(address) = peer.voice_addr {
                        let _ = tokio::time::timeout(Duration::from_secs(1), engine.connect_voice_peer(id, address)).await;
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
