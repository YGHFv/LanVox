use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lanvox_core::{
    AudioDeviceInfo, AudioTelemetry, LanVoxEngine, LeasedVideoFeedback, LocalStreamLease,
    MediaTopology, MemberSyncStatus, NoiseSuppressionMode, RoomSnapshot, VideoPacket,
};
use lanvox_net::TunnelPrivilegeMode;
use lanvox_proto::{NetworkMode, StreamMetadata};
use lanvox_transport::{MediaSendAuthority, MediaSendFence};
use lanvox_video::{
    resize_rgba_to_fit, CaptureEvent, CaptureGate, CaptureSize, CaptureSourceDescriptor,
    CaptureSourceKind, CaptureStamp, CapturedFrame, EncodedVideoFrame, FrameCapturer,
    FrameTimeline, ScreenSharePipeline, VideoCodec, VideoEncoderConfig, VideoError,
    VideoPacketizer, VideoTelemetry, WindowsFrameCapturer,
};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, State};

#[cfg(any(target_os = "android", test))]
mod android_projection_jni;
mod android_screen_share;
mod credential_vault;
mod game_audio_client;
mod game_overlay;
#[cfg(test)]
mod game_publication_tests;
mod global_ptt;
#[cfg(target_os = "linux")]
mod linux_capture_authority;
#[cfg(target_os = "linux")]
mod linux_child_escrow;
#[cfg(all(target_os = "linux", feature = "fd-import-fixture"))]
mod linux_child_import;
#[cfg(target_os = "linux")]
#[path = "linux_child_lifetime.rs"]
mod linux_child_lifetime;
// The standalone opt-in fixture executables must run the owner in the real
// library crate root, not path-compile this app-bound module into their roots.
#[cfg(all(target_os = "linux", feature = "owner-lifecycle-fixture"))]
#[doc(hidden)]
pub use linux_child_lifetime::{start_fixture_owner, FixtureFinalizerPolicy, FixtureOwner};
#[cfg(target_os = "linux")]
mod linux_fd_import;
#[cfg(all(test, target_os = "linux", feature = "native-init-fixture"))]
mod linux_fixed_control;
#[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
#[allow(dead_code)] // shared parent/child codec; each uses its own entrypoints
mod linux_frame_control;
#[cfg(all(test, target_os = "linux", feature = "native-init-fixture"))]
mod linux_native_control;
#[cfg(target_os = "linux")]
mod linux_portal_parent;
#[cfg(target_os = "linux")]
mod linux_portal_request;
#[cfg(target_os = "linux")]
mod linux_portal_session;
#[cfg(target_os = "linux")]
mod linux_retained_task;
mod linux_screen_share_contract;
#[cfg(all(test, target_os = "linux", feature = "native-stream-fixture"))]
mod linux_stream_bridge;
#[cfg(all(test, target_os = "linux", feature = "native-stream-fixture"))]
mod linux_stream_control;
#[cfg(any(target_os = "linux", test))]
mod media_retirement;
#[cfg(any(target_os = "android", test))]
mod mobile_voice;
mod native_overlay;
#[cfg(test)]
mod screen_lifecycle_tests;

#[derive(Debug, Clone, Serialize)]
pub struct PeerNodeDto {
    pub peer_id: String,
    pub display_name: Option<String>,
    pub virtual_addr: String,
    pub is_direct_p2p: bool,
    pub rtt_ms: f32,
    pub member_sync_status: MemberSyncStatus,
    pub is_muted: Option<bool>,
    pub is_deafened: Option<bool>,
    /// Authenticated sender declaration; actual received frames are separate.
    pub screen_sharing: Option<bool>,
}

fn peer_member_state(
    snapshot: &RoomSnapshot,
    peer_id: &str,
) -> (MemberSyncStatus, Option<bool>, Option<bool>, Option<bool>) {
    let status = snapshot
        .member_sync_status
        .get(peer_id)
        .copied()
        .unwrap_or(MemberSyncStatus::Unknown);
    let member = snapshot
        .room_state
        .members
        .get(peer_id)
        .filter(|_| status == MemberSyncStatus::Fresh);
    (
        status,
        member.map(|m| m.is_muted),
        member.map(|m| m.is_deafened),
        member.map(|m| m.active_stream.is_some()),
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineLogDto {
    pub timestamp_ms: u64,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopologyRecommendationDto {
    pub mode: String,
    pub reason: String,
}

/// 与 `apps/desktop/src/lib/lanvoxApi.ts` 对齐的扁平房间状态 DTO
#[derive(Debug, Clone, Serialize)]
pub struct RoomSnapshotDto {
    pub connected: bool,
    pub room_id: Option<String>,
    pub room_name: Option<String>,
    pub ticket_uri: Option<String>,
    pub mode: NetworkMode,
    pub privilege_mode: String,
    pub local_peer_id: Option<String>,
    pub local_virtual_addr: Option<String>,
    pub listen_urls: Vec<String>,
    /// Committed room send policy; does not assert authenticated media delivery.
    pub selected_media_path: Option<lanvox_core::SelectedMediaPath>,
    pub topology_recommendation: TopologyRecommendationDto,
    /// Compatibility aliases for topology_recommendation.
    pub topology_mode: String,
    pub topology_reason: String,
    pub peers: Vec<PeerNodeDto>,
    pub muted: bool,
    pub deafened: bool,
    pub noise_suppression: NoiseSuppressionMode,
    pub logs: Vec<EngineLogDto>,
}

impl From<RoomSnapshot> for RoomSnapshotDto {
    fn from(s: RoomSnapshot) -> Self {
        let mode = s
            .local_endpoint
            .as_ref()
            .map(|e| e.mode)
            .or_else(|| s.ticket.as_ref().map(|t| t.mode))
            .unwrap_or(NetworkMode::EasyTier);

        let privilege_mode = format!(
            "{:?}",
            s.local_endpoint
                .as_ref()
                .map(|e| e.privilege_mode)
                .unwrap_or(TunnelPrivilegeMode::UserspaceNoTun)
        );

        let topology_mode = match &s.topology.topology {
            MediaTopology::MeshDirect => "MeshDirect".to_string(),
            MediaTopology::SuperNodeRelay { .. } => "SuperNodeRelay".to_string(),
            MediaTopology::DockerSfu { .. } => "DockerSfu".to_string(),
        };

        let peer_members: std::collections::BTreeMap<_, _> = s
            .peers
            .iter()
            .map(|peer| (peer.peer_id.clone(), peer_member_state(&s, &peer.peer_id)))
            .collect();

        Self {
            connected: s.local_endpoint.is_some(),
            room_id: s.ticket.as_ref().map(|ticket| ticket.room_id_hex()),
            room_name: s.ticket.as_ref().map(|t| t.room_name.clone()),
            ticket_uri: s.ticket_uri,
            mode,
            privilege_mode,
            local_peer_id: s.local_endpoint.as_ref().map(|e| e.peer_id.clone()),
            local_virtual_addr: s
                .local_endpoint
                .as_ref()
                .map(|e| e.virtual_addr.to_string()),
            listen_urls: s
                .local_endpoint
                .as_ref()
                .map(|e| e.listen_urls.clone())
                .unwrap_or_default(),
            selected_media_path: s.selected_media_path,
            topology_recommendation: TopologyRecommendationDto {
                mode: topology_mode.clone(),
                reason: s.topology.reason.clone(),
            },
            topology_mode,
            topology_reason: s.topology.reason,
            peers: s
                .peers
                .into_iter()
                .map(|p| {
                    let (member_sync_status, is_muted, is_deafened, screen_sharing) = peer_members
                        .get(&p.peer_id)
                        .copied()
                        .unwrap_or((MemberSyncStatus::Unknown, None, None, None));
                    PeerNodeDto {
                        display_name: s
                            .room_state
                            .members
                            .get(&p.peer_id)
                            .map(|m| m.display_name.clone())
                            .filter(|name| name != &p.peer_id),
                        peer_id: p.peer_id,
                        virtual_addr: p.virtual_addr.to_string(),
                        is_direct_p2p: p.is_direct_p2p,
                        rtt_ms: p.rtt_ms,
                        member_sync_status,
                        is_muted,
                        is_deafened,
                        screen_sharing,
                    }
                })
                .collect(),
            muted: s.audio.muted,
            deafened: s.audio.deafened,
            noise_suppression: s.audio.noise_suppression,
            logs: s
                .logs
                .into_iter()
                .map(|l| EngineLogDto {
                    timestamp_ms: l.timestamp_ms,
                    level: l.level.to_uppercase(),
                    message: l.message,
                })
                .collect(),
        }
    }
}

/// Read-only capabilities of this build, rather than device permissions.
#[derive(Debug, Clone, Serialize)]
pub struct PlatformInfoDto {
    pub os: &'static str,
    pub arch: &'static str,
    pub is_mobile: bool,
    pub supports_tun_mode: bool,
}

#[tauri::command]
fn get_platform_info() -> PlatformInfoDto {
    PlatformInfoDto {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        is_mobile: cfg!(mobile),
        // The current EasyTier adapter rejects TUN/firewall mode on every OS.
        supports_tun_mode: false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VideoPreviewFrameDto {
    width: u32,
    height: u32,
    timestamp_us: u64,
    rgba_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    jpeg_base64: Option<String>,
}

impl VideoPreviewFrameDto {
    #[cfg(test)]
    fn from_frame(frame: &CapturedFrame) -> Self {
        Self {
            width: frame.width,
            height: frame.height,
            timestamp_us: frame.timestamp_us,
            rgba_base64: encode_base64(&frame.rgba),
            jpeg_base64: None,
        }
    }

    fn compressed(frame: &CapturedFrame) -> Option<Self> {
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, 75)
            .encode(
                &frame.rgba,
                frame.width.try_into().ok()?,
                frame.height.try_into().ok()?,
                jpeg_encoder::ColorType::Rgba,
            )
            .ok()?;
        Some(Self {
            width: frame.width,
            height: frame.height,
            timestamp_us: frame.timestamp_us,
            rgba_base64: String::new(),
            jpeg_base64: Some(encode_base64(&jpeg)),
        })
    }

    #[cfg(test)]
    fn fitted(frame: &CapturedFrame) -> Option<Self> {
        let frame = resize_rgba_to_fit(frame, 640, 360).ok()?;
        Some(Self::from_frame(&frame))
    }
}

/// Standard RFC 4648 alphabet and padding, without a dependency or line wrapping.
fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or_default();
        let third = chunk.get(2).copied().unwrap_or_default();
        encoded.push(char::from(ALPHABET[usize::from(first >> 2)]));
        encoded.push(char::from(
            ALPHABET[usize::from(((first & 3) << 4) | (second >> 4))],
        ));
        encoded.push(if chunk.len() > 1 {
            char::from(ALPHABET[usize::from(((second & 15) << 2) | (third >> 6))])
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            char::from(ALPHABET[usize::from(third & 63)])
        } else {
            '='
        });
    }
    encoded
}

fn screen_share_encoder_config(
    max_width: u16,
    max_height: u16,
    target_fps: u8,
) -> VideoEncoderConfig {
    VideoEncoderConfig {
        preferred_codecs: vec![VideoCodec::H264, VideoCodec::LanVoxScreen],
        width: max_width.clamp(160, 2560),
        height: max_height.clamp(90, 1440),
        target_fps: target_fps.clamp(1, 120),
        max_bitrate_kbps: 8_000,
        max_b_frames: 0,
        intra_refresh: true,
        hdr_to_sdr_tonemap: false,
    }
}

// Reserve room for the media header within the transport's 1200-byte MTU.
// Apply this limit before the pipeline emits its first packetized frame.
const QUIC_VIDEO_MAX_PAYLOAD_BYTES: usize = 1100;
const VIDEO_FORWARD_QUEUE_CAPACITY: usize = 2;
const CAPTURE_ERROR_GRACE: Duration = Duration::from_secs(2);

struct OutboundVideoFrame {
    packets: Vec<VideoPacket>,
    metadata: StreamMetadata,
    first_frame_id: u32,
    keyframe: bool,
    capture_stamp: Option<CaptureStamp>,
}

struct StrictPublicationState {
    epoch: Option<CaptureStamp>,
    child: Option<MediaSendAuthority>,
    metadata: Option<StreamMetadata>,
    terminal: bool,
}

fn install_source_observer(
    gate: &CaptureGate,
    source: Arc<MediaSendAuthority>,
    publication: Option<std::sync::Weak<StreamPublication>>,
    clear: Arc<dyn Fn() + Send + Sync>,
    worker: Arc<Mutex<Option<thread::Thread>>>,
) -> Result<(), VideoError> {
    gate.install_observer(Arc::new(move |event| {
        match event {
            CaptureEvent::Closed(_) => {
                source.revoke();
                clear();
                if let Some(publication) = publication.as_ref().and_then(std::sync::Weak::upgrade) {
                    publication.stop();
                }
            }
            CaptureEvent::EpochRetired(stamp) => {
                if let Some(publication) = publication.as_ref().and_then(std::sync::Weak::upgrade) {
                    publication.retire_epoch(&stamp);
                }
                clear();
            }
        }
        if let Some(worker) = worker.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            worker.unpark();
        }
    }))
}

struct StreamPublication {
    engine: Arc<LanVoxEngine>,
    lease: Mutex<LocalStreamLease>,
    feedback: Mutex<NetworkFeedbackMailbox>,
    source_authority: Option<Arc<MediaSendAuthority>>,
    // Always acquire lease before strict state. No authority commit lock is held here.
    strict: Mutex<Option<StrictPublicationState>>,
    game: Mutex<PublicationGameState>,
    keyframe_requested: Arc<AtomicBool>,
}

struct GameActivation {
    preparation: lanvox_core::GameAudioPreparation,
    source: lanvox_audio::GameAudioSourceGate,
    fence: MediaSendFence,
    first: lanvox_audio::AuthorizedGameAudio,
    reply: tokio::sync::oneshot::Sender<Result<lanvox_core::LocalGameAudioLease, String>>,
}

#[derive(Default)]
struct PublicationGameState {
    pending: Option<GameActivation>,
    active: Option<lanvox_core::LocalGameAudioLease>,
    stopping: bool,
    deadline: Option<Instant>,
    monitor_metadata: Option<StreamMetadata>,
}

impl PublicationGameState {
    fn discard_retired_pending(&mut self) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| !pending.source.is_current() || !pending.fence.is_current())
        {
            if let Some(pending) = self.pending.take() {
                pending.fence.retire();
                pending.source.close();
                let _ = pending
                    .reply
                    .send(Err("game audio preparation canceled".into()));
            }
            if self.active.is_none() && !self.stopping {
                self.deadline = None;
            }
        }
    }
}

struct QueuedVideoFeedback {
    lease: LocalStreamLease,
    envelope: LeasedVideoFeedback,
}

#[derive(Default)]
struct NetworkFeedbackMailbox {
    pending: Option<QueuedVideoFeedback>,
    last_consumed: Option<(LocalStreamLease, u64)>,
}

impl StreamPublication {
    fn game_authority(&self) -> Option<MediaSendAuthority> {
        if let Some(source) = &self.source_authority {
            source.child().ok()
        } else {
            MediaSendAuthority::new().child().ok()
        }
    }

    fn game_audio_preparation_ready(&self) -> bool {
        let mut game = self.game.lock().unwrap_or_else(|e| e.into_inner());
        game.discard_retired_pending();
        game.pending.is_none() && game.active.is_none() && !game.stopping
    }

    fn prepare_game_audio(
        &self,
        expected: &LocalStreamLease,
        expected_voice_operation: &str,
        source: lanvox_audio::GameAudioSourceGate,
        fence: MediaSendFence,
    ) -> Option<lanvox_core::GameAudioPreparation> {
        let lease = self.lease.lock().unwrap_or_else(|e| e.into_inner());
        if *lease != *expected {
            return None;
        }
        self.engine
            .prepare_game_audio(&lease, source, fence, expected_voice_operation)
    }

