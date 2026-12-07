pub mod topology;
pub mod voice_auth;
pub mod voice_session;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lanvox_audio::{AudioChannels, AudioControls, AudioDeviceSelection, AudioPipelineConfig};
use lanvox_net::{LocalEndpoint, NetError, NetworkAdapter, PeerNodeInfo, PeerTopologyEvent};
use lanvox_proto::{NetworkMode, PeerLinkMetrics, PeerMemberState, ProtoError, RoomTicket};
use lanvox_transport::TransportConfig;
use lanvox_video::VideoEncoderConfig;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinHandle;

pub use lanvox_audio::{
    AudioDeviceInfo, AudioTelemetry, NoiseSuppressionMode, SystemAudioCaptureMode,
};
pub use lanvox_net::adapters::create_adapter;
pub use topology::{MediaTopology, TopologyDecision, TopologyPlanner};
pub use voice_auth::VoicePeerAnnouncement;
pub use voice_session::{TrustedVoicePeer, VoiceSession, VoiceSessionConfig, VoiceSessionError};

const MAX_LOG_ENTRIES: usize = 100;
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoomState {
    pub members: BTreeMap<String, PeerMemberState>,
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
    topology: TopologyDecision,
    audio: LocalAudioUiState,
    // Distinguish untouched per-launch selections from an explicit reset to
    // default devices via select_audio_devices(None, None).
    audio_devices_selected: bool,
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
            topology: Self::idle_topology(),
            audio: LocalAudioUiState::from_config(&config.audio),
            audio_devices_selected: false,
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
        RoomSnapshot {
            ticket: self.ticket.clone(),
            ticket_uri: self.ticket_uri.clone(),
            local_endpoint: self.endpoint.clone(),
            peers: self.peers.values().cloned().collect(),
            room_state: self.room_state.clone(),
            topology: self.topology.clone(),
            audio: self.audio.clone(),
            logs: self.logs.iter().cloned().collect(),
        }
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

    fn clear_room(&mut self) {
        self.ticket = None;
        self.ticket_uri = None;
        self.endpoint = None;
        self.peers.clear();
        self.room_state = RoomState::default();
        self.topology = Self::idle_topology();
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
        member.state_version = member.state_version.saturating_add(1);
        self.peers.insert(peer.peer_id.clone(), peer);
        true
    }

    fn remove_peer(&mut self, peer_id: &str) -> bool {
        if self.peers.remove(peer_id).is_none() {
            return false;
        }
        self.room_state.members.remove(peer_id);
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
                self.ticket.as_ref().and_then(|t| t.sfu_addr.as_deref()),
            );
            self.room_state.active_topology = self.topology.topology.clone();
        }
    }

    fn publish(&self, tx: &broadcast::Sender<RoomSnapshot>) -> RoomSnapshot {
        let snapshot = self.snapshot();
        let _ = tx.send(snapshot.clone());
        snapshot
    }
}

struct RoomSession {
    adapter: Option<Arc<dyn NetworkAdapter>>,
    listener: Option<JoinHandle<()>>,
    voice: Option<VoiceSession>,
}

impl RoomSession {
    async fn shutdown(mut self) -> Result<(), NetError> {
        if let Some(mut voice) = self.voice.take() {
            voice.stop().await;
        }
        if let Some(listener) = self.listener.take() {
            listener.abort();
            let _ = listener.await;
        }
        if let Some(adapter) = self.adapter.take() {
            adapter.disconnect().await?;
        }
        Ok(())
    }
}

