//! Native voice ownership. One worker, one latest command, and synchronous revocation.
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lanvox_core::VoiceInterruptionReason;
#[cfg(target_os = "android")]
use lanvox_core::{LanVoxEngine, RoomGeneration, RoomVoiceLease};
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};

pub(crate) type Task<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, PartialEq, Eq, Serialize)]
pub(crate) struct NativeVoiceId {
    pub generation: String,
    pub operation: String,
}

pub(crate) trait NativeVoice: Send + Sync + 'static {
    fn prepare(&self, id: NativeVoiceId) -> Task<'_, Result<(), String>>;
    fn stop(&self, id: NativeVoiceId) -> Task<'_, Result<(), String>>;
}

pub(crate) trait VoiceBackend: Send + Sync + 'static {
    type Lease: Clone + Send + Sync + 'static;
    type Generation: Clone + Send + Sync + 'static;
    type Status: Clone + Send + Sync + 'static;
    fn reserve(&self, generation: Self::Generation) -> Task<'_, Result<Self::Lease, String>>;
    fn id(&self, lease: &Self::Lease) -> NativeVoiceId;
    fn current(&self, lease: &Self::Lease) -> bool;
    fn revoke(&self, lease: &Self::Lease, reason: VoiceInterruptionReason);
    fn presence(&self, lease: &Self::Lease) -> Task<'_, Result<(), String>>;
    fn start(&self, lease: &Self::Lease) -> Task<'_, Result<(), String>>;
    fn stop(&self, lease: &Self::Lease) -> Task<'_, ()>;
    fn statuses(&self) -> watch::Receiver<Self::Status>;
}

#[cfg(target_os = "android")]
pub(crate) struct EngineVoiceBackend(pub Arc<LanVoxEngine>);
#[cfg(target_os = "android")]
impl VoiceBackend for EngineVoiceBackend {
    type Lease = RoomVoiceLease;
    type Generation = RoomGeneration;
    type Status = Option<lanvox_core::RoomVoiceStatus>;
    fn reserve(&self, generation: RoomGeneration) -> Task<'_, Result<RoomVoiceLease, String>> {
        Box::pin(async move {
            self.0
                .reserve_room_voice(generation)
                .await
                .map_err(|_| "voice_reservation_failed".into())
        })
    }
    fn id(&self, lease: &RoomVoiceLease) -> NativeVoiceId {
        NativeVoiceId {
            generation: lease.generation_hex(),
            operation: lease.operation().to_string(),
        }
    }
    fn current(&self, lease: &RoomVoiceLease) -> bool {
        self.0.room_voice_is_current(lease)
    }
    fn revoke(&self, lease: &RoomVoiceLease, reason: VoiceInterruptionReason) {
        self.0.revoke_room_voice(lease, reason);
    }
    fn presence(&self, lease: &RoomVoiceLease) -> Task<'_, Result<(), String>> {
        let lease = lease.clone();
        Box::pin(async move {
            if !self.current(&lease) {
                return Err("voice_canceled".into());
            }
            self.0
                .start_room_presence()
                .await
                .map_err(|_| "voice_presence_failed")?;
            if self.current(&lease) {
                Ok(())
            } else {
                Err("voice_canceled".into())
            }
        })
    }
    fn start(&self, lease: &RoomVoiceLease) -> Task<'_, Result<(), String>> {
        let lease = lease.clone();
        Box::pin(async move {
            self.0
                .start_room_voice_for_lease(
                    &lease,
                    lanvox_core::VoiceSessionConfig {
                        devices: Some(Default::default()),
                        ..Default::default()
                    },
                )
                .await
                .map_err(|_| "voice_start_failed".into())
        })
    }
    fn stop(&self, lease: &RoomVoiceLease) -> Task<'_, ()> {
        let lease = lease.clone();
        Box::pin(async move { self.0.stop_room_voice_for_lease(&lease).await })
    }
    fn statuses(&self) -> watch::Receiver<Self::Status> {
        self.0.subscribe_room_voice_status()
    }
}

