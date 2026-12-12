//! Explicit process-audio consent, bounded native selection pins and one capture owner.
//! Publication/transport authority remains in StreamPublication and the engine.
#[cfg(all(test, windows))]
#[path = "game_audio_client_tests.rs"]
mod manager_e2e_tests;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lanvox_audio::{
    prepare_process_loopback, GameAudioOpusCodec, GameAudioSourceGate, LoopbackCaptureMode,
    LoopbackError, LoopbackOwner, LoopbackPcmReceiver, LoopbackPhase, LoopbackSelection,
};
use lanvox_core::{GameAudioPreparation, LanVoxEngine, LocalGameAudioLease, LocalStreamLease};
use lanvox_transport::MediaSendFence;
use lanvox_video::{CaptureSource, CaptureSourceDescriptor};
use serde::{Deserialize, Serialize};
use tauri::State;

use super::{AppState, ScreenShareManager, StreamPublication};

const TICK: Duration = Duration::from_millis(20);
const SELECTION_TTL: Duration = Duration::from_secs(30);
const PUBLICATION_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SELECTIONS: usize = 128;
static NEXT_MANAGER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GameAudioMode {
    Disabled,
    IncludeProcessTree,
    ExcludeLanvoxTree,
}
#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CapturePhase {
    Disabled,
    Preparing,
    ActivationPending,
    ReadyNoPackets,
    Live,
    Stopping,
    Stopped,
    Failed,
    CleanupUnconfirmed,
}
#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PublicationState {
    NotPublished,
    Preparing,
    Committed,
    Retired,
}
#[derive(Clone, Default, Serialize, PartialEq, Eq)]
pub(crate) struct GameAudioContext {
    pub room_generation: Option<String>,
    pub voice_operation: Option<String>,
    pub share_binding_id: Option<String>,
}
#[derive(Clone, Serialize)]
pub(crate) struct GameAudioReceiverDto {
    pub peer_id: String,
    pub member_session_id: Option<String>,
    pub share_generation: Option<String>,
    pub declaration: String,
    pub received_packets: String,
    pub decoded_frames: String,
    pub rendered_frames: String,
    pub volume_percent: u16,
    pub muted: bool,
    pub reason: Option<String>,
}
#[derive(Clone, Serialize)]
pub(crate) struct GameAudioStatus {
    pub supported: bool,
    pub capture_supported: bool,
    pub context: GameAudioContext,
    pub phase: CapturePhase,
    pub publication_state: PublicationState,
    pub requested_mode: GameAudioMode,
    pub operation_id: Option<String>,
    pub source_identity: Option<String>,
    pub app_label: Option<String>,
    pub share_generation: Option<String>,
    pub reason: Option<String>,
    pub cleanup_confirmed: bool,
    pub can_retry: bool,
    pub revision: String,
    pub captured_blocks: String,
    pub encoded_packets: String,
    pub admitted_packets: String,
    pub selected_peer_id: Option<String>,
    pub receivers: Vec<GameAudioReceiverDto>,
}
#[derive(Clone, Serialize)]
pub(crate) struct LoopbackSelectionDto {
    pub selection_id: String,
    pub app_label: String,
    pub bound_video_source_id: Option<String>,
}
#[derive(Serialize)]
pub(crate) struct LoopbackSelections {
    pub share_binding_id: Option<String>,
    pub selections: Vec<LoopbackSelectionDto>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartGameAudioRequest {
    pub mode: GameAudioMode,
    pub selection_id: Option<String>,
    pub share_binding_id: String,
}
struct SelectionPin {
    pin: LoopbackSelection,
    dto: LoopbackSelectionDto,
    created: Instant,
}
struct Binding {
    id: String,
    room: String,
    voice: String,
    publication: Arc<StreamPublication>,
    lease: LocalStreamLease,
    descriptor: CaptureSourceDescriptor,
    process: Option<LoopbackSelection>,
}
struct CaptureState {
    phase: CapturePhase,
    publication: PublicationState,
    reason: Option<String>,
    cleanup_confirmed: bool,
    share_generation: Option<String>,
}
struct Operation {
    id: String,
    mode: GameAudioMode,
    source_identity: String,
    app_label: String,
    room: String,
    voice: String,
    source: GameAudioSourceGate,
    fence: MediaSendFence,
    publication: Arc<StreamPublication>,
    cancelled: AtomicBool,
    state: Mutex<CaptureState>,
    lease: Mutex<Option<LocalGameAudioLease>>,
    captured: AtomicU64,
    encoded: AtomicU64,
    admitted: AtomicU64,
    revision: AtomicU64,
}
impl Operation {
    // Never acquires publication/core locks: safe at exit and cancellation boundaries.
    fn revoke(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.fence.retire();
        self.source.close();
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if !state.cleanup_confirmed {
            state.phase = CapturePhase::CleanupUnconfirmed;
        }
        state.publication = PublicationState::Retired;
        self.revision.fetch_add(1, Ordering::AcqRel);
    }
    fn current(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire)
            && self.source.is_current()
            && self.fence.is_current()
    }
    fn fail(&self, reason: &str) {
        self.revoke();
        self.state.lock().unwrap_or_else(|p| p.into_inner()).reason = Some(reason.into());
    }
    fn retire_publication(&self) {
        self.publication
            .cancel_game_audio_preparation(&self.source, &self.fence);
        let lease = self.lease.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(lease) = lease {
            self.publication.retire_game_audio(&lease);
        }
    }
}
struct Slot {
    operation: Arc<Operation>,
    task: tauri::async_runtime::JoinHandle<()>,
}
#[derive(Default)]
struct ManagerState {
    serial: u64,
    revision: u64,
    closed: bool,
    binding: Option<Binding>,
    selections: BTreeMap<String, SelectionPin>,
    slot: Option<Slot>,
}
pub(crate) struct GameAudioManager {
    engine: Arc<LanVoxEngine>,
    screen_share: Arc<Mutex<ScreenShareManager>>,
    supported: bool,
    instance: u64,
    state: Mutex<ManagerState>,
    lifecycle_gate: Mutex<Arc<AtomicBool>>,
}
impl GameAudioManager {
    pub(crate) fn new(
        engine: Arc<LanVoxEngine>,
        screen_share: Arc<Mutex<ScreenShareManager>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            supported: GameAudioOpusCodec::new(128).is_ok(),
            engine,
            screen_share,
            instance: NEXT_MANAGER.fetch_add(1, Ordering::AcqRel),
            state: Mutex::default(),
            lifecycle_gate: Mutex::new(Arc::new(AtomicBool::new(false))),
        })
    }
    pub(crate) fn set_lifecycle_gate(&self, gate: Arc<AtomicBool>) {
        *self
            .lifecycle_gate
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = gate;
    }
    fn lifecycle_ready(&self) -> bool {
        self.lifecycle_gate
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .load(Ordering::Acquire)
    }
    fn refresh_cleanup(&self) {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(slot) = state
            .slot
            .as_ref()
            .filter(|slot| slot.task.inner().is_finished())
        {
            let mut capture = slot
                .operation
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if !capture.cleanup_confirmed
                && capture.reason.as_deref() == Some("cleanup_unconfirmed")
                && lanvox_audio::process_loopback_cleanup_confirmed()
            {
                capture.cleanup_confirmed = true;
                capture.phase = CapturePhase::Failed;
                slot.operation.revision.fetch_add(1, Ordering::AcqRel);
            }
        }
    }
    fn next_id(&self, state: &mut ManagerState, kind: &str) -> Result<String, String> {
        state.serial = state
            .serial
            .checked_add(1)
            .ok_or("game_audio_identity_exhausted")?;
        Ok(format!("game-{}-{kind}-{}", self.instance, state.serial))
    }
    /// Read publication before manager state. No manager lock is held across awaits.
    fn publication(
        &self,
    ) -> Option<(
        Arc<StreamPublication>,
        LocalStreamLease,
        CaptureSourceDescriptor,
        Option<LoopbackSelection>,
    )> {
        let share = self.screen_share.lock().unwrap_or_else(|p| p.into_inner());
        let publication = share
            .session
            .as_ref()?
            .forwarder
            .as_ref()?
            .publication
            .clone()?;
        let descriptor = share.descriptor_source.clone()?;
        let process = share.descriptor_process.clone();
        let lease = publication
            .lease
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Some((publication, lease, descriptor, process))
    }
    fn refresh_binding(&self) -> GameAudioContext {
        let (room, voice) = self.engine.game_audio_client_context();
        let publication = self.publication();
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(slot) = &state.slot {
            if (room.as_ref() != Some(&slot.operation.room)
                || voice.as_ref() != Some(&slot.operation.voice))
                && slot.operation.current()
            {
                slot.operation.revoke();
            }
        }
        let same = match (&state.binding, &publication, &room, &voice) {
            (Some(binding), Some((publication, lease, descriptor, _)), Some(room), Some(voice)) => {
                binding.room == *room
                    && binding.voice == *voice
                    && binding.lease == *lease
                    && Arc::ptr_eq(&binding.publication, publication)
                    && binding.descriptor == *descriptor
            }
            _ => false,
        };
        if !same {
            state.binding = None;
            state.selections.clear();
            if let (Some(room), Some(voice), Some((publication, lease, descriptor, process))) =
                (&room, &voice, publication)
            {
                if let Ok(id) = self.next_id(&mut state, "share") {
                    state.binding = Some(Binding {
                        id,
                        room: room.clone(),
                        voice: voice.clone(),
                        publication,
                        lease,
                        descriptor,
                        process,
                    });
                }
            }
            state.revision = state.revision.saturating_add(1);
        }
        GameAudioContext {
            room_generation: room,
            voice_operation: voice,
            share_binding_id: state.binding.as_ref().map(|binding| binding.id.clone()),
        }
    }
    pub(crate) fn status(&self) -> GameAudioStatus {
        self.refresh_cleanup();
        let context = self.refresh_binding();
        let publication_ready = self
            .publication()
            .is_some_and(|(publication, _, _, _)| publication.game_audio_preparation_ready());
        let (selected_peer_id, receivers) = self.engine.game_audio_receive_status();
        let supported = self.supported && self.engine.game_audio_available();
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut result = GameAudioStatus {
            supported,
            capture_supported: supported
                && cfg!(windows)
                && !state.closed
                && self.lifecycle_ready(),
            context,
            phase: CapturePhase::Disabled,
            publication_state: PublicationState::NotPublished,
            requested_mode: GameAudioMode::Disabled,
            operation_id: None,
            source_identity: None,
            app_label: None,
            share_generation: None,
            reason: None,
            cleanup_confirmed: true,
            can_retry: !state.closed && publication_ready,
            revision: state.revision.to_string(),
            captured_blocks: "0".into(),
            encoded_packets: "0".into(),
            admitted_packets: "0".into(),
            selected_peer_id,
            receivers: receivers
                .into_iter()
                .map(|peer| GameAudioReceiverDto {
                    peer_id: peer.peer_id,
                    member_session_id: peer.member_session_id,
                    share_generation: peer.share_generation,
                    declaration: peer.declaration,
                    received_packets: peer.received_packets.to_string(),
                    decoded_frames: peer.decoded_frames.to_string(),
                    rendered_frames: peer.rendered_frames.to_string(),
                    volume_percent: peer.volume_percent,
                    muted: peer.muted,
                    reason: peer.reason,
                })
                .collect(),
        };
        if let Some(slot) = &state.slot {
            let op = &slot.operation;
            let capture = op.state.lock().unwrap_or_else(|p| p.into_inner());
            result.phase = capture.phase;
            result.publication_state = capture.publication;
            if !op.current() && !capture.cleanup_confirmed {
                result.phase = CapturePhase::CleanupUnconfirmed;
                result.publication_state = PublicationState::Retired;
            }
            result.operation_id = Some(op.id.clone());
            result.requested_mode = op.mode;
            result.source_identity = Some(op.source_identity.clone());
            result.app_label = Some(op.app_label.clone());
            result.reason = capture.reason.clone();
            result.share_generation = capture.share_generation.clone();
            result.cleanup_confirmed = capture.cleanup_confirmed && slot.task.inner().is_finished();
            result.can_retry = result.cleanup_confirmed && !state.closed && publication_ready;
            result.captured_blocks = op.captured.load(Ordering::Acquire).to_string();
            result.encoded_packets = op.encoded.load(Ordering::Acquire).to_string();
            result.admitted_packets = op.admitted.load(Ordering::Acquire).to_string();
            result.revision = state
                .revision
                .saturating_add(op.revision.load(Ordering::Acquire))
                .to_string();
        }
        result
    }
    pub(crate) fn selections(&self) -> Result<LoopbackSelections, String> {
        let context = self.refresh_binding();
        if !cfg!(windows)
            || !self.supported
            || !self.engine.game_audio_available()
            || !self.lifecycle_ready()
        {
            return Ok(LoopbackSelections {
                share_binding_id: None,
                selections: Vec::new(),
            });
        }
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.selections.clear();
        let Some(binding) = &state.binding else {
            return Ok(LoopbackSelections {
                share_binding_id: None,
                selections: Vec::new(),
            });
        };
        let descriptor = binding.descriptor.clone();
        let candidates = match &descriptor.source {
            CaptureSource::AndroidProjection { .. } | CaptureSource::LinuxPortal { .. } => {
                return Err("unsupported_platform".into())
            }
            // A HWND may be reused while the original WGC item's Closed event
            // is still pending. Never re-pin it after video start.
            CaptureSource::Window { .. } => vec![(
                descriptor.clone(),
                binding.process.clone().ok_or("selection_expired")?,
            )],
            CaptureSource::Monitor { .. } => lanvox_video::list_capture_sources()
                .into_iter()
                .filter_map(|candidate| {
                    let CaptureSource::Window { hwnd, .. } = &candidate.source else {
                        return None;
                    };
                    LoopbackSelection::from_window(*hwnd)
                        .ok()
                        .map(|pin| (candidate, pin))
                })
                .take(MAX_SELECTIONS)
                .collect(),
        };
        for (candidate, pin) in candidates {
            let id = self.next_id(&mut state, "selection")?;
            let dto = LoopbackSelectionDto {
                selection_id: id.clone(),
                app_label: safe_label(&candidate.title),
                bound_video_source_id: matches!(&descriptor.source, CaptureSource::Window { .. })
                    .then(|| descriptor.id.clone()),
            };
            state.selections.insert(
                id,
                SelectionPin {
                    pin,
                    dto,
                    created: Instant::now(),
                },
            );
        }
        Ok(LoopbackSelections {
            share_binding_id: context.share_binding_id,
            selections: state
                .selections
                .values()
                .map(|pin| pin.dto.clone())
                .collect(),
        })
    }
    pub(crate) fn start(
        self: &Arc<Self>,
        request: StartGameAudioRequest,
    ) -> Result<GameAudioStatus, String> {
        if !valid_identity(&request.share_binding_id)
            || request
                .selection_id
                .as_ref()
                .is_some_and(|id| !valid_identity(id))
        {
            return Err("invalid_game_audio_request".into());
        }
        self.refresh_binding();
        self.refresh_cleanup();
        if !cfg!(windows)
            || !self.supported
            || !self.engine.game_audio_available()
            || !self.lifecycle_ready()
        {
            return Err("game_audio_unavailable".into());
        }
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.closed
            || state.slot.as_ref().is_some_and(|slot| {
                !slot.task.inner().is_finished()
                    || !slot
                        .operation
                        .state
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .cleanup_confirmed
            })
        {
            return Err("cleanup_unconfirmed".into());
        }
        let binding = state
            .binding
            .as_ref()
            .filter(|binding| binding.id == request.share_binding_id)
            .ok_or("selection_expired")?;
        let publication = binding.publication.clone();
        if !publication.game_audio_preparation_ready() {
            return Err("cleanup_unconfirmed".into());
        }
        let expected = binding.lease.clone();
        let expected_voice = binding.voice.clone();
        let expected_room = binding.room.clone();
        let (mode, label, source_identity) = match request.mode {
            GameAudioMode::IncludeProcessTree => {
                let pin = request
                    .selection_id
                    .as_ref()
                    .and_then(|id| state.selections.get(id))
                    .filter(|pin| pin.created.elapsed() <= SELECTION_TTL)
                    .ok_or("selection_expired")?;
                (
                    LoopbackCaptureMode::IncludeTree(pin.pin.clone()),
                    pin.dto.app_label.clone(),
                    pin.dto.selection_id.clone(),
                )
            }
            GameAudioMode::ExcludeLanvoxTree if request.selection_id.is_none() => (
                LoopbackCaptureMode::ExcludeLanVoxTree,
                "除 LanVox 外的系统声音".into(),
                "exclude_lanvox_tree".into(),
            ),
            _ => return Err("invalid_game_audio_request".into()),
        };
        let id = self.next_id(&mut state, "operation")?;
        let authority = publication.game_authority().ok_or("no_active_share")?;
        let fence = authority.fence();
        let source = GameAudioSourceGate::new();
        source
            .install_observer(Arc::new(move || authority.revoke()))
            .map_err(|_| "owner_failed")?;
        let preparation = match publication.prepare_game_audio(
            &expected,
            &expected_voice,
            source.clone(),
            fence.clone(),
        ) {
            Some(preparation) => preparation,
            None => {
                source.close();
                return Err("share_changed".into());
            }
        };
        let operation = Arc::new(Operation {
            id,
            mode: request.mode,
            source_identity,
            app_label: label,
            room: expected_room,
            voice: expected_voice,
            source,
            fence,
            publication,
            cancelled: AtomicBool::new(false),
            state: Mutex::new(CaptureState {
                phase: CapturePhase::Preparing,
                publication: PublicationState::Preparing,
                reason: None,
                cleanup_confirmed: false,
                share_generation: None,
            }),
            lease: Mutex::new(None),
            captured: AtomicU64::new(0),
            encoded: AtomicU64::new(0),
            admitted: AtomicU64::new(0),
            revision: AtomicU64::new(0),
        });
        let worker_operation = operation.clone();
        let engine = self.engine.clone();
        let task = tauri::async_runtime::spawn(async move {
            run_capture(engine, worker_operation, preparation, mode).await;
        });
        state.slot = Some(Slot { operation, task });
        // A lock/suspend event racing startup either revokes the installed slot
        // via the observer or leaves this gate false before authority escapes.
        if !self.lifecycle_ready() {
            if let Some(slot) = &state.slot {
                slot.operation.revoke();
            }
        }
        state.selections.clear();
        state.revision = state.revision.saturating_add(1);
        drop(state);
        Ok(self.status())
    }
    pub(crate) fn stop(&self, operation_id: &str) -> GameAudioStatus {
        let operation = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .slot
            .as_ref()
            .map(|slot| slot.operation.clone())
            .filter(|op| op.id == operation_id);
        if let Some(operation) = operation {
            operation.revoke();
            operation.retire_publication();
        }
        self.status()
    }
    /// Used synchronously on room/voice/share transition and exit before awaiting cleanup.
    pub(crate) fn revoke(&self) {
        let operation = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.selections.clear();
            state.binding = None;
            state.slot.as_ref().map(|slot| slot.operation.clone())
        };
        if let Some(operation) = operation {
            operation.revoke();
        }
    }
    pub(crate) fn shutdown(&self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
        self.revoke();
    }
    pub(crate) async fn shutdown_io(&self) {
        self.shutdown();
        loop {
            let done = self
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .slot
                .as_ref()
                .is_none_or(|slot| slot.task.inner().is_finished());
            if done {
                return;
            }
            tokio::time::sleep(TICK).await;
        }
    }
}
impl Drop for GameAudioManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn safe_label(label: &str) -> String {
    label
        .chars()
        .filter(|c| !c.is_control())
        .take(128)
        .collect()
}
fn valid_identity(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}
fn error_code(error: LoopbackError) -> &'static str {
    match error {
        LoopbackError::UnsupportedPlatform => "unsupported_os",
        LoopbackError::Disabled => "disabled",
        LoopbackError::Busy => "cleanup_unconfirmed",
        LoopbackError::AccessDenied => "access_denied",
        LoopbackError::TargetExited => "target_exited",
        LoopbackError::IdentityChanged => "identity_changed",
        LoopbackError::UnsupportedFormat => "unsupported_format",
        LoopbackError::DeviceLost => "device_lost",
        LoopbackError::ActivationFailed => "activation_failed",
        LoopbackError::Timeout => "timeout",
        LoopbackError::OwnerFailed | LoopbackError::ObserverRequired => "owner_failed",
        LoopbackError::Cancelled => "canceled",
    }
}
struct CaptureGuard(Arc<Operation>);
impl Drop for CaptureGuard {
    fn drop(&mut self) {
        self.0.revoke();
        self.0.retire_publication();
    }
}
async fn run_capture(
    engine: Arc<LanVoxEngine>,
    operation: Arc<Operation>,
    preparation: GameAudioPreparation,
    mode: LoopbackCaptureMode,
) {
    let guard = CaptureGuard(operation.clone());
    let (pcm, mut owner) = match prepare_process_loopback(mode, operation.source.clone()) {
        Ok(parts) => parts,
        Err(error) => {
            drop(guard);
            operation
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .reason = Some(error_code(error).into());
            operation
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .cleanup_confirmed = error != LoopbackError::Busy;
            operation
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .phase = if error == LoopbackError::Busy {
                CapturePhase::CleanupUnconfirmed
            } else {
                CapturePhase::Failed
            };
            return;
        }
    };
    let codec = GameAudioOpusCodec::new(128);
    if codec.is_err() || owner.arm().is_err() {
        operation.fail("owner_failed");
    }
    if let Ok(mut codec) = codec {
        capture_loop(&engine, &operation, &preparation, &pcm, &owner, &mut codec).await;
    }
    if let Some(reason) = owner
        .status()
        .reason
        .filter(|reason| *reason != LoopbackError::Cancelled)
    {
        let mut state = operation.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.reason.is_none() {
            state.reason = Some(error_code(reason).into());
        }
    }
    operation.revoke();
    operation.retire_publication();
    pcm.clear();
    owner.request_stop();
    // No Cancel exists for COM activation. Keep the sole slot and owner until a
    // late completion is drained and the actual native thread is joined.
    while !owner.join_timeout(Duration::ZERO) {
        tokio::time::sleep(TICK).await;
    }
    let native = owner.status();
    drop(pcm);
    drop(owner);
    drop(guard);
    let mut state = operation.state.lock().unwrap_or_else(|p| p.into_inner());
    state.cleanup_confirmed = true;
    if state.reason.is_none() {
        state.reason = native
            .reason
            .filter(|reason| *reason != LoopbackError::Cancelled)
            .map(|reason| error_code(reason).into());
    }
    state.phase = if state.reason.is_some() {
        CapturePhase::Failed
    } else {
        CapturePhase::Stopped
    };
    operation.revision.fetch_add(1, Ordering::AcqRel);
}
async fn capture_loop(
    engine: &LanVoxEngine,
    operation: &Operation,
    preparation: &GameAudioPreparation,
    pcm: &LoopbackPcmReceiver,
    owner: &LoopbackOwner,
    codec: &mut GameAudioOpusCodec,
) {
    let mut lease = None::<LocalGameAudioLease>;
    loop {
        if !operation.current()
            || lease.as_ref().map_or_else(
                || !engine.game_audio_preparation_is_current(preparation),
                |lease| !lease.is_current(),
            )
        {
            break;
        }
        let native = owner.status();
        {
            let mut state = operation.state.lock().unwrap_or_else(|p| p.into_inner());
            state.phase = match native.phase {
                LoopbackPhase::Disabled => CapturePhase::Disabled,
                LoopbackPhase::Preparing => CapturePhase::Preparing,
                LoopbackPhase::ActivationPending => CapturePhase::ActivationPending,
                LoopbackPhase::ReadyNoPackets => CapturePhase::ReadyNoPackets,
                LoopbackPhase::Live => CapturePhase::Live,
                LoopbackPhase::Stopping => CapturePhase::Stopping,
                LoopbackPhase::Stopped => CapturePhase::Stopped,
                LoopbackPhase::Failed => CapturePhase::Failed,
                LoopbackPhase::CleanupUnconfirmed => CapturePhase::CleanupUnconfirmed,
            };
            if let Some(reason) = native.reason {
                state.reason = Some(error_code(reason).into());
            }
        }
        if let Some(frame) = pcm.try_recv() {
            operation.captured.fetch_add(1, Ordering::AcqRel);
            let encoded = match codec.encode(&frame) {
                Ok(frame) => frame,
                Err(_) => {
                    operation.fail("codec_failed");
                    break;
                }
            };
            operation.encoded.fetch_add(1, Ordering::AcqRel);
            if lease.is_none() {
                let mut reply = operation.publication.queue_game_audio_activation(
                    preparation.clone(),
                    operation.source.clone(),
                    operation.fence.clone(),
                    encoded,
                );
                let start = Instant::now();
                loop {
                    pcm.clear(); // Never accumulate pre-publication audio.
                    match reply.try_recv() {
                        Ok(Ok(committed)) => {
                            // Install retirement ownership even if cancellation won
                            // between native commit and receiving its exact reply.
                            *operation.lease.lock().unwrap_or_else(|p| p.into_inner()) =
                                Some(committed.clone());
                            if !operation.current() {
                                operation.retire_publication();
                                return;
                            }
                            operation
                                .state
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .share_generation = Some(committed.share_generation().to_string());
                            operation
                                .state
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .publication = PublicationState::Committed;
                            lease = Some(committed);
                            break;
                        }
                        Ok(Err(_)) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                            operation.fail("share_changed");
                            return;
                        }
                        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
                    }
                    if !operation.current() {
                        return;
                    }
                    // The exact predecessor becomes non-current when commit wins.
                    // Poll its reply first; publication handles closed receivers.
                    if !engine.game_audio_preparation_is_current(preparation) {
                        tokio::task::yield_now().await;
                    }
                    if start.elapsed() >= PUBLICATION_TIMEOUT {
                        operation.fail("publication_timeout");
                        return;
                    }
                    tokio::time::sleep(TICK).await;
                }
            } else if let Some(lease) = &lease {
                if let Ok(count) = tokio::time::timeout(
                    Duration::from_millis(100),
                    engine.send_game_audio_for_stream(lease, &encoded),
                )
                .await
                {
                    operation.admitted.fetch_add(count as u64, Ordering::AcqRel);
                }
            }
        } else {
            tokio::time::sleep(TICK).await;
        }
    }
}