    fn queue_game_audio_activation(
        &self,
        preparation: lanvox_core::GameAudioPreparation,
        source: lanvox_audio::GameAudioSourceGate,
        fence: MediaSendFence,
        first: lanvox_audio::AuthorizedGameAudio,
    ) -> tokio::sync::oneshot::Receiver<Result<lanvox_core::LocalGameAudioLease, String>> {
        let (reply, receiver) = tokio::sync::oneshot::channel();
        let mut game = self.game.lock().unwrap_or_else(|e| e.into_inner());
        game.discard_retired_pending();
        if game.pending.is_some()
            || game.active.is_some()
            || !first.is_current()
            || !self.engine.game_audio_preparation_is_current(&preparation)
        {
            fence.retire();
            source.close();
            let _ = reply.send(Err("game audio preparation expired".into()));
        } else {
            game.pending = Some(GameActivation {
                preparation,
                source,
                fence,
                first,
                reply,
            });
            game.deadline = Some(Instant::now() + Duration::from_secs(3));
            self.keyframe_requested.store(true, Ordering::Release);
        }
        receiver
    }

    fn cancel_game_audio_preparation(
        &self,
        source: &lanvox_audio::GameAudioSourceGate,
        fence: &MediaSendFence,
    ) {
        let mut game = self.game.lock().unwrap_or_else(|e| e.into_inner());
        if game.pending.as_ref().is_some_and(|pending| {
            pending.source.same_source(source) && pending.fence.same_authority(fence)
        }) {
            if let Some(pending) = game.pending.take() {
                pending.fence.retire();
                pending.source.close();
                let _ = pending
                    .reply
                    .send(Err("game audio preparation canceled".into()));
            }
            if game.active.is_none() && !game.stopping {
                game.deadline = None;
            }
        }
    }

    fn retire_game_audio(&self, lease: &lanvox_core::LocalGameAudioLease) {
        lease.retire();
        let mut game = self.game.lock().unwrap_or_else(|e| e.into_inner());
        if game
            .active
            .as_ref()
            .is_some_and(|current| current.share_generation() == lease.share_generation())
        {
            game.stopping = true;
            game.deadline = Some(Instant::now() + Duration::from_secs(3));
            self.keyframe_requested.store(true, Ordering::Release);
        }
    }

    fn expire_game_audio_transition(&self) -> bool {
        let lease = self.lease.lock().unwrap_or_else(|e| e.into_inner());
        let mut game = self.game.lock().unwrap_or_else(|e| e.into_inner());
        game.discard_retired_pending();
        if game
            .active
            .as_ref()
            .is_some_and(|active| !active.is_current())
            && !game.stopping
        {
            game.stopping = true;
            game.deadline = Some(Instant::now() + Duration::from_secs(3));
            self.keyframe_requested.store(true, Ordering::Release);
        }
        if game
            .deadline
            .is_none_or(|deadline| Instant::now() < deadline)
        {
            return false;
        }
        // Commit expiry against the current exact share while cancellation and
        // preparation still cannot change the transition we just inspected.
        self.engine.stop_local_stream_fail_closed(&lease);
        true
    }

    fn admit_game_frame(&self, frame: &mut OutboundVideoFrame) -> Option<LocalStreamLease> {
        let mut lease = self.lease.lock().unwrap_or_else(|e| e.into_inner());
        let mut strict = self.strict.lock().unwrap_or_else(|e| e.into_inner());
        let mut game = self.game.lock().unwrap_or_else(|e| e.into_inner());
        if !self.engine.is_local_stream_current(&lease) {
            return None;
        }
        game.discard_retired_pending();
        // Reject retired capture work before it can retire a newer audio source.
        if let Some(root) = &self.source_authority {
            if !root.fence().is_current()
                || !frame
                    .capture_stamp
                    .as_ref()
                    .is_some_and(CaptureStamp::is_current)
                || strict.as_ref().is_none_or(|state| state.terminal)
            {
                return None;
            }
        }
        let previous = strict
            .as_ref()
            .and_then(|state| state.metadata.as_ref())
            .or(game.monitor_metadata.as_ref());
        let metadata_changed = previous.is_some_and(|previous| {
            let mut next = frame.metadata.clone();
            next.has_game_audio = previous.has_game_audio;
            previous != &next
        });
        if metadata_changed && (game.active.is_some() || game.pending.is_some()) {
            if let Some(pending) = game.pending.take() {
                pending.fence.retire();
                pending.source.close();
                let _ = pending.reply.send(Err("video metadata changed".into()));
            }
            if let Some(active) = &game.active {
                active.retire();
            }
            if !game.stopping {
                game.deadline = Some(Instant::now() + Duration::from_secs(3));
            }
            game.stopping = true;
        }
        if game
            .active
            .as_ref()
            .is_some_and(|active| !active.is_current())
        {
            if !game.stopping {
                game.deadline = Some(Instant::now() + Duration::from_secs(3));
            }
            game.stopping = true;
        }
        if game.pending.is_some() || game.stopping {
            if !frame.keyframe {
                self.keyframe_requested.store(true, Ordering::Release);
                return None;
            }
            let video = match &self.source_authority {
                Some(root) => {
                    if !frame
                        .capture_stamp
                        .as_ref()
                        .is_some_and(CaptureStamp::is_current)
                        || strict.as_ref().is_none_or(|state| {
                            state.terminal || state.epoch.as_ref() != frame.capture_stamp.as_ref()
                        })
                    {
                        return None;
                    }
                    Some(root.child().ok()?)
                }
                None => None,
            };
            if let Some(pending) = game.pending.take() {
                frame.metadata.has_game_audio = true;
                let result = self.engine.replace_stream_with_game_audio_ready(
                    &pending.preparation,
                    video.as_ref().map(MediaSendAuthority::fence),
                    pending.source.clone(),
                    pending.fence.clone(),
                    frame.metadata.clone(),
                    frame.first_frame_id,
                    &pending.first,
                );
                if let Some((next, active)) = result {
                    *lease = next;
                    game.active = Some(active.clone());
                    game.stopping = false;
                    if pending.reply.send(Ok(active.clone())).is_err() {
                        active.retire();
                        game.stopping = true;
                    }
                } else {
                    pending.source.close();
                    pending.fence.retire();
                    let _ = pending
                        .reply
                        .send(Err("game audio publication expired".into()));
                    self.engine.stop_local_stream_fail_closed(&lease);
                    return None;
                }
            } else {
                frame.metadata.has_game_audio = false;
                let next = match &video {
                    Some(video) => self
                        .engine
                        .replace_local_stream_guarded(&lease, video.fence()),
                    None => self.engine.replace_local_stream(&lease),
                }?;
                *lease = next;
                if !self.engine.publish_local_stream(
                    &lease,
                    frame.metadata.clone(),
                    frame.first_frame_id,
                ) {
                    self.engine.stop_local_stream_fail_closed(&lease);
                    return None;
                }
                game.active.take();
                game.stopping = false;
            }
            if let Some(state) = strict.as_mut() {
                state.child = video;
                state.epoch = frame.capture_stamp.clone();
                state.metadata = Some(frame.metadata.clone());
            } else {
                game.monitor_metadata = Some(frame.metadata.clone());
            }
            if !game.stopping {
                game.deadline = None;
            }
            *self.feedback.lock().unwrap_or_else(|e| e.into_inner()) =
                NetworkFeedbackMailbox::default();
            return Some(lease.clone());
        }
        frame.metadata.has_game_audio = game.active.is_some();
        if self.source_authority.is_none() {
            if game.monitor_metadata.as_ref() != Some(&frame.metadata) {
                if !frame.keyframe {
                    self.keyframe_requested.store(true, Ordering::Release);
                    return None;
                }
                if game.monitor_metadata.is_some() {
                    *lease = self.engine.replace_local_stream(&lease)?;
                }
                if !self.engine.publish_local_stream(
                    &lease,
                    frame.metadata.clone(),
                    frame.first_frame_id,
                ) {
                    self.engine.stop_local_stream_fail_closed(&lease);
                    return None;
                }
                game.monitor_metadata = Some(frame.metadata.clone());
            }
            return Some(lease.clone());
        }
        drop(game);
        drop(strict);
        drop(lease);
        self.admit_strict_frame(frame)
    }

    fn stop(&self) {
        if let Some(source) = &self.source_authority {
            source.revoke();
        }
        let lease = self.lease.lock().unwrap_or_else(|error| error.into_inner());
        self.engine.stop_local_stream_fail_closed(&lease);
        let mut game = self.game.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pending) = game.pending.take() {
            pending.fence.retire();
            pending.source.close();
            let _ = pending.reply.send(Err("share stopped".into()));
        }
        if let Some(active) = game.active.take() {
            active.retire();
        }
        drop(game);
        if let Some(strict) = self
            .strict
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            strict.terminal = true;
            strict.metadata = None;
        }
        *self
            .feedback
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = NetworkFeedbackMailbox::default();
    }

    fn retire_epoch(&self, stamp: &CaptureStamp) {
        let lease = self.lease.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.strict.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = state.as_mut() else { return };
        if state.epoch.as_ref() != Some(stamp) || state.terminal {
            return;
        }
        if let Some(child) = &state.child {
            child.revoke();
        }
        self.engine.suspend_local_stream_for_resize(&lease);
        let mut game = self.game.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pending) = game.pending.take() {
            pending.fence.retire();
            pending.source.close();
            let _ = pending.reply.send(Err("capture epoch retired".into()));
        }
        if let Some(active) = game.active.take() {
            active.retire();
        }
        game.stopping = false;
        game.deadline = None;
        drop(game);
        state.metadata = None;
        *self.feedback.lock().unwrap_or_else(|e| e.into_inner()) =
            NetworkFeedbackMailbox::default();
    }

    fn admit_strict_frame(&self, frame: &OutboundVideoFrame) -> Option<LocalStreamLease> {
        let source = self.source_authority.as_ref()?;
        let stamp = frame.capture_stamp.as_ref()?;
        if !source.fence().is_current() || !stamp.is_current() {
            return None;
        }
        let mut lease = self.lease.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.strict.lock().unwrap_or_else(|e| e.into_inner());
        let state = state.as_mut()?;
        if state.terminal
            || !stamp.is_current()
            || !source.fence().is_current()
            || !self.engine.is_local_stream_current(&lease)
        {
            return None;
        }
        if state.epoch.as_ref() != Some(stamp) || state.metadata.as_ref() != Some(&frame.metadata) {
            if !frame.keyframe {
                return None;
            }
            let child = source.child().ok()?;
            let Some(next) = self
                .engine
                .replace_local_stream_guarded(&lease, child.fence())
            else {
                child.revoke();
                source.revoke();
                self.engine.stop_local_stream_fail_closed(&lease);
                state.terminal = true;
                state.metadata = None;
                return None;
            };
            *lease = next;
            if !self.engine.publish_local_stream(
                &lease,
                frame.metadata.clone(),
                frame.first_frame_id,
            ) {
                child.revoke();
                source.revoke();
                self.engine.stop_local_stream_fail_closed(&lease);
                state.terminal = true;
                state.metadata = None;
                return None;
            }
            state.epoch = Some(stamp.clone());
            state.child = Some(child);
            state.metadata = Some(frame.metadata.clone());
            *self.feedback.lock().unwrap_or_else(|e| e.into_inner()) =
                NetworkFeedbackMailbox::default();
        }
        // This exact lease goes through the async wait. Never re-read current lease at dequeue/send.
        Some(lease.clone())
    }

    #[cfg(target_os = "linux")]
    fn strict_commit_observation(&self) -> bool {
        self.source_authority
            .as_ref()
            .is_some_and(|root| root.fence().is_current())
            && self.strict.lock().ok().is_some_and(|state| {
                state.as_ref().is_some_and(|state| {
                    !state.terminal
                        && state.epoch.as_ref().is_some_and(CaptureStamp::is_current)
                        && state
                            .child
                            .as_ref()
                            .is_some_and(|child| child.fence().is_current())
                        && state.metadata.is_some()
                })
            })
    }

    fn is_current(&self) -> bool {
        self.engine
            .is_local_stream_current(&self.lease.lock().unwrap_or_else(|error| error.into_inner()))
    }

    fn frame_timeline(&self) -> FrameTimeline {
        self.lease
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .frame_timeline()
    }

    #[cfg(test)]
    fn publish(&self, metadata: StreamMetadata, first_frame_id: u32, replace: bool) -> bool {
        let mut lease = self.lease.lock().unwrap_or_else(|error| error.into_inner());
        if !self.engine.is_local_stream_current(&lease) {
            return false;
        }
        if replace {
            let Some(next) = self.engine.replace_local_stream(&lease) else {
                return false;
            };
            *lease = next;
            *self
                .feedback
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = NetworkFeedbackMailbox::default();
        }
        self.engine
            .publish_local_stream(&lease, metadata, first_frame_id)
    }

    async fn sample_feedback(&self) {
        let sampled_lease = self
            .lease
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let Some(feedback) = self.engine.video_feedback_for_stream(&sampled_lease).await else {
            return;
        };
        let lease = self.lease.lock().unwrap_or_else(|error| error.into_inner());
        if *lease != sampled_lease || !self.engine.is_video_feedback_current(&feedback) {
            return;
        }
        self.feedback
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pending = Some(QueuedVideoFeedback {
            lease: sampled_lease,
            envelope: feedback,
        });
    }

    fn apply_feedback(&self, pipeline: &mut ScreenSharePipeline, now: Instant) -> bool {
        // Serialize consumption with this publication's replacement/stop. The
        // mailbox belongs to exactly one share, never to an application global.
        let lease = self.lease.lock().unwrap_or_else(|error| error.into_inner());
        let mut mailbox = self
            .feedback
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(queued) = mailbox.pending.take() else {
            return false;
        };
        if queued.lease != *lease
            || !self.engine.is_local_stream_current(&lease)
            || !self.engine.is_video_feedback_current(&queued.envelope)
            || now
                .checked_duration_since(queued.envelope.feedback().observed_at)
                .is_none_or(|age| age > Duration::from_millis(750))
            || mailbox
                .last_consumed
                .as_ref()
                .is_some_and(|(previous, sequence)| {
                    *previous == queued.lease && *sequence >= queued.envelope.sequence()
                })
        {
            return false;
        }
        mailbox.last_consumed = Some((queued.lease, queued.envelope.sequence()));
        drop(mailbox);
        // The pipeline retains the actual target if an encoder rejects a change;
        // its telemetry reports the failure. Do not turn it into a capture stop.
        let _ = pipeline.apply_network_feedback_at(*queued.envelope.feedback(), now);
        true
    }
}

/// Every exit, including a cancelled task or panicking capture worker, revokes
/// its own lease. Revoking an old lease cannot affect a replacement share.
struct StopStreamOnDrop(Option<Arc<StreamPublication>>);

impl Drop for StopStreamOnDrop {
    fn drop(&mut self) {
        if let Some(publication) = &self.0 {
            publication.stop();
        }
    }
}

struct VideoPacketForwarder {
    sender: tokio::sync::mpsc::Sender<OutboundVideoFrame>,
    keyframe_requested: Arc<AtomicBool>,
    publication: Option<Arc<StreamPublication>>,
    worker: Option<tokio::task::JoinHandle<()>>,
}

impl VideoPacketForwarder {
    fn start(engine: Arc<LanVoxEngine>) -> Option<Self> {
        Self::start_for_source(engine, None)
    }

    fn start_for_source(
        engine: Arc<LanVoxEngine>,
        source: Option<Arc<MediaSendAuthority>>,
    ) -> Option<Self> {
        let _runtime = tokio::runtime::Handle::try_current().ok()?;
        let lease = engine.begin_local_stream();
        Self::start_reserved(engine, source, lease)
    }

