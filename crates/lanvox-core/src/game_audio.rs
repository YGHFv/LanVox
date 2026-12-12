//! Native source authority and authenticated receive policies for stereo audio.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lanvox_audio::{
    AuthorizedGameAudio, GameAudioReceiveController, GameAudioReceiveSource, GameAudioSourceGate,
};
use lanvox_proto::{GameAudioPayloadRef, MemberStreamState, StreamMetadata};
use lanvox_transport::MediaSendFence;

use crate::{LanVoxEngine, LocalStreamLease};

/// One original native video operation. Independent of the game-audio slot.
/// The hook may run while core state is locked and must only close its original
/// capture gate/clear a weak slot/wake a worker. No engine or foreign calls.
pub(crate) struct NativeScreenSource {
    root: MediaSendFence,
    on_retired: Arc<dyn Fn() + Send + Sync>,
}
impl std::fmt::Debug for NativeScreenSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeScreenSource(<local>)")
    }
}
impl NativeScreenSource {
    pub(crate) fn new(root: MediaSendFence, on_retired: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { root, on_retired }
    }
    pub(crate) fn is_current(&self) -> bool {
        self.root.is_current()
    }
    pub(crate) fn retire(&self) {
        self.root.retire();
        // Each concurrent caller invokes the idempotent hook synchronously.
        // It cannot return before another first-closer finishes revoking a gate.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.on_retired)()));
    }
}

#[derive(Clone, Debug)]
pub struct LocalGameAudioLease {
    share: LocalStreamLease,
    member_session: [u8; 16],
    source: GameAudioSourceGate,
    fence: MediaSendFence,
    voice: Arc<GameVoiceLifetime>,
}

impl LocalGameAudioLease {
    pub fn is_current(&self) -> bool {
        self.source.is_current() && self.fence.is_current() && self.voice.is_current()
    }

    pub fn retire(&self) {
        // The source's observer may only revoke its transport child. It must
        // never acquire engine/publication locks while a state lock is held.
        self.fence.retire();
        self.source.close();
    }

    pub fn share_generation(&self) -> u64 {
        self.share.stream_generation
    }
}

#[derive(Debug)]
pub(crate) struct GameVoiceLifetime {
    identity: String,
    closed: AtomicBool,
    alive: Arc<AtomicBool>,
    sources: Mutex<Vec<(GameAudioSourceGate, MediaSendFence)>>,
    native_screen_source: Mutex<Option<Arc<NativeScreenSource>>>,
}

impl GameVoiceLifetime {
    pub(crate) fn new(alive: Arc<AtomicBool>) -> Arc<Self> {
        Arc::new(Self {
            identity: format!("{:032x}", rand::random::<u128>()),
            closed: AtomicBool::new(false),
            alive,
            sources: Mutex::new(Vec::new()),
            native_screen_source: Mutex::new(None),
        })
    }

    pub(crate) fn is_current(&self) -> bool {
        !self.closed.load(Ordering::Acquire) && self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn attach_native_screen_source(&self, source: Arc<NativeScreenSource>) -> bool {
        let mut slot = self
            .native_screen_source
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !self.is_current()
            || !source.is_current()
            || slot.as_ref().is_some_and(|old| old.is_current())
        {
            return false;
        }
        *slot = Some(source);
        true
    }

    fn attach(&self, source: &GameAudioSourceGate, fence: &MediaSendFence) -> bool {
        let mut sources = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        if !self.is_current() {
            return false;
        }
        sources.retain(|(source, fence)| source.is_current() && fence.is_current());
        if !sources.is_empty() {
            return false;
        }
        sources.push((source.clone(), fence.clone()));
        true
    }

    pub(crate) fn retire(&self) {
        self.closed.store(true, Ordering::Release);
        let native = self
            .native_screen_source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(source) = native {
            source.retire();
        }
        let sources = {
            let sources = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            for (_, fence) in sources.iter() {
                fence.retire();
            }
            sources.clone()
        };
        for (source, fence) in sources {
            fence.retire();
            source.close();
        }
    }
}

/// A pre-capture permit binds an explicit native action to the original share
/// and actual installed voice instance. It cannot send or follow replacements.
#[derive(Clone, Debug)]
pub struct GameAudioPreparation {
    share: LocalStreamLease,
    voice: Arc<GameVoiceLifetime>,
    member_session: [u8; 16],
    source: GameAudioSourceGate,
    fence: MediaSendFence,
}

impl LanVoxEngine {
    pub fn game_audio_client_context(&self) -> (Option<String>, Option<String>) {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        (
            state
                .room_generation
                .map(|generation| generation.iter().map(|b| format!("{b:02x}")).collect()),
            state
                .game_voice
                .as_ref()
                .filter(|voice| voice.is_current())
                .map(|voice| voice.identity.clone()),
        )
    }