impl Drop for RoomSession {
    fn drop(&mut self) {
        // Release hardware, workers and QUIC sockets before the overlay backend.
        self.voice.take();
        if let Some(listener) = self.listener.take() {
            listener.abort();
        }
        if let Some(adapter) = self.adapter.take() {
            // Best-effort cleanup when an engine is dropped without leave_room.
            // Explicit leave_room awaits shutdown before reporting completion.
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let _ = adapter.disconnect().await;
                });
            }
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
            audio_controls: AudioControls::new(&config.audio),
            config,
            state: Arc::new(RwLock::new(state)),
            session: Arc::new(Mutex::new(None)),
            snapshots_tx,
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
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
        self.connect_ticket(ticket, display_name).await
    }

    pub async fn join_room_uri(
        &self,
        ticket_uri: &str,
        display_name: String,
    ) -> Result<RoomSnapshot, CoreError> {
        // Decode before changing sessions: a malformed invite must not evict the
        // user from a healthy room or leak its URI into the diagnostics log.
        let ticket = RoomTicket::from_uri(ticket_uri)?;
        self.connect_ticket(ticket, display_name).await
    }

    /// Legacy endpoint-only entry point, using a default local display name.
    pub async fn join_room(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, CoreError> {
        self.connect_ticket(ticket.clone(), "Player".into())
            .await?
            .local_endpoint
            .ok_or(CoreError::NotInRoom)
    }

    async fn connect_ticket(
        &self,
        ticket: RoomTicket,
        display_name: String,
    ) -> Result<RoomSnapshot, CoreError> {
        let ticket_uri = ticket.to_uri()?;
        // Serialize the entire switch, including backend startup/shutdown. The
        // state lock itself is never held across an await.
        let mut session = self.session.lock().await;
        let adapter = (self.create_adapter)(ticket.mode)?;
        self.stop_session(&mut session).await?;
        let events = adapter.subscribe_peers(); // Subscribe BEFORE connect.
        *session = Some(RoomSession {
            adapter: Some(adapter.clone()),
            listener: None,
            voice: None,
        });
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
        let endpoint = match adapter.connect(&ticket).await {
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
        let peers = adapter.peer_snapshot().await.unwrap_or_default();
        let snapshot = {
            let mut state = self.state.write().unwrap();
            state.ticket = Some(ticket);
            state.ticket_uri = Some(ticket_uri);
            state.endpoint = Some(endpoint.clone());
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
            state
                .room_state
                .members
                .insert(endpoint.peer_id.clone(), member);
            state.replace_peers(peers);
            state.replan(self.config.video.max_bitrate_kbps);
            state.log("info", format!("Joined room as {}", endpoint.peer_id));
            state.publish(&self.snapshots_tx)
        };
        let state = self.state.clone();
        let snapshots = self.snapshots_tx.clone();
        let bitrate = self.config.video.max_bitrate_kbps;
        let listener = tokio::spawn(Self::listen_peers(
            adapter, events, state, snapshots, bitrate,
        ));
        session.as_mut().unwrap().listener = Some(listener);
        Ok(snapshot)
    }

    async fn stop_session(&self, session: &mut Option<RoomSession>) -> Result<(), CoreError> {
        let Some(old) = session.take() else {
            return Ok(());
        };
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
        self.audio_controls
            .set_audio_state(muted, deafened, noise_suppression);
        if state.audio.muted == muted
            && state.audio.deafened == deafened
            && state.audio.noise_suppression == noise_suppression
        {
            return state.snapshot();
        }
        state.audio.muted = muted;
        state.audio.deafened = deafened;
        state.audio.noise_suppression = noise_suppression;
        if let Some(id) = state.endpoint.as_ref().map(|ep| ep.peer_id.clone()) {
            if let Some(member) = state.room_state.members.get_mut(&id) {
                member.is_muted = muted;
                member.is_deafened = deafened;
                member.state_version = member.state_version.saturating_add(1);
            }
        }
        state.log("info", format!("Audio updated: muted={muted}, deafened={deafened}, suppression={noise_suppression:?}"));
        state.publish(&self.snapshots_tx)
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
        {
            let mut state = self.state.write().unwrap();
            if state.audio_devices_selected
                && state.audio.input_device_id == input_device_id
                && state.audio.output_device_id == output_device_id
            {
                return;
            }
            state.audio.input_device_id = input_device_id;
            state.audio.output_device_id = output_device_id;
            state.audio_devices_selected = true;
            state.publish(&self.snapshots_tx);
        }
        // Never wait for the async session lock on a synchronous/UI caller.
        // If startup/connect holds it, queue the rebind rather than losing it.
        if let Ok(room) = self.session.try_lock() {
            if room
                .as_ref()
                .and_then(|room| room.voice.as_ref())
                .and_then(VoiceSession::active_device_selection)
                .is_none()
            {
                return;
            }
        }
        let session = self.session.clone();
        let state = self.state.clone();
        let snapshots = self.snapshots_tx.clone();
        let worker = std::thread::Builder::new()
            .name("lanvox-audio-rebind".into())
            .spawn(move || {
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
        mut config: VoiceSessionConfig,
    ) -> Result<std::net::SocketAddr, CoreError> {
        let mut room = self.session.lock().await;
        let room = room.as_mut().ok_or(CoreError::NotInRoom)?;
        if let Some(mut voice) = room.voice.take() {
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
        let voice = VoiceSession::start_with_controls(
            room.adapter.as_ref().ok_or(CoreError::NotInRoom)?.clone(),
            id,
            identity,
            trusted_peers,
            config,
            self.audio_controls.clone(),
        )
        .await?;
        let address = voice.local_addr()?;
        room.voice = Some(voice);
        Ok(address)
    }

    pub async fn connect_voice_peer(
        &self,
        peer_id: &str,
        address: std::net::SocketAddr,
    ) -> Result<(), CoreError> {
        let room = self.session.lock().await;
        let voice = room
            .as_ref()
            .and_then(|room| room.voice.as_ref())
            .ok_or(VoiceSessionError::Stopped)?;
        voice.connect_peer(peer_id, address).await?;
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

    pub async fn stop_voice_session(&self) {
        let mut room = self.session.lock().await;
        if let Some(mut voice) = room.as_mut().and_then(|room| room.voice.take()) {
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
    ) {
        let endpoint = adapter.local_endpoint().await;
        let peers = adapter.peer_snapshot().await;
        let mut state = state.write().unwrap();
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
    }

    async fn listen_peers(
        adapter: Arc<dyn NetworkAdapter>,
        mut events: broadcast::Receiver<PeerTopologyEvent>,
        state: Arc<RwLock<EngineState>>,
        snapshots: broadcast::Sender<RoomSnapshot>,
        bitrate: u32,
    ) {
        let mut refresh = tokio::time::interval(Duration::from_secs(1));
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                event = events.recv() => {
                    match event {
                        Ok(event) => {
                            let mut state = state.write().unwrap();
                            let changed = match event {
                                PeerTopologyEvent::PeerJoined(peer) | PeerTopologyEvent::PeerUpdated(peer) => state.update_peer(peer),
                                PeerTopologyEvent::PeerLeft { peer_id } => state.remove_peer(&peer_id),
                            };
                            if changed {
                                state.replan(bitrate);
                                state.publish(&snapshots);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            Self::refresh_adapter(adapter.as_ref(), &state, &snapshots, bitrate, true).await;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = refresh.tick() => {
                    Self::refresh_adapter(adapter.as_ref(), &state, &snapshots, bitrate, false).await;
                }
            }
        }
    }
}