struct Request<G> {
    serial: u64,
    generation: G,
    reply: Mutex<Option<oneshot::Sender<Result<(), String>>>>,
}
impl<G> Request<G> {
    fn finish(&self, result: Result<(), String>) {
        if let Some(reply) = self
            .reply
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
        {
            let _ = reply.send(result);
        }
    }
}
struct State<B: VoiceBackend> {
    serial: u64,
    closed: bool,
    desired: Option<Arc<Request<B::Generation>>>,
    current: Option<(u64, B::Lease)>,
    transitions: usize,
}

pub(crate) struct VoiceSupervisor<B: VoiceBackend> {
    backend: Arc<B>,
    native: Arc<dyn NativeVoice>,
    state: Mutex<State<B>>,
    signal: watch::Sender<u64>,
}
#[cfg(target_os = "android")]
pub(crate) type MobileVoiceSupervisor = VoiceSupervisor<EngineVoiceBackend>;

pub(crate) struct RoomTransition<B: VoiceBackend>(Arc<VoiceSupervisor<B>>);
impl<B: VoiceBackend> Drop for RoomTransition<B> {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .transitions -= 1;
    }
}

struct CallerGuard<B: VoiceBackend> {
    owner: Arc<VoiceSupervisor<B>>,
    serial: u64,
    armed: bool,
}
impl<B: VoiceBackend> Drop for CallerGuard<B> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.owner.cancel_serial(
                Some(self.serial),
                VoiceInterruptionReason::Canceled,
                false,
            );
        }
    }
}

struct WorkerGuard<B: VoiceBackend>(Arc<VoiceSupervisor<B>>);
impl<B: VoiceBackend> Drop for WorkerGuard<B> {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

impl<B: VoiceBackend> VoiceSupervisor<B> {
    pub(crate) fn new(backend: Arc<B>, native: Arc<dyn NativeVoice>) -> Arc<Self> {
        let (signal, rx) = watch::channel(0);
        let owner = Arc::new(Self {
            backend,
            native,
            state: Mutex::new(State {
                serial: 0,
                closed: false,
                desired: None,
                current: None,
                transitions: 0,
            }),
            signal,
        });
        // Sole worker. Native event callbacks never spawn tasks.
        let worker = owner.clone();
        tauri::async_runtime::spawn(async move { worker.run(rx).await });
        owner
    }

    pub(crate) async fn start(self: &Arc<Self>, generation: B::Generation) -> Result<(), String> {
        let (reply, receiver) = oneshot::channel();
        let serial = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if state.closed || state.transitions != 0 {
                return Err("voice_unavailable".into());
            }
            let serial = state
                .serial
                .checked_add(1)
                .ok_or("voice_operation_exhausted")?;
            if let Some((_, lease)) = &state.current {
                self.backend
                    .revoke(lease, VoiceInterruptionReason::Canceled);
            }
            if let Some(old) = state.desired.take() {
                old.finish(Err("voice_canceled".into()));
            }
            state.serial = serial;
            state.desired = Some(Arc::new(Request {
                serial,
                generation,
                reply: Mutex::new(Some(reply)),
            }));
            self.signal.send_replace(serial);
            serial
        };
        let mut guard = CallerGuard {
            owner: self.clone(),
            serial,
            armed: true,
        };
        let result = receiver
            .await
            .unwrap_or_else(|_| Err("voice_unavailable".into()));
        guard.armed = false;
        result
    }