    pub fn game_audio_available(&self) -> bool {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .game_channels
            .as_ref()
            .is_some_and(lanvox_audio::AudioChannels::game_audio_available)
    }

    pub fn select_game_audio_peer(&self, peer: Option<String>) -> bool {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        if peer.as_ref().is_some_and(|peer| {
            !state
                .remote_game_audio
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .selectable(peer)
        }) {
            return false;
        }
        self.audio_controls.select_game_audio_peer(peer);
        true
    }

    pub fn set_game_audio_volume(&self, peer: &str, percent: u16) -> bool {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        if !state
            .remote_game_audio
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .selectable(peer)
        {
            return false;
        }
        self.audio_controls
            .set_game_audio_volume(peer, percent.min(200));
        true
    }

    pub fn set_game_audio_muted(&self, peer: &str, muted: bool) -> bool {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        if !state
            .remote_game_audio
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .selectable(peer)
        {
            return false;
        }
        self.audio_controls.set_game_audio_muted(peer, muted);
        true
    }

    pub fn game_audio_receive_status(&self) -> (Option<String>, Vec<GameAudioReceiverStatus>) {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        let (selected, preferences) = self.audio_controls.game_audio_receiver_preferences();
        let stats = state
            .game_channels
            .as_ref()
            .map(|channels| channels.game_audio_peer_stats())
            .unwrap_or_default();
        let policies = state
            .remote_game_audio
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let receivers = policies
            .peers
            .iter()
            .map(|(peer, policy)| {
                let counts = stats.iter().find(|entry| entry.peer_id == *peer);
                let preference = preferences.iter().find(|(id, _, _)| id == peer);
                GameAudioReceiverStatus {
                    peer_id: peer.clone(),
                    member_session_id: policy
                        .last
                        .map(|last| last.session.iter().map(|b| format!("{b:02x}")).collect()),
                    share_generation: policy.last.map(|last| last.generation.to_string()),
                    declaration: if !policy.enabled {
                        "off"
                    } else if policies.selectable(peer) {
                        "fresh"
                    } else {
                        "unsupported"
                    }
                    .into(),
                    received_packets: counts.map_or(0, |counts| counts.received_packets),
                    decoded_frames: counts.map_or(0, |counts| counts.decoded_frames),
                    rendered_frames: counts.map_or(0, |counts| counts.rendered_frames),
                    volume_percent: preference.map_or(100, |(_, volume, _)| *volume),
                    muted: preference.is_some_and(|(_, _, muted)| *muted),
                    reason: None,
                }
            })
            .collect();
        (selected.filter(|peer| policies.selectable(peer)), receivers)
    }

