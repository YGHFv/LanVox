//! Exact native projection lifecycle; Java cleanup acknowledgements are independent
//! from source revocation and the Rust capture worker join.
use lanvox_video::VideoTelemetry;
use serde::{Deserialize, Serialize};

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AndroidScreenShareConfig {
    pub context_id: String,
    pub max_width: u16,
    pub max_height: u16,
    pub target_fps: u8,
}

#[derive(Clone, Serialize)]
pub(crate) struct AndroidScreenShareStatus {
    supported: bool,
    context_id: Option<String>,
    operation_id: Option<String>,
    phase: String,
    publication: String,
    reason: Option<String>,
    cleanup_confirmed: bool,
    can_start: bool,
    surface_generation: Option<String>,
    telemetry: VideoTelemetry,
}
impl AndroidScreenShareStatus {
    #[cfg(not(target_os = "android"))]
    pub(crate) fn unsupported() -> Self {
        Self {
            supported: false,
            context_id: None,
            operation_id: None,
            phase: "unsupported".into(),
            publication: "none".into(),
            reason: Some("unsupported_platform".into()),
            cleanup_confirmed: true,
            can_start: false,
            surface_generation: None,
            telemetry: VideoTelemetry::default(),
        }
    }
}

#[cfg(any(target_os = "android", test))]
mod native {
    use super::*;
    use crate::{
        screen_share_encoder_config, ScreenShareManager, StreamPublication, VideoPacketForwarder,
    };
    use lanvox_core::{LanVoxEngine, NativeScreenShareBinding};
    use lanvox_transport::MediaSendAuthority;
    use lanvox_video::{
        prepare_android_capture, AndroidCaptureIngress, AndroidCaptureOptions,
        AndroidFrameCapturer, AndroidImageTicket, AndroidRgbaLayout, CaptureEvent, CaptureGate,
        CaptureSize, CaptureSource, CaptureSourceDescriptor, CaptureSourceKind,
    };
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use std::time::Duration;