    fn start_reserved(
        engine: Arc<LanVoxEngine>,
        source: Option<Arc<MediaSendAuthority>>,
        lease: Option<LocalStreamLease>,
    ) -> Option<Self> {
        // Synchronous embedders/tests still get local capture without a runtime.
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let keyframe_requested = Arc::new(AtomicBool::new(false));
        let publication = lease.map(|lease| {
            Arc::new(StreamPublication {
                engine: engine.clone(),
                lease: Mutex::new(lease),
                feedback: Mutex::new(NetworkFeedbackMailbox::default()),
                strict: Mutex::new(source.as_ref().map(|_| StrictPublicationState {
                    epoch: None,
                    child: None,
                    metadata: None,
                    terminal: false,
                })),
                source_authority: source,
                game: Mutex::default(),
                keyframe_requested: keyframe_requested.clone(),
            })
        });
        let (sender, mut receiver) =
            tokio::sync::mpsc::channel::<OutboundVideoFrame>(VIDEO_FORWARD_QUEUE_CAPACITY);
        let request = Arc::clone(&keyframe_requested);
        let worker_publication = publication.clone();
        let worker = runtime.spawn(async move {
            let _stop = StopStreamOnDrop(worker_publication.clone());
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            let mut last_recovery = None::<Instant>;
            let mut last_feedback = None::<Instant>;
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        if worker_publication.as_ref().is_some_and(|publication| !publication.is_current()) { break }
                        if let Some(publication) = &worker_publication {
                            if publication.expire_game_audio_transition() { publication.stop(); break; }
                        }
                        if tokio::time::timeout(Duration::from_millis(100), engine.take_video_keyframe_request()).await.unwrap_or(false) { request.store(true, Ordering::Relaxed); }
                        if last_feedback.is_none_or(|at| at.elapsed() >= Duration::from_millis(250)) {
                            if let Some(publication) = &worker_publication {
                                let _ = tokio::time::timeout(Duration::from_millis(100), publication.sample_feedback()).await;
                            }
                            last_feedback = Some(Instant::now());
                        }
                    }
                    frame = receiver.recv() => {
                        let Some(mut frame) = frame else { break };
                        let deliveries = if let Some(publication) = &worker_publication {
                            if !publication.is_current() { break }
                                let Some(permit) = publication.admit_game_frame(&mut frame) else {
                                    request.store(true, Ordering::Relaxed); continue;
                                };
                                tokio::time::timeout(Duration::from_millis(100), publication.engine.send_video_packets_for_stream(&permit, frame.packets)).await.unwrap_or(0)
                        } else { 0 };
                        if deliveries == 0
                            && last_recovery.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                    // No live transport must not strand a later peer on deltas.
                            request.store(true, Ordering::Relaxed);
                            last_recovery = Some(Instant::now());
                        }
                    }
                }
            }
        });
        Some(Self {
            sender,
            keyframe_requested,
            publication,
            worker: Some(worker),
        })
    }
}

impl VideoPacketForwarder {
    fn request_stop(&self) {
        if let Some(publication) = &self.publication {
            publication.stop();
        }
        // Abort is a request. Only a later await can establish task settlement.
        if let Some(worker) = &self.worker {
            worker.abort();
        }
    }
}

impl Drop for VideoPacketForwarder {
    fn drop(&mut self) {
        self.request_stop();
    }
}

/// Refragment one complete, ordered batch produced by our local pipeline. Keep a
/// separate packet sequence because smaller QUIC fragments change packet counts.
fn repacketize_video_frame(
    packets: Vec<VideoPacket>,
    packetizer: &mut VideoPacketizer,
) -> Result<Vec<VideoPacket>, VideoError> {
    let header = packets.first().ok_or(VideoError::EmptyFrame)?.header;
    let mut payload = Vec::with_capacity(packets.iter().map(|packet| packet.payload.len()).sum());
    for packet in packets {
        payload.extend_from_slice(&packet.payload);
    }
    packetizer.packetize(&EncodedVideoFrame {
        frame_id: header.frame_id,
        timestamp: header.timestamp,
        codec: VideoCodec::LanVoxScreen,
        keyframe: header.flags.is_key_frame(),
        payload,
    })
}

fn queue_video_frame(
    pipeline: &mut ScreenSharePipeline,
    packets: Vec<VideoPacket>,
    packetizer: &mut VideoPacketizer,
    sender: &tokio::sync::mpsc::Sender<OutboundVideoFrame>,
) {
    let info = pipeline.last_outbound_frame_info();
    let queued = repacketize_video_frame(packets, packetizer)
        .ok()
        .zip(info)
        .is_some_and(|(packets, info)| {
            sender
                .try_send(OutboundVideoFrame {
                    packets,
                    metadata: StreamMetadata {
                        stream_id: lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
                        codec: "lanvox-screen".into(),
                        width: info.width as u16,
                        height: info.height as u16,
                        fps: pipeline.telemetry().target_fps,
                        max_bitrate_kbps: pipeline.user_max_bitrate_kbps(),
                        has_game_audio: false,
                    },
                    first_frame_id: info.frame_id,
                    keyframe: info.keyframe,
                    capture_stamp: pipeline.last_outbound_capture_stamp(),
                })
                .is_ok()
        });
    if !queued {
        // Drop a whole excess/oversized frame, not individual fragments. The
        // next published frame must not reference an unsent codec frame.
        pipeline.request_keyframe();
    }
}

struct ScreenShareWorkerState {
    pipeline: ScreenSharePipeline,
    // Cache only the fitted frame. IPC clones the Arc and encodes outside locks.
    preview: Option<PreviewSnapshot>,
    terminal_error: Option<String>,
}

#[derive(Clone)]
struct PreviewSnapshot {
    frame: Arc<CapturedFrame>,
    stamp: Option<CaptureStamp>,
    fence: Option<MediaSendFence>,
}

impl PreviewSnapshot {
    fn is_current(&self) -> bool {
        (self.fence.is_none() || self.stamp.is_some())
            && self.stamp.as_ref().is_none_or(CaptureStamp::is_current)
            && self.fence.as_ref().is_none_or(MediaSendFence::is_current)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EncoderWorkerTerminal {
    Returned,
    CaughtPanic,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EncoderPresence {
    NotSpawned,
    Spawned,
}

struct ScreenShareStartFailure {
    error: String,
    session: Box<ScreenShareSession>,
}

struct ScreenShareSession {
    shared: Arc<Mutex<ScreenShareWorkerState>>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<EncoderWorkerTerminal>>,
    encoder_presence: EncoderPresence,
    forwarder: Option<VideoPacketForwarder>,
}

impl ScreenShareSession {
    fn start(
        pipeline: ScreenSharePipeline,
        forwarder: Option<VideoPacketForwarder>,
        packetizer: Arc<Mutex<VideoPacketizer>>,
    ) -> Result<(Self, VideoTelemetry), String> {
        Self::prepare_media_session(pipeline, forwarder)
            .spawn_preserving(packetizer)
            .map_err(|failure| {
                let ScreenShareStartFailure { error, session } = *failure;
                // Legacy synchronous wrapper retains its historical Drop stop.
                drop(session);
                error
            })
    }

    fn prepare_media_session(
        pipeline: ScreenSharePipeline,
        forwarder: Option<VideoPacketForwarder>,
    ) -> Self {
        Self {
            shared: Arc::new(Mutex::new(ScreenShareWorkerState {
                pipeline,
                preview: None,
                terminal_error: None,
            })),
            stop_flag: Arc::new(AtomicBool::new(false)),
            worker: None,
            encoder_presence: EncoderPresence::NotSpawned,
            forwarder,
        }
    }

    fn spawn_preserving(
        self,
        packetizer: Arc<Mutex<VideoPacketizer>>,
    ) -> Result<(Self, VideoTelemetry), Box<ScreenShareStartFailure>> {
        self.spawn_with(packetizer, |worker| {
            thread::Builder::new()
                .name("lanvox-screen-share".into())
                .spawn(worker)
        })
    }

    // The production caller uses the real Builder above. The internal seam
    // tests an actual spawn Err while retaining the exact original forwarder.
    fn spawn_with(
        mut self,
        packetizer: Arc<Mutex<VideoPacketizer>>,
        spawn: impl FnOnce(
            Box<dyn FnOnce() -> EncoderWorkerTerminal + Send>,
        ) -> std::io::Result<JoinHandle<EncoderWorkerTerminal>>,
    ) -> Result<(Self, VideoTelemetry), Box<ScreenShareStartFailure>> {
        if self.encoder_presence != EncoderPresence::NotSpawned || self.worker.is_some() {
            return Err(Box::new(ScreenShareStartFailure {
                error: "original encoder was already spawned".into(),
                session: Box::new(self),
            }));
        }
        let initial_telemetry = self.telemetry();
        let publication = self.forwarder.as_ref().and_then(|f| f.publication.clone());
        let outbound = self
            .forwarder
            .as_ref()
            .map(|f| (f.sender.clone(), Arc::clone(&f.keyframe_requested)));
        let shared = Arc::clone(&self.shared);
        let stop_flag = Arc::clone(&self.stop_flag);
        let spawned = spawn(Box::new(move || {
            let _stop = StopStreamOnDrop(publication.clone());
            let mut failed_since = None::<Instant>;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                while !stop_flag.load(Ordering::Relaxed) {
                    if publication
                        .as_ref()
                        .is_some_and(|publication| !publication.is_current())
                    {
                        break;
                    }
                    let delay = {
                        let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
                        let now = Instant::now();
                        if let Err(error) = shared.pipeline.check_capture_terminal() {
                            shared.terminal_error = Some(error.to_string());
                            break;
                        }
                        if let Some(publication) = &publication {
                            publication.apply_feedback(&mut shared.pipeline, now);
                        }
                        if outbound
                            .as_ref()
                            .is_some_and(|(_, request)| request.swap(false, Ordering::Relaxed))
                        {
                            shared.pipeline.request_keyframe();
                        }
                        let next = if outbound
                            .as_ref()
                            .is_some_and(|(sender, _)| sender.capacity() == 0)
                        {
                            // Advance pacing before expensive capture/encode when the
                            // bounded forwarding queue cannot accept a complete frame.
                            shared.pipeline.skip_outbound_frame_at(now);
                            Ok(None)
                        } else {
                            shared.pipeline.poll_outbound_at(now)
                        };
                        match next {
                            Ok(Some(packets)) => {
                                failed_since = None;
                                shared.preview = shared
                                    .pipeline
                                    .latest_preview_frame()
                                    .and_then(|frame| resize_rgba_to_fit(frame, 640, 360).ok())
                                    .map(|frame| PreviewSnapshot {
                                        frame: Arc::new(frame),
                                        stamp: shared.pipeline.latest_preview_capture_stamp(),
                                        fence: publication
                                            .as_ref()
                                            .and_then(|p| p.source_authority.as_ref())
                                            .map(|source| source.fence()),
                                    });
                                if let Some((sender, _)) = &outbound {
                                    // No runtime calls or transport waits on this OS thread.
                                    let mut packetizer =
                                        packetizer.lock().unwrap_or_else(|e| e.into_inner());
                                    queue_video_frame(
                                        &mut shared.pipeline,
                                        packets,
                                        &mut packetizer,
                                        sender,
                                    );
                                }
                            }
                            Ok(None) => {}
                            Err(error) => {
                                if matches!(error, VideoError::CaptureTerminated(_)) {
                                    shared.terminal_error = Some(error.to_string());
                                    break;
                                }
                                let first_failure = failed_since.get_or_insert_with(Instant::now);
                                if first_failure.elapsed() >= CAPTURE_ERROR_GRACE {
                                    shared.terminal_error = Some(error.to_string());
                                    break;
                                }
                            }
                        };
                        shared
                            .pipeline
                            .time_until_next_frame(Instant::now())
                            .min(Duration::from_millis(50))
                    };
                    // Never hold a mutex while waiting. Unpark makes stop
                    // immediate even at 1 FPS; the cap also bounds idle waits.
                    thread::park_timeout(delay);
                }
            }));
            if let Some(publication) = &publication {
                publication.stop();
            }
            let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
            let terminal = if result.is_err() {
                shared.terminal_error = Some("screen-share worker panicked".into());
                EncoderWorkerTerminal::CaughtPanic
            } else {
                EncoderWorkerTerminal::Returned
            };
            shared.pipeline.stop();
            shared.preview = None;
            terminal
        }));
        match spawned {
            Ok(worker) => {
                self.worker = Some(worker);
                self.encoder_presence = EncoderPresence::Spawned;
                Ok((self, initial_telemetry))
            }
            Err(error) => Err(Box::new(ScreenShareStartFailure {
                error: error.to_string(),
                session: Box::new(self),
            })),
        }
    }

    fn telemetry(&self) -> VideoTelemetry {
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let mut telemetry = shared.pipeline.telemetry();
        if let Some(error) = &shared.terminal_error {
            telemetry.last_error = Some(error.clone());
        }
        telemetry
    }

    fn preview_snapshot(&self, full_size: bool) -> Option<PreviewSnapshot> {
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = if full_size {
            PreviewSnapshot {
                frame: Arc::new(shared.pipeline.latest_preview_frame()?.clone()),
                stamp: shared.pipeline.latest_preview_capture_stamp(),
                fence: self
                    .forwarder
                    .as_ref()
                    .and_then(|forwarder| forwarder.publication.as_ref())
                    .and_then(|publication| publication.source_authority.as_ref())
                    .map(|source| source.fence()),
            }
        } else {
            shared.preview.clone()?
        };
        snapshot.is_current().then_some(snapshot)
    }

    fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(forwarder) = &self.forwarder {
            forwarder.request_stop();
        }
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }

    fn stop(&mut self) -> VideoTelemetry {
        self.request_stop();
        self.forwarder.take();
        // Join without holding shared: an in-flight capture must finish first.
        let panicked = self.worker.take().is_some_and(|worker| {
            matches!(
                worker.join(),
                Ok(EncoderWorkerTerminal::CaughtPanic) | Err(_)
            )
        });
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        shared.pipeline.stop();
        shared.preview = None;
        let mut telemetry = shared.pipeline.telemetry();
        if let Some(error) = &shared.terminal_error {
            telemetry.last_error = Some(error.clone());
        }
        if panicked {
            telemetry.last_error = Some("screen-share worker panicked".into());
        }
        telemetry
    }
}

impl Drop for ScreenShareSession {
    fn drop(&mut self) {
        // Once both original handles have been taken by retirement, Drop must
        // not lock the encoder's shared pipeline during runtime cancellation.
        // The retained path already requested stop; Drop never creates proof.
        if self.worker.is_some()
            || self
                .forwarder
                .as_ref()
                .is_some_and(|forwarder| forwarder.worker.is_some())
        {
            self.stop();
        }
    }
}

#[derive(Default)]
struct ScreenShareManager {
    descriptor_source: Option<CaptureSourceDescriptor>,
    descriptor_process: Option<lanvox_audio::LoopbackSelection>,
    session: Option<ScreenShareSession>,
    // QUIC recovery history is peer-scoped and outlives a capture session.
    // Keep the corresponding outbound sequence space across share restarts.
    forwarding_packetizer: Option<Arc<Mutex<VideoPacketizer>>>,
    frame_timeline: FrameTimeline,
    owner: Option<lanvox_video::WgcCaptureOwner>,
    android_operation: Option<String>,
    #[cfg(target_os = "linux")]
    linux_operation: Option<u64>,
    gate: Option<CaptureGate>,
    source_authority: Option<Arc<MediaSendAuthority>>,
    last_telemetry: VideoTelemetry,
}

fn prepare_screen_pipeline(
    descriptor: &CaptureSourceDescriptor,
    capturer: Box<dyn FrameCapturer>,
    config: VideoEncoderConfig,
    gate: Option<&CaptureGate>,
    frame_timeline: FrameTimeline,
) -> Result<ScreenSharePipeline, String> {
    let software_h264 = config.preferred_codecs.contains(&VideoCodec::H264);
    let mut pipeline = if config.preferred_codecs.contains(&VideoCodec::H264) {
        let encoder = lanvox_video::h264::H264ScreenEncoder::new(&config)
            .map_err(|e| e.to_string())?
            .with_frame_timeline(frame_timeline.clone());
        ScreenSharePipeline::with_components(
            capturer,
            Box::new(encoder),
            Box::new(lanvox_video::LanVoxScreenCodec::new()),
            config,
            lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
        )
    } else {
        ScreenSharePipeline::with_components(
            capturer,
            Box::new(lanvox_video::LanVoxScreenCodec::new().with_frame_timeline(frame_timeline)),
            Box::new(lanvox_video::LanVoxScreenCodec::new()),
            config,
            lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
        )
    }
    .map_err(|e| e.to_string())?;
    if software_h264 {
        pipeline.set_codec_backends("software_openh264", "software_lanvox_screen_h264");
    }
    pipeline
        .set_max_payload_bytes(QUIC_VIDEO_MAX_PAYLOAD_BYTES)
        .map_err(|e| e.to_string())?;
    pipeline.set_source(descriptor);
    static SOURCE_GENERATION: AtomicU64 = AtomicU64::new(1);
    let generation = SOURCE_GENERATION
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
            old.checked_add(1)
        })
        .map_err(|_| "capture presentation generation exhausted".to_string())?;
    pipeline.set_capture_identity(
        if descriptor.kind == CaptureSourceKind::LinuxPortal {
            "linux_portal_pipewire_cpu"
        } else if descriptor.kind == CaptureSourceKind::AndroidProjection {
            "android_mediaprojection_cpu"
        } else if gate.is_some() {
            "wgc_cpu"
        } else {
            match descriptor.kind {
                CaptureSourceKind::Monitor => "desktop_compatible",
                CaptureSourceKind::Window => "synthetic",
                CaptureSourceKind::AndroidProjection => "android_mediaprojection_cpu",
                CaptureSourceKind::LinuxPortal => "linux_portal_pipewire_cpu",
            }
        },
        generation.to_string(),
    );
    if let Some(gate) = gate {
        pipeline.set_capture_gate(gate.clone(), true);
    }
    Ok(pipeline)
}