    pub fn prepare_game_audio(
        &self,
        share: &LocalStreamLease,
        source: GameAudioSourceGate,
        fence: MediaSendFence,
        expected_voice_operation: &str,
    ) -> Option<GameAudioPreparation> {
        let state = self.state.write().ok()?;
        if !state.stream_lease_is_published(share) {
            return None;
        }
        let voice = state.game_voice.as_ref()?.clone();
        if voice.identity != expected_voice_operation
            || !voice.is_current()
            || !source.is_current()
            || !source.has_observer()
            || !fence.is_child()
            || !fence.bind_scope(state.room_generation?)
            || share
                .send_fence
                .as_ref()
                .is_some_and(|video| !video.same_source(&fence) || video.same_authority(&fence))
        {
            return None;
        }
        let member_session = state.local_member_session?;
        let mut slot = share.game_audio.lock().unwrap_or_else(|e| e.into_inner());
        if slot
            .as_ref()
            .is_some_and(|(source, fence)| !source.is_current() || !fence.is_current())
        {
            slot.take();
        }
        if slot.is_some() || !voice.attach(&source, &fence) {
            return None;
        }
        *slot = Some((source.clone(), fence.clone()));
        Some(GameAudioPreparation {
            share: share.clone(),
            voice,
            member_session,
            source,
            fence,
        })
    }

    pub fn game_audio_preparation_is_current(&self, preparation: &GameAudioPreparation) -> bool {
        let Ok(state) = self.state.read() else {
            return false;
        };
        preparation.source.is_current()
            && preparation.fence.is_current()
            && preparation.voice.is_current()
            && state.stream_lease_is_published(&preparation.share)
            && state
                .game_voice
                .as_ref()
                .is_some_and(|voice| Arc::ptr_eq(voice, &preparation.voice))
    }

    /// Native first-PCM + real encoded video keyframe publication transaction.
    /// The caller retains the original capture stamp and verifies the keyframe
    /// before entering; metadata and first audio alone do not prove an IDR.
    #[allow(clippy::too_many_arguments)]
    pub fn replace_stream_with_game_audio_ready(
        &self,
        preparation: &GameAudioPreparation,
        fresh_video: Option<MediaSendFence>,
        source: GameAudioSourceGate,
        fresh_game: MediaSendFence,
        metadata: StreamMetadata,
        first_frame_id: u32,
        first_audio: &AuthorizedGameAudio,
    ) -> Option<(LocalStreamLease, LocalGameAudioLease)> {
        let result = (|| {
            let mut state = self.stream_authority_state()?;
            if !state.stream_lease_is_published(&preparation.share)
                || !state.game_voice.as_ref().is_some_and(|voice| {
                    Arc::ptr_eq(voice, &preparation.voice) && voice.is_current()
                })
                || state.local_member_session != Some(preparation.member_session)
                || !fresh_game.is_child()
                || !fresh_game.same_authority(&preparation.fence)
                || !source.same_source(&preparation.source)
                || !fresh_game.bind_scope(state.room_generation?)
                || !source.is_current()
                || !source.has_observer()
                || !first_audio.is_current()
                || !source.stamp()?.same_source(first_audio.source_stamp())
                || !metadata.has_game_audio
                || metadata.codec != "lanvox-screen"
                || u64::from(metadata.width) * u64::from(metadata.height)
                    > lanvox_video::MAX_FRAME_PIXELS
                || state.local_stream_last_frame.is_some_and(|floor| {
                    first_frame_id == floor
                        || !lanvox_video::frame_at_or_after(first_frame_id, floor)
                })
            {
                return None;
            }
            match (&preparation.share.send_fence, &fresh_video) {
                (Some(old), Some(video))
                    if video.is_child()
                        && video.is_current()
                        && video.same_source(old)
                        && !video.same_authority(old)
                        && video.same_source(&fresh_game)
                        && !video.same_authority(&fresh_game)
                        && video.bind_scope(state.room_generation?) => {}
                (None, None) => {}
                _ => return None,
            }
            // This one explicit first-enable transaction carries its original
            // pre-capture source across the predecessor's retirement. All
            // ordinary share replacement paths still revoke the attached slot.
            let stream_generation = state.local_stream_generation.checked_add(1)?;
            let stream = MemberStreamState {
                metadata,
                stream_generation,
                first_frame_id,
            };
            let (mut owned, revision) = state.local_member_tx.as_ref()?.borrow().clone();
            revision.checked_add(1)?;
            owned.active_stream = Some(stream.clone());
            owned.validate().ok()?;
            preparation
                .share
                .game_audio
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            preparation.share.retire();
            let share = LocalStreamLease {
                owner: Arc::downgrade(&self.state),
                room_generation: preparation.share.room_generation,
                stream_generation,
                frame_timeline: state.local_frame_timeline.clone(),
                send_fence: fresh_video.clone(),
                suspended: false,
                game_audio: Arc::new(Mutex::new(None)),
            };
            state.local_stream_generation = stream_generation;
            state.local_stream_lease = Some(share.clone());
            let game = LocalGameAudioLease {
                share: share.clone(),
                member_session: preparation.member_session,
                source: source.clone(),
                fence: fresh_game.clone(),
                voice: preparation.voice.clone(),
            };
            if !game.is_current()
                || !share.send_is_open()
                || state.set_local_stream(Some(stream)).is_none()
            {
                game.retire();
                share.retire();
                state.local_stream_lease = None;
                let _ = state.set_local_stream(None);
                state.publish(&self.snapshots_tx);
                return None;
            }
            state.local_stream_last_frame = Some(first_frame_id);
            // Store a separate retirement handle, not a full lease containing
            // its own share slot; this avoids a cycle through LocalStreamLease.
            *share.game_audio.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((source.clone(), fresh_game.clone()));
            state.publish(&self.snapshots_tx);
            Some((share, game))
        })();
        if result.is_none() {
            fresh_game.retire();
            if let Some(video) = fresh_video {
                video.retire();
            }
            source.close();
        }
        result
    }

