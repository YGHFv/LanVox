//! One explicitly opened, read-only native HUD. Context and operation tokens
//! identify local lifetimes; neither grants media/capture permission.
#![cfg_attr(not(windows), allow(dead_code))]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use lanvox_core::{DesktopHudBinding, DesktopHudProjection, LanVoxEngine};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::native_overlay::{
    NativeOverlayOwner, OverlayActivity, OverlayError, OverlayLine, OverlayOperation, OverlayPhase,
    OverlayProjection,
};
#[cfg(windows)]
use crate::native_overlay::{OverlayAnchor, OverlayCorner};
use crate::AppState;

const OPEN_TIMEOUT: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(50);
const EXIT_KEY: &str = "Ctrl+Alt+Shift+O";
static NEXT_MANAGER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}
#[cfg(windows)]
impl From<Corner> for OverlayCorner {
    fn from(value: Corner) -> Self {
        match value {
            Corner::TopLeft => Self::TopLeft,
            Corner::TopRight => Self::TopRight,
            Corner::BottomLeft => Self::BottomLeft,
            Corner::BottomRight => Self::BottomRight,
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Disabled,
    Opening,
    Visible,
    Closing,
    Failed,
    Unsupported,
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct OverlayStatus {
    supported: bool,
    phase: Phase,
    context_id: Option<String>,
    operation_id: Option<String>,
    exit_key: Option<&'static str>,
    reason: Option<&'static str>,
    cleanup_confirmed: bool,
}

// The production adapter owns the sole OS JoinHandle. The small interface also
// lets lifecycle tests hold cleanup incomplete without creating desktop windows.
trait HudOwner: Send {
    fn arm(&self) -> Result<(), OverlayError>;
    fn phase(&self) -> OverlayPhase;
    fn failure(&self) -> Option<OverlayError>;
    fn request_stop(&self);
    fn is_finished(&self) -> bool;
    fn join_finished(&mut self) -> bool;
}
impl HudOwner for NativeOverlayOwner {
    fn arm(&self) -> Result<(), OverlayError> {
        self.arm()
    }
    fn phase(&self) -> OverlayPhase {
        self.phase()
    }
    fn failure(&self) -> Option<OverlayError> {
        self.failure()
    }
    fn request_stop(&self) {
        self.request_stop();
    }
    fn is_finished(&self) -> bool {
        self.is_finished()
    }
    fn join_finished(&mut self) -> bool {
        self.join_timeout(Duration::ZERO)
    }
}
struct Context {
    id: String,
    binding: DesktopHudBinding,
}
struct Slot {
    id: String,
    binding: DesktopHudBinding,
    operation: Arc<OverlayOperation>,
    owner: Option<Box<dyn HudOwner>>,
    started: Instant,
    phase: Phase,
    reason: Option<&'static str>,
}
impl Slot {
    fn retire(&mut self, reason: Option<&'static str>) {
        self.operation.retire();
        if let Some(owner) = &self.owner {
            owner.request_stop();
            self.phase = Phase::Closing;
        }
        if reason.is_some() {
            self.reason = reason;
        }
    }
}
#[derive(Default)]
struct ManagerState {
    serial: u64,
    closed: bool,
    context: Option<Context>,
    slot: Option<Slot>,
}
pub(crate) struct OverlayManager {
    engine: Arc<LanVoxEngine>,
    identity: Option<u64>,
    state: Mutex<ManagerState>,
    lifecycle: OnceLock<Arc<AtomicBool>>,
}
impl OverlayManager {
    pub(crate) fn new(engine: Arc<LanVoxEngine>) -> Arc<Self> {
        Arc::new(Self {
            engine,
            identity: NEXT_MANAGER
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
                .ok(),
            state: Mutex::default(),
            lifecycle: OnceLock::new(),
        })
    }
    pub(crate) fn set_lifecycle_gate(&self, gate: Arc<AtomicBool>) {
        // One installation only; callers cannot replace a revoked permission.
        let _ = self.lifecycle.set(gate);
    }
    fn ready(&self) -> bool {
        self.lifecycle
            .get()
            .is_some_and(|gate| gate.load(Ordering::Acquire))
    }
    fn next_id(&self, state: &mut ManagerState, kind: &str) -> Option<String> {
        let next = state.serial.checked_add(1)?;
        let identity = self.identity?;
        state.serial = next;
        Some(format!("hud-{identity}-{kind}-{next}"))
    }
    /// All engine reads are nonblocking; no native join waits occur under this lock.
    fn refresh(&self, state: &mut ManagerState, now: Instant) {
        let current = if !state.closed && self.ready() {
            self.engine.try_desktop_hud_binding()
        } else {
            None
        };
        if state.context.as_ref().map(|c| &c.binding) != current.as_ref() {
            state.context = None;
            if let Some(slot) = &mut state.slot {
                slot.retire(Some("room_changed"));
            }
            if let Some(binding) = current {
                if let Some(id) = self.next_id(state, "context") {
                    state.context = Some(Context { id, binding });
                } else {
                    state.closed = true;
                }
            }
        }
        let Some(slot) = &mut state.slot else {
            return;
        };
        if !state
            .context
            .as_ref()
            .is_some_and(|context| context.binding == slot.binding)
        {
            slot.retire(Some("room_changed"));
        }
        let Some(owner) = &mut slot.owner else {
            return;
        };
        if let Some(error) = owner.failure() {
            slot.reason = Some(error_reason(error));
            slot.operation.retire();
            owner.request_stop();
        }
        let native_phase = owner.phase();
        if matches!(native_phase, OverlayPhase::Opening | OverlayPhase::Ready)
            && now.saturating_duration_since(slot.started) >= OPEN_TIMEOUT
        {
            slot.reason = Some("opening_timeout");
            slot.operation.retire();
            owner.request_stop();
        }
        slot.phase = if !slot.operation.is_current()
            || matches!(
                native_phase,
                OverlayPhase::Closing | OverlayPhase::Finished | OverlayPhase::Failed
            ) {
            Phase::Closing
        } else if native_phase == OverlayPhase::Visible {
            Phase::Visible
        } else {
            Phase::Opening
        };
        if owner.is_finished() && owner.join_finished() {
            slot.owner = None;
            slot.phase = if slot.reason.is_some() {
                Phase::Failed
            } else {
                Phase::Disabled
            };
        }
    }
    fn dto(&self, state: &ManagerState) -> OverlayStatus {
        if !cfg!(windows) {
            return OverlayStatus {
                supported: false,
                phase: Phase::Unsupported,
                context_id: None,
                operation_id: None,
                exit_key: None,
                reason: Some("unsupported_platform"),
                cleanup_confirmed: true,
            };
        }
        let cleanup = state.slot.as_ref().is_none_or(|slot| slot.owner.is_none())
            && NativeOverlayOwner::cleanup_confirmed();
        let phase = state
            .slot
            .as_ref()
            .map_or(Phase::Disabled, |slot| slot.phase);
        OverlayStatus {
            supported: true,
            phase,
            context_id: state.context.as_ref().map(|context| context.id.clone()),
            operation_id: state
                .slot
                .as_ref()
                .filter(|_| !cleanup)
                .map(|slot| slot.id.clone()),
            exit_key: (phase == Phase::Visible).then_some(EXIT_KEY),
            reason: state
                .slot
                .as_ref()
                .and_then(|slot| slot.reason)
                .or_else(|| {
                    if !cleanup && !matches!(phase, Phase::Opening | Phase::Visible) {
                        Some("cleanup_unconfirmed")
                    } else if state.closed || !self.ready() {
                        Some("lifecycle_unavailable")
                    } else if state.context.is_none() {
                        Some("not_in_room")
                    } else {
                        None
                    }
                }),
            cleanup_confirmed: cleanup,
        }
    }
    pub(crate) fn status(&self) -> OverlayStatus {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        self.refresh(&mut state, Instant::now());
        self.dto(&state)
    }
    /// Synchronous permanent retirement: a desktop false->true transition must
    /// not let the owner miss revocation between two of its polls.
    pub(crate) fn revoke(&self, reason: &'static str) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.context = None;
        if let Some(slot) = &mut state.slot {
            slot.retire(Some(reason));
        }
    }
    pub(crate) fn shutdown(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.closed = true;
        state.context = None;
        if let Some(slot) = &mut state.slot {
            slot.retire(None);
        }
    }
    pub(crate) async fn join(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if self.status().cleanup_confirmed {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(TICK).await;
        }
    }
    pub(crate) fn close(&self, operation_id: &str) -> OverlayStatus {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(slot) = state.slot.as_mut().filter(|slot| slot.id == operation_id) {
            slot.retire(None);
        }
        self.refresh(&mut state, Instant::now());
        self.dto(&state)
    }
    fn open_with(
        self: &Arc<Self>,
        context_id: &str,
        create: impl FnOnce(
            Arc<OverlayOperation>,
            DesktopHudBinding,
            Arc<AtomicBool>,
        ) -> Result<Box<dyn HudOwner>, OverlayError>,
    ) -> Result<OverlayStatus, String> {
        if !cfg!(windows) {
            return Ok(self.status());
        }
        if context_id.is_empty() || context_id.len() > 128 {
            return Err("invalid_overlay_context".into());
        }
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        self.refresh(&mut state, Instant::now());
        if state.closed || !self.ready() {
            return Err("lifecycle_unavailable".into());
        }
        let context = state
            .context
            .as_ref()
            .filter(|context| context.id == context_id)
            .ok_or("overlay_context_changed")?;
        let binding = context.binding.clone();
        if !self.dto(&state).cleanup_confirmed {
            return Err("cleanup_unconfirmed".into());
        }
        // Check again under this reservation lock. Any later core change also
        // invalidates the captured binding before the owner can project it.
        if self.engine.try_desktop_hud_projection(&binding).is_none() {
            return Err("overlay_context_changed".into());
        }
        let id = self.next_id(&mut state, "operation").ok_or_else(|| {
            state.closed = true;
            "overlay_identity_exhausted".to_owned()
        })?;
        let operation = OverlayOperation::new();
        let gate = self
            .lifecycle
            .get()
            .expect("ready implies installed gate")
            .clone();
        let result = create(operation.clone(), binding.clone(), gate);
        let (owner, reason) = match result {
            Ok(owner) => {
                let reason = owner.arm().err().map(error_reason);
                if reason.is_some() {
                    operation.retire();
                    owner.request_stop();
                }
                (Some(owner), reason)
            }
            Err(error) => {
                operation.retire();
                (None, Some(error_reason(error)))
            }
        };
        let has_owner = owner.is_some();
        state.slot = Some(Slot {
            id: id.clone(),
            binding,
            operation,
            owner,
            started: Instant::now(),
            phase: if reason.is_some() {
                Phase::Failed
            } else {
                Phase::Opening
            },
            reason,
        });
        let dto = self.dto(&state);
        drop(state);
        if has_owner {
            self.supervise(id);
        }
        Ok(dto)
    }
    fn supervise(self: &Arc<Self>, id: String) {
        let manager = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                let Some(manager) = manager.upgrade() else {
                    break;
                };
                let mut state = manager.state.lock().unwrap_or_else(|p| p.into_inner());
                if state.slot.as_ref().is_none_or(|slot| slot.id != id) {
                    break;
                }
                manager.refresh(&mut state, Instant::now());
                if state.slot.as_ref().is_none_or(|slot| slot.owner.is_none()) {
                    break;
                }
            }
        });
    }
}
fn error_reason(error: OverlayError) -> &'static str {
    match error {
        OverlayError::Unsupported => "unsupported_platform",
        OverlayError::CleanupBusy | OverlayError::NativeCleanup => "cleanup_unconfirmed",
        OverlayError::Retired => "room_changed",
        OverlayError::Spawn | OverlayError::NativeInitialization => "window_creation_failed",
        OverlayError::HotkeyConflict => "hotkey_conflict",
        OverlayError::ProjectionUnavailable => "room_changed",
        OverlayError::Layout => "layout_unavailable",
        OverlayError::Render => "render_failed",
        OverlayError::OwnerPanic => "owner_stopped",
    }
}
fn project(snapshot: DesktopHudProjection) -> OverlayProjection {
    let activity = if !snapshot.voice_ready {
        OverlayActivity::Unknown
    } else if snapshot.muted || snapshot.deafened {
        OverlayActivity::Muted
    } else if snapshot.ptt_held {
        OverlayActivity::Held
    } else {
        OverlayActivity::Ready
    };
    let microphone = if !snapshot.voice_ready {
        "语音未就绪"
    } else if snapshot.deafened {
        "已静音并关闭收听"
    } else if snapshot.muted {
        "麦克风已静音"
    } else if snapshot.ptt_held {
        "按住发言中"
    } else {
        "麦克风已就绪"
    };
    OverlayProjection {
        rows: [
            OverlayLine::new(&format!("房间：{}", snapshot.room_name)),
            OverlayLine::new(&format!("成员：{}", snapshot.member_count)),
            OverlayLine::new(microphone),
            OverlayLine::new(&format!("关闭：{EXIT_KEY}")),
        ],
        activity,
    }
}
fn authorize(window: &tauri::WebviewWindow) -> Result<(), String> {
    crate::credential_vault::authorize_main_window(window).map_err(|_| "overlay_unavailable".into())
}
#[tauri::command]
pub(crate) fn get_game_overlay_status(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<OverlayStatus, String> {
    authorize(&window)?;
    Ok(state.overlay.status())
}
#[tauri::command]
pub(crate) fn close_game_overlay(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    operation_id: String,
) -> Result<OverlayStatus, String> {
    authorize(&window)?;
    if operation_id.is_empty() || operation_id.len() > 128 {
        return Err("invalid_overlay_operation".into());
    }
    Ok(state.overlay.close(&operation_id))
}
#[tauri::command]
pub(crate) fn open_game_overlay(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    corner: Corner,
    context_id: String,
) -> Result<OverlayStatus, String> {
    authorize(&window)?;
    #[cfg(windows)]
    {
        let anchor = OverlayAnchor::from_main_window(windows::Win32::Foundation::HWND(
            window.hwnd().map_err(|_| "window_creation_failed")?.0 as isize,
        ));
        let engine = state.engine.clone();
        state
            .overlay
            .open_with(&context_id, move |operation, binding, gate| {
                let projection =
                    Arc::new(move || engine.try_desktop_hud_projection(&binding).map(project));
                NativeOverlayOwner::prepare(operation, projection, gate, corner.into(), anchor)
                    .map(|owner| Box::new(owner) as Box<dyn HudOwner>)
            })
    }
    #[cfg(not(windows))]
    {
        let _ = (corner, context_id);
        Ok(state.overlay.status())
    }
}

#[cfg(all(test, windows))]
#[path = "game_overlay_tests.rs"]
mod tests;