impl ScreenShareManager {
    fn forwarding_packetizer(&mut self) -> Result<Arc<Mutex<VideoPacketizer>>, String> {
        if let Some(packetizer) = &self.forwarding_packetizer {
            return Ok(Arc::clone(packetizer));
        }
        let packetizer = Arc::new(Mutex::new(
            VideoPacketizer::with_max_payload_bytes(
                lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
                QUIC_VIDEO_MAX_PAYLOAD_BYTES,
            )
            .map_err(|e| e.to_string())?,
        ));
        self.forwarding_packetizer = Some(Arc::clone(&packetizer));
        Ok(packetizer)
    }

    /// Shared production/test injection point; always joins the previous worker.
    fn start_with_capturer(
        &mut self,
        descriptor: &CaptureSourceDescriptor,
        capturer: Box<dyn FrameCapturer>,
        config: VideoEncoderConfig,
        forwarder: Option<VideoPacketForwarder>,
    ) -> Result<VideoTelemetry, String> {
        self.stop();
        if self.owner.is_some() || self.android_operation.is_some() {
            return Err("previous capture owner cleanup is unconfirmed".into());
        }
        #[cfg(target_os = "linux")]
        if self.linux_operation.is_some() {
            return Err("previous capture owner cleanup is unconfirmed".into());
        }
        self.start_prepared(descriptor, capturer, config, forwarder)
    }

    fn start_prepared(
        &mut self,
        descriptor: &CaptureSourceDescriptor,
        capturer: Box<dyn FrameCapturer>,
        config: VideoEncoderConfig,
        forwarder: Option<VideoPacketForwarder>,
    ) -> Result<VideoTelemetry, String> {
        let frame_timeline = forwarder
            .as_ref()
            .and_then(|forwarder| forwarder.publication.as_ref())
            .map(|publication| publication.frame_timeline())
            .unwrap_or_else(|| self.frame_timeline.clone());
        let mut pipeline = prepare_screen_pipeline(
            descriptor,
            capturer,
            config,
            self.gate.as_ref(),
            frame_timeline,
        )?;
        let packetizer = self.forwarding_packetizer()?;
        pipeline.start();
        let (session, telemetry) = ScreenShareSession::start(pipeline, forwarder, packetizer)?;
        self.session = Some(session);
        self.descriptor_source = Some(descriptor.clone());
        Ok(telemetry)
    }

    fn stop(&mut self) -> VideoTelemetry {
        #[cfg(target_os = "linux")]
        if self.linux_operation.is_some() {
            let mut telemetry = self.last_telemetry.clone();
            telemetry.active = false;
            telemetry.preview_valid = false;
            telemetry.capture_cleanup_confirmed = false;
            return telemetry;
        }
        self.descriptor_source = None;
        self.descriptor_process = None;
        if let Some(source) = &self.source_authority {
            source.revoke();
        }
        if let Some(gate) = &self.gate {
            gate.cancel();
        }
        let mut telemetry = self
            .session
            .take()
            .map(|mut session| session.stop())
            .unwrap_or_else(|| self.last_telemetry.clone());
        if let Some(owner) = self.owner.as_mut() {
            if owner.join_timeout(Duration::from_millis(500)) {
                self.owner.take();
            }
        }
        telemetry.capture_cleanup_confirmed =
            self.owner.is_none() && self.android_operation.is_none();
        telemetry.active = false;
        telemetry.preview_valid = false;
        telemetry.capture_state = if telemetry.last_error.is_some() {
            "failed"
        } else {
            "stopped"
        }
        .into();
        self.last_telemetry = telemetry.clone();
        if self.owner.is_none() {
            self.gate = None;
            self.source_authority = None;
        }
        telemetry
    }

    fn telemetry(&self) -> VideoTelemetry {
        let mut telemetry = self
            .session
            .as_ref()
            .map(ScreenShareSession::telemetry)
            .unwrap_or_else(|| self.last_telemetry.clone());
        #[cfg(target_os = "linux")]
        if self.linux_operation.is_some() {
            telemetry.capture_cleanup_confirmed = false;
            return telemetry;
        }
        telemetry.capture_cleanup_confirmed = self.session.is_none()
            && self.owner.as_ref().is_none_or(|owner| owner.is_finished())
            && self.android_operation.is_none();
        telemetry
    }

    fn preview_snapshot(&self, full_size: bool) -> Option<PreviewSnapshot> {
        self.session.as_ref()?.preview_snapshot(full_size)
    }
}

struct AppState {
    engine: Arc<LanVoxEngine>,
    ptt: Arc<global_ptt::GlobalPttManager>,
    game_audio: Arc<game_audio_client::GameAudioManager>,
    overlay: Arc<game_overlay::OverlayManager>,
    screen_share: Arc<Mutex<ScreenShareManager>>,
    #[cfg_attr(all(test, not(target_os = "android")), allow(dead_code))]
    #[cfg(any(target_os = "android", test))]
    android_share: Arc<android_screen_share::AndroidScreenShareManager>,
    #[cfg(target_os = "linux")]
    linux_share: Arc<linux_child_lifetime::LinuxScreenShareManager>,
    #[cfg(windows)]
    native_viewer: Arc<native_viewer::NativeViewerManager>,
    #[cfg(target_os = "android")]
    mobile_voice: Mutex<Option<Arc<mobile_voice::MobileVoiceSupervisor>>>,
}

impl Default for AppState {
    fn default() -> Self {
        let engine = Arc::new(LanVoxEngine::default());
        engine.initialize_ptt_closed();
        let screen_share = Arc::default();
        let game_audio =
            game_audio_client::GameAudioManager::new(engine.clone(), Arc::clone(&screen_share));
        Self {
            ptt: global_ptt::GlobalPttManager::new(Arc::clone(&engine)),
            overlay: game_overlay::OverlayManager::new(Arc::clone(&engine)),
            game_audio,
            #[cfg(any(target_os = "android", test))]
            android_share: android_screen_share::AndroidScreenShareManager::new(
                engine.clone(),
                screen_share.clone(),
            ),
            #[cfg(target_os = "linux")]
            linux_share: linux_child_lifetime::LinuxScreenShareManager::new(
                engine.clone(),
                screen_share.clone(),
            ),
            engine,
            screen_share,
            #[cfg(windows)]
            native_viewer: Arc::default(),
            #[cfg(target_os = "android")]
            mobile_voice: Mutex::default(),
        }
    }
}

fn normalize_audio_device_id(device_id: Option<String>) -> Option<String> {
    device_id.filter(|id| !id.is_empty() && id != "default")
}

fn parse_voice_announcements(
    announcements: Vec<serde_json::Value>,
) -> Vec<lanvox_core::VoicePeerAnnouncement> {
    announcements
        .into_iter()
        .filter_map(|announcement| serde_json::from_value(announcement).ok())
        .collect()
}

impl AppState {
    // Own the engine in each future: Tauri's non-Result async replies cannot
    // retain a borrowed State guard (tauri-apps/tauri#2533).
    fn probe_ipv6_capabilities(
        &self,
    ) -> impl Future<Output = lanvox_core::Ipv6Capabilities> + Send + 'static {
        let engine = Arc::clone(&self.engine);
        async move { engine.probe_ipv6_capabilities().await }
    }

    fn get_ipv6_assist_status(
        &self,
    ) -> impl Future<Output = lanvox_core::Ipv6AssistStatus> + Send + 'static {
        let engine = Arc::clone(&self.engine);
        async move { engine.ipv6_assist_status().await }
    }

    fn set_ipv6_assist_enabled(
        &self,
        enabled: bool,
    ) -> impl Future<Output = lanvox_core::Ipv6AssistStatus> + Send + 'static {
        let engine = Arc::clone(&self.engine);
        async move { engine.set_ipv6_assist_enabled(enabled).await }
    }

    fn get_local_voice_announcement(
        &self,
    ) -> impl Future<Output = Option<serde_json::Value>> + Send + 'static {
        let engine = Arc::clone(&self.engine);
        async move {
            engine
                .local_voice_announcement()
                .await
                .and_then(|announcement| serde_json::to_value(announcement).ok())
        }
    }

    fn register_remote_voice_announcements(
        &self,
        announcements: Vec<serde_json::Value>,
    ) -> impl Future<Output = usize> + Send + 'static {
        let engine = Arc::clone(&self.engine);
        async move {
            engine
                .register_remote_voice_announcements(parse_voice_announcements(announcements))
                .await
        }
    }

    fn list_remote_video_peers(
        &self,
    ) -> impl Future<Output = Vec<lanvox_core::RemotePeerVideoStats>> + Send + 'static {
        let engine = Arc::clone(&self.engine);
        async move { engine.list_remote_video_peers().await }
    }

    fn get_remote_video_preview(
        &self,
        peer_id: String,
    ) -> impl Future<Output = Option<VideoPreviewFrameDto>> + Send + 'static {
        let engine = Arc::clone(&self.engine);
        async move {
            let frame = engine.remote_video_preview(&peer_id).await?;
            let fitted = resize_rgba_to_fit(&frame, 640, 360).ok()?;
            VideoPreviewFrameDto::compressed(&fitted)
        }
    }

    fn start_screen_share(
        &self,
        source_id: &str,
        max_width: u16,
        max_height: u16,
        target_fps: u8,
    ) -> Result<VideoTelemetry, String> {
        // Serialize the whole replacement, including lookup/capturer failures,
        // so concurrent starts cannot leave an older worker running.
        self.game_audio.revoke();
        let mut manager = self.screen_share.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(target_os = "linux")]
        if manager.linux_operation.is_some() {
            return Err("cleanup_unconfirmed".into());
        }
        if manager.android_operation.is_some() {
            return Err("previous capture owner cleanup is unconfirmed".into());
        }
        manager.stop();
        if manager.owner.is_some() || manager.android_operation.is_some() {
            return Err(
                "previous capture owner cleanup is unconfirmed; retry stop before starting".into(),
            );
        }
        let descriptor = lanvox_video::list_capture_sources()
            .into_iter()
            .find(|source| source.id == source_id)
            .ok_or_else(|| format!("capture source not found: {source_id}"))?;
        let config = screen_share_encoder_config(max_width, max_height, target_fps);
        if descriptor.kind == CaptureSourceKind::Window {
            let (proxy, gate, owner) = lanvox_video::prepare_wgc_capture(
                &descriptor,
                lanvox_video::WgcCaptureOptions {
                    max_output: CaptureSize {
                        width: u32::from(config.width),
                        height: u32::from(config.height),
                    },
                    max_native_pixels: lanvox_video::MAX_FRAME_PIXELS,
                },
            )
            .map_err(|e| e.to_string())?;
            // Bind audio to the identity retained by this actual WGC owner,
            // rather than independently resolving a possibly reused HWND.
            let process_pin = owner.window_process_identity().and_then(|identity| {
                lanvox_audio::LoopbackSelection::from_window_matching(
                    identity.hwnd(),
                    identity.process_id(),
                    identity.thread_id(),
                    identity.creation_time(),
                )
                .ok()
            });
            let slot = proxy.slot_handle();
            let source = Arc::new(MediaSendAuthority::new());
            let forwarder = VideoPacketForwarder::start_for_source(
                Arc::clone(&self.engine),
                Some(source.clone()),
            );
            let publication = forwarder
                .as_ref()
                .and_then(|forwarder| forwarder.publication.as_ref())
                .map(Arc::downgrade);
            let worker_wake = Arc::new(Mutex::new(None));
            install_source_observer(
                &gate,
                source.clone(),
                publication,
                Arc::new(move || slot.clear()),
                worker_wake.clone(),
            )
            .map_err(|e| e.to_string())?;
            manager.owner = Some(owner);
            manager.gate = Some(gate);
            manager.source_authority = Some(source);
            if let Err(error) =
                manager.start_prepared(&descriptor, Box::new(proxy), config, forwarder)
            {
                manager.stop();
                return Err(error);
            }
            if let Some(worker) = manager
                .session
                .as_ref()
                .and_then(|session| session.worker.as_ref())
            {
                *worker_wake.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(worker.thread().clone());
            }
            if let Err(error) = manager.owner.as_ref().expect("stored capture owner").arm() {
                manager.stop();
                return Err(error.to_string());
            }
            manager.descriptor_process = process_pin;
            return Ok(manager.telemetry());
        }
        let capturer = WindowsFrameCapturer::new(
            descriptor.source.clone(),
            u32::from(config.width),
            u32::from(config.height),
        )
        .map_err(|e| e.to_string())?;
        manager.start_with_capturer(
            &descriptor,
            Box::new(capturer),
            config,
            VideoPacketForwarder::start(Arc::clone(&self.engine)),
        )
    }

    fn stop_screen_share(&self) -> VideoTelemetry {
        #[cfg(target_os = "linux")]
        self.linux_share.request_stop_current();
        self.game_audio.revoke();
        self.screen_share
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop()
    }

    fn get_video_telemetry(&self) -> VideoTelemetry {
        self.screen_share
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .telemetry()
    }

    fn get_video_preview_frame(&self) -> Option<VideoPreviewFrameDto> {
        let snapshot = self
            .screen_share
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .preview_snapshot(false)?;
        let result = VideoPreviewFrameDto::compressed(&snapshot.frame);
        snapshot.is_current().then_some(result).flatten()
    }

    fn set_audio_dsp_options(&self, agc_enabled: bool, dtx_enabled: bool) {
        self.engine.set_audio_dsp_options(agc_enabled, dtx_enabled);
    }

    fn select_audio_devices(
        &self,
        input_device_id: Option<String>,
        output_device_id: Option<String>,
    ) {
        self.overlay.revoke("voice_changed");
        self.game_audio.revoke();
        self.engine.select_audio_devices(
            normalize_audio_device_id(input_device_id),
            normalize_audio_device_id(output_device_id),
        );
    }

    fn set_input_gain(&self, gain_percent: u16) -> u16 {
        let applied = gain_percent.min(200);
        self.engine.set_input_gain(applied);
        applied
    }

    fn set_peer_volume(&self, peer_id: &str, volume_percent: u16) -> u16 {
        let applied = volume_percent.min(200);
        self.engine.set_peer_volume(peer_id, applied);
        applied
    }
}

#[tauri::command]
async fn create_room(
    state: State<'_, AppState>,
    room_name: String,
    mode: NetworkMode,
    display_name: String,
    bootstrap_peers: Vec<String>,
    sfu_addr: Option<String>,
) -> Result<RoomSnapshotDto, String> {
    state.overlay.revoke("room_changed");
    state.game_audio.revoke();
    #[cfg(target_os = "android")]
    let _transition = state
        .mobile_voice
        .lock()
        .unwrap()
        .clone()
        .map(|voice| voice.transition());
    state
        .engine
        .create_room(room_name, mode, display_name, bootstrap_peers, sfu_addr)
        .await
        .map(RoomSnapshotDto::from)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn join_room(
    state: State<'_, AppState>,
    ticket_uri: String,
    display_name: String,
    extra_bootstrap_peers: Option<Vec<String>>,
    configured_bootstrap_peers: Option<Vec<String>>,
    host_invite: Option<bool>,
) -> Result<RoomSnapshotDto, String> {
    state.overlay.revoke("room_changed");
    state.game_audio.revoke();
    #[cfg(target_os = "android")]
    let _transition = state
        .mobile_voice
        .lock()
        .unwrap()
        .clone()
        .map(|voice| voice.transition());
    state
        .engine
        .join_room_with_bootstrap_sources(
            &ticket_uri,
            &display_name,
            configured_bootstrap_peers.unwrap_or_default(),
            extra_bootstrap_peers.unwrap_or_default(),
            host_invite.unwrap_or_default(),
        )
        .await
        .map(RoomSnapshotDto::from)
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn probe_ipv6_capabilities(
    state: State<'_, AppState>,
) -> impl Future<Output = lanvox_core::Ipv6Capabilities> + Send + 'static {
    state.probe_ipv6_capabilities()
}

#[tauri::command(async)]
fn get_ipv6_assist_status(
    state: State<'_, AppState>,
) -> impl Future<Output = lanvox_core::Ipv6AssistStatus> + Send + 'static {
    state.get_ipv6_assist_status()
}