    pub async fn send_game_audio_for_stream(
        &self,
        lease: &LocalGameAudioLease,
        frame: &AuthorizedGameAudio,
    ) -> usize {
        let room = self.session.lock().await;
        let Ok(state) = self.state.read() else {
            return 0;
        };
        if !lease.is_current()
            || !frame.is_current()
            || !lease
                .source
                .stamp()
                .is_some_and(|stamp| stamp.same_source(frame.source_stamp()))
            || !state.stream_lease_is_published(&lease.share)
            || !state
                .game_voice
                .as_ref()
                .is_some_and(|voice| Arc::ptr_eq(voice, &lease.voice))
            || !state.local_member_tx.as_ref().is_some_and(|tx| {
                tx.borrow()
                    .0
                    .active_stream
                    .as_ref()
                    .is_some_and(|stream| stream.metadata.has_game_audio)
            })
        {
            return 0;
        }
        let encoded = frame.frame();
        let Ok((header, body)) = (GameAudioPayloadRef {
            member_session_id: lease.member_session,
            share_generation: lease.share.stream_generation,
            opus: &encoded.payload,
        })
        .encode(encoded.frame_id, encoded.timestamp) else {
            return 0;
        };
        room.as_ref()
            .filter(|room| room.generation == lease.share.room_generation)
            .and_then(|room| room.voice.as_ref())
            .map_or(0, |voice| {
                voice.send_game_audio_fenced(header, body, &lease.fence)
            })
    }
}

#[derive(Clone, Debug)]
pub struct GameAudioReceiverStatus {
    pub peer_id: String,
    pub member_session_id: Option<String>,
    pub share_generation: Option<String>,
    pub declaration: String,
    pub received_packets: u64,
    pub decoded_frames: u64,
    pub rendered_frames: u64,
    pub volume_percent: u16,
    pub muted: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RemoteIdentity {
    session: [u8; 16],
    generation: u64,
}

#[derive(Default)]
struct Policy {
    last: Option<RemoteIdentity>,
    observed_session: Option<[u8; 16]>,
    retired_sessions: BTreeSet<[u8; 16]>,
    history_exhausted: bool,
    enabled: bool,
    source: Option<(GameAudioReceiveController, GameAudioReceiveSource)>,
    negotiated: Option<Arc<AtomicBool>>,
}

impl Policy {
    fn retire(&mut self) {
        self.enabled = false;
        if let Some((controller, _)) = self.source.take() {
            controller.revoke();
        }
    }
}

#[derive(Default)]
pub(crate) struct RemoteGameAudioPolicies {
    peers: BTreeMap<String, Policy>,
}

impl RemoteGameAudioPolicies {
    pub(crate) fn apply(
        &mut self,
        peer: &str,
        session: [u8; 16],
        stream: Option<&MemberStreamState>,
    ) {
        if !self.peers.contains_key(peer) && self.peers.len() >= 64 {
            return;
        }
        let policy = self.peers.entry(peer.to_owned()).or_default();
        // A new authenticated member incarnation retires its predecessor even
        // when the new member has not enabled a game-audio stream.
        if policy.history_exhausted || policy.retired_sessions.contains(&session) {
            policy.retire();
            return;
        }
        if let Some(previous) = policy
            .observed_session
            .filter(|previous| *previous != session)
        {
            policy.retire();
            if policy.retired_sessions.len() >= 64 {
                policy.history_exhausted = true;
                return;
            }
            policy.retired_sessions.insert(previous);
        }
        policy.observed_session = Some(session);
        let next = stream
            .filter(|s| s.metadata.has_game_audio && s.stream_generation != 0)
            .map(|s| RemoteIdentity {
                session,
                generation: s.stream_generation,
            });
        if next.is_some() && policy.last == next && policy.enabled {
            return;
        }
        policy.retire();
        if let Some(next) = next {
            if policy.history_exhausted || policy.retired_sessions.contains(&next.session) {
                return;
            }
            if policy.last.is_some_and(|last| {
                last.session == next.session && last.generation >= next.generation
            }) {
                return;
            }
            policy.last = Some(next);
            policy.enabled = true;
        }
    }

