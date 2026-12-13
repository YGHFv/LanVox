//! Original portal operation plus concrete original raw/H264/QUIC media owner.
//! Product activation remains disabled pending actual path qualification.
use super::{prepare_window, ProductionOperation};
use crate::linux_portal_session::OriginalCleanupStatus;
use crate::linux_screen_share_contract::{decimal, StartConfig, Status, PRODUCT_ENABLED};
use crate::ScreenShareManager;
use lanvox_core::{LanVoxEngine, NativeScreenShareBinding};
use lanvox_video::CaptureEvent;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[path = "linux_screen_share_policy.rs"]
mod policy;
use policy::{Cleanup, Key, Manager, Phase, PreparationLease};

#[path = "linux_screen_share_media.rs"]
mod media;
use media::OriginalMedia;

struct OperationBundle {
    original: ProductionOperation,
    cleanup:
        crate::linux_retained_task::RetainedTask<crate::linux_portal_session::child::ChildCleanup>,
    media: Arc<OriginalMedia>,
}
impl OperationBundle {
    fn request_original_stop(&mut self) {
        self.media.revoke();
        self.original.cancel();
    }
    fn original_snapshot(&self) -> policy::OriginalCleanup {
        match self.cleanup.snapshot() {
            Some(Err(_)) => return policy::OriginalCleanup::Unconfirmed,
            None => return policy::OriginalCleanup::Pending,
            Some(Ok(_)) => {}
        }
        match self.original.original_cleanup_status() {
            OriginalCleanupStatus::Pending => policy::OriginalCleanup::Pending,
            OriginalCleanupStatus::Unconfirmed => {
                self.media.revoke();
                policy::OriginalCleanup::Unconfirmed
            }
            OriginalCleanupStatus::OriginalLifecycleComplete => {
                self.media.revoke();
                self.media.snapshot()
            }
        }
    }
}