fn authorize(window: &tauri::WebviewWindow) -> Result<(), String> {
    super::credential_vault::authorize_main_window(window)
        .map_err(|_| "game_audio_unavailable".into())
}
#[tauri::command]
pub(crate) fn list_loopback_selections(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<LoopbackSelections, String> {
    authorize(&window)?;
    state.game_audio.selections()
}
#[tauri::command]
pub(crate) fn get_game_audio_status(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<GameAudioStatus, String> {
    authorize(&window)?;
    Ok(state.game_audio.status())
}
#[tauri::command]
pub(crate) fn start_game_audio(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    request: StartGameAudioRequest,
) -> Result<GameAudioStatus, String> {
    authorize(&window)?;
    state.game_audio.start(request)
}
#[tauri::command]
pub(crate) fn stop_game_audio(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    operation_id: String,
) -> Result<GameAudioStatus, String> {
    authorize(&window)?;
    Ok(state.game_audio.stop(&operation_id))
}
#[tauri::command]
pub(crate) fn select_game_audio_peer(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    peer_id: Option<String>,
) -> Result<GameAudioStatus, String> {
    authorize(&window)?;
    if !state.engine.select_game_audio_peer(peer_id) {
        return Err("game_audio_peer_unavailable".into());
    }
    Ok(state.game_audio.status())
}
#[tauri::command]
pub(crate) fn set_game_audio_volume(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    peer_id: String,
    volume_percent: u16,
) -> Result<GameAudioStatus, String> {
    authorize(&window)?;
    if !state
        .engine
        .set_game_audio_volume(&peer_id, volume_percent.min(200))
    {
        return Err("game_audio_peer_unavailable".into());
    }
    Ok(state.game_audio.status())
}
#[tauri::command]
pub(crate) fn set_game_audio_muted(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    peer_id: String,
    muted: bool,
) -> Result<GameAudioStatus, String> {
    authorize(&window)?;
    if !state.engine.set_game_audio_muted(&peer_id, muted) {
        return Err("game_audio_peer_unavailable".into());
    }
    Ok(state.game_audio.status())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_room_or_share_cannot_turn_a_serializable_request_into_native_capture() {
        let manager = GameAudioManager::new(Arc::new(LanVoxEngine::default()), Arc::default());
        let request: StartGameAudioRequest = serde_json::from_value(serde_json::json!({
            "mode": "exclude_lanvox_tree", "selection_id": null, "share_binding_id": "invented-share"
        })).unwrap();
        assert!(manager.start(request).is_err());
        assert!(manager.state.lock().unwrap().slot.is_none());
        let status = manager.status();
        assert!(status.operation_id.is_none());
        assert_eq!(serde_json::to_value(status).unwrap()["phase"], "disabled");
    }

    #[test]
    fn a_bounded_request_rejects_pid_and_unknown_fields_instead_of_creating_authority() {
        assert!(serde_json::from_value::<StartGameAudioRequest>(serde_json::json!({
            "mode":"include_process_tree", "selection_id":"opaque", "share_binding_id":"opaque", "pid":1234
        })).is_err());
        let manager = GameAudioManager::new(Arc::new(LanVoxEngine::default()), Arc::default());
        let request = StartGameAudioRequest {
            mode: GameAudioMode::ExcludeLanvoxTree,
            selection_id: None,
            share_binding_id: "x".repeat(257),
        };
        assert!(
            matches!(manager.start(request), Err(reason) if reason == "invalid_game_audio_request")
        );
        assert!(manager.state.lock().unwrap().slot.is_none());
    }

    #[test]
    fn shutdown_and_old_exact_stop_do_not_grant_or_reactivate_capture() {
        let manager = GameAudioManager::new(Arc::new(LanVoxEngine::default()), Arc::default());
        manager.shutdown();
        let status = manager.stop("old-operation");
        assert!(!status.can_retry);
        assert!(!status.capture_supported);
        assert!(status.operation_id.is_none());
        assert!(manager.state.lock().unwrap().closed);
    }
}
