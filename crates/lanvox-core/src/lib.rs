mod game_audio;
pub use game_audio::{GameAudioPreparation, GameAudioReceiverStatus, LocalGameAudioLease};
mod hud_projection;
pub use hud_projection::{DesktopHudBinding, DesktopHudProjection};
mod local_stream_retirement;
pub use local_stream_retirement::{LocalStreamRetirement, LocalStreamRetirementError};
mod member_bridge;
mod member_sync;
mod native_screen_share;
mod network_feedback;
pub use native_screen_share::NativeScreenShareBinding;
mod ptt;
pub use ptt::{GlobalPttBinding, GlobalPttHold, PttStatus};
#[cfg(test)]
mod relay_tests;
mod room_voice;
pub mod topology;
pub mod voice_auth;
mod voice_lifecycle;
pub mod voice_session;

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lanvox_audio::{AudioChannels, AudioControls, AudioDeviceSelection, AudioPipelineConfig};
use lanvox_net::{LocalEndpoint, NetError, NetworkAdapter, PeerNodeInfo, PeerTopologyEvent};
use lanvox_proto::{
    MemberStreamState, NetworkMode, PeerLinkMetrics, PeerMemberState, ProtoError, RoomTicket,
    StreamMetadata,
};
use lanvox_transport::TransportConfig;
use lanvox_video::VideoEncoderConfig;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinHandle;

pub use lanvox_audio::{
    AudioDeviceInfo, AudioTelemetry, NoiseSuppressionMode, SystemAudioCaptureMode,
};
pub use lanvox_net::{adapters::create_adapter, Ipv6Capabilities};
pub use lanvox_video::{CapturedFrame, RemotePeerVideoStats, VideoPacket};
pub use topology::{
    MediaCarrier, MediaTopology, SelectedMediaPath, SelectedMediaTopology, TopologyDecision,
    TopologyPlanner,
};
pub use voice_auth::VoicePeerAnnouncement;
pub use voice_lifecycle::{
    RoomGeneration, RoomVoiceLease, RoomVoicePhase, RoomVoiceStatus, VoiceInterruptionReason,
};
pub use voice_session::VIDEO_MEDIA_STREAM_ID;
pub use voice_session::{
    TrustedVoicePeer, VoiceCodecKind, VoiceCodecNegotiation, VoiceCodecStatus, VoiceSession,
    VoiceSessionConfig, VoiceSessionError,
};

const MAX_LOG_ENTRIES: usize = 100;

/// Authority for one pending or published local share. Only the engine can
/// create it; callbacks retain a clone rather than reconstructing identifiers.
#[derive(Debug, Clone)]
pub struct LocalStreamLease {
    // Original state identity only; not a new owner or source authority.
    owner: std::sync::Weak<RwLock<EngineState>>,
    room_generation: [u8; 16],
    stream_generation: u64,
    frame_timeline: lanvox_video::FrameTimeline,
    send_fence: Option<lanvox_transport::MediaSendFence>,
    suspended: bool,
    game_audio: Arc<
        std::sync::Mutex<
            Option<(
                lanvox_audio::GameAudioSourceGate,
                lanvox_transport::MediaSendFence,
            )>,
        >,
    >,
}

impl PartialEq for LocalStreamLease {
    fn eq(&self, other: &Self) -> bool {
        self.room_generation == other.room_generation
            && self.stream_generation == other.stream_generation
    }
}
impl Eq for LocalStreamLease {}

impl LocalStreamLease {
    fn retire(&self) {
        let game = self
            .game_audio
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some((source, fence)) = game {
            fence.retire();
            source.close();
        }
        if let Some(fence) = &self.send_fence {
            fence.retire();
        }
    }

    fn send_is_open(&self) -> bool {
        self.send_fence
            .as_ref()
            .is_none_or(lanvox_transport::MediaSendFence::is_current)
    }
    /// Every encoder in this presence lifetime must share the same frame space,
    /// including replacements and codec fallbacks. Rejoining creates a new one.
    pub fn frame_timeline(&self) -> lanvox_video::FrameTimeline {
        self.frame_timeline.clone()
    }
}

/// A single passive sender decision bound to a published share. The private
/// lease prevents callers from relabeling feedback for a replacement stream.
#[derive(Debug, Clone)]
pub struct LeasedVideoFeedback {
    lease: LocalStreamLease,
    sequence: u64,
    feedback: lanvox_video::VideoNetworkFeedback,
    connections: Option<voice_session::MediaFeedbackFence>,
}

impl LeasedVideoFeedback {
    pub fn feedback(&self) -> &lanvox_video::VideoNetworkFeedback {
        &self.feedback
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }
}