    pub(crate) fn retire(&mut self, peer: &str) {
        if let Some(policy) = self.peers.get_mut(peer) {
            policy.retire();
        }
    }

    pub(crate) fn negotiate(&mut self, peer: &str, finished: &Arc<AtomicBool>, supported: bool) {
        if finished.load(Ordering::Acquire) {
            return;
        }
        if !self.peers.contains_key(peer) && self.peers.len() >= 64 {
            return;
        }
        let policy = self.peers.entry(peer.to_owned()).or_default();
        if let Some((controller, _)) = policy.source.take() {
            controller.revoke();
        }
        policy.negotiated = supported.then(|| finished.clone());
    }

    fn selectable(&self, peer: &str) -> bool {
        self.peers.get(peer).is_some_and(|policy| {
            policy.enabled
                && policy
                    .negotiated
                    .as_ref()
                    .is_some_and(|finished| !finished.load(Ordering::Acquire))
        })
    }

    pub(crate) fn admit(
        &mut self,
        peer: &str,
        packet: &GameAudioPayloadRef<'_>,
        finished: &Arc<AtomicBool>,
    ) -> Option<GameAudioReceiveSource> {
        let policy = self.peers.get_mut(peer)?;
        let identity = RemoteIdentity {
            session: packet.member_session_id,
            generation: packet.share_generation,
        };
        if !policy.enabled
            || policy.last != Some(identity)
            || finished.load(Ordering::Acquire)
            || !policy
                .negotiated
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, finished))
        {
            return None;
        }
        if policy
            .source
            .as_ref()
            .is_some_and(|(_, source)| !source.is_current())
        {
            policy.source.take();
        }
        let (_, source) = policy
            .source
            .get_or_insert_with(|| GameAudioReceiveSource::new(finished.clone()));
        Some(source.clone())
    }
}

impl Drop for RemoteGameAudioPolicies {
    fn drop(&mut self) {
        for policy in self.peers.values_mut() {
            policy.retire();
        }
    }
}