    pub(crate) type NativeTask<'a, T> =
        std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
    pub(crate) trait NativeProjection: Send + Sync {
        fn prepare(
            &self,
            operation: String,
            config: AndroidScreenShareConfig,
        ) -> NativeTask<'_, Result<(), ()>>;
        fn stop(&self, operation: String) -> NativeTask<'_, ()>;
    }
    struct OperationState {
        phase: &'static str,
        reason: Option<&'static str>,
        explicit_stop: bool,
        generation: u64,
        rust_joined: bool,
    }
    struct Operation {
        id: String,
        binding: NativeScreenShareBinding,
        root: Arc<MediaSendAuthority>,
        gate: CaptureGate,
        ingress: AndroidCaptureIngress,
        config: AndroidScreenShareConfig,
        state: Mutex<OperationState>,
        prepared: Mutex<Option<(AndroidFrameCapturer, VideoPacketForwarder)>>,
        ticket: Mutex<Option<(u64, u64, AndroidImageTicket)>>,
        java_closed: AtomicBool,
        stop_requested: AtomicBool,
        publication: Weak<StreamPublication>,
    }
    impl Operation {
        fn explicit_stop(&self) {
            // Record intent before revocation wakes Java callbacks. A failure
            // already recorded remains the original failure.
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .explicit_stop = true;
            self.revoke(None);
        }
        fn revoke(&self, reason: Option<&'static str>) {
            // Never acquire core/publication/manager locks in this boundary.
            self.root.revoke();
            self.gate.cancel();
            self.ingress.slot_handle().clear();
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.phase != "stopped" && state.phase != "failed" {
                state.phase = "stopping";
            }
            if !state.explicit_stop && state.reason.is_none() {
                state.reason = reason;
            }
        }
        fn clean(&self) -> bool {
            self.java_closed.load(Ordering::Acquire)
                && self
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .rust_joined
        }
    }
    #[derive(Default)]
    struct State {
        binding: Option<NativeScreenShareBinding>,
        operation: Option<Arc<Operation>>,
    }
    pub(crate) struct AndroidScreenShareManager {
        engine: Arc<LanVoxEngine>,
        screen: Arc<Mutex<ScreenShareManager>>,
        state: Mutex<State>,
        transition: Mutex<()>,
        native: OnceLock<Arc<dyn NativeProjection>>,
    }
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    fn next_id() -> Option<u64> {
        NEXT_ID
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                (v < i64::MAX as u64).then(|| v + 1)
            })
            .ok()
    }
    fn operation_id(binding: &NativeScreenShareBinding) -> Option<String> {
        // Native random core context plus checked process-monotonic nonce.
        let prefix = binding.context_id().get(..16)?;
        Some(format!("{prefix}{:016x}", next_id()?))
    }
    impl AndroidScreenShareManager {
        pub(crate) fn new(
            engine: Arc<LanVoxEngine>,
            screen: Arc<Mutex<ScreenShareManager>>,
        ) -> Arc<Self> {
            Arc::new(Self {
                engine,
                screen,
                state: Mutex::default(),
                transition: Mutex::new(()),
                native: OnceLock::new(),
            })
        }
        #[cfg(target_os = "android")]
        pub(crate) fn setup(self: &Arc<Self>, native: Arc<dyn NativeProjection>) {
            if self.native.set(native).is_err() {
                return;
            }
            let weak = Arc::downgrade(self);
            tauri::async_runtime::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_millis(50));
                loop {
                    tick.tick().await;
                    let Some(manager) = weak.upgrade() else { break };
                    manager.supervise().await;
                }
            });
        }
        fn operation(&self, id: &str) -> Option<Arc<Operation>> {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .operation
                .as_ref()
                .filter(|op| op.id == id)
                .cloned()
        }
        fn current(&self, op: &Operation) -> bool {
            // No manager/ingress/publication mutex crosses the actual core read.
            op.root.fence().is_current() && op.binding.is_current(&self.engine)
        }
        fn context(&self) -> Option<NativeScreenShareBinding> {
            let old = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .binding
                .clone();
            if let Some(binding) = old {
                if binding.is_current(&self.engine) {
                    return Some(binding);
                }
            }
            let next = self.engine.try_native_screen_share_binding();
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            // Mutations are serialized by transition; concurrent status may only
            // keep the first token for an equal native room/media identity.
            match (&state.binding, &next) {
                (Some(old), Some(next)) if old == next => return Some(old.clone()),
                _ => state.binding = next.clone(),
            }
            next
        }
        pub(crate) fn status(&self) -> AndroidScreenShareStatus {
            let binding = self.context();
            let op = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .operation
                .clone();
            let mut result = AndroidScreenShareStatus {
                supported: self.native.get().is_some(),
                context_id: binding.as_ref().map(|b| b.context_id().to_owned()),
                operation_id: None,
                phase: "disabled".into(),
                publication: "none".into(),
                reason: None,
                cleanup_confirmed: true,
                can_start: false,
                surface_generation: None,
                telemetry: VideoTelemetry::default(),
            };
            if let Some(op) = op {
                if !self.current(&op) && op.root.fence().is_current() {
                    op.revoke(Some("context_changed"));
                }
                let telemetry = self
                    .screen
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .telemetry();
                let state = op.state.lock().unwrap_or_else(|e| e.into_inner());
                result.operation_id = Some(op.id.clone());
                result.phase = state.phase.into();
                result.reason = state.reason.map(str::to_owned);
                result.surface_generation = Some(state.generation.to_string());
                result.cleanup_confirmed =
                    op.java_closed.load(Ordering::Acquire) && state.rust_joined;
                if self.current_without_core(&op)
                    && telemetry.preview_valid
                    && telemetry.capture_state == "active"
                {
                    result.phase = "active".into();
                }
                // A successful first IDR stores actual strict metadata. Preview
                // and publication are deliberately independent milestones.
                if self.current_without_core(&op) {
                    result.publication = "waiting_idr".into();
                    if let Some(publication) = op.publication.upgrade() {
                        let strict = publication.strict.lock().unwrap_or_else(|e| e.into_inner());
                        if strict.as_ref().is_some_and(|s| {
                            !s.terminal
                                && s.metadata.is_some()
                                && s.epoch.as_ref().is_some_and(|stamp| stamp.is_current())
                        }) {
                            result.publication = "committed".into();
                        }
                    }
                }
                result.telemetry = telemetry;
            }
            let screen_idle = {
                let screen = self.screen.lock().unwrap_or_else(|e| e.into_inner());
                screen.session.is_none()
                    && screen.owner.is_none()
                    && screen.android_operation.is_none()
            };
            result.can_start = screen_idle
                && result.supported
                && binding.is_some()
                && result.cleanup_confirmed
                && matches!(result.phase.as_str(), "disabled" | "stopped" | "failed");
            result
        }
        fn current_without_core(&self, op: &Operation) -> bool {
            op.root.fence().is_current()
        }
        pub(crate) fn start(
            self: &Arc<Self>,
            config: AndroidScreenShareConfig,
        ) -> Result<AndroidScreenShareStatus, String> {
            let _transition = self.transition.lock().map_err(|_| "owner_failed")?;
            if self.native.get().is_none() {
                return Err("unsupported_platform".into());
            }
            if config.max_width == 0
                || config.max_height == 0
                || config.max_width > 1280
                || config.max_height > 1280
                || u32::from(config.max_width) * u32::from(config.max_height) > 921600
                || !(1..=30).contains(&config.target_fps)
            {
                return Err("invalid_frame".into());
            }
            let binding = self
                .context()
                .filter(|b| b.context_id() == config.context_id)
                .ok_or("media_not_ready")?;
            let previous = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .operation
                .clone();
            if previous.as_ref().is_some_and(|op| !op.clean()) {
                return Err("cleanup_unconfirmed".into());
            }
            {
                let screen = self.screen.lock().unwrap_or_else(|e| e.into_inner());
                if screen.session.is_some()
                    || screen.owner.is_some()
                    || screen.android_operation.is_some()
                {
                    return Err("cleanup_unconfirmed".into());
                }
            }
            let id = operation_id(&binding).ok_or("owner_failed")?;
            let (capturer, ingress, gate) = prepare_android_capture(AndroidCaptureOptions {
                max_output: CaptureSize {
                    width: u32::from(config.max_width),
                    height: u32::from(config.max_height),
                },
                max_fps: config.target_fps,
            })
            .map_err(|_| "invalid_frame")?;
            let root = Arc::new(MediaSendAuthority::new());
            let child = root.child().map_err(|_| "owner_failed")?;
            let link: Arc<Mutex<Option<Weak<StreamPublication>>>> = Arc::default();
            let observer_link = link.clone();
            let observer_root = root.clone();
            let slot = ingress.slot_handle();
            gate.install_observer(Arc::new(move |event| match event {
                CaptureEvent::Closed(_) => {
                    observer_root.revoke();
                    slot.clear();
                }
                CaptureEvent::EpochRetired(stamp) => {
                    let publication = observer_link
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    if let Some(publication) = publication.and_then(|p| p.upgrade()) {
                        publication.retire_epoch(&stamp);
                    }
                    slot.clear();
                }
            }))
            .map_err(|_| "owner_failed")?;
            let retire_gate = gate.clone();
            let retire_slot = ingress.slot_handle();
            let lease = self
                .engine
                .begin_local_stream_for_context(
                    &binding,
                    root.fence(),
                    child.fence(),
                    Arc::new(move || {
                        retire_gate.cancel();
                        retire_slot.clear();
                    }),
                )
                .ok_or("context_changed")?;
            let Some(forwarder) = VideoPacketForwarder::start_reserved(
                self.engine.clone(),
                Some(root.clone()),
                Some(lease.clone()),
            ) else {
                root.revoke();
                gate.cancel();
                self.engine.stop_local_stream_fail_closed(&lease);
                return Err("owner_failed".into());
            };
            let publication = forwarder
                .publication
                .as_ref()
                .map(Arc::downgrade)
                .ok_or("owner_failed")?;
            *link.lock().unwrap_or_else(|e| e.into_inner()) = Some(publication.clone());
            let operation = Arc::new(Operation {
                id: id.clone(),
                binding,
                root,
                gate,
                ingress,
                config: config.clone(),
                state: Mutex::new(OperationState {
                    phase: "consent_pending",
                    reason: None,
                    explicit_stop: false,
                    generation: 1,
                    rust_joined: false,
                }),
                prepared: Mutex::new(Some((capturer, forwarder))),
                ticket: Mutex::default(),
                java_closed: AtomicBool::new(false),
                stop_requested: AtomicBool::new(false),
                publication,
            });
            self.screen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .android_operation = Some(id.clone());
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .operation = Some(operation.clone());
            let native = self.native.get().cloned().ok_or("owner_failed")?;
            tauri::async_runtime::spawn(async move {
                if native.prepare(id, config).await.is_err() {
                    operation.revoke(Some("owner_failed"));
                }
                // Reply is never a cleanup acknowledgement, including rejection.
            });
            Ok(self.status())
        }
        pub(crate) fn stop(&self, id: &str) -> AndroidScreenShareStatus {
            if let Some(op) = self.operation(id) {
                op.explicit_stop();
            }
            self.status()
        }
        async fn supervise(&self) {
            let op = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .operation
                .clone();
            let Some(op) = op else { return };
            if op.root.fence().is_current() && !self.current(&op) {
                op.revoke(Some("context_changed"));
            }
            let failed = {
                let screen = self.screen.lock().unwrap_or_else(|e| e.into_inner());
                screen.android_operation.as_deref()==Some(&op.id)
                    && screen.session.is_some()
                    && screen.descriptor_source.as_ref().is_some_and(|descriptor|
                        matches!(&descriptor.source,CaptureSource::AndroidProjection{operation_id} if operation_id==&op.id))
                    && screen.telemetry().last_error.is_some()
            };
            if failed && op.root.fence().is_current() {
                op.revoke(Some("encoder_failed"));
            }
            if op.root.fence().is_current() {
                return;
            }
            if !op.stop_requested.swap(true, Ordering::AcqRel) {
                let prepared = op.prepared.lock().unwrap_or_else(|e| e.into_inner()).take();
                op.ticket.lock().unwrap_or_else(|e| e.into_inner()).take();
                let session = {
                    let mut screen = self.screen.lock().unwrap_or_else(|e| e.into_inner());
                    if screen.android_operation.as_deref() == Some(&op.id) {
                        screen.descriptor_source = None;
                        screen.session.take()
                    } else {
                        None
                    }
                };
                let joined_op = op.clone();
                let screen_owner = self.screen.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    // No lifecycle/screen/ingress lock crosses worker join.
                    // A stalled encoder leaves cleanup unconfirmed and readable.
                    drop(prepared);
                    let telemetry = session.map(|mut session| session.stop());
                    if let Some(mut telemetry) = telemetry {
                        telemetry.active = false;
                        telemetry.preview_valid = false;
                        let mut screen = screen_owner.lock().unwrap_or_else(|e| e.into_inner());
                        if screen.android_operation.as_deref() == Some(&joined_op.id) {
                            screen.last_telemetry = telemetry;
                        }
                    }
                    joined_op
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .rust_joined = true;
                });
                if let Some(native) = self.native.get() {
                    let native = native.clone();
                    let id = op.id.clone();
                    tauri::async_runtime::spawn(async move {
                        native.stop(id).await;
                    });
                }
            }
            if op.clean() {
                let mut screen = self.screen.lock().unwrap_or_else(|e| e.into_inner());
                if screen.android_operation.as_deref() == Some(&op.id) {
                    screen.android_operation = None;
                    screen.gate = None;
                    screen.source_authority = None;
                }
                let mut state = op.state.lock().unwrap_or_else(|e| e.into_inner());
                state.phase = if state.reason.is_some() {
                    "failed"
                } else {
                    "stopped"
                };
            }
        }
        fn ready(
            &self,
            id: &str,
            generation: u64,
            width: usize,
            height: usize,
        ) -> Result<bool, ()> {
            let Some(op) = self.operation(id) else {
                return Ok(false);
            };
            if !self.current(&op) {
                op.revoke(Some("context_changed"));
                return Ok(false);
            }
            op.ingress
                .surface_ready(
                    generation,
                    CaptureSize {
                        width: u32::try_from(width).map_err(|_| ())?,
                        height: u32::try_from(height).map_err(|_| ())?,
                    },
                )
                .map_err(|_| ())?;
            let prepared = op.prepared.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((capturer, forwarder)) = prepared {
                let descriptor = CaptureSourceDescriptor {
                    id: format!("android:{}", op.id),
                    kind: CaptureSourceKind::AndroidProjection,
                    title: "Android 屏幕共享".into(),
                    width: width as u32,
                    height: height as u32,
                    is_primary: true,
                    source: CaptureSource::AndroidProjection {
                        operation_id: op.id.clone(),
                    },
                };
                let mut screen = self.screen.lock().unwrap_or_else(|e| e.into_inner());
                if screen.android_operation.as_deref() != Some(id) || !op.root.fence().is_current()
                {
                    return Ok(false);
                }
                screen.gate = Some(op.gate.clone());
                screen.source_authority = Some(op.root.clone());
                screen
                    .start_prepared(
                        &descriptor,
                        Box::new(capturer),
                        screen_share_encoder_config(
                            op.config.max_width,
                            op.config.max_height,
                            op.config.target_fps,
                        ),
                        Some(forwarder),
                    )
                    .map_err(|_| ())?;
            }
            let mut state = op.state.lock().unwrap_or_else(|e| e.into_inner());
            state.generation = generation;
            state.phase = "waiting_frame";
            Ok(op.root.fence().is_current())
        }
        fn reserve(&self, id: &str, generation: u64) -> Result<Option<u64>, ()> {
            let Some(op) = self.operation(id) else {
                return Ok(None);
            };
            if !self.current(&op) {
                op.revoke(Some("context_changed"));
                return Ok(None);
            }
            let mut slot = op.ticket.lock().map_err(|_| ())?;
            if slot.is_some() {
                return Ok(None);
            }
            let Some(ticket) = op.ingress.reserve_image(generation) else {
                return Ok(None);
            };
            let nonce = next_id().ok_or(())?;
            *slot = Some((nonce, generation, ticket));
            Ok(Some(nonce))
        }
        fn consume(
            &self,
            id: &str,
            generation: u64,
            nonce: u64,
        ) -> Result<Option<AndroidImageTicket>, ()> {
            let Some(op) = self.operation(id) else {
                return Ok(None);
            };
            let mut slot = op.ticket.lock().map_err(|_| ())?;
            if slot.as_ref().is_none_or(|(n, _, _)| *n != nonce) {
                return Ok(None);
            }
            let (_, original, ticket) = slot.take().ok_or(())?;
            if generation != original || generation == 0 {
                drop(ticket);
                return Err(());
            }
            Ok(Some(ticket))
        }
        fn submit(
            &self,
            id: &str,
            ticket: AndroidImageTicket,
            layout: AndroidRgbaLayout,
            bytes: &[u8],
            timestamp: u64,
        ) -> Result<bool, ()> {
            let Some(op) = self.operation(id) else {
                return Ok(false);
            };
            if !self.current(&op) {
                op.revoke(Some("context_changed"));
                return Ok(false);
            }
            op.ingress
                .submit_rgba_rows(ticket, layout, bytes, timestamp)
                .map_err(|_| ())
        }
        fn drop_ticket(&self, id: &str, nonce: u64) {
            if let Some(op) = self.operation(id) {
                let mut slot = op.ticket.lock().unwrap_or_else(|e| e.into_inner());
                if slot.as_ref().is_some_and(|(n, _, _)| *n == nonce) {
                    slot.take();
                }
            }
        }
        fn resize(&self, id: &str, old: u64) -> Result<Option<u64>, ()> {
            let Some(op) = self.operation(id) else {
                return Ok(None);
            };
            if !self.current(&op) {
                op.revoke(Some("context_changed"));
                return Ok(None);
            }
            let next = op.ingress.begin_resize(old);
            if let Some(next) = next {
                if next > i64::MAX as u64 {
                    op.revoke(Some("owner_failed"));
                    return Err(());
                }
                let mut state = op.state.lock().unwrap_or_else(|e| e.into_inner());
                state.generation = next;
                state.phase = "resize_pending";
            }
            Ok(next)
        }
        fn revoke_id(&self, id: &str, reason: i32) {
            if let Some(op) = self.operation(id) {
                if reason == 9 {
                    op.explicit_stop();
                    return;
                }
                op.revoke(match reason {
                    1 => Some("consent_denied"),
                    2 => Some("context_changed"),
                    3 => Some("projection_revoked"),
                    4 => Some("service_failed"),
                    5 => Some("surface_failed"),
                    6 => Some("invalid_frame"),
                    8 => Some("projection_revoked"),
                    10 => Some("first_frame_timeout"),
                    _ => Some("owner_failed"),
                });
            }
        }
        fn closed(&self, id: &str) {
            if let Some(op) = self.operation(id) {
                op.revoke(None);
                op.java_closed.store(true, Ordering::Release);
            }
        }
    }
    #[cfg(test)]
    mod policy_tests {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/android_screen_share_policy_tests.rs"
        ));
    }
    #[cfg(test)]
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/android_screen_share_real_quic_tests.rs"
    ));
    #[cfg(target_os = "android")]
    pub(crate) struct JniAdapter(pub(crate) Weak<AndroidScreenShareManager>);
    #[cfg(target_os = "android")]
    impl crate::android_projection_jni::ProjectionJniAdapter for JniAdapter {
        fn operation_current(
            &self,
            op: &crate::android_projection_jni::ProjectionOperation,
        ) -> Result<bool, crate::android_projection_jni::BridgeFault> {
            let manager = self
                .0
                .upgrade()
                .ok_or(crate::android_projection_jni::BridgeFault::BoundaryFailure)?;
            Ok(manager
                .operation(op.as_str())
                .is_some_and(|op| manager.current(&op)))
        }
        fn surface_ready(
            &self,
            op: &crate::android_projection_jni::ProjectionOperation,
            g: u64,
            w: usize,
            h: usize,
        ) -> Result<bool, crate::android_projection_jni::BridgeFault> {
            self.0
                .upgrade()
                .ok_or(crate::android_projection_jni::BridgeFault::BoundaryFailure)?
                .ready(op.as_str(), g, w, h)
                .map_err(|_| crate::android_projection_jni::BridgeFault::Malformed)
        }
        fn reserve_image(
            &self,
            op: &crate::android_projection_jni::ProjectionOperation,
            g: u64,
        ) -> Result<Option<u64>, crate::android_projection_jni::BridgeFault> {
            self.0
                .upgrade()
                .ok_or(crate::android_projection_jni::BridgeFault::BoundaryFailure)?
                .reserve(op.as_str(), g)
                .map_err(|_| crate::android_projection_jni::BridgeFault::BoundaryFailure)
        }
        fn consume_image(
            &self,
            op: &crate::android_projection_jni::ProjectionOperation,
            g: u64,
            n: u64,
        ) -> Result<Option<AndroidImageTicket>, crate::android_projection_jni::BridgeFault>
        {
            self.0
                .upgrade()
                .ok_or(crate::android_projection_jni::BridgeFault::BoundaryFailure)?
                .consume(op.as_str(), g, n)
                .map_err(|_| crate::android_projection_jni::BridgeFault::Malformed)
        }
        fn submit_image(
            &self,
            op: &crate::android_projection_jni::ProjectionOperation,
            t: AndroidImageTicket,
            l: AndroidRgbaLayout,
            b: &[u8],
            ts: u64,
        ) -> Result<bool, crate::android_projection_jni::BridgeFault> {
            self.0
                .upgrade()
                .ok_or(crate::android_projection_jni::BridgeFault::BoundaryFailure)?
                .submit(op.as_str(), t, l, b, ts)
                .map_err(|_| crate::android_projection_jni::BridgeFault::Malformed)
        }
        fn drop_image(&self, op: &crate::android_projection_jni::ProjectionOperation, n: u64) {
            if let Some(m) = self.0.upgrade() {
                m.drop_ticket(op.as_str(), n);
            }
        }
        fn begin_resize(
            &self,
            op: &crate::android_projection_jni::ProjectionOperation,
            g: u64,
        ) -> Result<Option<u64>, crate::android_projection_jni::BridgeFault> {
            self.0
                .upgrade()
                .ok_or(crate::android_projection_jni::BridgeFault::BoundaryFailure)?
                .resize(op.as_str(), g)
                .map_err(|_| crate::android_projection_jni::BridgeFault::Malformed)
        }
        fn revoke(&self, op: &crate::android_projection_jni::ProjectionOperation, r: i32) {
            if let Some(m) = self.0.upgrade() {
                m.revoke_id(op.as_str(), r);
            }
        }
        fn owner_closed(
            &self,
            op: &crate::android_projection_jni::ProjectionOperation,
        ) -> Result<(), crate::android_projection_jni::BridgeFault> {
            self.0
                .upgrade()
                .ok_or(crate::android_projection_jni::BridgeFault::BoundaryFailure)?
                .closed(op.as_str());
            Ok(())
        }
    }
}
#[cfg(any(target_os = "android", test))]
pub(crate) use native::AndroidScreenShareManager;
#[cfg(target_os = "android")]
pub(crate) use native::JniAdapter;
#[cfg(target_os = "android")]
pub(crate) use native::{NativeProjection, NativeTask};
#[cfg(target_os = "android")]
static JNI_ADAPTER: std::sync::OnceLock<
    std::sync::Arc<dyn crate::android_projection_jni::ProjectionJniAdapter>,
> = std::sync::OnceLock::new();
#[cfg(any(target_os = "android", test))]
pub(crate) fn projection_jni_adapter(
) -> Option<std::sync::Arc<dyn crate::android_projection_jni::ProjectionJniAdapter>> {
    #[cfg(target_os = "android")]
    {
        JNI_ADAPTER.get().cloned()
    }
    #[cfg(not(target_os = "android"))]
    {
        None
    }
}
#[cfg(target_os = "android")]
pub(crate) fn install_jni(manager: &std::sync::Arc<AndroidScreenShareManager>) {
    let _ = JNI_ADAPTER.set(std::sync::Arc::new(JniAdapter(std::sync::Arc::downgrade(
        manager,
    ))));
}