#[tauri::command(async)]
fn set_ipv6_assist_enabled(
    state: State<'_, AppState>,
    enabled: bool,
) -> impl Future<Output = lanvox_core::Ipv6AssistStatus> + Send + 'static {
    state.set_ipv6_assist_enabled(enabled)
}

#[tauri::command(async)]
fn get_local_voice_announcement(
    state: State<'_, AppState>,
) -> impl Future<Output = Option<serde_json::Value>> + Send + 'static {
    state.get_local_voice_announcement()
}

#[tauri::command(async)]
fn register_remote_voice_announcements(
    state: State<'_, AppState>,
    announcements: Vec<serde_json::Value>,
) -> impl Future<Output = usize> + Send + 'static {
    state.register_remote_voice_announcements(announcements)
}

#[tauri::command(async)]
fn list_remote_video_peers(
    state: State<'_, AppState>,
) -> impl Future<Output = Vec<lanvox_core::RemotePeerVideoStats>> + Send + 'static {
    state.list_remote_video_peers()
}

#[tauri::command(async)]
fn get_remote_video_preview(
    state: State<'_, AppState>,
    peer_id: String,
) -> impl Future<Output = Option<VideoPreviewFrameDto>> + Send + 'static {
    state.get_remote_video_preview(peer_id)
}

#[tauri::command]
async fn leave_room(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<RoomSnapshotDto, String> {
    state.overlay.revoke("room_changed");
    let _ = &app;
    #[cfg(target_os = "android")]
    let _transition = state
        .mobile_voice
        .lock()
        .unwrap()
        .clone()
        .map(|voice| voice.transition());
    state.stop_screen_share();
    state.engine.leave_room().await.map_err(|e| e.to_string())?;
    Ok(RoomSnapshotDto::from(state.engine.snapshot()))
}

#[tauri::command]
async fn start_room_voice(
    _app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.overlay.revoke("voice_changed");
    state.game_audio.revoke();
    #[cfg(target_os = "android")]
    {
        let generation = state.engine.room_generation().ok_or("voice_not_in_room")?;
        let supervisor = state
            .mobile_voice
            .lock()
            .unwrap()
            .clone()
            .ok_or("voice_unavailable")?;
        supervisor.start(generation).await
    }
    #[cfg(not(target_os = "android"))]
    {
        state
            .engine
            .start_room_voice(lanvox_core::VoiceSessionConfig {
                devices: Some(Default::default()),
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())
    }
}

#[tauri::command]
fn get_room_voice_status(state: State<'_, AppState>) -> Option<lanvox_core::RoomVoiceStatus> {
    #[cfg(target_os = "android")]
    {
        state.engine.room_voice_status()
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = state;
        None
    }
}
#[tauri::command]
fn get_room_snapshot(state: State<'_, AppState>) -> RoomSnapshotDto {
    RoomSnapshotDto::from(state.engine.snapshot())
}

#[tauri::command]
fn update_audio_state(
    state: State<'_, AppState>,
    muted: bool,
    deafened: bool,
    noise_suppression: NoiseSuppressionMode,
) -> RoomSnapshotDto {
    RoomSnapshotDto::from(
        state
            .engine
            .update_audio_state(muted, deafened, noise_suppression),
    )
}

#[tauri::command]
async fn configure_ptt(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    config: global_ptt::PttConfig,
) -> Result<global_ptt::PttStatusDto, String> {
    credential_vault::authorize_main_window(&window).map_err(|_| "ptt_unavailable".to_string())?;
    let manager = Arc::clone(&state.ptt);
    manager.configure(config).await
}

#[tauri::command]
fn get_ptt_status(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<global_ptt::PttStatusDto, String> {
    credential_vault::authorize_main_window(&window).map_err(|_| "ptt_unavailable".to_string())?;
    Ok(state.ptt.status())
}

#[tauri::command]
fn list_audio_devices(state: State<'_, AppState>) -> Vec<AudioDeviceInfo> {
    state.engine.list_audio_devices()
}

#[tauri::command]
fn set_audio_dsp_options(state: State<'_, AppState>, agc_enabled: bool, dtx_enabled: bool) {
    state.set_audio_dsp_options(agc_enabled, dtx_enabled);
}

#[tauri::command]
fn select_audio_devices(
    state: State<'_, AppState>,
    input_device_id: Option<String>,
    output_device_id: Option<String>,
) {
    state.select_audio_devices(input_device_id, output_device_id);
}

#[tauri::command]
fn list_capture_sources() -> Vec<lanvox_video::CaptureSourceDescriptor> {
    lanvox_video::list_capture_sources()
}

#[tauri::command]
fn probe_video_capabilities() -> lanvox_video::VideoCapabilities {
    lanvox_video::probe_video_capabilities()
}

#[tauri::command]
fn set_input_gain(state: State<'_, AppState>, gain_percent: u16) -> u16 {
    state.set_input_gain(gain_percent)
}

#[tauri::command]
fn set_peer_volume(state: State<'_, AppState>, peer_id: String, volume_percent: u16) -> u16 {
    state.set_peer_volume(&peer_id, volume_percent)
}

#[tauri::command]
fn get_audio_telemetry(state: State<'_, AppState>) -> AudioTelemetry {
    state.engine.audio_telemetry()
}

#[tauri::command]
async fn get_voice_codec_status(
    state: State<'_, AppState>,
) -> Result<Vec<lanvox_core::VoiceCodecStatus>, String> {
    Ok(state.engine.voice_codec_status().await)
}

#[tauri::command]
async fn start_screen_share(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    source_id: String,
    max_width: u16,
    max_height: u16,
    target_fps: u8,
) -> Result<VideoTelemetry, String> {
    credential_vault::authorize_main_window(&window)
        .map_err(|_| "capture_unavailable".to_string())?;
    state.start_screen_share(&source_id, max_width, max_height, target_fps)
}

#[tauri::command]
fn get_linux_screen_share_status(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<linux_screen_share_contract::Status, String> {
    credential_vault::authorize_main_window(&window).map_err(|_| "capture_unavailable")?;
    #[cfg(target_os = "linux")]
    return Ok(state.linux_share.status());
    #[cfg(not(target_os = "linux"))]
    {
        let _ = state;
        Ok(linux_screen_share_contract::Status::unsupported())
    }
}

#[tauri::command]
fn start_linux_screen_share(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    config: linux_screen_share_contract::StartConfig,
) -> Result<linux_screen_share_contract::Status, String> {
    credential_vault::authorize_main_window(&window).map_err(|_| "capture_unavailable")?;
    if !config.validate() {
        return Err("invalid_config".into());
    }
    #[cfg(target_os = "linux")]
    return state.linux_share.start(window, config);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = state;
        Err("unsupported_platform".into())
    }
}

#[tauri::command]
fn stop_linux_screen_share(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    operation_id: String,
    instance_id: String,
) -> Result<linux_screen_share_contract::Status, String> {
    credential_vault::authorize_main_window(&window).map_err(|_| "capture_unavailable")?;
    #[cfg(target_os = "linux")]
    return state.linux_share.stop(&instance_id, &operation_id);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (state, operation_id, instance_id);
        Ok(linux_screen_share_contract::Status::unsupported())
    }
}

#[tauri::command]
fn get_android_screen_share_status(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<android_screen_share::AndroidScreenShareStatus, String> {
    credential_vault::authorize_main_window(&window).map_err(|_| "projection_unavailable")?;
    #[cfg(target_os = "android")]
    return Ok(state.android_share.status());
    #[cfg(not(target_os = "android"))]
    {
        let _ = state;
        Ok(android_screen_share::AndroidScreenShareStatus::unsupported())
    }
}

#[tauri::command]
fn start_android_screen_share(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    config: android_screen_share::AndroidScreenShareConfig,
) -> Result<android_screen_share::AndroidScreenShareStatus, String> {
    credential_vault::authorize_main_window(&window).map_err(|_| "projection_unavailable")?;
    #[cfg(target_os = "android")]
    return state.android_share.start(config);
    #[cfg(not(target_os = "android"))]
    {
        let _ = (state, config);
        Err("unsupported_platform".into())
    }
}

#[tauri::command]
fn stop_android_screen_share(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    operation_id: String,
) -> Result<android_screen_share::AndroidScreenShareStatus, String> {
    credential_vault::authorize_main_window(&window).map_err(|_| "projection_unavailable")?;
    #[cfg(target_os = "android")]
    return Ok(state.android_share.stop(&operation_id));
    #[cfg(not(target_os = "android"))]
    {
        let _ = (state, operation_id);
        Ok(android_screen_share::AndroidScreenShareStatus::unsupported())
    }
}

#[tauri::command]
fn stop_screen_share(state: State<'_, AppState>) -> VideoTelemetry {
    state.stop_screen_share()
}

#[tauri::command]
fn get_video_telemetry(state: State<'_, AppState>) -> VideoTelemetry {
    state.get_video_telemetry()
}

#[tauri::command]
fn get_video_preview_frame(state: State<'_, AppState>) -> Option<VideoPreviewFrameDto> {
    state.get_video_preview_frame()
}

fn fit_viewer_frame(
    frame: &CapturedFrame,
    max_width: u32,
    max_height: u32,
) -> Option<VideoPreviewFrameDto> {
    let fitted = resize_rgba_to_fit(
        frame,
        max_width.clamp(320, 1920),
        max_height.clamp(180, 1080),
    )
    .ok()?;
    VideoPreviewFrameDto::compressed(&fitted)
}

/// Viewer resolution follows its surface instead of enlarging a 360p thumbnail.
/// The timestamp gate also avoids JPEG work and IPC transfer for repeated polls.
#[tauri::command(async)]
fn get_video_viewer_frame(
    state: State<'_, AppState>,
    peer_id: Option<String>,
    max_width: u32,
    max_height: u32,
    last_timestamp_us: Option<u64>,
) -> impl Future<Output = Option<VideoPreviewFrameDto>> + Send + 'static {
    let engine = Arc::clone(&state.engine);
    let local_frame = if peer_id.is_none() {
        (|| {
            let manager = state.screen_share.lock().unwrap_or_else(|e| e.into_inner());
            let session = manager.session.as_ref()?;
            let snapshot = session.preview_snapshot(true)?;
            if Some(snapshot.frame.timestamp_us) == last_timestamp_us {
                return None;
            }
            Some(snapshot)
        })()
    } else {
        None
    };
    async move {
        let snapshot = if let Some(peer_id) = peer_id {
            let frame = engine.remote_video_preview(&peer_id).await?;
            if Some(frame.timestamp_us) == last_timestamp_us {
                return None;
            }
            PreviewSnapshot {
                frame: Arc::new(frame),
                stamp: None,
                fence: None,
            }
        } else {
            local_frame?
        };
        let verify = snapshot.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            if !snapshot.is_current() {
                return None;
            }
            let result = fit_viewer_frame(&snapshot.frame, max_width, max_height);
            snapshot.is_current().then_some(result).flatten()
        })
        .await
        .ok()
        .flatten();
        verify.is_current().then_some(result).flatten()
    }
}

