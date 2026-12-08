//! Explicit application opt-in to authenticated voice discovery over the overlay.
//! Only room-PSK authenticated bindings matching live overlay peers enter TLS pins.
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use lanvox_net::AsyncDatagramSocket;
use lanvox_proto::{LocalMemberState, MemberIdentity};
use lanvox_transport::QuicIdentity;

use crate::member_bridge::{
    AuthenticatedMemberUpdate, MemberSyncBridge, MEMBER_UPDATE_QUEUE_CAPACITY,
};
use crate::member_sync::{MemberSync, MemberSyncAction};
use crate::voice_lifecycle::RoomVoiceRequest;
use crate::{RoomVoicePhase, VoiceInterruptionReason};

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
        if self.state.read().unwrap().voice_authority.current.is_some() {
            return Err(super::VoiceSessionError::Stopped.into());
        }
        room.voice_config
            .as_ref()
            .ok_or(CoreError::NotInRoom)?
            .send_replace(Some(RoomVoiceRequest {
                config,
                lease: None,
            }));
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
        if room.voice_discovery.is_some() {
            return Err(super::VoiceSessionError::Trust(
                "presence stopped; rejoin to establish a fresh member session",
            )
            .into());
        }
        let socket = room
            .adapter
            .as_ref()
            .ok_or(CoreError::NotInRoom)?
            .bind_datagram_socket(SIGNAL_PORT)
            .await?;
        let identity = room.presence_identity.clone();
        let generation = room.generation;
        let member_session_id = room.member_session_id;
        let local_member_rx = room.local_member_rx.clone();
        let ticket = {
            let state = self.state.read().unwrap();
            state.ticket.clone().ok_or(CoreError::NotInRoom)?
        };
        // A standalone voice predating presence owns a separate legacy video
        // registry and immutable bridge configuration. Retire it before v2
        // authority becomes visible, even when presence starts without media.
        // Call stop directly: the public stop helper would reacquire this lock.
        if let Some(mut voice) = room.voice.take() {
            self.state.write().unwrap().retire_game_voice();
            room.voice_owner = None;
            if tokio::time::timeout(Duration::from_secs(4), voice.stop())
                .await
                .is_err()
            {
                return Err(super::VoiceSessionError::Trust(
                    "existing voice shutdown timed out; retry presence startup",
                )
                .into());
            }
        }
        let engine = Arc::downgrade(self);
        let (sender, receiver) = tokio::sync::watch::channel(None);
        let (latest_tx, latest) = tokio::sync::watch::channel(None);
        let (incoming, incoming_rx) = tokio::sync::mpsc::channel(MEMBER_UPDATE_QUEUE_CAPACITY);
        let remote_video = self.state.read().unwrap().remote_video.clone();
        let remote_game_audio = self.state.read().unwrap().remote_game_audio.clone();
        room.member_bridge = Some(MemberSyncBridge {
            generation,
            latest,
            incoming,
            remote_video,
            remote_game_audio,
        });
        room.voice_config = Some(sender);
        room.voice_discovery = Some(tokio::spawn(run(
            engine,
            socket,
            PresenceSession {
                identity,
                ticket,
                config_rx: receiver,
                generation,
                member_session_id,
                local_member_rx,
                latest_tx,
                incoming_rx,
            },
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

async fn send_presence(socket: &Arc<dyn AsyncDatagramSocket>, bytes: &[u8], target: SocketAddr) {
    // Overlay backpressure must never stall state reception or room shutdown.
    let _ = tokio::time::timeout(Duration::from_millis(20), socket.send_to(bytes, target)).await;
}

pub(super) async fn process_sync_actions(
    engine: &LanVoxEngine,
    socket: &Arc<dyn AsyncDatagramSocket>,
    generation: [u8; 16],
    peers: &[lanvox_net::PeerNodeInfo],
    actions: Vec<MemberSyncAction>,
) {
    for action in actions {
        if let MemberSyncAction::Send { peer_id, packet } = action {
            let current = engine.snapshot();
            if engine.state.read().unwrap().room_generation != Some(generation) {
                return;
            }
            if let Some(peer) = current.peers.iter().find(|peer| peer.peer_id == peer_id) {
                send_presence(socket, &packet, at_port(peer.virtual_addr, SIGNAL_PORT)).await;
            }
        } else {
            apply_sync_actions(engine, generation, peers, vec![action]);
        }
    }
}

fn apply_sync_actions(
    engine: &LanVoxEngine,
    generation: [u8; 16],
    peers: &[lanvox_net::PeerNodeInfo],
    actions: Vec<MemberSyncAction>,
) {
    for action in actions {
        match action {
            MemberSyncAction::Send { .. } => {}
            MemberSyncAction::Apply {
                identity,
                state_revision,
                state: owned,
                ..
            } => {
                let mut state = engine.state.write().unwrap();
                if state.room_generation != Some(generation) {
                    return;
                }
                if !state.peers.get(&identity.peer_id).is_some_and(|current| {
                    peers.iter().any(|peer| {
                        peer.peer_id == identity.peer_id
                            && peer.virtual_addr.ip() == current.virtual_addr.ip()
                    })
                }) {
                    continue;
                }
                let fence =
                    owned
                        .active_stream
                        .as_ref()
                        .map(|stream| lanvox_video::VideoStreamFence {
                            session_id: identity.session_id,
                            stream_generation: stream.stream_generation,
                            first_frame_id: stream.first_frame_id,
                        });
                // Authenticated full state is the only v2 video authority.
                // Apply the fence before making the declaration visible.
                let stream_accepted = {
                    let mut registry = state.remote_video.lock().unwrap();
                    let supported = owned.active_stream.as_ref().is_none_or(|stream| {
                        stream.metadata.codec == "lanvox-screen"
                            && u64::from(stream.metadata.width) * u64::from(stream.metadata.height)
                                <= lanvox_video::MAX_FRAME_PIXELS
                    });
                    if supported && registry.set_stream_policy(&identity.peer_id, fence).is_ok() {
                        true
                    } else {
                        // A valid member envelope with an invalid stream
                        // timeline still owns its audio/name fields. Fail
                        // video closed rather than preserving a stale picture.
                        let _ = registry.set_stream_policy(&identity.peer_id, None);
                        false
                    }
                };
                state
                    .remote_game_audio
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .apply(
                        &identity.peer_id,
                        identity.session_id,
                        owned.active_stream.as_ref().filter(|_| stream_accepted),
                    );
                let Some(member) = state.room_state.members.get_mut(&identity.peer_id) else {
                    continue;
                };
                let metadata = owned
                    .active_stream
                    .filter(|_| stream_accepted)
                    .map(|stream| stream.metadata);
                let changed = member.display_name != owned.display_name
                    || member.is_muted != owned.is_muted
                    || member.is_deafened != owned.is_deafened
                    || member.active_stream != metadata
                    || member.state_version != state_revision;
                member.display_name = owned.display_name;
                member.is_muted = owned.is_muted;
                member.is_deafened = owned.is_deafened;
                member.active_stream = metadata;
                member.state_version = state_revision;
                // Sender state never replaces locally measured link metrics.
                let freshness_changed = state
                    .member_sync_status
                    .insert(identity.peer_id, super::MemberSyncStatus::Fresh)
                    != Some(super::MemberSyncStatus::Fresh);
                if changed || freshness_changed {
                    state.publish(&engine.snapshots_tx);
                }
            }
            MemberSyncAction::Stale { peer_id } => {
                let mut state = engine.state.write().unwrap();
                if state.room_generation != Some(generation) {
                    return;
                }
                state
                    .remote_game_audio
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retire(&peer_id);
                if let Some(member) = state.room_state.members.get_mut(&peer_id) {
                    member.active_stream = None;
                    state
                        .member_sync_status
                        .insert(peer_id, super::MemberSyncStatus::Stale);
                    state.publish(&engine.snapshots_tx);
                }
            }
            MemberSyncAction::Disabled { peer_id } => {
                let mut state = engine.state.write().unwrap();
                if state.room_generation != Some(generation) {
                    return;
                }
                state
                    .remote_game_audio
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retire(&peer_id);
                let _ = state
                    .remote_video
                    .lock()
                    .unwrap()
                    .set_stream_policy(&peer_id, None);
                if let Some(member) = state.room_state.members.get_mut(&peer_id) {
                    member.active_stream = None;
                    state
                        .member_sync_status
                        .insert(peer_id, super::MemberSyncStatus::Unknown);
                    state.log("warn", "Member state synchronization disabled after its bounded session limit; peer must leave and rejoin");
                    state.publish(&engine.snapshots_tx);
                }
            }
        }
    }
}

async fn broadcast_presence(
    socket: &Arc<dyn AsyncDatagramSocket>,
    bytes: &[u8],
    peers: &[lanvox_net::PeerNodeInfo],
    cursor: &mut usize,
) {
    let count = peers.len();
    if count == 0 {
        *cursor = 0;
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(100);
    // Bound work per round, while rotating over every live peer. Restricting
    // the ring itself to 64 would starve admitted peers displaced by new IDs.
    for _ in 0..count.min(64) {
        if Instant::now() >= deadline {
            break;
        }
        let index = *cursor % count;
        *cursor = (index + 1) % count;
        send_presence(
            socket,
            bytes,
            at_port(peers[index].virtual_addr, SIGNAL_PORT),
        )
        .await;
    }
}

struct PresenceSession {
    identity: Arc<QuicIdentity>,
    ticket: lanvox_proto::RoomTicket,
    config_rx: tokio::sync::watch::Receiver<Option<RoomVoiceRequest>>,
    generation: [u8; 16],
    member_session_id: [u8; 16],
    local_member_rx: tokio::sync::watch::Receiver<(LocalMemberState, u64)>,
    latest_tx: tokio::sync::watch::Sender<Option<Vec<u8>>>,
    incoming_rx: tokio::sync::mpsc::Receiver<AuthenticatedMemberUpdate>,
}

struct PresenceLifetime {
    engine: Weak<LanVoxEngine>,
    generation: [u8; 16],
}

impl Drop for PresenceLifetime {
    fn drop(&mut self) {
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        let lease = {
            let state = engine
                .state
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            (state.room_generation == Some(self.generation))
                .then(|| state.voice_authority.current.clone())
                .flatten()
        };
        if let Some(lease) = lease {
            // A task panic/cancel cannot leave audio permission live while
            // authenticated presence is gone. The supervisor observes terminal
            // status and owns asynchronous exact-operation cleanup.
            engine.revoke_room_voice(&lease, VoiceInterruptionReason::Canceled);
        }
    }
}

async fn run(
    engine: Weak<LanVoxEngine>,
    socket: Arc<dyn AsyncDatagramSocket>,
    session: PresenceSession,
) {
    let _lifetime = PresenceLifetime {
        engine: engine.clone(),
        generation: session.generation,
    };
    let PresenceSession {
        identity,
        ticket,
        mut config_rx,
        generation,
        member_session_id,
        mut local_member_rx,
        latest_tx,
        mut incoming_rx,
    } = session;
    let Some(initial_engine) = engine.upgrade() else {
        return;
    };
    let Some(endpoint) = initial_engine.snapshot().local_endpoint else {
        return;
    };
    let own_id = endpoint.peer_id;
    let (initial_state, initial_revision) = local_member_rx.borrow_and_update().clone();
    let Ok(mut member_sync) = MemberSync::new(
        &ticket,
        MemberIdentity {
            peer_id: own_id.clone(),
            session_id: member_session_id,
            fingerprint: identity.fingerprint(),
        },
        initial_state.clone(),
    ) else {
        initial_engine.record_network_warning(
            "Member state synchronization could not start: invalid local state",
        );
        return;
    };
    if member_sync
        .update_local_at_revision(initial_state, initial_revision)
        .is_err()
    {
        return;
    }
    drop(initial_engine);
    let started = Instant::now();
    let mut sync_tick = tokio::time::interval(Duration::from_millis(100));
    sync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_state_sent = None::<Instant>;
    let mut sync_peers = BTreeMap::new();
    let mut v2_confirmed = BTreeSet::new();
    let mut state_cursor = 0;
    let mut legacy_cursor = 0;
    let mut known = BTreeMap::<String, VoicePeerAnnouncement>::new();
    let mut installed = None;
    // Keep the installed marker until teardown, including while the new
    // member identity has not yet advertised a replacement media address.
    let mut media_identity_changed = false;
    let mut dials = tokio::task::JoinSet::<(String, Result<(), String>)>::new();
    let mut dialing = BTreeSet::new();
    let mut retries = BTreeMap::<String, RetryBackoff>::new();
    let mut startup_retry = RetryBackoff::default();
    let mut tick = tokio::time::interval(Duration::from_millis(750));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buffer = [0_u8; 2048];
    loop {
        tokio::select! {
            Some(update) = incoming_rx.recv() => {
                let Some(engine) = engine.upgrade() else { break };
                let snapshot = engine.snapshot();
                if engine.state.read().unwrap().room_generation != Some(generation) { break }
                if !update.is_current(generation)
                    || !snapshot.peers.iter().any(|peer| peer.peer_id == update.peer_id)
                    || member_sync.confirmed_fingerprint(&update.peer_id) != Some(update.fingerprint) { continue }
                if let Ok(actions) = member_sync.receive_confirmed(&update.peer_id, update.fingerprint, &update.packet, now_ms(), started.elapsed().as_millis() as u64) {
                    if update.is_current(generation) {
                        apply_sync_actions(&engine, generation, &snapshot.peers, actions);
                    }
                }
            }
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
                if engine.state.read().unwrap().room_generation != Some(generation) { break }
                if lanvox_proto::is_v2_packet(&buffer[..length]) {
                    let snapshot = engine.snapshot();
                    if from.port() != SIGNAL_PORT { continue }
                    let Ok(packet) = lanvox_proto::MemberPacket::decode(&buffer[..length]) else { continue };
                    let sender = match &packet.message {
                        lanvox_proto::MemberMessage::State(state) | lanvox_proto::MemberMessage::Response { state, .. } => &state.identity.peer_id,
                        lanvox_proto::MemberMessage::Challenge(challenge) => &challenge.sender.peer_id,
                    };
                    let Some(peer) = snapshot.peers.iter().find(|peer| &peer.peer_id == sender && peer.virtual_addr.ip() == from.ip()) else { continue };
                    if !sync_peers.contains_key(&peer.peer_id) && sync_peers.len() >= 64 { continue }
                    if sync_peers.get(&peer.peer_id).is_some_and(|old| *old != from.ip()) {
                        member_sync.invalidate_pending(&peer.peer_id);
                    }
                    sync_peers.insert(peer.peer_id.clone(), from.ip());
                    if let Ok(actions) = member_sync.receive(&peer.peer_id, &buffer[..length], now_ms(), started.elapsed().as_millis() as u64, rand::random()) {
                        for action in &actions {
                            if let MemberSyncAction::Apply { identity, .. } = action { v2_confirmed.insert(identity.peer_id.clone()); }
                            if let MemberSyncAction::Apply { identity, new_session: true, .. } = action {
                                let room = engine.session.lock().await;
                                if let Some(room) = room.as_ref().filter(|room| room.generation == generation) {
                                    if let Some(voice) = &room.voice { voice.retire_member_connection(&identity.peer_id); }
                                }
                                media_identity_changed = true;
                                startup_retry = RetryBackoff::default();
                            }
                        }
                        process_sync_actions(&engine, &socket, generation, &snapshot.peers, actions).await;
                    }
                    continue;
                }
                let Ok(announcement) = serde_json::from_slice::<VoicePeerAnnouncement>(&buffer[..length]) else { continue };
                if authenticated_binding(&announcement, &ticket, &engine.snapshot().peers, from)
                    && member_sync.confirmed_fingerprint(&announcement.peer_id).is_none_or(|pin| pin == announcement.fingerprint)
                    && announcement.fingerprint != identity.fingerprint()
                    && known.get(&announcement.peer_id).is_none_or(|old| old.issued_at_ms <= announcement.issued_at_ms)
                    && !known.values().any(|peer| peer.peer_id != announcement.peer_id && peer.fingerprint == announcement.fingerprint)
                    && (known.contains_key(&announcement.peer_id) || known.len() < 64)
                {
                    if let Some(name) = &announcement.display_name {
                        let mut state = engine.state.write().unwrap();
                        if !v2_confirmed.contains(&announcement.peer_id) {
                        if let Some(member) = state.room_state.members.get_mut(&announcement.peer_id) {
                            if member.display_name != *name {
                                member.display_name.clone_from(name);
                                state.publish(&engine.snapshots_tx);
                            }
                        }
                        }
                    }
                    known.insert(announcement.peer_id.clone(), announcement);
                }
            }
            _ = sync_tick.tick() => {
                let Some(engine) = engine.upgrade() else { break };
                let snapshot = engine.snapshot();
                if engine.state.read().unwrap().room_generation != Some(generation) { break }
                if snapshot.local_endpoint.as_ref().is_none_or(|endpoint| endpoint.peer_id != own_id) {
                    engine.record_network_warning("Member state synchronization requires rejoining after the local peer identity changed");
                    break;
                }
                let mut current_peers = sync_peers.clone();
                current_peers.retain(|id, _| snapshot.peers.iter().any(|peer| &peer.peer_id == id));
                for peer in &snapshot.peers {
                    if current_peers.contains_key(&peer.peer_id) || current_peers.len() < 64 {
                        current_peers.insert(peer.peer_id.clone(), peer.virtual_addr.ip());
                    }
                }
                for id in sync_peers.keys().filter(|id| !snapshot.peers.iter().any(|peer| &peer.peer_id == *id)) {
                    // Invalidate queued packets before removing authority. A
                    // surviving old connector must never readmit legacy video.
                    let room = engine.session.lock().await;
                    if let Some(room) = room.as_ref().filter(|room| room.generation == generation) {
                        if let Some(voice) = &room.voice { voice.retire_member_connection(id); }
                    }
                    let state = engine.state.read().unwrap();
                    if state.room_generation == Some(generation) {
                        state.remote_video.lock().unwrap().forget_peer(id);
                    }
                    member_sync.remove_peer(id);
                    v2_confirmed.remove(id);
                }
                for (id, address) in &current_peers {
                    if sync_peers.get(id).is_some_and(|old| old != address) {
                        member_sync.invalidate_pending(id);
                    }
                }
                let new_peers = current_peers != sync_peers;
                sync_peers = current_peers;
                let local_changed = match local_member_rx.has_changed() { Ok(changed) => changed, Err(_) => break };
                let changed = if local_changed {
                    let (local, revision) = local_member_rx.borrow_and_update().clone();
                    match member_sync.update_local_at_revision(local, revision) {
                        Ok(changed) => changed,
                        Err(_) => {
                            engine.record_network_warning("Member state synchronization stopped: invalid local revision or state");
                            break;
                        }
                    }
                } else { false };
                let actions = member_sync.expire(started.elapsed().as_millis() as u64);
                process_sync_actions(&engine, &socket, generation, &snapshot.peers, actions).await;
                if changed || new_peers || last_state_sent.is_none_or(|sent| sent.elapsed() >= Duration::from_millis(750)) {
                    match member_sync.full_state(now_ms()) {
                    Ok(bytes) => {
                        latest_tx.send_replace(Some(bytes.clone()));
                        broadcast_presence(&socket, &bytes, &snapshot.peers, &mut state_cursor).await;
                        last_state_sent = Some(Instant::now());
                    }
                    Err(_) => {
                        engine.record_network_warning("Member state synchronization stopped: state could not be encoded");
                        break;
                    }
                    }
                }
            }
            _ = tick.tick() => {
                let Some(engine) = engine.upgrade() else { break };
                let snapshot = engine.snapshot();
                if engine.state.read().unwrap().room_generation != Some(generation) { break }
                let Some(endpoint) = snapshot.local_endpoint.as_ref() else { break };
                let config_updated = config_rx.has_changed().unwrap_or(false);
                let config = config_rx.borrow_and_update().clone().filter(|request|
                    request.lease.as_ref().is_none_or(|lease| engine.room_voice_is_current(lease)));
                if let Some(lease) = config.as_ref().and_then(|request| request.lease.as_ref()) {
                    if engine.audio_controls.telemetry().last_device_error.is_some() {
                        engine.revoke_room_voice(lease, VoiceInterruptionReason::DeviceError);
                        engine.stop_room_voice_for_lease(lease).await;
                        continue;
                    }
                }
                let local = if config.is_some() {
                    VoicePeerAnnouncement::sign_with_address(&ticket, endpoint.peer_id.clone(),
                        at_port(endpoint.virtual_addr, 19443), identity.fingerprint(), now_ms())
                } else { VoicePeerAnnouncement::sign(&ticket, endpoint.peer_id.clone(), identity.fingerprint(), now_ms()) };
                let name = snapshot.room_state.members.get(&endpoint.peer_id).map(|m| m.display_name.clone()).unwrap_or_else(|| endpoint.peer_id.clone());
                let local = local.with_display_name(&ticket, name);
                let Ok(bytes) = serde_json::to_vec(&local) else { break };
                broadcast_presence(&socket, &bytes, &snapshot.peers, &mut legacy_cursor).await;
                let received_at_ms = now_ms();
                known.retain(|_, peer| cached_binding_is_current(peer, &ticket, &snapshot.peers, received_at_ms));
                known.retain(|id, peer| member_sync.confirmed_fingerprint(id).is_none_or(|fingerprint| fingerprint == peer.fingerprint));
                let Some(config) = config else {
                    if installed.take().is_some() {
                        dials.shutdown().await;
                        dialing.clear();
                        retries.clear();
                        let mut room = engine.session.lock().await;
                        if let Some(mut voice) = room.as_mut().filter(|room| room.generation == generation).and_then(|room| { room.voice_owner = None; room.voice.take() }) { voice.stop().await; }
                    }
                    continue;
                };
                let pins: BTreeMap<_, _> = known.iter().filter(|(_, peer)| peer.voice_addr.is_some()).map(|(id, peer)| (id.clone(), (peer.fingerprint, peer.voice_addr))).collect();
                retries.retain(|id, _| pins.contains_key(id));
                if pins.is_empty() {
                    if let Some(lease) = &config.lease {
                        let mut state = engine.state.write().unwrap();
                        if state.voice_authority.is_current(lease) {
                            state.voice_authority.phase(lease, RoomVoicePhase::WaitingForPeer, None);
                        }
                    }
                    if installed.take().is_some() {
                        dials.shutdown().await;
                        dialing.clear();
                        let mut room = engine.session.lock().await;
                        if let Some(mut voice) = room.as_mut().filter(|room| room.generation == generation).and_then(|room| { room.voice_owner = None; room.voice.take() }) { voice.stop().await; }
                    }
                    continue;
                }
                let current = (endpoint.peer_id.clone(), endpoint.virtual_addr, pins);
                if config_updated {
                    startup_retry = RetryBackoff::default();
                }
                if config_updated || media_identity_changed || installed.as_ref() != Some(&current) {
                    if !startup_retry.ready(Instant::now()) { continue }
                    dials.shutdown().await;
                    dialing.clear();
                    retries.clear();
                    installed = None;
                    let peers = known.values().filter(|ann| ann.voice_addr.is_some()).filter_map(|ann| ann.verify(&ticket, now_ms(), VOICE_PEER_AUTH_MAX_SKEW_MS).ok()).collect();
                    if let Err(error) = engine.start_voice_session_in_generation(&identity, peers, config.config, Some(generation), config.lease.as_ref()).await {
                        if let Some(lease) = &config.lease {
                            let mut state = engine.state.write().unwrap();
                            if state.voice_authority.is_current(lease) {
                                lease.gate.revoke();
                                state.voice_authority.phase(lease, RoomVoicePhase::Failed, Some(VoiceInterruptionReason::DeviceError));
                            }
                            continue;
                        }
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
                    media_identity_changed = false;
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
                        let lease = config.lease.clone();
                        dials.spawn(async move {
                            let result = match tokio::time::timeout(DIAL_TIMEOUT, engine.connect_voice_peer_in_generation(&id, address, Some(generation), lease.as_ref())).await {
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
    if let Some(engine) = engine.upgrade() {
        let mut state = engine.state.write().unwrap();
        if state.room_generation == Some(generation) {
            for status in state.member_sync_status.values_mut() {
                *status = super::MemberSyncStatus::Stale;
            }
            for (id, member) in &mut state.room_state.members {
                if id != &own_id {
                    member.active_stream = None;
                }
            }
            state.publish(&engine.snapshots_tx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SlowPresenceSocket {
        received: std::sync::atomic::AtomicUsize,
        sent: std::sync::atomic::AtomicUsize,
        slow_others: bool,
    }

    #[async_trait::async_trait]
    impl AsyncDatagramSocket for SlowPresenceSocket {
        fn local_addr(&self) -> Result<SocketAddr, lanvox_net::NetError> {
            Ok("127.0.0.1:19444".parse().unwrap())
        }
        async fn send_to(
            &self,
            bytes: &[u8],
            target: SocketAddr,
        ) -> Result<usize, lanvox_net::NetError> {
            self.sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if target.ip() == "10.90.0.9".parse::<std::net::IpAddr>().unwrap() {
                self.received
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(bytes.len())
            } else if self.slow_others {
                std::future::pending().await
            } else {
                Ok(bytes.len())
            }
        }
        async fn recv_from(
            &self,
            _: &mut [u8],
        ) -> Result<(usize, SocketAddr), lanvox_net::NetError> {
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn bounded_fanout_rotates_past_slow_peers_for_state_and_legacy() {
        let concrete = Arc::new(SlowPresenceSocket {
            received: std::sync::atomic::AtomicUsize::new(0),
            sent: std::sync::atomic::AtomicUsize::new(0),
            slow_others: true,
        });
        let socket: Arc<dyn AsyncDatagramSocket> = concrete.clone();
        let peers: Vec<_> = (1..=9)
            .map(|octet| lanvox_net::PeerNodeInfo {
                peer_id: format!("peer-{octet}"),
                virtual_addr: format!("10.90.0.{octet}:19443").parse().unwrap(),
                is_direct_p2p: true,
                rtt_ms: 1.0,
                route_cost: 1,
                next_hop_peer_id: None,
            })
            .collect();
        tokio::time::timeout(Duration::from_secs(2), async {
            for payload in [b"LVMS".as_slice(), b"legacy".as_slice()] {
                let mut cursor = 0;
                let before = concrete.received.load(std::sync::atomic::Ordering::Relaxed);
                for _ in 0..9 {
                    broadcast_presence(&socket, payload, &peers, &mut cursor).await;
                    if concrete.received.load(std::sync::atomic::Ordering::Relaxed) > before {
                        break;
                    }
                }
                assert!(concrete.received.load(std::sync::atomic::Ordering::Relaxed) > before);
            }
        })
        .await
        .expect("slow peers must not starve later healthy peers");
    }

    #[tokio::test]
    async fn bounded_fanout_reaches_peer_beyond_first_64_for_state_and_legacy() {
        use std::sync::atomic::Ordering;
        let concrete = Arc::new(SlowPresenceSocket {
            received: std::sync::atomic::AtomicUsize::new(0),
            sent: std::sync::atomic::AtomicUsize::new(0),
            slow_others: false,
        });
        let socket: Arc<dyn AsyncDatagramSocket> = concrete.clone();
        let peers: Vec<_> = (0..65)
            .map(|index| lanvox_net::PeerNodeInfo {
                peer_id: format!("peer-{index:02}"),
                virtual_addr: if index == 64 {
                    "10.90.0.9:19443".parse().unwrap()
                } else {
                    format!("10.91.0.{}:19443", index + 1).parse().unwrap()
                },
                is_direct_p2p: true,
                rtt_ms: 1.0,
                route_cost: 1,
                next_hop_peer_id: None,
            })
            .collect();
        for payload in [b"LVMS".as_slice(), b"legacy".as_slice()] {
            let mut cursor = 0;
            let before = concrete.received.load(Ordering::Relaxed);
            for round in 0..65 {
                let sent_before = concrete.sent.load(Ordering::Relaxed);
                broadcast_presence(&socket, payload, &peers, &mut cursor).await;
                assert!(concrete.sent.load(Ordering::Relaxed) - sent_before <= 64);
                if round == 0 {
                    assert_eq!(concrete.received.load(Ordering::Relaxed), before);
                }
                if concrete.received.load(Ordering::Relaxed) > before {
                    break;
                }
            }
            assert!(
                concrete.received.load(Ordering::Relaxed) > before,
                "the 65th peer must remain reachable across bounded rounds"
            );
        }
    }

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