#[derive(Default)]
struct StreamFeedbackTracker {
    lease: Option<LocalStreamLease>,
    sequence: u64,
    aggregate: network_feedback::FeedbackAggregator<lanvox_transport::MediaConnectionToken>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberSyncStatus {
    #[default]
    Unknown,
    Fresh,
    Stale,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

type AdapterFactory =
    dyn Fn(NetworkMode) -> Result<Arc<dyn NetworkAdapter>, NetError> + Send + Sync;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("network error: {0}")]
    Net(#[from] NetError),
    #[error("invalid room ticket: {0}")]
    Ticket(#[from] ProtoError),
    #[error("not currently in a room")]
    NotInRoom,
    #[error("voice session error: {0}")]
    Voice(#[from] VoiceSessionError),
}

#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    pub audio: AudioPipelineConfig,
    pub video: VideoEncoderConfig,
    pub transport: TransportConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ipv6AssistStatus {
    pub local_has_public_ipv6: bool,
    pub assist_enabled: bool,
    pub local_assist_urls: Vec<String>,
    /// Valid extra bootstrap hints admitted for this connection, not a probe of
    /// remote liveness. Cleared on leaving or switching rooms.
    pub active_helper_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoomState {
    pub members: BTreeMap<String, PeerMemberState>,
    /// Legacy field: the implemented logical Mesh strategy. `MeshDirect` does
    /// not guarantee physical directness through the selected network adapter.
    pub active_topology: MediaTopology,
}

impl RoomState {
    /// 基于 LWW 逻辑时钟合并去中心化成员状态（防乱序覆盖）
    pub fn merge_member_state(&mut self, incoming: PeerMemberState) -> bool {
        match self.members.get(&incoming.peer_id) {
            Some(existing) if existing.state_version >= incoming.state_version => false,
            _ => {
                self.members.insert(incoming.peer_id.clone(), incoming);
                true
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineLogEntry {
    pub timestamp_ms: u64,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalAudioUiState {
    pub muted: bool,
    pub deafened: bool,
    pub push_to_talk: bool,
    pub noise_suppression: NoiseSuppressionMode,
    pub system_capture: SystemAudioCaptureMode,
    #[serde(default = "enabled_by_default")]
    pub agc_enabled: bool,
    #[serde(default = "enabled_by_default")]
    pub dtx_enabled: bool,
    #[serde(default)]
    pub input_device_id: Option<String>,
    #[serde(default)]
    pub output_device_id: Option<String>,
}

fn enabled_by_default() -> bool {
    true
}

impl Default for LocalAudioUiState {
    fn default() -> Self {
        Self::from_config(&AudioPipelineConfig::default())
    }
}

impl LocalAudioUiState {
    fn from_config(config: &AudioPipelineConfig) -> Self {
        Self {
            muted: false,
            deafened: false,
            push_to_talk: false,
            noise_suppression: config.noise_suppression,
            system_capture: config.system_capture.clone(),
            agc_enabled: config.agc_enabled,
            dtx_enabled: config.dtx_enabled,
            input_device_id: None,
            output_device_id: None,
        }
    }
}

/// A coherent, serializable view suitable for a single Tauri event payload.
/// The ticket/URI are room credentials: only send snapshots to the local UI,
/// never to public logs or untrusted remote peers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomSnapshot {
    pub ticket: Option<RoomTicket>,
    pub ticket_uri: Option<String>,
    pub local_endpoint: Option<LocalEndpoint>,
    pub peers: Vec<PeerNodeInfo>,
    pub room_state: RoomState,
    #[serde(default)]
    pub member_sync_status: BTreeMap<String, MemberSyncStatus>,
    /// Derived from the committed endpoint; not a count or proof of active media.
    #[serde(default)]
    pub selected_media_path: Option<SelectedMediaPath>,
    /// Planner recommendation, independent of the actual sending strategy.
    pub topology: TopologyDecision,
    pub audio: LocalAudioUiState,
    pub logs: Vec<EngineLogEntry>,
}

struct EngineState {
    ticket: Option<RoomTicket>,
    ticket_uri: Option<String>,
    endpoint: Option<LocalEndpoint>,
    peers: BTreeMap<String, PeerNodeInfo>,
    room_state: RoomState,
    member_sync_status: BTreeMap<String, MemberSyncStatus>,
    room_generation: Option<[u8; 16]>,
    local_member_session: Option<[u8; 16]>,
    game_voice: Option<Arc<game_audio::GameVoiceLifetime>>,
    game_channels: Option<AudioChannels>,
    remote_game_audio: Arc<std::sync::Mutex<game_audio::RemoteGameAudioPolicies>>,
    voice_authority: voice_lifecycle::VoiceAuthority,
    local_member_tx: Option<tokio::sync::watch::Sender<(lanvox_proto::LocalMemberState, u64)>>,
    local_stream_generation: u64,
    local_stream_lease: Option<LocalStreamLease>,
    local_stream_last_frame: Option<u32>,
    local_frame_timeline: lanvox_video::FrameTimeline,
    remote_video: Arc<std::sync::Mutex<lanvox_video::RemoteVideoRegistry>>,
    topology: TopologyDecision,
    audio: LocalAudioUiState,
    ptt: ptt::PttAuthority,
    // Distinguish untouched per-launch selections from an explicit reset to
    // default devices via select_audio_devices(None, None).
    audio_devices_selected: bool,
    ipv6_assist_enabled: bool,
    cached_ipv6_caps: Ipv6Capabilities,
    active_ipv6_helper_count: usize,
    // Only the local creator owns advertised listener hints. Guests must keep
    // the remote creator's invite intact when their own interfaces change.
    host_bootstrap_base: Option<Vec<String>>,
    host_hint_probe_at: Instant,
    logs: VecDeque<EngineLogEntry>,
}

impl EngineState {
    fn new(config: &EngineConfig) -> Self {
        Self {
            ticket: None,
            ticket_uri: None,
            endpoint: None,
            peers: BTreeMap::new(),
            room_state: RoomState::default(),
            member_sync_status: BTreeMap::new(),
            room_generation: None,
            local_member_session: None,
            game_voice: None,
            game_channels: None,
            remote_game_audio: Arc::new(std::sync::Mutex::new(
                game_audio::RemoteGameAudioPolicies::default(),
            )),
            voice_authority: voice_lifecycle::VoiceAuthority::default(),
            local_member_tx: None,
            local_stream_generation: 0,
            local_stream_lease: None,
            local_stream_last_frame: None,
            local_frame_timeline: lanvox_video::FrameTimeline::new(),
            remote_video: Arc::new(std::sync::Mutex::new(
                lanvox_video::RemoteVideoRegistry::new(),
            )),
            topology: Self::idle_topology(),
            audio: LocalAudioUiState::from_config(&config.audio),
            ptt: ptt::PttAuthority::new(),
            audio_devices_selected: false,
            ipv6_assist_enabled: true,
            cached_ipv6_caps: Ipv6Capabilities::default(),
            active_ipv6_helper_count: 0,
            host_bootstrap_base: None,
            host_hint_probe_at: Instant::now(),
            logs: VecDeque::with_capacity(MAX_LOG_ENTRIES),
        }
    }

    fn idle_topology() -> TopologyDecision {
        TopologyDecision {
            topology: MediaTopology::MeshDirect,
            reason: "not currently in a room".into(),
        }
    }

    fn snapshot(&self) -> RoomSnapshot {
        let mut audio = self.audio.clone();
        audio.muted = self.ptt.effective_muted(audio.deafened);
        RoomSnapshot {
            ticket: self.ticket.clone(),
            ticket_uri: self.ticket_uri.clone(),
            local_endpoint: self.endpoint.clone(),
            peers: self.peers.values().cloned().collect(),
            room_state: self.room_state.clone(),
            member_sync_status: self.member_sync_status.clone(),
            selected_media_path: self.endpoint.as_ref().map(|endpoint| SelectedMediaPath {
                topology: SelectedMediaTopology::Mesh,
                carrier: match endpoint.mode {
                    NetworkMode::EasyTier => MediaCarrier::EasyTierOverlay,
                    NetworkMode::Tailscale => MediaCarrier::TailnetOverlay,
                    NetworkMode::Docker => MediaCarrier::DockerRelayV2,
                },
            }),
            topology: self.topology.clone(),
            audio,
            logs: self.logs.iter().cloned().collect(),
        }
    }

    /// Project effective send permission into authenticated presence only on
    /// transitions. Heartbeats do not advance the member revision.
    fn refresh_ptt_projection(&mut self, snapshots: &broadcast::Sender<RoomSnapshot>) -> bool {
        let muted = self.ptt.effective_muted(self.audio.deafened);
        let deafened = self.audio.deafened;
        let mut changed = self.audio.muted != muted;
        self.audio.muted = muted;
        if let Some(id) = self.endpoint.as_ref().map(|ep| ep.peer_id.clone()) {
            if let Some(member) = self.room_state.members.get_mut(&id) {
                if member.is_muted != muted || member.is_deafened != deafened {
                    changed = true;
                    if let Some(revision) = member.state_version.checked_add(1) {
                        member.is_muted = muted;
                        member.is_deafened = deafened;
                        member.state_version = revision;
                        let mut local = lanvox_proto::LocalMemberState {
                            display_name: member.display_name.clone(),
                            is_muted: muted,
                            is_deafened: deafened,
                            active_stream: None,
                        };
                        if let Some(tx) = &self.local_member_tx {
                            local.active_stream = tx.borrow().0.active_stream.clone();
                            tx.send_replace((local, revision));
                        }
                    } else {
                        self.local_member_tx.take();
                    }
                }
            }
        }
        if changed {
            self.publish(snapshots);
        }
        changed
    }

    fn log(&mut self, level: &str, message: impl Into<String>) {
        if self.logs.len() == MAX_LOG_ENTRIES {
            self.logs.pop_front();
        }
        self.logs.push_back(EngineLogEntry {
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            level: level.into(),
            message: message.into(),
        });
    }

    fn apply_audio_preferences(&self, config: &mut VoiceSessionConfig) {
        config.audio.agc_enabled = self.audio.agc_enabled;
        config.audio.dtx_enabled = self.audio.dtx_enabled;
        // A virtual host must remain hardware-free even with saved device IDs.
        // Unset engine preferences leave explicit per-launch IDs untouched.
        if self.audio_devices_selected {
            if let Some(devices) = config.devices.as_mut() {
                devices.input_device_id = self.audio.input_device_id.clone();
                devices.output_device_id = self.audio.output_device_id.clone();
            }
        }
    }

    fn local_ipv6_assist_urls(&self, endpoint: &LocalEndpoint) -> Vec<String> {
        if !self.ipv6_assist_enabled {
            return Vec::new();
        }
        let addresses = self
            .cached_ipv6_caps
            .global_ipv6_addrs
            .iter()
            .filter_map(|addr| addr.parse().ok())
            .collect::<Vec<_>>();
        lanvox_net::synthesize_ipv6_assist_urls(&endpoint.listen_urls, &addresses)
    }

    fn ipv6_assist_status(&self) -> Ipv6AssistStatus {
        Ipv6AssistStatus {
            local_has_public_ipv6: self.cached_ipv6_caps.has_public_ipv6,
            assist_enabled: self.ipv6_assist_enabled,
            local_assist_urls: self
                .endpoint
                .as_ref()
                .map(|endpoint| self.local_ipv6_assist_urls(endpoint))
                .unwrap_or_default(),
            active_helper_count: self.active_ipv6_helper_count,
        }
    }

    fn refresh_host_ticket_hints(&mut self) -> bool {
        let (Some(base), Some(endpoint), Some(ticket)) = (
            self.host_bootstrap_base.as_ref(),
            self.endpoint.as_ref(),
            self.ticket.as_ref(),
        ) else {
            return false;
        };
        let public = self.local_ipv6_assist_urls(endpoint);
        let lan = if ticket.mode == NetworkMode::EasyTier {
            lanvox_net::local_lan_bootstrap_urls(&endpoint.listen_urls)
        } else {
            Vec::new()
        };
        let merged = merge_host_bootstrap_candidates(base, &public, &lan);
        if merged == ticket.bootstrap_peers {
            return false;
        }
        let mut updated = ticket.clone();
        updated.bootstrap_peers = merged;
        // Preserve the last coherent ticket+URI pair if serialization fails.
        let Ok(uri) = updated.to_uri() else {
            self.log("error", "Could not refresh host listener hints");
            return false;
        };
        self.ticket = Some(updated);
        self.ticket_uri = Some(uri);
        self.log(
            "info",
            "Embedded host listener addresses into the invite ticket",
        );
        true
    }

    fn clear_room(&mut self) {
        self.retire_game_voice();
        self.ptt.clear_voice();
        self.voice_authority.clear();
        self.active_ipv6_helper_count = 0;
        self.host_bootstrap_base = None;
        self.ticket = None;
        self.ticket_uri = None;
        self.endpoint = None;
        self.peers.clear();
        self.room_state = RoomState::default();
        self.member_sync_status.clear();
        self.room_generation = None;
        self.local_member_session = None;
        self.remote_game_audio = Arc::new(std::sync::Mutex::new(
            game_audio::RemoteGameAudioPolicies::default(),
        ));
        self.local_member_tx = None;
        if let Some(lease) = self.local_stream_lease.take() {
            lease.retire();
        }
        self.local_stream_last_frame = None;
        self.local_frame_timeline = lanvox_video::FrameTimeline::new();
        self.remote_video = Arc::new(std::sync::Mutex::new(
            lanvox_video::RemoteVideoRegistry::new(),
        ));
        self.topology = Self::idle_topology();
    }

    fn stream_lease_is_current(&self, lease: &LocalStreamLease) -> bool {
        self.room_generation == Some(lease.room_generation)
            && self.local_stream_lease.as_ref() == Some(lease)
            && self.local_member_tx.is_some()
    }

    fn retire_game_voice(&mut self) {
        if let Some(channels) = &self.game_channels {
            channels.controls().select_game_audio_peer(None);
        }
        self.game_channels = None;
        if let Some(voice) = self.game_voice.take() {
            voice.retire();
        }
    }

    fn stream_lease_is_published(&self, lease: &LocalStreamLease) -> bool {
        self.stream_lease_can_publish(lease)
            && self
                .local_member_tx
                .as_ref()
                .and_then(|tx| tx.borrow().0.active_stream.clone())
                .is_some_and(|active| active.stream_generation == lease.stream_generation)
    }

    fn stream_lease_can_publish(&self, lease: &LocalStreamLease) -> bool {
        self.stream_lease_is_current(lease)
            && self
                .local_stream_lease
                .as_ref()
                .is_some_and(|current| !current.suspended && current.send_is_open())
    }

    fn stream_packets_are_current(
        &self,
        lease: &LocalStreamLease,
        packets: &[VideoPacket],
    ) -> bool {
        if !self.stream_lease_can_publish(lease) || packets.is_empty() {
            return false;
        }
        let Some(active) = self
            .local_member_tx
            .as_ref()
            .and_then(|tx| tx.borrow().0.active_stream.clone())
        else {
            return false;
        };
        active.stream_generation == lease.stream_generation
            && packets.iter().all(|packet| {
                packet.header.stream_id == VIDEO_MEDIA_STREAM_ID as u8
                    && packet.header.packet_type == lanvox_proto::MediaPacketType::Video
                    && lanvox_video::frame_at_or_after(
                        packet.header.frame_id,
                        active.first_frame_id,
                    )
            })
    }

    /// Change only the local member-owned stream and preserve audio/name state.
    /// None means invalid state or exhausted authority, Some(false) is a no-op.
    fn set_local_stream(&mut self, stream: Option<MemberStreamState>) -> Option<bool> {
        let (mut owned, revision) = self.local_member_tx.as_ref()?.borrow().clone();
        if owned.active_stream == stream {
            return Some(false);
        }
        owned.active_stream = stream;
        owned.validate().ok()?;
        let Some(revision) = revision.checked_add(1) else {
            self.local_member_tx = None;
            if let Some(lease) = self.local_stream_lease.take() {
                lease.retire();
            }
            self.log(
                "error",
                "Member state revision exhausted; rejoin to establish a fresh session",
            );
            return None;
        };
        let id = self.endpoint.as_ref()?.peer_id.clone();
        let member = self.room_state.members.get_mut(&id)?;
        member.active_stream = owned
            .active_stream
            .as_ref()
            .map(|stream| stream.metadata.clone());
        member.state_version = revision;
        self.local_member_tx
            .as_ref()?
            .send_replace((owned, revision));
        Some(true)
    }

    fn update_peer(&mut self, peer: PeerNodeInfo) -> bool {
        if self
            .endpoint
            .as_ref()
            .is_some_and(|ep| ep.peer_id == peer.peer_id)
            || self.peers.get(&peer.peer_id) == Some(&peer)
        {
            return false;
        }
        if !self.peers.contains_key(&peer.peer_id) {
            self.log("info", format!("Peer joined: {}", peer.peer_id));
        }
        let member = self
            .room_state
            .members
            .entry(peer.peer_id.clone())
            .or_insert_with(|| PeerMemberState {
                peer_id: peer.peer_id.clone(),
                // Overlay discovery does not carry a LanVox display name; signaling
                // can later replace this fallback without fabricating remote identity.
                display_name: peer.peer_id.clone(),
                is_muted: false,
                is_deafened: false,
                is_speaking: false,
                active_stream: None,
                metrics: PeerLinkMetrics::default(),
                state_version: 0,
            });
        member.metrics.rtt_ms = peer.rtt_ms;
        member.metrics.is_direct_p2p = peer.is_direct_p2p;
        self.member_sync_status
            .entry(peer.peer_id.clone())
            .or_default();
        self.peers.insert(peer.peer_id.clone(), peer);
        true
    }

    fn remove_peer(&mut self, peer_id: &str) -> bool {
        self.remote_game_audio
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retire(peer_id);
        if self.peers.remove(peer_id).is_none() {
            return false;
        }
        self.room_state.members.remove(peer_id);
        self.member_sync_status.remove(peer_id);
        self.log("info", format!("Peer left: {peer_id}"));
        true
    }

    fn replace_peers(&mut self, peers: Vec<PeerNodeInfo>) -> bool {
        let peers: BTreeMap<_, _> = peers.into_iter().map(|p| (p.peer_id.clone(), p)).collect();
        let removed: Vec<_> = self
            .peers
            .keys()
            .filter(|id| !peers.contains_key(*id))
            .cloned()
            .collect();
        let mut changed = false;
        for id in removed {
            changed |= self.remove_peer(&id);
        }
        for peer in peers.into_values() {
            changed |= self.update_peer(peer);
        }
        changed
    }

    fn replan(&mut self, bitrate: u32) {
        if let Some(endpoint) = &self.endpoint {
            self.topology = TopologyPlanner::default().decide(
                &endpoint.peer_id,
                bitrate,
                &self
                    .room_state
                    .members
                    .values()
                    .cloned()
                    .collect::<Vec<_>>(),
                // A room's relay endpoint is not a codec-SFU capability.
                None,
            );
            // Media still fans out to authenticated peers. Recommendations do
            // not install a forwarding path; the legacy name implies no physical
            // directness through the network adapter.
            self.room_state.active_topology = MediaTopology::MeshDirect;
        }
    }

    fn publish(&self, tx: &broadcast::Sender<RoomSnapshot>) -> RoomSnapshot {
        let snapshot = self.snapshot();
        let _ = tx.send(snapshot.clone());
        snapshot
    }
}

fn merge_host_bootstrap_candidates(
    configured: &[String],
    public_ipv6: &[String],
    lan: &[String],
) -> Vec<String> {
    // Round-robin groups before applying the global 24-peer budget. Many
    // virtual LAN interfaces or configured relays cannot starve public IPv6.
    let sources = [configured, public_ipv6, lan];
    let count = sources
        .iter()
        .map(|source| source.len())
        .max()
        .unwrap_or(0)
        .min(24);
    let candidates: Vec<_> = (0..count)
        .flat_map(|index| {
            sources
                .iter()
                .filter_map(move |source| source.get(index).cloned())
        })
        .collect();
    lanvox_net::merge_bootstrap_peers_with_ipv6_assist(&candidates, &[])
}

/// Keep adapter cleanup armed across cancellation points, even when an injected
/// factory retains another Arc. Successful ownership transfer disarms it.
struct AdapterCleanup(Option<Arc<dyn NetworkAdapter>>);

impl AdapterCleanup {
    fn new(adapter: Arc<dyn NetworkAdapter>) -> Self {
        Self(Some(adapter))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }

    async fn disconnect(&mut self) -> Result<(), NetError> {
        let result = match &self.0 {
            Some(adapter) => adapter.disconnect().await,
            None => return Ok(()),
        };
        if result.is_ok() {
            self.disarm();
        }
        result
    }
}

impl Drop for AdapterCleanup {
    fn drop(&mut self) {
        if let (Some(adapter), Ok(runtime)) = (self.0.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(5), adapter.disconnect()).await;
            });
        }
    }
}

struct RoomSession {
    generation: [u8; 16],
    member_session_id: [u8; 16],
    presence_identity: Arc<lanvox_transport::QuicIdentity>,
    local_member_rx: tokio::sync::watch::Receiver<(lanvox_proto::LocalMemberState, u64)>,
    adapter: Option<Arc<dyn NetworkAdapter>>,
    listener: Option<JoinHandle<()>>,
    voice: Option<VoiceSession>,
    voice_discovery: Option<JoinHandle<()>>,
    voice_config: Option<tokio::sync::watch::Sender<Option<voice_lifecycle::RoomVoiceRequest>>>,
    voice_operation: Option<RoomVoiceLease>,
    voice_owner: Option<RoomVoiceLease>,
    member_bridge: Option<member_bridge::MemberSyncBridge>,
    video_feedback: StreamFeedbackTracker,
    // Transport allowlists are immutable; retain verified room bindings for the
    // next explicit voice startup rather than weakening live TLS authentication.
    voice_announcements: BTreeMap<String, VoicePeerAnnouncement>,
}

impl RoomSession {
    async fn shutdown(mut self) -> Result<(), NetError> {
        if let Some(lease) = &self.voice_operation {
            lease.gate.revoke();
        }
        if let Some(task) = self.voice_discovery.take() {
            task.abort();
            let _ = task.await;
        }
        if let Some(mut voice) = self.voice.take() {
            voice.stop().await;
        }
        if let Some(listener) = self.listener.take() {
            listener.abort();
            let _ = listener.await;
        }
        if let Some(adapter) = self.adapter.take() {
            AdapterCleanup::new(adapter).disconnect().await?;
        }
        Ok(())
    }
}

impl Drop for RoomSession {
    fn drop(&mut self) {
        if let Some(lease) = &self.voice_operation {
            lease.gate.revoke();
        }
        if let Some(task) = self.voice_discovery.take() {
            task.abort();
        }
        // Release hardware, workers and QUIC sockets before the overlay backend.
        self.voice.take();
        if let Some(listener) = self.listener.take() {
            listener.abort();
        }
        if let Some(adapter) = self.adapter.take() {
            // Best-effort cleanup when an engine is dropped without leave_room.
            // Explicit leave_room awaits shutdown before reporting completion.
            drop(AdapterCleanup::new(adapter));
        }
    }
}

#[cfg(test)]
mod tests;

pub struct LanVoxEngine {
    create_adapter: Arc<AdapterFactory>,
    config: EngineConfig,
    state: Arc<RwLock<EngineState>>,
    audio_controls: AudioControls,
    session: Arc<Mutex<Option<RoomSession>>>,
    snapshots_tx: broadcast::Sender<RoomSnapshot>,
}

impl Default for LanVoxEngine {
    fn default() -> Self {
        Self::with_default_adapters(EngineConfig::default())
    }
}

impl LanVoxEngine {
    /// Backwards-compatible injection: use this adapter for its mode, and create
    /// the other backends dynamically when a different room ticket is selected.
    pub fn new(adapter: Arc<dyn NetworkAdapter>, config: EngineConfig) -> Self {
        Self::with_adapter_factory(config, move |mode| {
            if adapter.mode() == mode {
                Ok(adapter.clone())
            } else {
                create_adapter(mode)
            }
        })
    }

    pub fn with_default_adapters(config: EngineConfig) -> Self {
        Self::with_adapter_factory(config, create_adapter)
    }

    pub fn with_adapter_factory<F>(config: EngineConfig, create_adapter: F) -> Self
    where
        F: Fn(NetworkMode) -> Result<Arc<dyn NetworkAdapter>, NetError> + Send + Sync + 'static,
    {
        let (snapshots_tx, _) = broadcast::channel(128);
        let mut state = EngineState::new(&config);
        state.log("info", "LanVox engine ready");
        Self {
            create_adapter: Arc::new(create_adapter),
            audio_controls: AudioControls::new(&config.audio)
                .with_transmit_gate(state.ptt.gate.clone()),
            config,
            state: Arc::new(RwLock::new(state)),
            session: Arc::new(Mutex::new(None)),
            snapshots_tx,
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Platform bridges can surface a failed native probe without mistaking it
    /// for a successful scan that found no IPv6. Callers must omit credentials.
    pub fn record_network_warning(&self, message: impl Into<String>) {
        let mut state = self.state.write().unwrap();
        state.log("warn", message);
        state.publish(&self.snapshots_tx);
    }

    /// Enumerates local interfaces only: no sockets or reachability probes.
    pub async fn probe_ipv6_capabilities(&self) -> Ipv6Capabilities {
        let caps = lanvox_net::probe_local_ipv6();
        self.apply_ipv6_capabilities(caps.clone());
        caps
    }

    fn apply_ipv6_capabilities(&self, caps: Ipv6Capabilities) {
        let mut state = self.state.write().unwrap();
        state.cached_ipv6_caps = caps;
        state.host_hint_probe_at = Instant::now();
        if state.refresh_host_ticket_hints() {
            state.publish(&self.snapshots_tx);
        }
    }

    pub async fn ipv6_assist_status(&self) -> Ipv6AssistStatus {
        self.state.read().unwrap().ipv6_assist_status()
    }

    pub async fn set_ipv6_assist_enabled(&self, enabled: bool) -> Ipv6AssistStatus {
        let mut state = self.state.write().unwrap();
        if state.ipv6_assist_enabled != enabled {
            state.ipv6_assist_enabled = enabled;
            state.log("info", format!("IPv6 client assistance enabled={enabled}"));
            state.refresh_host_ticket_hints();
            state.publish(&self.snapshots_tx);
        }
        state.ipv6_assist_status()
    }

    pub async fn create_room(
        &self,
        room_name: String,
        mode: NetworkMode,
        display_name: String,
        bootstrap_peers: Vec<String>,
        sfu_addr: Option<String>,
    ) -> Result<RoomSnapshot, CoreError> {
        let mut ticket = RoomTicket::generate(mode, room_name);
        ticket.bootstrap_peers = bootstrap_peers;
        ticket.sfu_addr = sfu_addr;
        self.connect_ticket(ticket, display_name, true, 0).await
    }

    pub async fn join_room_uri(
        &self,
        ticket_uri: &str,
        display_name: String,
    ) -> Result<RoomSnapshot, CoreError> {
        self.join_room_with_extra_bootstrap(ticket_uri, &display_name, Vec::new())
            .await
    }

    pub async fn join_room_with_extra_bootstrap(
        &self,
        ticket_uri: &str,
        display_name: &str,
        extra_bootstrap_peers: Vec<String>,
    ) -> Result<RoomSnapshot, CoreError> {
        self.join_room_with_bootstrap_sources(
            ticket_uri,
            display_name,
            Vec::new(),
            extra_bootstrap_peers,
            false,
        )
        .await
    }

    pub async fn join_room_with_bootstrap_sources(
        &self,
        ticket_uri: &str,
        display_name: &str,
        configured_peers: Vec<String>,
        ipv6_helpers: Vec<String>,
        host_invite: bool,
    ) -> Result<RoomSnapshot, CoreError> {
        // Decode before changing sessions: a malformed invite must not evict the
        // user from a healthy room or leak its URI into the diagnostics log.
        let mut ticket = RoomTicket::from_uri(ticket_uri)?;
        if ticket.mode != NetworkMode::EasyTier {
            return self
                .connect_ticket(ticket, display_name.into(), false, 0)
                .await;
        }
        ticket.bootstrap_peers.extend(configured_peers);
        let base = lanvox_net::merge_bootstrap_peers_with_ipv6_assist(&ticket.bootstrap_peers, &[]);
        ticket.bootstrap_peers =
            lanvox_net::merge_bootstrap_peers_with_ipv6_assist(&base, &ipv6_helpers);
        let helper_count = ticket.bootstrap_peers.len().saturating_sub(base.len());
        self.connect_ticket(ticket, display_name.into(), host_invite, helper_count)
            .await
    }

    /// Legacy endpoint-only entry point, using a default local display name.
    pub async fn join_room(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, CoreError> {
        self.connect_ticket(ticket.clone(), "Player".into(), false, 0)
            .await?
            .local_endpoint
            .ok_or(CoreError::NotInRoom)
    }

    async fn connect_ticket(
        &self,
        ticket: RoomTicket,
        display_name: String,
        embed_local_ipv6: bool,
        helper_count: usize,
    ) -> Result<RoomSnapshot, CoreError> {
        let ticket_uri = ticket.to_uri()?;
        lanvox_proto::LocalMemberState {
            display_name: display_name.clone(),
            is_muted: false,
            is_deafened: false,
            active_stream: None,
        }
        .validate()
        .map_err(|_| VoiceSessionError::Trust("invalid member display name"))?;
        let host_bootstrap_base = embed_local_ipv6.then(|| ticket.bootstrap_peers.clone());
        // Serialize the entire switch, including backend startup/shutdown. The
        // state lock itself is never held across an await.
        let mut session = self.session.lock().await;
        let adapter = (self.create_adapter)(ticket.mode)?;
        let presence_identity =
            Arc::new(lanvox_transport::QuicIdentity::generate().map_err(VoiceSessionError::from)?);
        // Subscribe before preparing or connecting the adapter.
        let events = adapter.subscribe_peers();
        // Relay admission is independently prepared before retiring a healthy
        // room. A missing/provision-mismatched relay must not evict its peers.
        let prepared = if ticket.mode == NetworkMode::Docker {
            Some(adapter.connect(&ticket).await?)
        } else {
            None
        };
        let mut prepared_cleanup = prepared
            .as_ref()
            .map(|_| AdapterCleanup::new(adapter.clone()));
        if let Err(error) = self.stop_session(&mut session).await {
            if let Some(cleanup) = &mut prepared_cleanup {
                let _ = cleanup.disconnect().await;
            }
            return Err(error);
        }
        let generation = rand::random();
        let audio = self.state.read().unwrap().audio.clone();
        let local_member = lanvox_proto::LocalMemberState {
            display_name: display_name.clone(),
            is_muted: audio.muted,
            is_deafened: audio.deafened,
            active_stream: None,
        };
        let (local_member_tx, local_member_rx) = tokio::sync::watch::channel((local_member, 1));
        let member_session_id = rand::random();
        *session = Some(RoomSession {
            generation,
            member_session_id,
            presence_identity,
            local_member_rx,
            adapter: Some(adapter.clone()),
            listener: None,
            voice: None,
            voice_discovery: None,
            voice_config: None,
            voice_operation: None,
            voice_owner: None,
            member_bridge: None,
            video_feedback: StreamFeedbackTracker::default(),
            voice_announcements: BTreeMap::new(),
        });
        if let Some(cleanup) = &mut prepared_cleanup {
            cleanup.disarm();
        }
        {
            let mut state = self.state.write().unwrap();
            state.log(
                "info",
                format!(
                    "Connecting to room {} ({:?})",
                    ticket.room_name, ticket.mode
                ),
            );
            state.publish(&self.snapshots_tx);
        }
        let connected = match prepared {
            Some(endpoint) => Ok(endpoint),
            None => adapter.connect(&ticket).await,
        };
        let endpoint = match connected {
            Ok(endpoint) => endpoint,
            Err(error) => {
                if let Some(failed) = session.take() {
                    let _ = failed.shutdown().await;
                }
                let mut state = self.state.write().unwrap();
                state.clear_room();
                state.log("error", format!("Could not join room: {error}"));
                state.publish(&self.snapshots_tx);
                return Err(error.into());
            }
        };
        if embed_local_ipv6 {
            self.probe_ipv6_capabilities().await;
        }
        let peers = adapter.peer_snapshot().await.unwrap_or_default();
        let snapshot = {
            let mut state = self.state.write().unwrap();
            state.active_ipv6_helper_count = helper_count;
            if helper_count != 0 {
                state.log(
                    "info",
                    format!("Merged {helper_count} extra IPv6 bootstrap helpers"),
                );
            }
            state.ticket = Some(ticket);
            state.ticket_uri = Some(ticket_uri);
            state.endpoint = Some(endpoint.clone());
            state.room_generation = Some(generation);
            state.local_member_session = Some(member_session_id);
            state.local_member_tx = Some(local_member_tx);
            state
                .member_sync_status
                .insert(endpoint.peer_id.clone(), MemberSyncStatus::Fresh);
            state.host_bootstrap_base = host_bootstrap_base;
            state.host_hint_probe_at = Instant::now();
            state.refresh_host_ticket_hints();
            let member = PeerMemberState {
                peer_id: endpoint.peer_id.clone(),
                display_name,
                is_muted: state.audio.muted,
                is_deafened: state.audio.deafened,
                is_speaking: false,
                active_stream: None,
                metrics: PeerLinkMetrics::default(),
                state_version: 1,
            };
            if let Some(tx) = &state.local_member_tx {
                tx.send_replace((
                    lanvox_proto::LocalMemberState {
                        display_name: member.display_name.clone(),
                        is_muted: member.is_muted,
                        is_deafened: member.is_deafened,
                        active_stream: None,
                    },
                    1,
                ));
            }
            state
                .room_state
                .members
                .insert(endpoint.peer_id.clone(), member);
            state.replace_peers(peers);
            state.replan(self.config.video.max_bitrate_kbps);
            let discovered = state.peers.len();
            state.log(
                "info",
                format!("Room started locally; discovered {discovered} peers"),
            );
            state.publish(&self.snapshots_tx)
        };
        let state = self.state.clone();
        let snapshots = self.snapshots_tx.clone();
        let bitrate = self.config.video.max_bitrate_kbps;
        let listener = tokio::spawn(Self::listen_peers(
            adapter,
            events,
            state,
            snapshots,
            bitrate,
            Arc::downgrade(&self.session),
            generation,
        ));
        session.as_mut().unwrap().listener = Some(listener);
        Ok(snapshot)
    }

    async fn stop_session(&self, session: &mut Option<RoomSession>) -> Result<(), CoreError> {
        let Some(old) = session.take() else {
            return Ok(());
        };
        {
            let mut state = self.state.write().unwrap();
            state.clear_room();
            state.publish(&self.snapshots_tx);
        }
        let result = old.shutdown().await;
        let mut state = self.state.write().unwrap();
        state.clear_room();
        match &result {
            Ok(()) => state.log("info", "Left room"),
            Err(error) => state.log("error", format!("Room shutdown error: {error}")),
        }
        state.publish(&self.snapshots_tx);
        result.map_err(CoreError::from)
    }

    pub async fn leave_room(&self) -> Result<(), CoreError> {
        // A constructing voice may hold the async session lock. Revoke before
        // waiting so it cannot commit or process audio while leave is pending.
        {
            let mut state = self.state.write().unwrap();
            state.retire_game_voice();
            state.ptt.clear_voice();
            state.refresh_ptt_projection(&self.snapshots_tx);
            if let Some(lease) = state.voice_authority.current.clone() {
                if lease.gate.revoke() {
                    state
                        .voice_authority
                        .phase(&lease, RoomVoicePhase::Stopped, None);
                }
            }
        }
        let mut session = self.session.lock().await;
        self.stop_session(&mut session).await
    }

    pub fn snapshot(&self) -> RoomSnapshot {
        self.state.read().unwrap().snapshot()
    }

    pub fn update_audio_state(
        &self,
        muted: bool,
        deafened: bool,
        noise_suppression: NoiseSuppressionMode,
    ) -> RoomSnapshot {
        let mut state = self.state.write().unwrap();
        let preference_changed =
            state.ptt.manual_muted != muted || state.audio.deafened != deafened;
        if preference_changed {
            state.ptt.invalidate_device();
        }
        state.ptt.manual_muted = muted;
        self.audio_controls
            .set_audio_state(muted, deafened, noise_suppression);
        let suppression_changed = state.audio.noise_suppression != noise_suppression;
        state.audio.deafened = deafened;
        state.audio.noise_suppression = noise_suppression;
        if preference_changed || suppression_changed {
            state.log(
                "info",
                format!(
                    "Audio updated: manual_muted={muted}, deafened={deafened}, suppression={noise_suppression:?}"
                ),
            );
        }
        let projected = state.refresh_ptt_projection(&self.snapshots_tx);
        if (preference_changed || suppression_changed) && !projected {
            state.publish(&self.snapshots_tx);
        }
        state.snapshot()
    }

    pub fn list_audio_devices(&self) -> Vec<AudioDeviceInfo> {
        lanvox_audio::list_audio_devices()
    }

    pub fn set_peer_volume(&self, peer_id: &str, volume_percent: u16) {
        self.audio_controls.set_peer_volume(peer_id, volume_percent);
    }

    pub fn set_input_gain(&self, gain_percent: u16) {
        self.audio_controls.set_input_gain(gain_percent);
    }

    /// Apply DSP options immediately and retain them across voice/room restarts.
    pub fn set_audio_dsp_options(&self, agc_enabled: bool, dtx_enabled: bool) {
        let mut state = self.state.write().unwrap();
        self.audio_controls
            .set_dsp_options(agc_enabled, dtx_enabled);
        if state.audio.agc_enabled == agc_enabled && state.audio.dtx_enabled == dtx_enabled {
            return;
        }
        state.audio.agc_enabled = agc_enabled;
        state.audio.dtx_enabled = dtx_enabled;
        state.publish(&self.snapshots_tx);
    }

    /// Save device IDs and hot-swap an active hardware-enabled voice session.
    /// None selects that direction's default device; virtual hosts stay virtual.
    /// Native setup runs off the caller thread. A failure keeps the current I/O
    /// and room alive, logs the error, and retains the preference for next launch.
    pub fn select_audio_devices(
        &self,
        input_device_id: Option<String>,
        output_device_id: Option<String>,
    ) {
        let rebind_incarnation = {
            let mut state = self.state.write().unwrap();
            if state.audio_devices_selected
                && state.audio.input_device_id == input_device_id
                && state.audio.output_device_id == output_device_id
            {
                return;
            }
            let incarnation = state.ptt.begin_device_rebind();
            state.retire_game_voice();
            state.refresh_ptt_projection(&self.snapshots_tx);
            state.audio.input_device_id = input_device_id;
            state.audio.output_device_id = output_device_id;
            state.audio_devices_selected = true;
            state.publish(&self.snapshots_tx);
            incarnation
        };
        // Never wait for the async session lock on a synchronous/UI caller.
        // If startup/connect holds it, queue the rebind rather than losing it.
        if let Ok(room) = self.session.try_lock() {
            if room
                .as_ref()
                .and_then(|room| room.voice.as_ref())
                .and_then(VoiceSession::active_device_selection)
                .is_none()
            {
                self.state
                    .write()
                    .unwrap()
                    .ptt
                    .finish_device_rebind(rebind_incarnation);
                return;
            }
        }
        let session = self.session.clone();
        let state = self.state.clone();
        let snapshots = self.snapshots_tx.clone();
        let worker = std::thread::Builder::new()
            .name("lanvox-audio-rebind".into())
            .spawn(move || {
                struct RebindGuard {
                    state: Arc<RwLock<EngineState>>,
                    incarnation: u64,
                    snapshots: broadcast::Sender<RoomSnapshot>,
                }
                impl Drop for RebindGuard {
                    fn drop(&mut self) {
                        let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
                        state.ptt.finish_device_rebind(self.incarnation);
                        state.refresh_ptt_projection(&self.snapshots);
                    }
                }
                let _guard = RebindGuard {
                    state: state.clone(),
                    incarnation: rebind_incarnation,
                    snapshots: snapshots.clone(),
                };
                let result = {
                    let room = session.blocking_lock();
                    let Some(voice) = room.as_ref().and_then(|room| room.voice.as_ref()) else {
                        return;
                    };
                    if voice.active_device_selection().is_none() {
                        return;
                    }
                    // Read after acquiring the session lock so queued requests
                    // always apply the latest preference, never an older one.
                    let selection = {
                        let state = state.read().unwrap();
                        AudioDeviceSelection {
                            input_device_id: state.audio.input_device_id.clone(),
                            output_device_id: state.audio.output_device_id.clone(),
                        }
                    };
                    voice.rebind_audio_devices(selection)
                };
                if let Err(error) = result {
                    tracing::warn!(%error, "could not switch audio devices; keeping current I/O");
                    let mut state = state.write().unwrap();
                    state.log("warn", format!("Could not switch audio devices: {error}"));
                    state.publish(&snapshots);
                }
            });
        if let Err(error) = worker {
            tracing::warn!(%error, "could not start audio device rebind worker");
            let mut state = self.state.write().unwrap();
            state.ptt.finish_device_rebind(rebind_incarnation);
            state.log(
                "warn",
                format!("Could not start audio device switch: {error}"),
            );
            state.publish(&self.snapshots_tx);
        }
    }

    pub fn selected_audio_devices(&self) -> (Option<String>, Option<String>) {
        let state = self.state.read().unwrap();
        (
            state.audio.input_device_id.clone(),
            state.audio.output_device_id.clone(),
        )
    }

    /// Verify a room-PSK announcement for a subsequent session's trusted list.
    /// Does not pin discovery data or silently alter a live QUIC allowlist.
    pub fn register_authenticated_voice_peer(
        &self,
        announcement: &VoicePeerAnnouncement,
        now_ms: u64,
    ) -> Result<TrustedVoicePeer, CoreError> {
        let state = self.state.read().unwrap();
        let ticket = state.ticket.as_ref().ok_or(CoreError::NotInRoom)?;
        Ok(announcement.verify(ticket, now_ms, voice_auth::VOICE_PEER_AUTH_MAX_SKEW_MS)?)
    }

    pub async fn local_voice_announcement(&self) -> Option<VoicePeerAnnouncement> {
        let room = self.session.lock().await;
        let voice = room.as_ref()?.voice.as_ref()?;
        let state = self.state.read().unwrap();
        let ticket = state.ticket.as_ref()?;
        let peer_id = &state.endpoint.as_ref()?.peer_id;
        Some(VoicePeerAnnouncement::sign_with_address(
            ticket,
            peer_id.clone(),
            voice.local_addr().ok()?,
            voice.local_fingerprint(),
            now_ms(),
        ))
    }

    /// Authenticate and retain unique remote pins for the next explicit voice
    /// startup. Existing live QUIC allowlists are deliberately not changed.
    /// Neither discovery nor a self-asserted media address is certificate trust.
    pub async fn register_remote_voice_announcements(
        &self,
        announcements: Vec<VoicePeerAnnouncement>,
    ) -> usize {
        let mut room = self.session.lock().await;
        let Some(room) = room.as_mut() else { return 0 };
        let local_id = self
            .state
            .read()
            .unwrap()
            .endpoint
            .as_ref()
            .map(|ep| ep.peer_id.clone());
        let local_pin = room.voice.as_ref().map(VoiceSession::local_fingerprint);
        let now = now_ms();
        room.voice_announcements.retain(|_, announcement| {
            self.register_authenticated_voice_peer(announcement, now)
                .is_ok()
        });
        let mut registered = HashSet::new();
        for announcement in announcements {
            if local_id.as_deref() == Some(announcement.peer_id.as_str()) {
                continue;
            }
            let Ok(trusted) = self.register_authenticated_voice_peer(&announcement, now) else {
                continue;
            };
            if local_pin == Some(trusted.fingerprint)
                || room.voice_announcements.values().any(|known| {
                    known.peer_id != trusted.peer_id && known.fingerprint == trusted.fingerprint
                })
                || (!room.voice_announcements.contains_key(&trusted.peer_id)
                    && room.voice_announcements.len() >= 64)
            {
                continue;
            }
            registered.insert(trusted.peer_id.clone());
            room.voice_announcements
                .insert(trusted.peer_id, announcement);
        }
        registered.len()
    }

    /// Replace local share authority before starting capture. The share remains
    /// pending until its first successfully encoded frame is published.
    pub fn begin_local_stream(&self) -> Option<LocalStreamLease> {
        let mut state = self.state.write().unwrap();
        self.begin_local_stream_in_state(&mut state)
    }

    /// Replace capture authority only while the caller's lease still belongs
    /// to the active share. Validation and replacement share one state lock,
    /// so a late metadata callback cannot attach itself to a different room.
    pub fn replace_local_stream(&self, old: &LocalStreamLease) -> Option<LocalStreamLease> {
        let mut state = self.state.write().unwrap();
        if !state.stream_lease_is_current(old) || old.send_fence.is_some() {
            return None;
        }
        self.begin_local_stream_in_state(&mut state)
    }

    /// A capture callback may revoke before taking engine locks. Poison never
    /// recovers sending authority from a potentially partial transaction.
    fn stream_authority_state(&self) -> Option<std::sync::RwLockWriteGuard<'_, EngineState>> {
        match self.state.write() {
            Ok(state) => Some(state),
            Err(poison) => {
                let state = poison.into_inner();
                if let Some(lease) = &state.local_stream_lease {
                    lease.retire();
                }
                None
            }
        }
    }

    pub fn begin_local_stream_guarded(
        &self,
        fence: lanvox_transport::MediaSendFence,
    ) -> Option<LocalStreamLease> {
        if !fence.is_child() || !fence.is_current() {
            return None;
        }
        let mut state = self.stream_authority_state()?;
        if !fence.bind_scope(state.room_generation?)
            || state
                .local_stream_lease
                .as_ref()
                .and_then(|lease| lease.send_fence.as_ref())
                .is_some_and(|current| current.same_authority(&fence))
        {
            return None;
        }
        let mut lease = self.begin_local_stream_in_state(&mut state)?;
        lease.send_fence = Some(fence);
        state.local_stream_lease = Some(lease.clone());
        Some(lease)
    }

    pub fn replace_local_stream_guarded(
        &self,
        old: &LocalStreamLease,
        fence: lanvox_transport::MediaSendFence,
    ) -> Option<LocalStreamLease> {
        if !fence.is_child() || !fence.is_current() {
            return None;
        }
        let mut state = self.stream_authority_state()?;
        if !state.stream_lease_is_current(old)
            || !fence.is_current()
            || old.send_fence.as_ref().is_some_and(|previous| {
                !previous.same_source(&fence) || previous.same_authority(&fence)
            })
        {
            return None;
        }
        if !fence.bind_scope(state.room_generation?) {
            return None;
        }
        let mut lease = self.begin_local_stream_in_state(&mut state)?;
        lease.send_fence = Some(fence);
        state.local_stream_lease = Some(lease.clone());
        Some(lease)
    }

    fn begin_local_stream_in_state(&self, state: &mut EngineState) -> Option<LocalStreamLease> {
        let room_generation = state.room_generation?;
        state.local_member_tx.as_ref()?;
        if let Some(lease) = state.local_stream_lease.take() {
            lease.retire();
        }
        let changed = state.set_local_stream(None)?;
        let Some(stream_generation) = state.local_stream_generation.checked_add(1) else {
            state.local_member_tx = None;
            state.log(
                "error",
                "Local stream generation exhausted; restart to establish fresh authority",
            );
            state.publish(&self.snapshots_tx);
            return None;
        };
        state.local_stream_generation = stream_generation;
        let lease = LocalStreamLease {
            owner: Arc::downgrade(&self.state),
            room_generation,
            stream_generation,
            frame_timeline: state.local_frame_timeline.clone(),
            send_fence: None,
            suspended: false,
            game_audio: Arc::new(std::sync::Mutex::new(None)),
        };
        state.local_stream_lease = Some(lease.clone());
        if changed {
            state.publish(&self.snapshots_tx);
        }
        Some(lease)
    }

    /// Publish actual encoder output once. Repeated identical publication is
    /// harmless; a different first frame or metadata requires a new lease.
    pub fn publish_local_stream(
        &self,
        lease: &LocalStreamLease,
        metadata: StreamMetadata,
        first_frame_id: u32,
    ) -> bool {
        let mut state = self.state.write().unwrap();
        if !state.stream_lease_can_publish(lease) {
            return false;
        }
        if metadata.codec != "lanvox-screen"
            || u64::from(metadata.width) * u64::from(metadata.height)
                > lanvox_video::MAX_FRAME_PIXELS
        {
            return false;
        }
        let stream = MemberStreamState {
            metadata,
            stream_generation: lease.stream_generation,
            first_frame_id,
        };
        if let Some(active) = state
            .local_member_tx
            .as_ref()
            .and_then(|tx| tx.borrow().0.active_stream.clone())
        {
            return active == stream;
        }
        // Only the source-ready native transaction may first publish game audio.
        if stream.metadata.has_game_audio {
            return false;
        }
        if state.local_stream_last_frame.is_some_and(|floor| {
            first_frame_id == floor || !lanvox_video::frame_at_or_after(first_frame_id, floor)
        }) {
            return false;
        }
        match state.set_local_stream(Some(stream)) {
            Some(changed) => {
                state.local_stream_last_frame = Some(first_frame_id);
                if changed {
                    state.publish(&self.snapshots_tx);
                }
                true
            }
            None => false,
        }
    }

    /// Stop only this lease. Late callbacks cannot clear a replacement share.
    pub fn stop_local_stream(&self, lease: &LocalStreamLease) -> bool {
        self.stop_local_stream_fail_closed(lease)
    }

    pub fn stop_local_stream_fail_closed(&self, lease: &LocalStreamLease) -> bool {
        // Revoke the caller's exact fence even if state is poisoned/stale. This
        // cannot close a successor, whose child authority must be distinct.
        lease.retire();
        let Some(mut state) = self.stream_authority_state() else {
            return false;
        };
        self.stop_local_stream_in_state(&mut state, lease)
    }

    /// Resize keeps the old room/current identity pending, so a new keyframe
    /// can replace it without an unconditional begin in a different room.
    pub fn suspend_local_stream_for_resize(&self, lease: &LocalStreamLease) -> bool {
        lease.retire();
        let Some(mut state) = self.stream_authority_state() else {
            return false;
        };
        if !state.stream_lease_is_current(lease) {
            return false;
        }
        if let Some(current) = &mut state.local_stream_lease {
            current.suspended = true;
        }
        match state.set_local_stream(None) {
            Some(changed) => {
                if changed {
                    state.publish(&self.snapshots_tx);
                }
                true
            }
            None => false,
        }
    }

    pub fn is_local_stream_current(&self, lease: &LocalStreamLease) -> bool {
        self.state.read().unwrap().stream_lease_is_current(lease)
    }

    /// Sample at most once per 250ms and emit at most one worst-path decision
    /// per second. These are local pressure/activity observations, not BWE or
    /// proof that the receiver acknowledged a video frame.
    pub async fn video_feedback_for_stream(
        &self,
        lease: &LocalStreamLease,
    ) -> Option<LeasedVideoFeedback> {
        let mut session = self.session.lock().await;
        let room = session.as_mut()?;
        if room.generation != lease.room_generation
            || !self.state.read().unwrap().stream_lease_is_published(lease)
        {
            return None;
        }
        let observations = room.voice.as_ref().map(VoiceSession::media_observations);
        // Synchronous replacement/stop can run while transport counters are
        // collected. Hold this final read through connection validation and
        // tracker commit so it cannot authorize the wrong published share.
        let state = self.state.read().unwrap();
        if !state.stream_lease_is_published(lease) {
            return None;
        }
        let tracker = &mut room.video_feedback;
        if tracker.lease.as_ref() != Some(lease) {
            *tracker = StreamFeedbackTracker {
                lease: Some(lease.clone()),
                ..Default::default()
            };
        }
        let (feedback, connections) = match (room.voice.as_ref(), observations) {
            (Some(voice), Some(observations)) => {
                let (feedback, fence) =
                    voice.with_current_media_observations(observations, |peers, unknown| {
                        if unknown {
                            tracker.aggregate.mark_unknown();
                        }
                        tracker.aggregate.sample(Instant::now(), peers)
                    });
                (feedback, Some(fence))
            }
            _ => (tracker.aggregate.sample(Instant::now(), None), None),
        };
        let feedback = feedback?;
        tracker.sequence = tracker.sequence.checked_add(1)?;
        Some(LeasedVideoFeedback {
            lease: lease.clone(),
            sequence: tracker.sequence,
            feedback,
            connections,
        })
    }

    pub fn is_video_feedback_current(&self, feedback: &LeasedVideoFeedback) -> bool {
        self.state
            .read()
            .unwrap()
            .stream_lease_is_published(&feedback.lease)
            && Instant::now()
                .checked_duration_since(feedback.feedback.observed_at)
                .is_some_and(|age| age <= network_feedback::FEEDBACK_TTL)
            && feedback
                .connections
                .as_ref()
                .is_none_or(|fence| fence.is_current())
    }

    /// Admit a frame only after acquiring the current room lock and rechecking
    /// capture authority. Pending/retired shares and old serial frames fail closed.
    pub async fn send_video_packets_for_stream(
        &self,
        lease: &LocalStreamLease,
        packets: Vec<VideoPacket>,
    ) -> usize {
        let room = self.session.lock().await;
        let state = self.state.read().unwrap();
        if !state.stream_packets_are_current(lease, &packets) {
            return 0;
        }
        room.as_ref()
            .filter(|room| room.generation == lease.room_generation)
            .and_then(|room| room.voice.as_ref())
            .map_or(0, |voice| match &lease.send_fence {
                Some(fence) => voice.send_video_packets_fenced(&packets, fence),
                None => voice.send_video_packets(&packets),
            })
    }

    /// Best-effort packet/peer deliveries admitted to the QUIC QoS queues; this
    /// is not an acknowledgment of reception or completed frame decoding.
    pub async fn send_video_packets(&self, packets: Vec<VideoPacket>) -> usize {
        self.session
            .lock()
            .await
            .as_ref()
            .and_then(|room| room.voice.as_ref())
            .map_or(0, |voice| voice.send_video_packets(&packets))
    }

    pub async fn take_video_keyframe_request(&self) -> bool {
        self.session
            .lock()
            .await
            .as_ref()
            .and_then(|room| room.voice.as_ref())
            .is_some_and(VoiceSession::take_video_keyframe_request)
    }

    pub async fn list_remote_video_peers(&self) -> Vec<RemotePeerVideoStats> {
        self.session
            .lock()
            .await
            .as_ref()
            .and_then(|room| room.voice.as_ref())
            .map(VoiceSession::list_remote_video_peers)
            .unwrap_or_default()
    }

    pub async fn remote_video_preview(&self, peer_id: &str) -> Option<CapturedFrame> {
        self.session
            .lock()
            .await
            .as_ref()
            .and_then(|room| room.voice.as_ref())
            .and_then(|voice| voice.remote_video_preview(peer_id))
    }

    pub fn audio_telemetry(&self) -> AudioTelemetry {
        self.audio_controls.telemetry()
    }

    /// Nonbreaking, explicit voice startup. Pins must be obtained from an
    /// authenticated room channel. Existing room-only callers remain valid and
    /// do not unexpectedly open microphone hardware or trust discovery data.
    pub async fn start_voice_session(
        &self,
        identity: &lanvox_transport::QuicIdentity,
        trusted_peers: Vec<TrustedVoicePeer>,
        config: VoiceSessionConfig,
    ) -> Result<std::net::SocketAddr, CoreError> {
        self.start_voice_session_in_generation(identity, trusted_peers, config, None, None)
            .await
    }

    async fn start_voice_session_in_generation(
        &self,
        identity: &lanvox_transport::QuicIdentity,
        mut trusted_peers: Vec<TrustedVoicePeer>,
        mut config: VoiceSessionConfig,
        generation: Option<[u8; 16]>,
        lease: Option<&RoomVoiceLease>,
    ) -> Result<std::net::SocketAddr, CoreError> {
        // Register before waiting for session: stop/leave must invalidate even
        // a startup that has not reached its constructor or acquired session.
        let (voice_attempt, room_generation) = {
            let mut state = self.state.write().unwrap();
            let room_generation = state.room_generation.ok_or(CoreError::NotInRoom)?;
            if generation.is_some_and(|generation| generation != room_generation) {
                return Err(CoreError::NotInRoom);
            }
            if lease.is_some_and(|lease| !state.voice_authority.is_current(lease))
                || (lease.is_none() && state.voice_authority.current.is_some())
            {
                return Err(VoiceSessionError::Stopped.into());
            }
            let attempt = state.ptt.begin_voice_start();
            state.retire_game_voice();
            state.refresh_ptt_projection(&self.snapshots_tx);
            (attempt, room_generation)
        };
        let mut room = self.session.lock().await;
        let room = room.as_mut().ok_or(CoreError::NotInRoom)?;
        if room.generation != room_generation {
            return Err(CoreError::NotInRoom);
        }
        {
            let state = self.state.read().unwrap();
            if state.room_generation != Some(room_generation)
                || !state.ptt.attempt_is_current(voice_attempt)
                || lease.is_some_and(|lease| !state.voice_authority.is_current(lease))
                || (lease.is_none() && state.voice_authority.current.is_some())
            {
                return Err(VoiceSessionError::Stopped.into());
            }
            let ticket = state.ticket.as_ref().ok_or(CoreError::NotInRoom)?;
            let now = now_ms();
            // Expired cached announcements never silently become startup pins.
            room.voice_announcements.retain(|_, announcement| {
                announcement
                    .verify(ticket, now, voice_auth::VOICE_PEER_AUTH_MAX_SKEW_MS)
                    .is_ok()
            });
            // Managed presence supplies its current confirmed/pin-filtered set;
            // an older service announcement must not reintroduce a retired pin.
            for announcement in room
                .voice_announcements
                .values()
                .filter(|_| generation.is_none())
            {
                if let Some(existing) = trusted_peers
                    .iter()
                    .find(|peer| peer.peer_id == announcement.peer_id)
                {
                    if existing.fingerprint != announcement.fingerprint {
                        return Err(VoiceSessionError::Trust(
                            "conflicting authenticated voice pins",
                        )
                        .into());
                    }
                } else {
                    trusted_peers.push(TrustedVoicePeer {
                        peer_id: announcement.peer_id.clone(),
                        fingerprint: announcement.fingerprint,
                    });
                }
            }
        }
        if let Some(mut voice) = room.voice.take() {
            room.voice_owner = None;
            voice.stop().await;
        }
        let id = {
            let state = self.state.read().unwrap();
            state.apply_audio_preferences(&mut config);
            state
                .endpoint
                .as_ref()
                .ok_or(CoreError::NotInRoom)?
                .peer_id
                .clone()
        };
        let controls = lease.map_or_else(
            || self.audio_controls.clone(),
            |lease| self.audio_controls.for_operation(lease.gate.clone()),
        );
        if let Some(lease) = lease {
            let mut state = self.state.write().unwrap();
            if !state.voice_authority.is_current(lease) {
                return Err(VoiceSessionError::Stopped.into());
            }
            state
                .voice_authority
                .phase(lease, RoomVoicePhase::StartingMedia, None);
        }
        let result = VoiceSession::start_with_controls_and_member_sync(
            room.adapter.as_ref().ok_or(CoreError::NotInRoom)?.clone(),
            id,
            identity,
            trusted_peers,
            config,
            controls,
            room.member_bridge.clone(),
        )
        .await;
        let mut voice = match result {
            Ok(voice) => voice,
            Err(error) => {
                if let Some(lease) = lease {
                    let mut state = self.state.write().unwrap();
                    if state.voice_authority.is_current(lease) {
                        lease.gate.revoke();
                        state.voice_authority.phase(
                            lease,
                            RoomVoicePhase::Failed,
                            Some(VoiceInterruptionReason::DeviceError),
                        );
                    }
                }
                return Err(error.into());
            }
        };
        let address = voice.local_addr()?;
        // Actual voice incarnation and optional operation permission commit
        // under the same authority lock. stop/leave/rebind can synchronously
        // invalidate a pending desktop lease=None constructor before this point.
        let committed = {
            let mut state = self.state.write().unwrap();
            let lease_current = lease.map_or_else(
                || state.voice_authority.current.is_none(),
                |lease| state.voice_authority.is_current(lease),
            );
            if state.room_generation != Some(room.generation)
                || !state.ptt.attempt_is_current(voice_attempt)
                || !lease_current
                || lease.is_some_and(|lease| !lease.gate.enable())
            {
                false
            } else {
                let installed = state.ptt.install_voice(voice_attempt, voice.controls());
                if installed {
                    state.game_voice = Some(voice.game_lifetime.clone());
                    state.game_channels = Some(voice.channels());
                    if let Some(lease) = lease {
                        state
                            .voice_authority
                            .phase(lease, RoomVoicePhase::MediaRunning, None);
                    }
                    state.refresh_ptt_projection(&self.snapshots_tx);
                }
                installed
            }
        };
        if !committed {
            voice.stop().await;
            return Err(VoiceSessionError::Stopped.into());
        }
        room.voice_owner = lease.cloned();
        room.voice = Some(voice);
        Ok(address)
    }

    pub async fn connect_voice_peer(
        &self,
        peer_id: &str,
        address: std::net::SocketAddr,
    ) -> Result<(), CoreError> {
        self.connect_voice_peer_in_generation(peer_id, address, None, None)
            .await
    }

    async fn connect_voice_peer_in_generation(
        &self,
        peer_id: &str,
        address: std::net::SocketAddr,
        generation: Option<[u8; 16]>,
        lease: Option<&RoomVoiceLease>,
    ) -> Result<(), CoreError> {
        let connector = {
            let room = self.session.lock().await;
            if generation.is_some_and(|generation| {
                room.as_ref()
                    .is_none_or(|room| room.generation != generation)
            }) {
                return Err(CoreError::NotInRoom);
            }
            if room.as_ref().and_then(|room| room.voice_owner.as_ref()) != lease
                || lease.is_some_and(|lease| !self.room_voice_is_current(lease))
            {
                return Err(VoiceSessionError::Stopped.into());
            }
            room.as_ref()
                .and_then(|room| room.voice.as_ref())
                .ok_or(VoiceSessionError::Stopped)?
                .peer_connector()?
        };
        connector.connect_peer(peer_id, address).await?;
        Ok(())
    }

    /// Virtual input/output for embedders and no-soundcard hosts. Consumers must
    /// not compete with CPAL on these queues when device I/O is enabled.
    pub async fn voice_audio_channels(&self) -> Option<AudioChannels> {
        self.session
            .lock()
            .await
            .as_ref()
            .and_then(|room| room.voice.as_ref())
            .map(VoiceSession::channels)
    }

    /// Current per-connection local sending selection, never cached across reconnects.
    pub async fn voice_codec_status(&self) -> Vec<VoiceCodecStatus> {
        self.session
            .lock()
            .await
            .as_ref()
            .and_then(|room| room.voice.as_ref())
            .map(VoiceSession::voice_codec_status)
            .unwrap_or_default()
    }

    pub async fn stop_voice_session(&self) {
        {
            let mut state = self.state.write().unwrap();
            state.retire_game_voice();
            state.ptt.clear_voice();
            state.refresh_ptt_projection(&self.snapshots_tx);
            if let Some(lease) = state.voice_authority.current.clone() {
                if lease.gate.revoke() {
                    state
                        .voice_authority
                        .phase(&lease, RoomVoicePhase::Stopped, None);
                }
            }
        }
        let mut room = self.session.lock().await;
        if let Some(config) = room.as_ref().and_then(|room| room.voice_config.as_ref()) {
            config.send_replace(None);
        }
        if let Some(mut voice) = room.as_mut().and_then(|room| {
            room.voice_owner = None;
            room.voice.take()
        }) {
            voice.stop().await;
        }
    }

    pub fn subscribe_snapshots(&self) -> broadcast::Receiver<RoomSnapshot> {
        self.snapshots_tx.subscribe()
    }

    pub async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        self.state.read().unwrap().endpoint.clone()
    }

    async fn refresh_adapter(
        adapter: &dyn NetworkAdapter,
        state: &RwLock<EngineState>,
        snapshots: &broadcast::Sender<RoomSnapshot>,
        bitrate: u32,
        lagged: bool,
        generation: Option<[u8; 16]>,
    ) -> bool {
        let Some(expected_generation) =
            generation.or_else(|| state.read().unwrap().room_generation)
        else {
            return false;
        };
        let endpoint = adapter.local_endpoint().await;
        let peers = adapter.peer_snapshot().await;
        let reprobe = {
            let state = state.read().unwrap();
            state.host_bootstrap_base.is_some()
                && state.host_hint_probe_at.elapsed() >= Duration::from_secs(5)
        };
        let capabilities = reprobe.then(lanvox_net::probe_local_ipv6);
        let mut state = state.write().unwrap();
        if state.room_generation != Some(expected_generation) {
            return false;
        }
        if adapter.mode() == NetworkMode::Docker
            && endpoint.is_none()
            && state
                .ticket
                .as_ref()
                .is_some_and(|ticket| ticket.mode == NetworkMode::Docker)
        {
            state.clear_room();
            state.log(
                "error",
                "Docker relay disconnected; rejoin the room to reconnect",
            );
            state.publish(snapshots);
            return true;
        }
        let mut changed = false;
        if let Some(endpoint) = endpoint {
            if state.endpoint.as_ref() != Some(&endpoint) {
                // Keep the local member identity in step with the endpoint. The
                // usual case is only a DHCP IPv4 or listener-address change.
                if let Some(old_id) = state.endpoint.as_ref().map(|ep| ep.peer_id.clone()) {
                    if old_id != endpoint.peer_id {
                        if let Some(mut member) = state.room_state.members.remove(&old_id) {
                            member.peer_id = endpoint.peer_id.clone();
                            state
                                .room_state
                                .members
                                .insert(member.peer_id.clone(), member);
                        }
                    }
                }
                state.endpoint = Some(endpoint);
                changed = true;
            }
        }
        if let Some(capabilities) = capabilities {
            state.cached_ipv6_caps = capabilities;
            state.host_hint_probe_at = Instant::now();
        }
        if changed || reprobe {
            changed |= state.refresh_host_ticket_hints();
        }
        if let Some(peers) = peers {
            changed |= state.replace_peers(peers);
        }
        if lagged {
            state.log(
                "warn",
                "Peer event receiver lagged; resynchronized from backend snapshot",
            );
            changed = true;
        }
        if changed {
            state.replan(bitrate);
            state.publish(snapshots);
        }
        false
    }

    async fn listen_peers(
        adapter: Arc<dyn NetworkAdapter>,
        mut events: broadcast::Receiver<PeerTopologyEvent>,
        state: Arc<RwLock<EngineState>>,
        snapshots: broadcast::Sender<RoomSnapshot>,
        bitrate: u32,
        session: std::sync::Weak<Mutex<Option<RoomSession>>>,
        generation: [u8; 16],
    ) {
        let mut refresh = tokio::time::interval(Duration::from_secs(1));
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if state.read().unwrap().room_generation != Some(generation) {
                break;
            }
            let disconnected;
            tokio::select! {
                event = events.recv() => {
                    match event {
                        Ok(event) => {
                            let mut state = state.write().unwrap();
                            if state.room_generation != Some(generation) { break; }
                            let changed = match event {
                                PeerTopologyEvent::PeerJoined(peer) | PeerTopologyEvent::PeerUpdated(peer) => state.update_peer(peer),
                                PeerTopologyEvent::PeerLeft { peer_id } => state.remove_peer(&peer_id),
                            };
                            if changed {
                                state.replan(bitrate);
                                state.publish(&snapshots);
                            }
                            disconnected = false;
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            disconnected = Self::refresh_adapter(adapter.as_ref(), &state, &snapshots, bitrate, true, Some(generation)).await;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = refresh.tick() => {
                    disconnected = Self::refresh_adapter(adapter.as_ref(), &state, &snapshots, bitrate, false, Some(generation)).await;
                }
            }
            if disconnected {
                let Some(session) = session.upgrade() else {
                    break;
                };
                let mut current = session.lock().await;
                if current
                    .as_ref()
                    .is_some_and(|room| room.generation == generation)
                {
                    let mut failed = current.take().unwrap();
                    // This task is the listener: detach its handle before shutdown
                    // so cleanup never aborts or awaits itself.
                    failed.listener.take();
                    let _ = failed.shutdown().await;
                }
                break;
            }
        }
    }
}