#[cfg(windows)]
#[tauri::command]
async fn native_viewer_start(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    source: String,
    layout: lanvox_video::NativeSurfaceLayout,
) -> Result<native_viewer::NativeViewerStatus, String> {
    let label = window.label().to_string();
    if label != "screen-viewer" {
        return Err("native viewer is restricted to screen-viewer".into());
    }
    let parent = window.hwnd().map_err(|error| error.to_string())?.0 as isize;
    let manager = Arc::clone(&state.native_viewer);
    let engine = Arc::clone(&state.engine);
    let screen = Arc::clone(&state.screen_share);
    let runtime = tokio::runtime::Handle::current();
    let loader: native_viewer::FrameLoader = Box::new(move |source, last| {
        if source == "local" {
            let manager = screen.lock().unwrap_or_else(|error| error.into_inner());
            let Some(session) = manager.session.as_ref() else {
                return Ok(native_viewer::FrameLoad::Invalidated);
            };
            let Some(snapshot) = session.preview_snapshot(true) else {
                return Ok(native_viewer::FrameLoad::Invalidated);
            };
            Ok(if Some(snapshot.frame.timestamp_us) == last {
                native_viewer::FrameLoad::Pending
            } else {
                native_viewer::FrameLoad::Frame(snapshot)
            })
        } else {
            let frame = runtime
                .block_on(async {
                    tokio::time::timeout(
                        Duration::from_secs(1),
                        engine.remote_video_preview(source),
                    )
                    .await
                })
                .map_err(|_| "remote viewer frame lookup timed out".to_string())?;
            Ok(
                match frame.filter(|frame| Some(frame.timestamp_us) != last) {
                    Some(frame) => native_viewer::FrameLoad::Frame(PreviewSnapshot {
                        frame: Arc::new(frame),
                        stamp: None,
                        fence: None,
                    }),
                    None => native_viewer::FrameLoad::Pending,
                },
            )
        }
    });
    tauri::async_runtime::spawn_blocking(move || {
        manager.start(&label, parent, source, layout, loader)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(windows)]
#[tauri::command]
async fn native_viewer_update(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    source: String,
    layout: lanvox_video::NativeSurfaceLayout,
) -> Result<native_viewer::NativeViewerStatus, String> {
    let label = window.label().to_string();
    let manager = Arc::clone(&state.native_viewer);
    tauri::async_runtime::spawn_blocking(move || manager.update(&label, source, layout))
        .await
        .map_err(|error| error.to_string())?
}

#[cfg(windows)]
#[tauri::command]
async fn native_viewer_stop(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let manager = Arc::clone(&state.native_viewer);
    tauri::async_runtime::spawn_blocking(move || manager.stop(&label))
        .await
        .map_err(|error| error.to_string())?
}

#[cfg(windows)]
#[tauri::command]
async fn native_viewer_status(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<native_viewer::NativeViewerStatus>, String> {
    let label = window.label().to_string();
    let manager = Arc::clone(&state.native_viewer);
    tauri::async_runtime::spawn_blocking(move || manager.status(&label))
        .await
        .map_err(|error| error.to_string())?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let engine = Arc::new(LanVoxEngine::default());
    // Preferences live in the WebView cache. Keep native transmission closed
    // until the first validated configuration arrives, including during startup.
    engine.initialize_ptt_closed();
    let ptt = global_ptt::GlobalPttManager::new(Arc::clone(&engine));
    let screen_share = Arc::default();
    let game_audio =
        game_audio_client::GameAudioManager::new(engine.clone(), Arc::clone(&screen_share));
    let overlay = game_overlay::OverlayManager::new(engine.clone());
    let weak_game_audio = Arc::downgrade(&game_audio);
    let weak_overlay = Arc::downgrade(&overlay);
    if let Ok(gate) = ptt.install_lifecycle_observer(Arc::new(move || {
        if let Some(overlay) = weak_overlay.upgrade() {
            overlay.revoke("lifecycle_unavailable");
        }
        if let Some(game_audio) = weak_game_audio.upgrade() {
            game_audio.revoke();
        }
    })) {
        overlay.set_lifecycle_gate(gate.clone());
        game_audio.set_lifecycle_gate(gate);
    }
    #[cfg(windows)]
    let ptt_exit_state = Arc::new(std::sync::atomic::AtomicU8::new(0));

    let builder = tauri::Builder::default();
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let builder = builder.plugin(
        tauri_plugin_window_state::Builder::default()
            .with_state_flags(
                tauri_plugin_window_state::StateFlags::SIZE
                    | tauri_plugin_window_state::StateFlags::POSITION
                    | tauri_plugin_window_state::StateFlags::MAXIMIZED,
            )
            .build(),
    );

    builder
        .plugin(mobile::init())
        .manage(AppState {
            engine: engine.clone(),
            ptt,
            game_audio,
            overlay,
            #[cfg(any(target_os = "android", test))]
            android_share: android_screen_share::AndroidScreenShareManager::new(
                engine.clone(),
                screen_share.clone(),
            ),
            #[cfg(target_os = "linux")]
            linux_share: linux_child_lifetime::LinuxScreenShareManager::new(
                engine.clone(),
                screen_share.clone(),
            ),
            screen_share,
            #[cfg(windows)]
            native_viewer: Arc::default(),
            #[cfg(target_os = "android")]
            mobile_voice: Mutex::default(),
        })
        .setup(move |app| {
            credential_vault::init(app.handle());
            #[cfg(target_os = "android")]
            {
                *app.state::<AppState>().mobile_voice.lock().unwrap() =
                    Some(mobile::voice_supervisor(app.handle(), engine.clone()));
                mobile::setup_projection(
                    app.handle(),
                    app.state::<AppState>().android_share.clone(),
                );
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let Some(window) = app.get_webview_window("main") {
                // First launch fills the current display's work area. Afterwards the
                // window-state plugin restores the last normal/maximized geometry.
                let saved_main = app
                    .path()
                    .app_config_dir()
                    .ok()
                    .and_then(|dir| std::fs::read(dir.join(".window-state.json")).ok())
                    .and_then(|data| serde_json::from_slice::<serde_json::Value>(&data).ok())
                    .is_some_and(|data| data.get("main").is_some());
                if !saved_main {
                    let _ = window.maximize();
                } else if !window.is_maximized().unwrap_or(false) {
                    // A disconnected monitor or smaller work area must not leave
                    // the restored window unreachable.
                    if let Ok(Some(monitor)) = window.current_monitor() {
                        let area = monitor.work_area();
                        if let (Ok(size), Ok(pos)) = (window.outer_size(), window.outer_position())
                        {
                            if size.width > area.size.width
                                || size.height > area.size.height
                                || pos.x < area.position.x
                                || pos.y < area.position.y
                                || i64::from(pos.x) + i64::from(size.width)
                                    > i64::from(area.position.x) + i64::from(area.size.width)
                                || i64::from(pos.y) + i64::from(size.height)
                                    > i64::from(area.position.y) + i64::from(area.size.height)
                            {
                                let _ = window.set_size(tauri::PhysicalSize::new(
                                    size.width.min(area.size.width).saturating_sub(16),
                                    size.height.min(area.size.height).saturating_sub(48),
                                ));
                                let _ = window.center();
                            }
                        }
                    }
                }
                let _ = window.show();
            }
            let handle = app.app_handle().clone();
            let mut rx = engine.subscribe_snapshots();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(snapshot) => {
                            let dto = RoomSnapshotDto::from(snapshot);
                            let _ = handle.emit("lanvox://room-snapshot", dto);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            #[cfg(windows)]
            if window.label() == "screen-viewer" && matches!(event, tauri::WindowEvent::Destroyed) {
                let manager = Arc::clone(&window.state::<AppState>().native_viewer);
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = manager.stop("screen-viewer");
                });
            }
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                let manager = Arc::clone(&window.state::<AppState>().ptt);
                let game_audio = Arc::clone(&window.state::<AppState>().game_audio);
                let overlay = Arc::clone(&window.state::<AppState>().overlay);
                overlay.shutdown();
                manager.shutdown();
                game_audio.shutdown();
                tauri::async_runtime::spawn(async move {
                    let _ = manager.join().await;
                    game_audio.shutdown_io().await;
                    let _ = overlay.join().await;
                });
            }
            if window.label() == "main"
                && matches!(event, tauri::WindowEvent::CloseRequested { .. })
            {
                if let Some(viewer) = window.app_handle().get_webview_window("screen-viewer") {
                    let _ = viewer.close();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            credential_vault::load_docker_credential,
            credential_vault::save_docker_credential,
            credential_vault::delete_docker_credential,
            game_overlay::open_game_overlay,
            game_overlay::close_game_overlay,
            game_overlay::get_game_overlay_status,
            game_audio_client::list_loopback_selections,
            game_audio_client::start_game_audio,
            game_audio_client::stop_game_audio,
            game_audio_client::get_game_audio_status,
            game_audio_client::select_game_audio_peer,
            game_audio_client::set_game_audio_volume,
            game_audio_client::set_game_audio_muted,
            #[cfg(windows)]
            native_viewer_start,
            #[cfg(windows)]
            native_viewer_update,
            #[cfg(windows)]
            native_viewer_stop,
            #[cfg(windows)]
            native_viewer_status,
            create_room,
            start_room_voice,
            mobile::set_mobile_theme,
            join_room,
            leave_room,
            get_room_snapshot,
            get_room_voice_status,
            configure_ptt,
            get_ptt_status,
            update_audio_state,
            get_platform_info,
            list_audio_devices,
            set_audio_dsp_options,
            select_audio_devices,
            list_capture_sources,
            probe_video_capabilities,
            set_input_gain,
            set_peer_volume,
            get_audio_telemetry,
            get_voice_codec_status,
            start_screen_share,
            stop_screen_share,
            get_linux_screen_share_status,
            start_linux_screen_share,
            stop_linux_screen_share,
            get_android_screen_share_status,
            start_android_screen_share,
            stop_android_screen_share,
            get_video_telemetry,
            get_video_preview_frame,
            get_video_viewer_frame,
            probe_ipv6_capabilities,
            get_ipv6_assist_status,
            set_ipv6_assist_enabled,
            get_local_voice_announcement,
            register_remote_voice_announcements,
            list_remote_video_peers,
            get_remote_video_preview,
        ])
        .build(tauri::generate_context!())
        .expect("error while building LanVox desktop application")
        .run(move |app, event| {
            #[cfg(windows)]
            if let tauri::RunEvent::ExitRequested { api, code, .. } = &event {
                // Tauri's final Exit bypasses Drop. Revoke synchronously, then
                // let the owner release its HWND and registration without
                // blocking the main event thread on a join.
                if ptt_exit_state.load(Ordering::Acquire) != 2 {
                    api.prevent_exit();
                }
                if ptt_exit_state
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    let manager = Arc::clone(&app.state::<AppState>().ptt);
                    let game_audio = Arc::clone(&app.state::<AppState>().game_audio);
                    let overlay = Arc::clone(&app.state::<AppState>().overlay);
                    overlay.shutdown();
                    manager.shutdown();
                    game_audio.shutdown();
                    let handle = app.clone();
                    let exit_code = code.unwrap_or(0);
                    let exit_state = Arc::clone(&ptt_exit_state);
                    tauri::async_runtime::spawn(async move {
                        if !manager.join().await {
                            eprintln!("PTT owner exit not confirmed within cleanup deadline");
                        }
                        game_audio.shutdown_io().await;
                        if !overlay.join().await {
                            eprintln!("HUD owner exit not confirmed within cleanup deadline");
                        }
                        exit_state.store(2, Ordering::Release);
                        handle.exit(exit_code);
                    });
                }
            }
            // Tauri exits the process directly, bypassing managed-state Drop.
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<AppState>().ptt.shutdown();
                app.state::<AppState>().game_audio.shutdown();
                app.state::<AppState>().overlay.shutdown();
                #[cfg(target_os = "android")]
                if let Some(voice) = app
                    .state::<AppState>()
                    .mobile_voice
                    .lock()
                    .unwrap()
                    .as_ref()
                {
                    voice.shutdown();
                }
                #[cfg(windows)]
                let _ = app.state::<AppState>().native_viewer.stop("screen-viewer");
                app.state::<AppState>().stop_screen_share();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanvox_video::{CaptureSource, CaptureSourceKind, SyntheticCapturer, VideoError};
    use std::sync::mpsc;

    #[tokio::test]
    async fn voice_codec_projection_uses_exact_wire_names_and_no_disconnected_defaults() {
        use lanvox_core::{VoiceCodecKind, VoiceCodecNegotiation, VoiceCodecStatus};

        assert!(LanVoxEngine::default()
            .voice_codec_status()
            .await
            .is_empty());
        for (codec, negotiation, expected_codec, expected_negotiation) in [
            (
                VoiceCodecKind::ImaAdpcm,
                VoiceCodecNegotiation::Pending,
                "ima_adpcm",
                "pending",
            ),
            (
                VoiceCodecKind::ImaAdpcm,
                VoiceCodecNegotiation::Legacy,
                "ima_adpcm",
                "legacy",
            ),
            (
                VoiceCodecKind::Opus,
                VoiceCodecNegotiation::OpusV1,
                "opus",
                "opus_v1",
            ),
        ] {
            let status = VoiceCodecStatus {
                peer_id: "authenticated-peer".into(),
                codec,
                negotiation,
            };
            assert_eq!(
                serde_json::to_value(status).unwrap(),
                serde_json::json!({
                    "peer_id": "authenticated-peer", "codec": expected_codec,
                    "negotiation": expected_negotiation,
                })
            );
        }
    }

    fn decode_test_base64(encoded: &str) -> Vec<u8> {
        fn digit(byte: u8) -> u8 {
            match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => 0,
                _ => panic!("invalid base64 digit"),
            }
        }
        assert_eq!(encoded.len() % 4, 0);
        let mut decoded = Vec::new();
        for chunk in encoded.as_bytes().chunks_exact(4) {
            let (a, b, c, d) = (
                digit(chunk[0]),
                digit(chunk[1]),
                digit(chunk[2]),
                digit(chunk[3]),
            );
            decoded.push((a << 2) | (b >> 4));
            if chunk[2] != b'=' {
                decoded.push((b << 4) | (c >> 2));
            }
            if chunk[3] != b'=' {
                decoded.push((c << 6) | d);
            }
        }
        decoded
    }

    struct ObservedSyntheticCapturer {
        inner: SyntheticCapturer,
        captured: mpsc::SyncSender<String>,
        dropped: mpsc::Sender<()>,
    }

    impl FrameCapturer for ObservedSyntheticCapturer {
        fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
            let frame = self.inner.capture_frame()?;
            // Nonblocking and bounded: teardown never depends on the receiver.
            let _ = self
                .captured
                .try_send(thread::current().name().unwrap_or_default().to_owned());
            Ok(frame)
        }
    }

    impl Drop for ObservedSyntheticCapturer {
        fn drop(&mut self) {
            let _ = self.dropped.send(());
        }
    }

    struct CaptureSignals {
        captured: mpsc::Receiver<String>,
        dropped: mpsc::Receiver<()>,
    }

    impl CaptureSignals {
        fn wait_for_frame(&self) {
            // Capture notifies while the pipeline lock is held. The subsequent
            // IPC getter acquires that same lock after preview publication.
            assert_eq!(
                self.captured
                    .recv_timeout(Duration::from_secs(5))
                    .expect("synthetic worker captured a frame"),
                "lanvox-screen-share"
            );
        }

        fn assert_dropped(&self) {
            self.dropped
                .try_recv()
                .expect("capturer released synchronously after worker join");
        }
    }

    fn start_synthetic_share(
        state: &AppState,
        id: &str,
        width: u16,
        height: u16,
        fps: u8,
    ) -> (VideoTelemetry, CaptureSignals) {
        let (captured_tx, captured_rx) = mpsc::sync_channel(1);
        let (dropped_tx, dropped_rx) = mpsc::channel();
        let descriptor = CaptureSourceDescriptor {
            id: id.into(),
            title: "Synthetic screen".into(),
            kind: CaptureSourceKind::Window,
            width: u32::from(width),
            height: u32::from(height),
            is_primary: false,
            source: CaptureSource::Window {
                hwnd: 1,
                title: "Synthetic screen".into(),
            },
        };
        let capturer = ObservedSyntheticCapturer {
            inner: SyntheticCapturer::new(u32::from(width), u32::from(height)).unwrap(),
            captured: captured_tx,
            dropped: dropped_tx,
        };
        let telemetry = state
            .screen_share
            .lock()
            .unwrap()
            .start_with_capturer(
                &descriptor,
                Box::new(capturer),
                screen_share_encoder_config(width, height, fps),
                VideoPacketForwarder::start(Arc::clone(&state.engine)),
            )
            .expect("start synthetic share");
        (
            telemetry,
            CaptureSignals {
                captured: captured_rx,
                dropped: dropped_rx,
            },
        )
    }

    #[tokio::test]
    async fn ipv6_capability_probe_and_assist_toggle_round_trip_without_a_room() {
        let state = AppState::default();
        let initial = state.get_ipv6_assist_status().await;
        assert!(initial.assist_enabled);
        assert!(initial.local_assist_urls.is_empty());
        assert_eq!(initial.active_helper_count, 0);

        // The core only enumerates local interfaces: no sockets or remote probes.
        let capabilities = state.probe_ipv6_capabilities().await;
        assert_eq!(
            capabilities.has_public_ipv6,
            !capabilities.global_ipv6_addrs.is_empty()
        );
        assert_eq!(capabilities.can_assist_peers, capabilities.has_public_ipv6);
        assert_eq!(
            serde_json::to_value(&capabilities).unwrap(),
            serde_json::json!({
                "has_public_ipv6": capabilities.has_public_ipv6,
                "global_ipv6_addrs": capabilities.global_ipv6_addrs,
                "can_assist_peers": capabilities.can_assist_peers,
            })
        );
        for enabled in [false, false, true, true, false, true] {
            let status = state.set_ipv6_assist_enabled(enabled).await;
            assert_eq!(status, state.get_ipv6_assist_status().await);
            assert_eq!(status.assist_enabled, enabled);
            assert_eq!(status.local_has_public_ipv6, capabilities.has_public_ipv6);
            assert_eq!(
                serde_json::to_value(status).unwrap(),
                serde_json::json!({
                    "local_has_public_ipv6": capabilities.has_public_ipv6,
                    "assist_enabled": enabled,
                    "local_assist_urls": [],
                    "active_helper_count": 0,
                })
            );
        }
        assert!(state.engine.snapshot().local_endpoint.is_none());
        assert!(state.engine.snapshot().ticket.is_none());
    }

    fn mixed_voice_announcements() -> (
        Vec<serde_json::Value>,
        Vec<lanvox_core::VoicePeerAnnouncement>,
    ) {
        let ticket = lanvox_proto::RoomTicket::generate(NetworkMode::EasyTier, "IPC unit test");
        let first = lanvox_core::VoicePeerAnnouncement::sign(&ticket, "peer-a", [1; 32], 123);
        let second = lanvox_core::VoicePeerAnnouncement::sign_with_address(
            &ticket,
            "peer-b",
            "127.0.0.1:19443".parse().unwrap(),
            [2; 32],
            124,
        );
        let first_json = serde_json::to_value(&first).unwrap();
        let second_json = serde_json::to_value(&second).unwrap();
        let mut bad_pin = first_json.clone();
        bad_pin["fingerprint"] = serde_json::json!([1, 2]);
        let mut bad_mac = first_json.clone();
        bad_mac["mac"] = serde_json::json!("not a byte array");
        let mut bad_address = second_json.clone();
        bad_address["voice_addr"] = serde_json::json!("invalid socket address");
        (
            vec![
                serde_json::Value::Null,
                first_json,
                serde_json::json!({}),
                bad_pin,
                bad_mac,
                serde_json::json!(42),
                bad_address,
                second_json,
                serde_json::json!("not an announcement"),
            ],
            vec![first, second],
        )
    }

    #[test]
    fn malformed_voice_json_never_discards_adjacent_valid_announcements() {
        let (mixed, valid) = mixed_voice_announcements();
        assert_eq!(parse_voice_announcements(mixed), valid);
        assert!(parse_voice_announcements(Vec::new()).is_empty());
    }

    #[tokio::test]
    async fn disconnected_voice_announcements_return_none_and_register_zero() {
        let state = AppState::default();
        let before = state.engine.snapshot();
        assert!(state.get_local_voice_announcement().await.is_none());
        assert_eq!(
            state.register_remote_voice_announcements(Vec::new()).await,
            0
        );
        assert_eq!(
            state
                .register_remote_voice_announcements(vec![serde_json::Value::Null])
                .await,
            0
        );
        let (mixed, _) = mixed_voice_announcements();
        assert_eq!(state.register_remote_voice_announcements(mixed).await, 0);
        assert_eq!(state.engine.snapshot(), before);
    }

    #[tokio::test]
    async fn disconnected_remote_video_commands_return_empty_and_none() {
        let state = AppState::default();
        let before = state.engine.snapshot();
        assert!(state.list_remote_video_peers().await.is_empty());
        for peer_id in ["", "missing-peer", "peer-α"] {
            assert!(state
                .get_remote_video_preview(peer_id.into())
                .await
                .is_none());
        }
        assert_eq!(state.engine.snapshot(), before);
    }

    #[test]
    fn fitted_preview_dto_preserves_pixels_timestamp_and_aspect_ratio() {
        for (width, height, expected) in [
            (800, 450, (640, 360)),
            (160, 90, (160, 90)),
            (360, 640, (202, 360)),
            (1280, 200, (640, 100)),
        ] {
            let mut frame = SyntheticCapturer::new(width, height)
                .unwrap()
                .capture_frame()
                .unwrap();
            frame.timestamp_us = 123_456;
            let fitted = resize_rgba_to_fit(&frame, 640, 360).unwrap();
            let dto = VideoPreviewFrameDto::fitted(&frame).unwrap();
            assert_eq!((dto.width, dto.height), expected);
            assert_eq!(dto.timestamp_us, frame.timestamp_us);
            assert_eq!(decode_test_base64(&dto.rgba_base64), fitted.rgba);
            let restored: VideoPreviewFrameDto =
                serde_json::from_value(serde_json::to_value(dto).unwrap()).unwrap();
            assert_eq!(decode_test_base64(&restored.rgba_base64), fitted.rgba);
        }
        let invalid = CapturedFrame {
            width: 1,
            height: 1,
            timestamp_us: 0,
            rgba: Vec::new(),
        };
        assert!(VideoPreviewFrameDto::fitted(&invalid).is_none());
    }

    #[test]
    fn viewer_frame_scales_with_surface_and_bounds_untrusted_dimensions() {
        let frame = SyntheticCapturer::new(1920, 1080)
            .unwrap()
            .capture_frame()
            .unwrap();
        let mini = fit_viewer_frame(&frame, 640, 360).unwrap();
        let fullscreen = fit_viewer_frame(&frame, 1920, 1080).unwrap();
        let bounded = fit_viewer_frame(&frame, u32::MAX, u32::MAX).unwrap();
        let minimum = fit_viewer_frame(&frame, 0, 0).unwrap();
        assert_eq!((mini.width, mini.height), (640, 360));
        assert_eq!((fullscreen.width, fullscreen.height), (1920, 1080));
        assert_eq!((bounded.width, bounded.height), (1920, 1080));
        assert_eq!((minimum.width, minimum.height), (320, 180));
        assert_eq!(fullscreen.timestamp_us, frame.timestamp_us);
        assert!(fullscreen.rgba_base64.is_empty());
        assert!(
            decode_test_base64(fullscreen.jpeg_base64.as_ref().unwrap()).starts_with(&[0xff, 0xd8])
        );
    }

    #[test]
    fn quic_repacketization_bounds_payloads_and_preserves_metadata_and_sequences() {
        let mut source = VideoPacketizer::new(2);
        let mut outbound = VideoPacketizer::with_max_payload_bytes(
            lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
            QUIC_VIDEO_MAX_PAYLOAD_BYTES,
        )
        .unwrap();
        let mut next_sequence = 0_u16;
        for (index, length) in [1, 1100, 1101, 1160, 2321, 1100 * 255]
            .into_iter()
            .enumerate()
        {
            let frame = EncodedVideoFrame {
                frame_id: index as u32,
                timestamp: 123 + index as u32 * 9000,
                codec: VideoCodec::LanVoxScreen,
                keyframe: index == 0,
                payload: (0..length).map(|offset| offset as u8).collect(),
            };
            let packets =
                repacketize_video_frame(source.packetize(&frame).unwrap(), &mut outbound).unwrap();
            let count = packets.len();
            let mut payload = Vec::new();
            for (index, packet) in packets.into_iter().enumerate() {
                assert!(packet.payload.len() <= QUIC_VIDEO_MAX_PAYLOAD_BYTES);
                assert_eq!(usize::from(packet.header.payload_len), packet.payload.len());
                assert_eq!(packet.header.frame_id, frame.frame_id);
                assert_eq!(packet.header.timestamp, frame.timestamp);
                assert_eq!(
                    packet.header.stream_id,
                    lanvox_core::VIDEO_MEDIA_STREAM_ID as u8
                );
                assert_eq!(packet.header.flags.is_key_frame(), frame.keyframe);
                assert_eq!(packet.header.flags.is_end_of_frame(), index + 1 == count);
                assert_eq!(usize::from(packet.header.frag_index), index);
                assert_eq!(usize::from(packet.header.frag_count), count);
                assert_eq!(packet.header.packet_seq, next_sequence);
                next_sequence = next_sequence.wrapping_add(1);
                payload.extend_from_slice(&packet.payload);
            }
            assert_eq!(payload, frame.payload);
        }
        let oversized = EncodedVideoFrame {
            frame_id: 99,
            timestamp: 900_000,
            codec: VideoCodec::LanVoxScreen,
            keyframe: true,
            payload: vec![0; QUIC_VIDEO_MAX_PAYLOAD_BYTES * 255 + 1],
        };
        assert!(matches!(
            repacketize_video_frame(source.packetize(&oversized).unwrap(), &mut outbound),
            Err(VideoError::TooManyFragments { fragments: 256 })
        ));
        assert_eq!(
            repacketize_video_frame(Vec::new(), &mut outbound),
            Err(VideoError::EmptyFrame)
        );
    }

    fn synthetic_pipeline() -> ScreenSharePipeline {
        ScreenSharePipeline::new(
            Box::new(SyntheticCapturer::new(160, 90).unwrap()),
            screen_share_encoder_config(160, 90, 60),
            lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
        )
        .unwrap()
    }

    #[test]
    fn bounded_video_forwarding_drops_whole_excess_frames_and_recovers_with_a_keyframe() {
        let mut pipeline = synthetic_pipeline();
        let mut packetizer =
            VideoPacketizer::with_max_payload_bytes(2, QUIC_VIDEO_MAX_PAYLOAD_BYTES).unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(VIDEO_FORWARD_QUEUE_CAPACITY);
        let now = Instant::now();
        for index in 0..VIDEO_FORWARD_QUEUE_CAPACITY + 2 {
            let packets = pipeline
                .poll_outbound_at(now + Duration::from_millis(index as u64 * 20))
                .unwrap()
                .unwrap();
            queue_video_frame(&mut pipeline, packets, &mut packetizer, &sender);
        }
        assert_eq!(receiver.len(), VIDEO_FORWARD_QUEUE_CAPACITY);
        assert!(pipeline.latest_preview_frame().is_some());
        let mut remote = lanvox_video::RemoteVideoRegistry::new();
        while let Ok(frame) = receiver.try_recv() {
            for packet in frame.packets {
                remote.receive_packet("local", packet).unwrap();
            }
        }
        assert_eq!(remote.peer_stats()[0].frames_decoded, 2);
        let recovery = pipeline
            .poll_outbound_at(now + Duration::from_millis(100))
            .unwrap()
            .unwrap();
        assert!(recovery[0].header.flags.is_key_frame());
        queue_video_frame(&mut pipeline, recovery, &mut packetizer, &sender);
        for packet in receiver.try_recv().unwrap().packets {
            remote.receive_packet("local", packet).unwrap();
        }
        assert_eq!(remote.peer_stats()[0].frames_decoded, 3);
        assert_eq!(
            remote.latest_frame("local"),
            pipeline.latest_preview_frame()
        );

        drop(receiver);
        let unsent = pipeline
            .poll_outbound_at(now + Duration::from_millis(120))
            .unwrap()
            .unwrap();
        queue_video_frame(&mut pipeline, unsent, &mut packetizer, &sender);
        let recovery = pipeline
            .poll_outbound_at(now + Duration::from_millis(140))
            .unwrap()
            .unwrap();
        assert!(recovery[0].header.flags.is_key_frame());
    }

    #[test]
    fn screen_share_forwarding_without_a_runtime_is_optional() {
        assert!(tokio::runtime::Handle::try_current().is_err());
        assert!(VideoPacketForwarder::start(Arc::new(LanVoxEngine::default())).is_none());
    }

    #[tokio::test]
    async fn video_forwarder_calls_disconnected_engine_and_aborts_on_drop() {
        let engine = Arc::new(LanVoxEngine::default());
        let weak_engine = Arc::downgrade(&engine);
        let forwarder = VideoPacketForwarder::start(engine).unwrap();
        let sender = forwarder.sender.clone();
        let mut pipeline = synthetic_pipeline();
        let packets = pipeline.poll_outbound().unwrap().unwrap();
        let mut packetizer =
            VideoPacketizer::with_max_payload_bytes(2, QUIC_VIDEO_MAX_PAYLOAD_BYTES).unwrap();
        queue_video_frame(&mut pipeline, packets, &mut packetizer, &sender);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !forwarder.keyframe_requested.load(Ordering::Relaxed) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("forwarder called engine and requested recovery for zero deliveries");
        drop(forwarder);
        tokio::time::timeout(Duration::from_secs(5), sender.closed())
            .await
            .expect("dropping forwarder cancels receiver even with a live sender");
        assert!(weak_engine.upgrade().is_none());
    }

    #[tokio::test]
    async fn stopping_screen_share_joins_capture_and_aborts_runtime_forwarder() {
        let state = AppState::default();
        let (_, signals) = start_synthetic_share(&state, "synthetic:async-stop", 160, 90, 1);
        signals.wait_for_frame();
        let sender = state
            .screen_share
            .lock()
            .unwrap()
            .session
            .as_ref()
            .unwrap()
            .forwarder
            .as_ref()
            .unwrap()
            .sender
            .clone();
        assert!(state.get_video_preview_frame().is_some());
        assert!(!state.stop_screen_share().active);
        signals.assert_dropped();
        tokio::time::timeout(Duration::from_secs(5), sender.closed())
            .await
            .expect("stop aborts bounded forwarding without waiting for transport");
        assert!(state.get_video_preview_frame().is_none());
    }

    #[test]
    fn base64_matches_rfc4648_vectors_and_standard_binary_alphabet() {
        let cases: &[(&[u8], &str)] = &[
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
            (&[0xff], "/w=="),
            (&[0xff, 0xee], "/+4="),
            (&[0xfb, 0xff, 0xff], "+///"),
        ];
        for &(input, expected) in cases {
            assert_eq!(encode_base64(input), expected);
            assert_eq!(decode_test_base64(expected), input);
        }
    }

    #[test]
    fn base64_round_trips_all_bytes_and_tail_lengths() {
        let bytes: Vec<u8> = (0..=u8::MAX).collect();
        for length in 0..=bytes.len() {
            let encoded = encode_base64(&bytes[..length]);
            assert_eq!(encoded.len(), length.div_ceil(3) * 4);
            assert_eq!(decode_test_base64(&encoded), bytes[..length]);
        }
    }

    #[test]
    fn screen_share_config_clamps_limits_and_uses_screen_codec() {
        for (width, height, fps, expected) in [
            (0, 0, 0, (160, 90, 1)),
            (159, 89, u8::MAX, (160, 90, 120)),
            (160, 90, 1, (160, 90, 1)),
            (800, 450, 30, (800, 450, 30)),
            (1920, 1080, 60, (1920, 1080, 60)),
            (u16::MAX, u16::MAX, u8::MAX, (2560, 1440, 120)),
        ] {
            let config = screen_share_encoder_config(width, height, fps);
            assert_eq!((config.width, config.height, config.target_fps), expected);
            assert_eq!(
                config.preferred_codecs,
                [VideoCodec::H264, VideoCodec::LanVoxScreen]
            );
            assert_eq!(config.max_bitrate_kbps, 8_000);
            assert_eq!(config.max_b_frames, 0);
            assert!(config.intra_refresh);
            assert!(!config.hdr_to_sdr_tonemap);
        }
    }

    #[test]
    fn video_preview_dto_serializes_and_deserializes_frontend_contract() {
        let frame = VideoPreviewFrameDto {
            width: 1,
            height: 1,
            timestamp_us: 123,
            rgba_base64: encode_base64(&[0, 1, 2, 255]),
            jpeg_base64: None,
        };
        let expected = serde_json::json!({
            "width": 1,
            "height": 1,
            "timestamp_us": 123,
            "rgba_base64": "AAEC/w==",
        });
        assert_eq!(serde_json::to_value(frame.clone()).unwrap(), expected);
        let restored: VideoPreviewFrameDto = serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), expected);
    }

    #[test]
    fn idle_screen_share_commands_return_defaults_and_no_preview() {
        let state = AppState::default();
        assert!(!state.get_video_telemetry().active);
        assert!(state.get_video_telemetry().capture_cleanup_confirmed);
        assert!(state.get_video_preview_frame().is_none());
        assert!(!state.stop_screen_share().active);
        assert!(state.get_video_telemetry().capture_cleanup_confirmed);
    }

    #[test]
    fn synthetic_screen_share_lifecycle_captures_downscales_and_stops_cleanly() {
        let state = AppState::default();
        let (initial, signals) = start_synthetic_share(&state, "synthetic:lifecycle", 800, 450, 1);
        assert!(initial.active);
        assert_eq!(initial.source_id.as_deref(), Some("synthetic:lifecycle"));
        assert_eq!(initial.source_title.as_deref(), Some("Synthetic screen"));
        assert_eq!(initial.target_fps, 1);
        assert_eq!(initial.encoded_frames, 0);
        signals.wait_for_frame();

        let telemetry = state.get_video_telemetry();
        assert!(telemetry.active);
        assert_eq!((telemetry.width, telemetry.height), (800, 450));
        assert!(telemetry.encoded_frames >= 1);
        assert!(telemetry.packets_sent > 0);
        assert!(telemetry.keyframes_sent > 0);
        assert!(telemetry.last_error.is_none());
        let preview = state.get_video_preview_frame().expect("captured preview");
        assert_eq!((preview.width, preview.height), (640, 360));
        let jpeg = decode_test_base64(preview.jpeg_base64.as_ref().unwrap());
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        assert!(jpeg.len() < (preview.width * preview.height) as usize);

        let stopped = state.stop_screen_share();
        assert!(!stopped.active);
        assert_eq!(stopped.source_id, initial.source_id);
        assert!(stopped.encoded_frames >= telemetry.encoded_frames);
        assert_eq!(stopped.actual_fps, 0.0);
        assert_eq!(stopped.bitrate_kbps, 0);
        signals.assert_dropped();
        assert!(state.get_video_preview_frame().is_none());
        assert!(!state.get_video_telemetry().active);
        assert!(state.get_video_telemetry().capture_cleanup_confirmed);
        assert!(!state.stop_screen_share().active);
        assert!(state.get_video_telemetry().capture_cleanup_confirmed);
    }

    #[test]
    fn replacing_screen_share_joins_previous_worker_and_clears_old_preview() {
        let state = AppState::default();
        let (_, first) = start_synthetic_share(&state, "synthetic:first", 800, 450, 1);
        first.wait_for_frame();
        let (_, second) = start_synthetic_share(&state, "synthetic:second", 160, 90, 1);
        first.assert_dropped();
        second.wait_for_frame();
        assert_eq!(
            state.get_video_telemetry().source_id.as_deref(),
            Some("synthetic:second")
        );
        let preview = state.get_video_preview_frame().unwrap();
        assert_eq!((preview.width, preview.height), (160, 90));
        assert!(
            decode_test_base64(preview.jpeg_base64.as_ref().unwrap()).starts_with(&[0xff, 0xd8])
        );
        state.stop_screen_share();
        second.assert_dropped();
    }

    #[test]
    fn missing_capture_source_stops_existing_worker_before_returning_error() {
        let state = AppState::default();
        let (_, signals) = start_synthetic_share(&state, "synthetic:old", 160, 90, 1);
        signals.wait_for_frame();
        assert_eq!(
            state
                .start_screen_share("missing:synthetic-source", 800, 450, 30)
                .unwrap_err(),
            "capture source not found: missing:synthetic-source"
        );
        signals.assert_dropped();
        assert!(!state.get_video_telemetry().active);
        assert!(state.get_video_telemetry().capture_cleanup_confirmed);
        assert!(state.get_video_preview_frame().is_none());
    }

    #[test]
    fn dropping_app_state_joins_active_screen_share_worker() {
        let state = AppState::default();
        let (_, signals) = start_synthetic_share(&state, "synthetic:drop", 160, 90, 1);
        signals.wait_for_frame();
        drop(state);
        signals.assert_dropped();
    }

    struct FailedCapturer(mpsc::SyncSender<()>);

    impl FrameCapturer for FailedCapturer {
        fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
            let _ = self.0.try_send(());
            Err(VideoError::CaptureFailed("injected capture failure".into()))
        }
    }

    #[test]
    fn worker_reports_capture_errors_without_publishing_preview() {
        let state = AppState::default();
        let (captured_tx, captured_rx) = mpsc::sync_channel(1);
        let descriptor = CaptureSourceDescriptor {
            id: "synthetic:failure".into(),
            title: "Failed screen".into(),
            kind: CaptureSourceKind::Window,
            width: 160,
            height: 90,
            is_primary: false,
            source: CaptureSource::Window {
                hwnd: 1,
                title: "Failed screen".into(),
            },
        };
        state
            .screen_share
            .lock()
            .unwrap()
            .start_with_capturer(
                &descriptor,
                Box::new(FailedCapturer(captured_tx)),
                screen_share_encoder_config(160, 90, 1),
                VideoPacketForwarder::start(Arc::clone(&state.engine)),
            )
            .unwrap();
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let telemetry = state.get_video_telemetry();
        assert_eq!(telemetry.encoded_frames, 0);
        assert!(telemetry.dropped_frames >= 1);
        assert_eq!(
            telemetry.last_error.as_deref(),
            Some("screen capture failed: injected capture failure")
        );
        assert!(state.get_video_preview_frame().is_none());
        assert!(!state.stop_screen_share().active);
    }

    #[test]
    fn audio_devices_serialize_frontend_contract() {
        let devices = [
            AudioDeviceInfo {
                id: "input:0:Microphone".into(),
                name: "Microphone".into(),
                is_default: true,
                is_input: true,
            },
            AudioDeviceInfo {
                id: "output:1:Headphones".into(),
                name: "Headphones".into(),
                is_default: false,
                is_input: false,
            },
        ];
        assert_eq!(
            serde_json::to_value(devices).expect("serialize audio devices"),
            serde_json::json!([
                {
                    "id": "input:0:Microphone",
                    "name": "Microphone",
                    "is_default": true,
                    "is_input": true,
                },
                {
                    "id": "output:1:Headphones",
                    "name": "Headphones",
                    "is_default": false,
                    "is_input": false,
                },
            ])
        );
    }

    #[test]
    fn idle_audio_telemetry_serializes_frontend_contract() {
        let engine = LanVoxEngine::default();
        assert_eq!(
            serde_json::to_value(engine.audio_telemetry()).expect("serialize idle telemetry"),
            serde_json::json!({
                "microphone": { "rms": 0.0, "dbfs": -120.0, "speaking": false },
                "peers": {},
                "encoded_frames": 0,
                "dtx_suppressed_frames": 0,
                "agc_gain_db": 0.0,
                "dropped_outgoing": 0,
                "running": false,
                "last_device_error": null,
            })
        );
    }

    #[test]
    fn audio_telemetry_serializes_peers_and_device_errors() {
        let expected = serde_json::json!({
            "microphone": { "rms": 0.25, "dbfs": -12.0, "speaking": true },
            "peers": {
                "peer-a": {
                    "jitter": {
                        "received": 12,
                        "lost": 1,
                        "out_of_order": 2,
                        "duplicates": 3,
                        "late": 4,
                        "discarded": 5,
                        "concealed": 6,
                        "buffered_frames": 3,
                        "current_depth_ms": 60,
                        "target_depth_ms": 40,
                        "jitter_ms": 2.5,
                    },
                    "fec_recovered": 4,
                    "loss_ratio": 0.25,
                    "volume_percent": 150,
                    "decode_errors": 2,
                },
            },
            "encoded_frames": 42,
            "dtx_suppressed_frames": 7,
            "agc_gain_db": -3.5,
            "dropped_outgoing": 3,
            "running": true,
            "last_device_error": "device disconnected",
        });
        let telemetry: AudioTelemetry =
            serde_json::from_value(expected.clone()).expect("parse populated audio telemetry");
        assert_eq!(
            serde_json::to_value(telemetry).expect("serialize populated audio telemetry"),
            expected
        );

        let mut legacy = expected;
        legacy["peers"]["peer-a"]
            .as_object_mut()
            .expect("peer telemetry object")
            .remove("fec_recovered");
        let telemetry: AudioTelemetry =
            serde_json::from_value(legacy).expect("legacy audio DTO defaults FEC recovery count");
        assert_eq!(telemetry.peers["peer-a"].fec_recovered, 0);
    }

    #[test]
    fn audio_device_selection_normalizes_defaults_and_preserves_ids() {
        let state = AppState::default();

        state.select_audio_devices(Some("default".into()), Some(String::new()));
        assert_eq!(state.engine.selected_audio_devices(), (None, None));

        state.select_audio_devices(
            Some("input:usb-microphone".into()),
            Some("output:usb-headphones".into()),
        );
        assert_eq!(
            state.engine.selected_audio_devices(),
            (
                Some("input:usb-microphone".into()),
                Some("output:usb-headphones".into()),
            )
        );
        let snapshot = state.engine.snapshot();
        assert!(snapshot.local_endpoint.is_none());
        assert!(snapshot.ticket.is_none());
    }

    #[test]
    fn audio_dsp_options_delegate_without_starting_a_room() {
        let state = AppState::default();
        state.set_audio_dsp_options(false, false);

        let snapshot = state.engine.snapshot();
        assert!(!snapshot.audio.agc_enabled);
        assert!(!snapshot.audio.dtx_enabled);
        assert!(snapshot.local_endpoint.is_none());
        assert!(snapshot.ticket.is_none());
    }

    #[test]
    fn video_capabilities_and_capture_sources_serialize_frontend_contract() {
        let capabilities =
            serde_json::to_value(probe_video_capabilities()).expect("serialize video capabilities");
        let mut capability_fields: Vec<_> = capabilities
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        capability_fields.sort_unstable();
        assert_eq!(
            capability_fields,
            [
                "capture_backends",
                "encoder_backends",
                "max_fps",
                "os",
                "supported_codecs",
                "supports_process_loopback",
                "supports_wgc",
            ]
        );

        let source = lanvox_video::CaptureSourceDescriptor {
            id: "window:1".into(),
            kind: lanvox_video::CaptureSourceKind::Window,
            title: "Test window".into(),
            width: 1280,
            height: 720,
            is_primary: false,
            source: lanvox_video::CaptureSource::Window {
                hwnd: 1,
                title: "Test window".into(),
            },
        };
        let source_json = serde_json::to_value(source).expect("serialize capture source");
        let mut source_fields: Vec<_> = source_json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        source_fields.sort_unstable();
        assert_eq!(
            source_fields,
            [
                "height",
                "id",
                "is_primary",
                "kind",
                "source",
                "title",
                "width"
            ]
        );
    }

    #[test]
    fn input_gain_clamps_and_delegates_without_starting_a_room() {
        // Use the same setter as the IPC command, without a Tauri app or network session.
        let state = AppState::default();
        let before = state.engine.snapshot();
        for (requested, expected) in [
            (0, 0),
            (1, 1),
            (100, 100),
            (199, 199),
            (200, 200),
            (201, 200),
            (u16::MAX, 200),
        ] {
            assert_eq!(state.set_input_gain(requested), expected);
        }
        assert!(before.local_endpoint.is_none());
        assert!(before.ticket.is_none());
        assert_eq!(state.engine.snapshot(), before);
        assert_eq!(state.engine.audio_telemetry(), AudioTelemetry::default());
    }

    #[test]
    fn peer_volume_clamps_and_delegates_without_starting_a_room() {
        let state = AppState::default();
        let before = state.engine.snapshot();
        for peer_id in ["peer-a", "peer-b"] {
            for (requested, expected) in [
                (0, 0),
                (1, 1),
                (100, 100),
                (199, 199),
                (200, 200),
                (201, 200),
                (u16::MAX, 200),
            ] {
                assert_eq!(state.set_peer_volume(peer_id, requested), expected);
            }
        }
        assert!(before.local_endpoint.is_none());
        assert!(before.ticket.is_none());
        assert_eq!(state.engine.snapshot(), before);
        assert_eq!(state.engine.audio_telemetry(), AudioTelemetry::default());
    }

    #[test]
    fn platform_info_matches_compilation_target() {
        let info = get_platform_info();
        assert_eq!(info.os, std::env::consts::OS);
        assert_eq!(info.arch, std::env::consts::ARCH);
        assert_eq!(
            info.is_mobile,
            cfg!(any(target_os = "android", target_os = "ios"))
        );
        assert!(!info.supports_tun_mode);
    }

    #[test]
    fn platform_info_serializes_frontend_contract() {
        let json = serde_json::to_value(get_platform_info()).expect("serialize platform info");
        assert_eq!(
            json,
            serde_json::json!({
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "is_mobile": cfg!(mobile),
                "supports_tun_mode": false,
            })
        );
    }

    #[test]
    fn config_allows_narrow_windows_and_self_hosted_servers() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("parse Tauri config");
        let window = &config["app"]["windows"][0];
        assert_eq!(window["minWidth"], 380);
        assert_eq!(window["minHeight"], 600);
        assert!(window["width"].as_u64().unwrap() >= 380);
        assert!(window["height"].as_u64().unwrap() >= 600);
        let enabled = config["app"]["security"]["capabilities"]
            .as_array()
            .unwrap();
        assert!(enabled.iter().any(|value| value == "screen-viewer"));
        let viewer: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/viewer.json")).unwrap();
        let permissions = viewer["permissions"].as_array().unwrap();
        for permission in [
            "core:window:allow-close",
            "core:window:allow-destroy",
            "core:window:allow-set-fullscreen",
            "core:window:allow-set-always-on-top",
        ] {
            assert!(
                permissions.iter().any(|value| value == permission),
                "missing viewer permission: {permission}"
            );
        }

        let csp = config["app"]["security"]["csp"].as_str().unwrap();
        let connect_src = csp
            .split(';')
            .find_map(|directive| directive.trim().strip_prefix("connect-src "))
            .expect("connect-src directive");
        let sources: Vec<_> = connect_src.split_whitespace().collect();
        for source in [
            "'self'",
            "ipc:",
            "http://ipc.localhost",
            "http:",
            "https:",
            "ws:",
            "wss:",
        ] {
            assert!(
                sources.contains(&source),
                "missing connect source: {source}"
            );
        }
    }

    #[test]
    fn peer_dto_only_exports_fresh_authenticated_member_flags() {
        let mut snapshot = LanVoxEngine::default().snapshot();
        let peer_id = "test-peer";
        snapshot.peers.push(lanvox_net::PeerNodeInfo {
            peer_id: peer_id.into(),
            virtual_addr: "127.0.0.1:19443".parse().unwrap(),
            is_direct_p2p: true,
            rtt_ms: 12.0,
            route_cost: 1,
            next_hop_peer_id: None,
        });
        snapshot.room_state.members.insert(
            peer_id.into(),
            lanvox_proto::PeerMemberState {
                peer_id: peer_id.into(),
                display_name: "Test member".into(),
                is_muted: true,
                is_deafened: false,
                is_speaking: false,
                active_stream: Some(lanvox_proto::StreamMetadata {
                    stream_id: 2,
                    codec: "h264".into(),
                    width: 640,
                    height: 360,
                    fps: 30,
                    max_bitrate_kbps: 1200,
                    has_game_audio: false,
                }),
                metrics: lanvox_proto::PeerLinkMetrics::default(),
                state_version: 7,
            },
        );
        for status in [
            None,
            Some(MemberSyncStatus::Unknown),
            Some(MemberSyncStatus::Stale),
            Some(MemberSyncStatus::Fresh),
        ] {
            snapshot.member_sync_status.clear();
            if let Some(status) = status {
                snapshot.member_sync_status.insert(peer_id.into(), status);
            }
            let dto = RoomSnapshotDto::from(snapshot.clone());
            let json = serde_json::to_value(&dto.peers[0]).unwrap();
            if status == Some(MemberSyncStatus::Fresh) {
                assert_eq!(json["member_sync_status"], "fresh");
                assert_eq!(json["is_muted"], true);
                assert_eq!(json["is_deafened"], false);
                assert_eq!(json["screen_sharing"], true);
            } else {
                assert!(json["is_muted"].is_null());
                assert!(json["is_deafened"].is_null());
                assert!(json["screen_sharing"].is_null());
            }
        }
        snapshot
            .member_sync_status
            .insert(peer_id.into(), MemberSyncStatus::Fresh);
        snapshot.room_state.members.clear();
        let dto = RoomSnapshotDto::from(snapshot);
        assert!(dto.peers[0].is_muted.is_none());
        assert!(dto.peers[0].screen_sharing.is_none());
    }

    #[test]
    fn snapshot_dto_matches_frontend_contract() {
        let engine = LanVoxEngine::default();
        let dto = RoomSnapshotDto::from(engine.snapshot());
        let json = serde_json::to_value(&dto).expect("serialize dto");
        let mut fields: Vec<_> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "connected",
                "deafened",
                "listen_urls",
                "local_peer_id",
                "local_virtual_addr",
                "logs",
                "mode",
                "muted",
                "noise_suppression",
                "peers",
                "privilege_mode",
                "room_id",
                "room_name",
                "selected_media_path",
                "ticket_uri",
                "topology_mode",
                "topology_reason",
                "topology_recommendation",
            ]
        );
        assert_eq!(json["connected"], false);
        assert!(json["room_id"].is_null());
        assert_eq!(json["mode"], "easytier");
        assert_eq!(json["privilege_mode"], "UserspaceNoTun");
        assert_eq!(json["topology_mode"], "MeshDirect");
        assert!(json["selected_media_path"].is_null());
        assert_eq!(
            json["topology_recommendation"]["mode"],
            json["topology_mode"]
        );
        assert_eq!(
            json["topology_recommendation"]["reason"],
            json["topology_reason"]
        );
        assert_eq!(json["noise_suppression"], "RnNoise");
        assert!(json["peers"].is_array());
        assert!(json["logs"].is_array());
    }

    #[test]
    fn snapshot_dto_preserves_selected_carrier_separately_from_topology_recommendation() {
        use lanvox_core::{MediaCarrier, SelectedMediaPath, SelectedMediaTopology};

        for (mode, carrier, encoded_carrier) in [
            (
                NetworkMode::EasyTier,
                MediaCarrier::EasyTierOverlay,
                "easytier_overlay",
            ),
            (
                NetworkMode::Tailscale,
                MediaCarrier::TailnetOverlay,
                "tailnet_overlay",
            ),
            (
                NetworkMode::Docker,
                MediaCarrier::DockerRelayV2,
                "docker_relay_v2",
            ),
        ] {
            let mut snapshot = LanVoxEngine::default().snapshot();
            snapshot.local_endpoint = Some(lanvox_net::LocalEndpoint {
                peer_id: "local-policy-only".into(),
                virtual_addr: "100.64.0.1:19443".parse().unwrap(),
                mode,
                privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
                listen_urls: Vec::new(),
            });
            snapshot.selected_media_path = Some(SelectedMediaPath {
                topology: SelectedMediaTopology::Mesh,
                carrier,
            });
            // A recommendation may differ from the committed mesh path. No
            // peer, TLS authentication or received media is fabricated here.
            snapshot.topology.topology = MediaTopology::DockerSfu {
                sfu_addr: "recommendation.example:9000".into(),
            };
            snapshot.topology.reason = "Capacity recommendation only".into();
            let json = serde_json::to_value(RoomSnapshotDto::from(snapshot)).unwrap();
            assert_eq!(json["connected"], true);
            assert_eq!(
                json["selected_media_path"],
                serde_json::json!({
                    "topology": "mesh", "carrier": encoded_carrier,
                })
            );
            assert_eq!(
                json["topology_recommendation"],
                serde_json::json!({
                    "mode": "DockerSfu", "reason": "Capacity recommendation only",
                })
            );
            assert_eq!(json["topology_mode"], "DockerSfu");
            assert_eq!(json["topology_reason"], "Capacity recommendation only");
            assert_eq!(json["peers"], serde_json::json!([]));
        }
    }
}
mod mobile;
#[cfg(windows)]
mod native_viewer;