struct Inner {
    policy: Manager<OperationBundle>,
    key: Option<Key>,
    binding: Option<NativeScreenShareBinding>,
    revision: u64,
    last: Status,
    poisoned: bool,
    preparation: Option<crate::linux_retained_task::RetainedTask<()>>,
}
pub(crate) struct LinuxScreenShareManager {
    engine: Arc<LanVoxEngine>,
    screen: Arc<Mutex<ScreenShareManager>>,
    instance: String,
    exhausted: bool,
    state: Mutex<Inner>,
}
impl LinuxScreenShareManager {
    pub(crate) fn new(
        engine: Arc<LanVoxEngine>,
        screen: Arc<Mutex<ScreenShareManager>>,
    ) -> Arc<Self> {
        // An opaque process-local identifier, never an authorization input.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let next = NEXT
            .fetch_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |n| n.checked_add(1),
            )
            .ok();
        let instance = format!("linux-{}-{}", std::process::id(), next.unwrap_or(0));
        Arc::new(Self {
            engine,
            screen,
            instance,
            exhausted: next.is_none(),
            state: Mutex::new(Inner {
                policy: Manager::default(),
                key: None,
                binding: None,
                revision: 0,
                last: Status::unsupported(),
                poisoned: false,
                preparation: None,
            }),
        })
    }
    pub(crate) fn status(&self) -> Status {
        if !PRODUCT_ENABLED
            && self
                .state
                .lock()
                .map_or(true, |state| state.policy.snapshot().sequence.is_none())
        {
            return Status::unsupported();
        }
        self.snapshot()
    }
    pub(crate) fn start(
        self: &Arc<Self>,
        window: tauri::WebviewWindow,
        config: StartConfig,
    ) -> Result<Status, String> {
        if !config.validate() {
            return Err("invalid_config".into());
        }
        if !PRODUCT_ENABLED {
            return Ok(Status::unsupported());
        }
        // This is the same real coordinator used by the internal qualification.
        // The external activation gate above remains closed.
        self.reserve_original(window, config)
    }
    pub(crate) fn stop(&self, instance: &str, operation: &str) -> Result<Status, String> {
        if !PRODUCT_ENABLED
            && self
                .state
                .lock()
                .map_or(true, |state| state.policy.snapshot().sequence.is_none())
        {
            return Ok(Status::unsupported());
        }
        self.stop_original(instance, operation)?;
        Ok(self.snapshot())
    }
    pub(crate) fn request_stop_current(&self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if let Some(key) = state.key.clone() {
            state.policy.stop(&key);
        }
    }
    fn stop_original(&self, instance: &str, operation: &str) -> Result<(), String> {
        let operation = decimal(operation)
            .filter(|id| *id != 0)
            .ok_or("invalid_operation")?;
        let mut state = self.state.lock().map_err(|_| "owner_failed")?;
        let terminal = state.policy.snapshot();
        if state.key.is_none()
            && self.instance == instance
            && terminal.sequence == Some(operation)
            && terminal.cleanup == Cleanup::NotStarted
        {
            return Ok(());
        }
        let key = state
            .key
            .as_ref()
            .filter(|key| self.instance == instance && key.sequence() == operation)
            .cloned()
            .ok_or("stale_operation")?;
        state.policy.stop(&key);
        Ok(())
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn qualification_reserve(
        self: &Arc<Self>,
        window: tauri::WebviewWindow,
    ) -> Result<Status, String> {
        let binding = self.context().ok_or("unavailable")?;
        let status = self.snapshot();
        self.reserve_original(
            window,
            StartConfig {
                context_id: binding.context_id().into(),
                expected_sequence: status.sequence,
                instance_id: self.instance.clone(),
                max_width: 1920,
                max_height: 1080,
                target_fps: 15,
            },
        )
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn qualification_snapshot(&self) -> Status {
        self.snapshot()
    }
    #[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
    pub(crate) fn qualification_observe(
        &self,
        instance: &str,
        operation: &str,
    ) -> Option<QualificationObservation> {
        let operation = decimal(operation).filter(|id| *id != 0)?;
        let state = self.state.lock().ok()?;
        if self.instance != instance {
            return None;
        }
        let key = state
            .key
            .as_ref()
            .filter(|key| key.sequence() == operation)?;
        let original = state.policy.qualification_observe(key)?;
        Some(QualificationObservation {
            instance: self.instance.clone(),
            operation,
            key: key.clone(),
            original,
        })
    }
    #[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
    pub(crate) fn qualification_screen_observe(
        &self,
        observation: &QualificationObservation,
    ) -> Option<QualificationScreenObservation> {
        let state = self.state.lock().ok()?;
        if self.instance != observation.instance {
            return None;
        }
        if !state
            .key
            .as_ref()
            .is_some_and(|key| key.matches(&observation.key))
        {
            return None;
        }
        let screen = self.screen.lock().ok()?;
        let session = screen.session.as_ref();
        Some(QualificationScreenObservation {
            reservation_held: screen.linux_operation == Some(observation.operation),
            session_present: session.is_some(),
            encoder_installed: session.is_some_and(|session| session.worker.is_some()),
            forwarder_installed: session.is_some_and(|session| {
                session
                    .forwarder
                    .as_ref()
                    .and_then(|forwarder| forwarder.worker.as_ref())
                    .is_some()
            }),
            capture_cleanup_confirmed: screen.last_telemetry.capture_cleanup_confirmed,
        })
    }
    fn context(&self) -> Option<NativeScreenShareBinding> {
        let old = self.state.lock().ok()?.binding.clone();
        if let Some(old) = old {
            if old.is_current(&self.engine) {
                return Some(old);
            }
        }
        let binding = self.engine.try_native_screen_share_binding()?;
        let mut state = self.state.lock().ok()?;
        if state.key.is_some() {
            return None;
        }
        state.binding = Some(binding.clone());
        Some(binding)
    }
    fn reserve_original(
        self: &Arc<Self>,
        window: tauri::WebviewWindow,
        config: StartConfig,
    ) -> Result<Status, String> {
        if self.exhausted {
            return Err("unavailable".into());
        }
        if !config.validate() {
            return Err("invalid_config".into());
        }
        let _runtime = tokio::runtime::Handle::try_current().map_err(|_| "unavailable")?;
        let binding = self
            .context()
            .filter(|b| b.context_id() == config.context_id)
            .ok_or("unavailable")?;
        if !binding.is_current(&self.engine) {
            return Err("room_changed".into());
        }
        let (lease, key) = {
            let mut state = self.state.lock().map_err(|_| "owner_failed")?;
            if self.instance != config.instance_id
                || decimal(&config.expected_sequence) != Some(state.revision)
                || state.revision > u64::MAX - 8
                || state.poisoned
            {
                return Err("stale_context".into());
            }
            let mut screen = self.screen.lock().map_err(|_| "owner_failed")?;
            if screen.linux_operation.is_some()
                || screen.session.is_some()
                || screen.owner.is_some()
                || screen.android_operation.is_some()
                || screen.source_authority.is_some()
                || screen.gate.is_some()
            {
                return Err("cleanup_unconfirmed".into());
            }
            let lease = state.policy.begin().map_err(|_| "cleanup_unconfirmed")?;
            let key = lease.callback_key();
            screen.linux_operation = Some(key.sequence());
            state.key = Some(key.clone());
            (lease, key)
        };
        // Establish the visible preparing snapshot before dispatch can advance.
        let reserved = self.snapshot();
        let owner = self.clone();
        let preparation = crate::linux_retained_task::RetainedTask::spawn(async move {
            owner.coordinate(window, binding, lease, key).await;
        });
        self.state.lock().map_err(|_| "owner_failed")?.preparation = Some(preparation);
        Ok(reserved)
    }
    async fn coordinate(
        self: Arc<Self>,
        window: tauri::WebviewWindow,
        binding: NativeScreenShareBinding,
        lease: PreparationLease,
        key: Key,
    ) {
        let result = prepare_window(window);
        let (prepared, raw, gate) = match result {
            Ok(parts) => parts,
            Err(_) => {
                self.finish_unstarted(lease, &key);
                return;
            }
        };
        let media = OriginalMedia::new(
            raw,
            gate.clone(),
            key.clone(),
            self.engine.clone(),
            &self.screen,
        );
        let observed_media = Arc::downgrade(&media);
        // Original observer installed once, before any driver/format work. This
        // callback can run under core locks: revoke/wake only, no core re-entry.
        let observed = gate
            .install_observer(Arc::new(move |event| {
                if matches!(
                    event,
                    CaptureEvent::Closed(_) | CaptureEvent::EpochRetired(_)
                ) {
                    if let Some(media) = observed_media.upgrade() {
                        media.revoke();
                    }
                }
            }))
            .is_ok();
        // No await occurs between original preparation and owner transfer.
        // This future is executing on the retained runtime; transfer has no
        // fallible pre-consumption path and uses the one original Session.
        let original = prepared.start_in_original_runtime();
        let cleanup = original.observe_cleanup();
        let mut bundle = OperationBundle {
            original,
            cleanup,
            media: media.clone(),
        };
        if !observed || !binding.is_current(&self.engine) {
            bundle.request_original_stop();
        }
        let attach = {
            let mut state = self.state.lock().unwrap_or_else(|error| {
                let mut state = error.into_inner();
                state.poisoned = true;
                state
            });
            if state.poisoned {
                bundle.request_original_stop();
                state.policy.original_coordinator_failed(&key);
            }
            state.policy.attach(lease, bundle)
        };
        if let Err(rejected) = attach {
            let (lease, mut original) = rejected.into_original();
            original.request_original_stop();
            // Returned unique bundle remains in this retained coordinator until
            // actual original cleanup settles, never dropped on stale callback.
            loop {
                media.turn(&binding);
                match original.original_snapshot() {
                    policy::OriginalCleanup::Pending => {}
                    policy::OriginalCleanup::Confirmed => return,
                    policy::OriginalCleanup::Unconfirmed => {
                        // Ambiguous cleanup does not dispose the unique owner.
                        let _retained = (lease, original);
                        std::future::pending::<()>().await;
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        loop {
            // All actual core calls, session construction, publication receipt
            // validation and double-join initiation happen outside state/screen.
            media.turn(&binding);
            if !binding.is_current(&self.engine) {
                if let Ok(mut state) = self.state.lock() {
                    state.policy.stop(&key);
                }
            }
            let retired = {
                let mut state = self.state.lock().unwrap_or_else(|error| {
                    let mut state = error.into_inner();
                    state.poisoned = true;
                    state
                });
                if state.poisoned {
                    state.policy.original_coordinator_failed(&key);
                    false
                } else {
                    if media.failed() {
                        state.policy.fail(&key);
                    }
                    state.policy.original_media_progress(&key);
                    let retired = state.policy.poll_cleanup(&key);
                    if retired {
                        // Same sealed Key AND reservation, in the established
                        // state -> screen lock order. No old callback can clear
                        // a successor key between separate lock transactions.
                        self.clear_original_reservation(&mut state, &key);
                    }
                    retired
                }
            };
            let status = self.snapshot();
            if retired {
                return;
            }
            if status.phase == "blocked" && media.snapshot() != policy::OriginalCleanup::Pending {
                // Portal ambiguity keeps its original bundle/reservation. Let
                // actual media retirement finish before ending observation.
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    fn finish_unstarted(&self, lease: PreparationLease, key: &Key) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.key.as_ref().is_some_and(|held| held.matches(key))
            && state.policy.finish_unstarted(lease).is_ok()
        {
            self.clear_original_reservation(&mut state, key);
        }
    }
    fn clear_original_reservation(&self, state: &mut Inner, key: &Key) {
        if !state.key.as_ref().is_some_and(|held| held.matches(key)) {
            return;
        }
        let settled = state.policy.snapshot();
        if settled.phase != Phase::Idle
            || settled.sequence != Some(key.sequence())
            || !matches!(settled.cleanup, Cleanup::Confirmed | Cleanup::NotStarted)
        {
            return;
        }
        let Ok(mut screen) = self.screen.lock() else {
            state.poisoned = true;
            return;
        };
        if screen.linux_operation != Some(key.sequence()) || screen.session.is_some() {
            state.poisoned = true;
            return;
        }
        screen.linux_operation = None;
        screen.last_telemetry.capture_cleanup_confirmed = true;
        state.key = None;
    }
    fn snapshot(&self) -> Status {
        let mut state = self.state.lock().unwrap_or_else(|error| {
            let mut state = error.into_inner();
            state.poisoned = true;
            state
        });
        if state.poisoned {
            if let Some(key) = state.key.clone() {
                state.policy.original_coordinator_failed(&key);
            }
        }
        if state
            .preparation
            .as_ref()
            .is_some_and(|task| matches!(task.snapshot(), Some(Err(_))))
        {
            if let Some(key) = state.key.clone() {
                state.policy.original_coordinator_failed(&key);
            }
        }
        let policy = state.policy.snapshot();
        let mut next = Status {
            schema: 1,
            supported: true,
            backend: Some("linux_portal"),
            instance_id: self.instance.clone(),
            sequence: state.revision.to_string(),
            context_id: state.binding.as_ref().map(|b| b.context_id().into()),
            operation_id: policy.sequence.map(|n| n.to_string()),
            phase: match policy.phase {
                Phase::Idle => {
                    if matches!(policy.cleanup, Cleanup::Confirmed | Cleanup::NotStarted) {
                        "stopped"
                    } else {
                        "idle"
                    }
                }
                Phase::Preparing => "preparing",
                Phase::WaitingFormat => "waiting_format",
                Phase::WaitingFrame => "waiting_frame",
                Phase::Active => "active",
                Phase::Stopping => "stopping",
                Phase::Blocked => "blocked",
            },
            cleanup: match policy.cleanup {
                Cleanup::NoOperation => "no_operation",
                Cleanup::NotStarted => "not_started",
                Cleanup::Pending => "pending",
                Cleanup::Confirmed => "confirmed",
                Cleanup::Unconfirmed => "unconfirmed",
            },
            publication: if policy.publication_committed {
                "committed"
            } else {
                "none"
            },
            reason: policy.reason.map(|reason| match reason {
                policy::Reason::UserStopped => "user_stopped",
                policy::Reason::CleanupUnconfirmed => "cleanup_unconfirmed",
                policy::Reason::PreparationFailed => "unavailable",
                policy::Reason::CaptureFailed | policy::Reason::OriginalEnded => "owner_failed",
            }),
            // Actual original media caller is wired, activation remains closed.
            can_start: false,
        };
        if policy.cleanup == Cleanup::NoOperation {
            next.operation_id = None;
        }
        let mut previous = state.last.clone();
        previous.sequence = next.sequence.clone();
        if next != previous {
            // reserve requires eight revisions of headroom; the monotone
            // preparing/format/frame/active/stopping/terminal path is bounded.
            let Some(revision) = state.revision.checked_add(1) else {
                state.poisoned = true;
                if let Some(key) = state.key.clone() {
                    state.policy.fail(&key);
                }
                return state.last.clone();
            };
            state.revision = revision;
            next.sequence = revision.to_string();
            state.last = next.clone();
        }
        next
    }
}

/// Read-only observation of the exact held manager slot. It carries no stop,
/// join, media turn, or resource-take capability.
#[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
pub(crate) struct QualificationObservation {
    instance: String,
    operation: u64,
    key: Key,
    original: policy::OriginalObservation,
}
#[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
pub(crate) struct QualificationScreenObservation {
    pub(crate) reservation_held: bool,
    pub(crate) session_present: bool,
    pub(crate) encoder_installed: bool,
    pub(crate) forwarder_installed: bool,
    pub(crate) capture_cleanup_confirmed: bool,
}
#[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
impl QualificationObservation {
    pub(crate) fn labels(&self) -> (&str, u64) {
        debug_assert!(self.key.sequence() == self.operation);
        (&self.instance, self.operation)
    }
    pub(crate) fn cleanup(
        &self,
    ) -> crate::linux_retained_task::RetainedTask<crate::linux_portal_session::child::ChildCleanup>
    {
        self.original.cleanup.clone()
    }
    pub(crate) fn custody(&self) -> crate::linux_portal_session::CustodyObservation {
        self.original.custody.clone()
    }
    pub(crate) fn child(&self) -> Option<crate::linux_child_lifetime::Observation> {
        self.original.child.clone()
    }
    pub(crate) fn media(&self) -> QualificationMediaObservation {
        let projection = self.original.media.qualification_projection();
        QualificationMediaObservation {
            progress: projection.progress,
            stage: projection.stage,
            publication_confirmed: projection.publication_confirmed,
            publication_failed: projection.publication_failed,
            panicked: projection.panicked,
            encoder_join: projection.encoder_join,
            forwarder_join: projection.forwarder_join,
            encoded_frames: projection.encoded_frames,
            keyframes_sent: projection.keyframes_sent,
            telemetry_active: projection.telemetry_active,
            preview_valid: projection.preview_valid,
            capture_cleanup_confirmed: projection.capture_cleanup_confirmed,
        }
    }
}

#[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
pub(crate) struct QualificationMediaObservation {
    pub(crate) progress: u8,
    pub(crate) stage: &'static str,
    pub(crate) publication_confirmed: bool,
    pub(crate) publication_failed: bool,
    pub(crate) panicked: bool,
    pub(crate) encoder_join: Option<&'static str>,
    pub(crate) forwarder_join: Option<&'static str>,
    pub(crate) encoded_frames: Option<u64>,
    pub(crate) keyframes_sent: Option<u64>,
    pub(crate) telemetry_active: Option<bool>,
    pub(crate) preview_valid: Option<bool>,
    pub(crate) capture_cleanup_confirmed: Option<bool>,
}

impl Drop for LinuxScreenShareManager {
    fn drop(&mut self) {
        self.request_stop_current();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_facade_is_stable_and_legacy_reservation_is_not_join_proof() {
        let screen = Arc::new(Mutex::new(ScreenShareManager::default()));
        let manager =
            LinuxScreenShareManager::new(Arc::new(LanVoxEngine::default()), screen.clone());
        assert_eq!(manager.status(), Status::unsupported());
        assert_eq!(manager.stop("unknown", "1").unwrap(), Status::unsupported());
        let mut legacy = screen.lock().unwrap();
        legacy.linux_operation = Some(1);
        assert!(!legacy.telemetry().capture_cleanup_confirmed);
        assert!(!legacy.stop().capture_cleanup_confirmed);
        assert_eq!(legacy.linux_operation, Some(1));
        assert!(legacy.session.is_none());
    }

    fn reserve_unstarted(manager: &LinuxScreenShareManager) -> (PreparationLease, Key) {
        let mut state = manager.state.lock().unwrap();
        let lease = state.policy.begin().unwrap();
        let key = lease.callback_key();
        let mut screen = manager.screen.lock().unwrap();
        assert!(screen.linux_operation.is_none());
        screen.linux_operation = Some(key.sequence());
        state.key = Some(key.clone());
        (lease, key)
    }
    #[test]
    fn never_dispatched_terminal_retains_operation_and_exact_stop_is_idempotent() {
        let screen = Arc::new(Mutex::new(ScreenShareManager::default()));
        let manager =
            LinuxScreenShareManager::new(Arc::new(LanVoxEngine::default()), screen.clone());
        let (lease, key) = reserve_unstarted(&manager);
        manager
            .stop_original(&manager.instance, &key.sequence().to_string())
            .unwrap();
        manager.finish_unstarted(lease, &key);
        let status = manager.snapshot();
        assert_eq!(status.operation_id, Some(key.sequence().to_string()));
        assert_eq!(status.phase, "stopped");
        assert_eq!(status.cleanup, "not_started");
        assert_eq!(status.reason, Some("user_stopped"));
        assert_eq!(status.publication, "none");
        assert!(!status.can_start);
        assert!(screen.lock().unwrap().linux_operation.is_none());
        manager
            .stop_original(&manager.instance, &key.sequence().to_string())
            .unwrap();
        assert_eq!(manager.snapshot(), status);
        assert!(manager
            .stop_original("foreign", &key.sequence().to_string())
            .is_err());
    }
    #[test]
    fn stale_or_equal_numeric_foreign_completion_cannot_erase_successor() {
        let screen = Arc::new(Mutex::new(ScreenShareManager::default()));
        let manager =
            LinuxScreenShareManager::new(Arc::new(LanVoxEngine::default()), screen.clone());
        let (old_lease, old) = reserve_unstarted(&manager);
        manager.finish_unstarted(old_lease, &old);
        let (lease, current) = reserve_unstarted(&manager);
        let foreign =
            LinuxScreenShareManager::new(Arc::new(LanVoxEngine::default()), Arc::default());
        let (prior, prior_key) = reserve_unstarted(&foreign);
        foreign.finish_unstarted(prior, &prior_key);
        let (foreign_lease, foreign_key) = reserve_unstarted(&foreign);
        assert_eq!(foreign_key.sequence(), current.sequence());
        assert!(!foreign_key.matches(&current));
        {
            let mut state = manager.state.lock().unwrap();
            manager.clear_original_reservation(&mut state, &old);
            manager.clear_original_reservation(&mut state, &foreign_key);
            manager.clear_original_reservation(&mut state, &current); // actual Pending
            assert!(state.key.as_ref().unwrap().matches(&current));
            assert_eq!(state.policy.snapshot().phase, Phase::Preparing);
            assert_eq!(
                screen.lock().unwrap().linux_operation,
                Some(current.sequence())
            );
        }
        assert!(manager
            .stop_original(&manager.instance, &old.sequence().to_string())
            .is_err());
        manager
            .stop_original(&manager.instance, &current.sequence().to_string())
            .unwrap();
        assert_eq!(
            manager.state.lock().unwrap().policy.snapshot().phase,
            Phase::Stopping
        );
        manager.finish_unstarted(lease, &current);
        foreign.finish_unstarted(foreign_lease, &foreign_key);
    }
}