    pub(crate) fn cancel(&self, reason: VoiceInterruptionReason) {
        let _ = self.cancel_serial(None, reason, false);
    }
    pub(crate) fn transition(self: &Arc<Self>) -> RoomTransition<B> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .transitions += 1;
        self.cancel(VoiceInterruptionReason::Canceled);
        RoomTransition(self.clone())
    }

    pub(crate) fn shutdown(&self) {
        let id = self.cancel_serial(None, VoiceInterruptionReason::Canceled, true);
        if let Some(id) = id {
            // Exit bypasses managed-state Drop. Poll once to dispatch the scoped
            // native command without blocking the Android UI for its response.
            // The worker handles ordinary cancellation/acknowledged cleanup.
            let mut stop = self.native.stop(id);
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            let _ = stop.as_mut().poll(&mut context);
        }
    }

    fn cancel_serial(
        &self,
        expected: Option<u64>,
        reason: VoiceInterruptionReason,
        close: bool,
    ) -> Option<NativeVoiceId> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if expected.is_some_and(|serial| serial != state.serial) {
            return None;
        }
        let id = state
            .current
            .as_ref()
            .map(|(_, lease)| self.backend.id(lease));
        if let Some((_, lease)) = &state.current {
            self.backend.revoke(lease, reason);
        }
        if let Some(request) = state.desired.take() {
            request.finish(Err("voice_canceled".into()));
        }
        state.closed |= close;
        state.serial = state.serial.saturating_add(1);
        self.signal.send_replace(state.serial);
        id
    }

    pub(crate) fn native_event(&self, payload: serde_json::Value) {
        let Ok(event) = serde_json::from_value::<NativeEvent>(payload) else {
            return;
        };
        let Some(reason) = event.reason() else { return };
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some((_, lease)) = &state.current {
            if self.backend.id(lease) == event.id() {
                // This happens synchronously on the native callback, before its return.
                self.backend.revoke(lease, reason);
                self.signal.send_replace(state.serial);
            }
        }
    }

    pub(crate) fn native_body(&self, body: tauri::ipc::InvokeResponseBody) {
        if let tauri::ipc::InvokeResponseBody::Json(json) = body {
            if json.len() <= 512 {
                if let Ok(payload) = serde_json::from_str::<serde_json::Value>(&json) {
                    self.native_event(payload);
                }
            }
        }
    }

    fn valid(&self, serial: u64, lease: &B::Lease) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        !state.closed && state.serial == serial && self.backend.current(lease)
    }

    async fn guarded<T: Send>(
        &self,
        serial: u64,
        lease: &B::Lease,
        future: Task<'_, T>,
        commands: &mut watch::Receiver<u64>,
        statuses: &mut watch::Receiver<B::Status>,
    ) -> Option<T> {
        tokio::pin!(future);
        loop {
            if !self.valid(serial, lease) {
                return None;
            }
            tokio::select! {
                biased;
                _ = commands.changed() => return None,
                result = statuses.changed() => { if result.is_err() { return None; } }
                result = &mut future => return Some(result),
            }
        }
    }

    async fn cleanup(&self, lease: &B::Lease) {
        self.backend
            .revoke(lease, VoiceInterruptionReason::Canceled);
        // Poll the explicit stop even if preparation's native response waiter was
        // canceled. Kotlin's high-water tombstone defeats a late prepare dispatch.
        if !matches!(
            tokio::time::timeout(
                Duration::from_secs(2),
                self.native.stop(self.backend.id(lease))
            )
            .await,
            Ok(Ok(()))
        ) {
            // No new native prepare after an unacknowledged cleanup: ownership is uncertain.
            let _ = self.cancel_serial(None, VoiceInterruptionReason::NativeError, true);
        }
        self.backend.stop(lease).await;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if state
            .current
            .as_ref()
            .is_some_and(|(_, current)| self.backend.id(current) == self.backend.id(lease))
        {
            state.current = None;
        }
    }

    async fn run(self: Arc<Self>, mut commands: watch::Receiver<u64>) {
        let _worker_guard = WorkerGuard(self.clone());
        let mut statuses = self.backend.statuses();
        loop {
            let request = {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if state.closed {
                    break;
                }
                let request = state.desired.take();
                commands.borrow_and_update();
                request
            };
            let Some(request) = request else {
                if commands.changed().await.is_err() {
                    break;
                }
                continue;
            };
            let reserved = tokio::select! {
                biased;
                _ = commands.changed() => None,
                result = self.backend.reserve(request.generation.clone()) => Some(result),
            };
            let lease = match reserved {
                Some(Ok(lease)) => lease,
                Some(Err(error)) => {
                    request.finish(Err(error));
                    continue;
                }
                None => {
                    request.finish(Err("voice_canceled".into()));
                    continue;
                }
            };
            {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if state.closed || state.serial != request.serial {
                    self.backend
                        .revoke(&lease, VoiceInterruptionReason::Canceled);
                }
                state.current = Some((request.serial, lease.clone()));
            }
            // Presence is independent of microphone permission and survives denial.
            let presence = self
                .guarded(
                    request.serial,
                    &lease,
                    self.backend.presence(&lease),
                    &mut commands,
                    &mut statuses,
                )
                .await;
            let prepared = if matches!(presence, Some(Ok(()))) {
                self.guarded(
                    request.serial,
                    &lease,
                    self.native.prepare(self.backend.id(&lease)),
                    &mut commands,
                    &mut statuses,
                )
                .await
            } else {
                presence
            };
            let started = match prepared {
                Some(Ok(())) => {
                    self.guarded(
                        request.serial,
                        &lease,
                        self.backend.start(&lease),
                        &mut commands,
                        &mut statuses,
                    )
                    .await
                }
                Some(Err(_)) => Some(Err("voice_native_unavailable".into())),
                None => None,
            };
            match started {
                Some(Ok(())) if self.valid(request.serial, &lease) => {
                    request.finish(Ok(()));
                    // Stay alive through WaitingForPeer and MediaRunning. Core status
                    // changes and native events are scoped to the same opaque lease.
                    loop {
                        if !self.valid(request.serial, &lease) {
                            break;
                        }
                        tokio::select! {
                            _ = commands.changed() => break,
                            result = statuses.changed() => { if result.is_err() { break; } }
                        }
                    }
                }
                Some(Err(error)) => {
                    self.backend
                        .revoke(&lease, VoiceInterruptionReason::NativeError);
                    request.finish(Err(error));
                }
                _ => request.finish(Err("voice_canceled".into())),
            }
            self.cleanup(&lease).await;
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeEvent {
    generation: String,
    operation: String,
    kind: String,
    reason: String,
}
impl NativeEvent {
    fn id(&self) -> NativeVoiceId {
        NativeVoiceId {
            generation: self.generation.clone(),
            operation: self.operation.clone(),
        }
    }
    fn reason(&self) -> Option<VoiceInterruptionReason> {
        if self.generation.len() != 32
            || !self
                .generation
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || self.operation.is_empty()
            || self.operation.len() > 19
            || self.operation.starts_with('0')
            || !self.operation.bytes().all(|b| b.is_ascii_digit())
            || self
                .operation
                .parse::<u64>()
                .ok()
                .is_none_or(|n| n > i64::MAX as u64)
            || !matches!(self.kind.as_str(), "interrupted" | "native_stopped")
        {
            return None;
        }
        Some(match self.reason.as_str() {
            "focus_loss" => VoiceInterruptionReason::FocusLoss,
            "focus_transient" => VoiceInterruptionReason::FocusTransient,
            "focus_duck" => VoiceInterruptionReason::FocusDuck,
            "service_destroyed" => VoiceInterruptionReason::ServiceDestroyed,
            "notification_stop" => VoiceInterruptionReason::NotificationStop,
            "activity_destroyed" => VoiceInterruptionReason::ActivityDestroyed,
            "permission_revoked" => VoiceInterruptionReason::PermissionRevoked,
            "native_error" => VoiceInterruptionReason::NativeError,
            _ => return None,
        })
    }
}

#[cfg(test)]
#[path = "mobile_voice_tests.rs"]
mod tests;
