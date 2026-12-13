//! Concrete original raw/core/session ownership. No externally supplied cleanup
//! success, synthetic worker, second capture owner or replacement publication.
use super::{Key, NativeScreenShareBinding};
use crate::media_retirement::{MediaRetirementOutcome, RetainedMediaRetirement};
use crate::{
    prepare_screen_pipeline, screen_share_encoder_config, ScreenShareManager, ScreenShareSession,
    StreamPublication, VideoPacketForwarder,
};
use lanvox_core::{LanVoxEngine, LocalStreamLease, LocalStreamRetirement};
use lanvox_transport::MediaSendAuthority;
use lanvox_video::{
    CaptureGate, CaptureSource, CaptureSourceDescriptor, CaptureSourceKind, LinuxRawCaptureSlot,
    LinuxRawFrameCapturer, VideoTelemetry,
};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, Weak};

struct CoreReserved {
    raw: Option<LinuxRawFrameCapturer>,
    lease: LocalStreamLease,
    descriptor: CaptureSourceDescriptor,
}
struct SessionOwned {
    session: Box<ScreenShareSession>,
    publication: Arc<StreamPublication>,
    descriptor: CaptureSourceDescriptor,
}

// Fields deliberately retain the original witnesses after validation. Receipt
// construction is private and occurs only in turn(), outside all app locks.
enum Receipt {
    RawDestroyed,
    Core {
        _lease: LocalStreamLease,
        _fact: LocalStreamRetirement,
    },
    Session {
        _publication: Arc<StreamPublication>,
        _outcome: Arc<MediaRetirementOutcome>,
    },
}
enum Stage {
    RawOnly(LinuxRawFrameCapturer),
    // The original context reservation API returns Option. None can follow a
    // partial core mutation without returning its exact lease; retain custody
    // and block rather than invent a NeverReserved or successful absence fact.
    ReservationUnconfirmed(LinuxRawFrameCapturer),
    CoreReserved(Box<CoreReserved>),
    ForwarderOwned(Box<SessionOwned>),
    Installed(Arc<StreamPublication>),
    Retiring {
        publication: Arc<StreamPublication>,
        retained: RetainedMediaRetirement,
    },
    // Failed begin_retirement keeps the exact original session and both handles.
    RetainedFailure(Box<SessionOwned>),
    Confirmed(Receipt),
    Working,
}

struct StopHooks {
    flag: Arc<AtomicBool>,
    worker: std::thread::Thread,
    forwarder: tokio::task::AbortHandle,
}
impl StopHooks {
    fn request(&self) {
        self.flag.store(true, Ordering::Release);
        self.worker.unpark();
        self.forwarder.abort();
    }
}

pub(super) struct OriginalMedia {
    engine: Arc<LanVoxEngine>,
    screen: Weak<Mutex<ScreenShareManager>>,
    key: Key,
    root: Arc<MediaSendAuthority>,
    gate: CaptureGate,
    slot: LinuxRawCaptureSlot,
    stop: AtomicBool,
    failed: AtomicBool,
    // 0 pending; 1 validated local retirement; 2 unconfirmed. Only turn writes.
    cleanup: AtomicU8,
    // 0 waiting format; 1 original workers installed; 2 original IDR committed.
    progress: AtomicU8,
    stage: Mutex<Stage>,
    hooks: Mutex<Option<StopHooks>>,
}

impl OriginalMedia {
    pub(super) fn new(
        raw: LinuxRawFrameCapturer,
        gate: CaptureGate,
        key: Key,
        engine: Arc<LanVoxEngine>,
        screen: &Arc<Mutex<ScreenShareManager>>,
    ) -> Arc<Self> {
        let slot = raw.slot_handle();
        Arc::new(Self {
            engine,
            screen: Arc::downgrade(screen),
            key,
            root: Arc::new(MediaSendAuthority::new()),
            gate,
            slot,
            stop: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            cleanup: AtomicU8::new(0),
            progress: AtomicU8::new(0),
            stage: Mutex::new(Stage::RawOnly(raw)),
            hooks: Mutex::new(None),
        })
    }

    // Gate observer/core callbacks may call this. No core/publication/manager
    // locks or joins. Slot->raw remains a synchronous bounded-storage lock edge.
    pub(super) fn revoke(&self) {
        self.stop.store(true, Ordering::Release);
        self.root.revoke();
        self.gate.cancel();
        self.slot.clear();
        if let Ok(hooks) = self.hooks.lock() {
            if let Some(hooks) = &*hooks {
                hooks.request();
            }
        }
    }
    pub(super) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    pub(super) fn progress(&self) -> u8 {
        self.progress.load(Ordering::Acquire)
    }
    #[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
    pub(super) fn qualification_projection(&self) -> QualificationProjection {
        // Clone only read-only evidence while holding stage. Receipt validation
        // may touch core/publication state, so it must run after this guard drops.
        let (stage, confirmed) = {
            let Ok(stage) = self.stage.lock() else {
                return QualificationProjection::unavailable(self.progress());
            };
            match &*stage {
                Stage::RawOnly(_) => ("raw-only", None),
                Stage::ReservationUnconfirmed(_) => ("reservation-unconfirmed", None),
                Stage::CoreReserved(_) => ("core-reserved", None),
                Stage::ForwarderOwned(_) => ("forwarder-owned", None),
                Stage::Installed(_) => ("installed", None),
                Stage::Retiring { .. } => ("retiring", None),
                Stage::RetainedFailure(_) => ("retained-failure", None),
                Stage::Confirmed(Receipt::RawDestroyed) => ("confirmed-raw", None),
                Stage::Confirmed(Receipt::Core { .. }) => ("confirmed-core", None),
                Stage::Confirmed(Receipt::Session {
                    _publication,
                    _outcome,
                }) => (
                    "confirmed-session",
                    Some((_publication.clone(), _outcome.clone())),
                ),
                Stage::Working => ("working", None),
            }
        };
        let Some((publication, outcome)) = confirmed else {
            return QualificationProjection {
                progress: self.progress(),
                stage,
                publication_confirmed: false,
                publication_failed: false,
                panicked: false,
                encoder_join: None,
                forwarder_join: None,
                encoded_frames: None,
                keyframes_sent: None,
                telemetry_active: None,
                preview_valid: None,
                capture_cleanup_confirmed: None,
            };
        };
        let publication_confirmed = outcome.confirms(&publication);
        let telemetry = outcome.telemetry();
        QualificationProjection {
            progress: self.progress(),
            stage,
            publication_confirmed,
            publication_failed: outcome.publication_failure().is_some(),
            panicked: outcome.panicked(),
            encoder_join: Some(match outcome.encoder() {
                crate::media_retirement::EncoderJoin::Returned => "returned",
                crate::media_retirement::EncoderJoin::NeverSpawned => "never-spawned",
                crate::media_retirement::EncoderJoin::CaughtPanic => "caught-panic",
                crate::media_retirement::EncoderJoin::UncaughtPanic => "uncaught-panic",
                crate::media_retirement::EncoderJoin::Missing => "missing",
                crate::media_retirement::EncoderJoin::ReaperFailed => "reaper-failed",
            }),
            forwarder_join: Some(match outcome.forwarder() {
                crate::media_retirement::ForwarderJoin::Returned => "returned",
                crate::media_retirement::ForwarderJoin::Cancelled => "cancelled",
                crate::media_retirement::ForwarderJoin::Panicked => "panicked",
                crate::media_retirement::ForwarderJoin::Missing => "missing",
                crate::media_retirement::ForwarderJoin::Failed => "failed",
            }),
            encoded_frames: Some(telemetry.encoded_frames),
            keyframes_sent: Some(telemetry.keyframes_sent),
            telemetry_active: Some(telemetry.active),
            preview_valid: Some(telemetry.preview_valid),
            capture_cleanup_confirmed: Some(telemetry.capture_cleanup_confirmed),
        }
    }
    pub(super) fn snapshot(&self) -> super::policy::OriginalCleanup {
        match self.cleanup.load(Ordering::Acquire) {
            1 => super::policy::OriginalCleanup::Confirmed,
            2 => super::policy::OriginalCleanup::Unconfirmed,
            _ => super::policy::OriginalCleanup::Pending,
        }
    }
    fn fail(&self) {
        self.failed.store(true, Ordering::Release);
        self.revoke();
    }
    fn blocked(&self) {
        self.fail();
        self.cleanup.store(2, Ordering::Release);
    }
    fn install_hooks(&self, session: &ScreenShareSession) {
        let Some(worker) = session.worker.as_ref() else {
            self.blocked();
            return;
        };
        let Some(forwarder) = session.forwarder.as_ref().and_then(|f| f.worker.as_ref()) else {
            self.blocked();
            return;
        };
        let mut hooks = match self.hooks.lock() {
            Ok(hooks) => hooks,
            Err(error) => {
                // Release the poisoned original guard before revoke rechecks
                // stop controls through this same mutex. No recovered proof.
                drop(error.into_inner());
                self.blocked();
                return;
            }
        };
        // Only this single original coordinator installs these borrowed controls.
        // The original join handles stay exclusively in the actual session.
        *hooks = Some(StopHooks {
            flag: session.stop_flag.clone(),
            worker: worker.thread().clone(),
            forwarder: forwarder.abort_handle(),
        });
        if self.stop.load(Ordering::Acquire) {
            hooks.as_ref().expect("installed original hooks").request();
        }
    }

    /// Exactly one original retained coordinator calls turn; no app state or
    /// screen lock is held by its caller. Never await or core-call under stage.
    pub(super) fn turn(&self, binding: &NativeScreenShareBinding) {
        if !self.root.fence().is_current() && !self.stop.load(Ordering::Acquire) {
            self.fail();
        }
        let stage = {
            let Ok(mut stage) = self.stage.lock() else {
                self.blocked();
                return;
            };
            if matches!(*stage, Stage::Working) {
                self.blocked();
                return;
            }
            std::mem::replace(&mut *stage, Stage::Working)
        };
        let stage = self.advance(stage, binding);
        // Poison never manufactures absence. Recover ONLY to retain original
        // resources in custody; this cannot change cleanup to Confirmed.
        match self.stage.lock() {
            Ok(mut held) => *held = stage,
            Err(error) => {
                *error.into_inner() = stage;
                self.blocked();
            }
        }
    }

    fn advance(&self, stage: Stage, binding: &NativeScreenShareBinding) -> Stage {
        let stopping = self.stop.load(Ordering::Acquire);
        match stage {
            Stage::RawOnly(raw) => {
                if stopping {
                    return self.retire_raw(raw);
                }
                let Some((_, size)) = raw.format_observation() else {
                    return Stage::RawOnly(raw);
                };
                let descriptor = CaptureSourceDescriptor {
                    id: format!("linux-operation:{}", self.key.sequence()),
                    kind: CaptureSourceKind::LinuxPortal,
                    title: "共享屏幕".into(),
                    width: size.width,
                    height: size.height,
                    is_primary: false,
                    source: CaptureSource::LinuxPortal {
                        operation_id: self.key.sequence().to_string(),
                    },
                };
                let Ok(child) = self.root.child() else {
                    self.fail();
                    return Stage::RawOnly(raw);
                };
                let gate = self.gate.clone();
                let slot = self.slot.clone();
                let Some(lease) = self.engine.begin_local_stream_for_context(
                    binding,
                    self.root.fence(),
                    child.fence(),
                    Arc::new(move || {
                        gate.cancel();
                        slot.clear();
                    }),
                ) else {
                    self.blocked();
                    return Stage::ReservationUnconfirmed(raw);
                };
                Stage::CoreReserved(Box::new(CoreReserved {
                    raw: Some(raw),
                    lease,
                    descriptor,
                }))
            }
            Stage::CoreReserved(mut core) => {
                if stopping || core.raw.is_none() {
                    return self.retire_core(*core);
                }
                let raw = core.raw.take().expect("original raw phase");
                let pipeline = match prepare_screen_pipeline(
                    &core.descriptor,
                    Box::new(raw),
                    screen_share_encoder_config(1920, 1080, 15),
                    Some(&self.gate),
                    core.lease.frame_timeline(),
                ) {
                    Ok(mut pipeline) => {
                        pipeline.start();
                        pipeline
                    }
                    Err(_) => {
                        self.fail();
                        return Stage::CoreReserved(core);
                    }
                };
                let Some(forwarder) = VideoPacketForwarder::start_reserved(
                    self.engine.clone(),
                    Some(self.root.clone()),
                    Some(core.lease.clone()),
                ) else {
                    drop(pipeline);
                    self.fail();
                    return Stage::CoreReserved(core);
                };
                let publication = forwarder
                    .publication
                    .clone()
                    .expect("original reserved lease");
                Stage::ForwarderOwned(Box::new(SessionOwned {
                    session: Box::new(ScreenShareSession::prepare_media_session(
                        pipeline,
                        Some(forwarder),
                    )),
                    publication,
                    descriptor: core.descriptor,
                }))
            }
            Stage::ForwarderOwned(owned) => {
                if stopping {
                    return self.begin_retirement(*owned);
                }
                let packetizer = self.screen.upgrade().and_then(|screen| {
                    let mut screen = screen.lock().ok()?;
                    (screen.linux_operation == Some(self.key.sequence()))
                        .then(|| screen.forwarding_packetizer().ok())
                        .flatten()
                });
                let Some(packetizer) = packetizer else {
                    self.fail();
                    return self.begin_retirement(*owned);
                };
                let SessionOwned {
                    session,
                    publication,
                    descriptor,
                } = *owned;
                let (session, _) = match (*session).spawn_preserving(packetizer) {
                    Ok(parts) => parts,
                    Err(failure) => {
                        self.fail();
                        return self.begin_retirement(SessionOwned {
                            session: failure.session,
                            publication,
                            descriptor,
                        });
                    }
                };
                self.install_hooks(&session);
                let mut original = Some(session);
                if let Some(screen) = self.screen.upgrade() {
                    if let Ok(mut screen) = screen.lock() {
                        if screen.linux_operation == Some(self.key.sequence())
                            && screen.session.is_none()
                            && screen.owner.is_none()
                            && screen.android_operation.is_none()
                            && screen.source_authority.is_none()
                            && screen.gate.is_none()
                            && !self.stop.load(Ordering::Acquire)
                        {
                            screen.session = original.take();
                            screen.gate = Some(self.gate.clone());
                            screen.source_authority = Some(self.root.clone());
                            screen.descriptor_source = Some(descriptor.clone());
                        }
                    }
                }
                if let Some(session) = original {
                    self.fail();
                    return self.begin_retirement(SessionOwned {
                        session: Box::new(session),
                        publication,
                        descriptor,
                    });
                }
                self.progress.store(1, Ordering::Release);
                Stage::Installed(publication)
            }
            Stage::Installed(publication) => {
                if !stopping {
                    if publication.strict_commit_observation() {
                        self.progress.store(2, Ordering::Release);
                    }
                    return Stage::Installed(publication);
                }
                let original = self.screen.upgrade().and_then(|screen| {
                    let mut screen = screen.lock().ok()?;
                    if screen.linux_operation != Some(self.key.sequence())
                        || !screen.session.as_ref().is_some_and(|session| {
                            session
                                .forwarder
                                .as_ref()
                                .and_then(|f| f.publication.as_ref())
                                .is_some_and(|p| Arc::ptr_eq(p, &publication))
                        })
                    {
                        return None;
                    }
                    let descriptor = screen.descriptor_source.clone()?;
                    Some(SessionOwned {
                        session: Box::new(screen.session.take().expect("original session")),
                        publication: publication.clone(),
                        descriptor,
                    })
                });
                match original {
                    Some(original) => self.begin_retirement(original),
                    None => {
                        self.blocked();
                        Stage::Installed(publication)
                    }
                }
            }
            Stage::Retiring {
                publication,
                retained,
            } => match retained.snapshot() {
                None => Stage::Retiring {
                    publication,
                    retained,
                },
                Some(Ok(outcome)) if outcome.confirms(&publication) => {
                    if outcome.panicked() {
                        self.failed.store(true, Ordering::Release);
                    }
                    let telemetry = outcome.telemetry().clone();
                    self.finish(
                        Receipt::Session {
                            _publication: publication,
                            _outcome: outcome,
                        },
                        Some(telemetry),
                    )
                }
                Some(_) => {
                    self.blocked();
                    Stage::Retiring {
                        publication,
                        retained,
                    }
                }
            },
            // Never discard a failed original bundle or reinterpret it as absent.
            Stage::RetainedFailure(original) => Stage::RetainedFailure(original),
            Stage::ReservationUnconfirmed(raw) => Stage::ReservationUnconfirmed(raw),
            Stage::Confirmed(receipt) => Stage::Confirmed(receipt),
            Stage::Working => {
                self.blocked();
                Stage::Working
            }
        }
    }

    fn begin_retirement(&self, original: SessionOwned) -> Stage {
        let SessionOwned {
            session,
            publication,
            descriptor,
        } = original;
        match (*session).begin_retirement() {
            Ok(retained) => Stage::Retiring {
                publication,
                retained,
            },
            Err(session) => {
                self.blocked();
                Stage::RetainedFailure(Box::new(SessionOwned {
                    session,
                    publication,
                    descriptor,
                }))
            }
        }
    }

    fn retire_raw(&self, raw: LinuxRawFrameCapturer) -> Stage {
        drop(raw);
        self.finish(Receipt::RawDestroyed, None)
    }

    fn retire_core(&self, mut core: CoreReserved) -> Stage {
        // Exact no-thread phase, not a missing join interpretation.
        drop(core.raw.take());
        match self.engine.stop_local_stream_with_retirement(&core.lease) {
            Ok(fact) if fact.confirms(&self.engine, &core.lease) => self.finish(
                Receipt::Core {
                    _lease: core.lease,
                    _fact: fact,
                },
                None,
            ),
            _ => {
                self.blocked();
                Stage::CoreReserved(Box::new(core))
            }
        }
    }

    fn finish(&self, receipt: Receipt, telemetry: Option<VideoTelemetry>) -> Stage {
        let screen_ok = self.screen.upgrade().is_some_and(|screen| {
            let Ok(mut screen) = screen.lock() else {
                return false;
            };
            if screen.linux_operation != Some(self.key.sequence())
                || screen.session.is_some()
                || screen.owner.is_some()
                || screen.android_operation.is_some()
                || screen
                    .source_authority
                    .as_ref()
                    .is_some_and(|root| !Arc::ptr_eq(root, &self.root))
            {
                return false;
            }
            if let Some(mut telemetry) = telemetry {
                telemetry.active = false;
                telemetry.preview_valid = false;
                // Portal receipt remains independently outstanding here.
                telemetry.capture_cleanup_confirmed = false;
                screen.last_telemetry = telemetry;
            }
            screen.descriptor_source = None;
            screen.gate = None;
            screen.source_authority = None;
            true
        });
        if screen_ok && self.cleanup.load(Ordering::Acquire) != 2 {
            self.cleanup.store(1, Ordering::Release);
        } else {
            self.blocked();
        }
        Stage::Confirmed(receipt)
    }
}

#[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
pub(crate) struct QualificationProjection {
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

#[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
impl QualificationProjection {
    fn unavailable(progress: u8) -> Self {
        Self {
            progress,
            stage: "observation-unavailable",
            publication_confirmed: false,
            publication_failed: true,
            panicked: false,
            encoder_join: None,
            forwarder_join: None,
            encoded_frames: None,
            keyframes_sent: None,
            telemetry_active: None,
            preview_valid: None,
            capture_cleanup_confirmed: None,
        }
    }
}
impl Drop for OriginalMedia {
    fn drop(&mut self) {
        // Fallback only. It never creates a receipt or clears a reservation.
        self.revoke();
    }
}

#[cfg(test)]
mod tests {
    use super::super::policy::{Manager, OriginalCleanup};
    use super::super::OperationBundle;
    use super::*;
    use lanvox_net::{
        adapters::StdUdpDatagramSocket, AsyncDatagramSocket, LocalEndpoint, NetError,
        NetworkAdapter, PeerNodeInfo, PeerTopologyEvent, TunnelPrivilegeMode,
    };
    use lanvox_proto::{NetworkMode, RoomTicket};
    use lanvox_video::{prepare_linux_raw_capture, CaptureSize, LinuxRawCaptureOptions};
    use std::net::{Ipv4Addr, SocketAddr};

    // Actual local datagram binding and installed original VoiceSession, since
    // joined_state's no-network adapter cannot produce a native voice binding.
    struct LocalNetwork(tokio::sync::broadcast::Sender<PeerTopologyEvent>);
    #[async_trait::async_trait]
    impl NetworkAdapter for LocalNetwork {
        fn mode(&self) -> NetworkMode {
            NetworkMode::Tailscale
        }
        async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
            Ok(LocalEndpoint {
                peer_id: "local".into(),
                virtual_addr: (Ipv4Addr::LOCALHOST, 19444).into(),
                mode: self.mode(),
                privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
                listen_urls: vec![],
            })
        }
        async fn disconnect(&self) -> Result<(), NetError> {
            Ok(())
        }
        fn subscribe_peers(&self) -> tokio::sync::broadcast::Receiver<PeerTopologyEvent> {
            self.0.subscribe()
        }
        async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
            Some(vec![])
        }
        async fn bind_datagram_socket(
            &self,
            port: u16,
        ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
            Ok(Arc::new(
                StdUdpDatagramSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await?,
            ))
        }
    }
    async fn bound_engine() -> Arc<LanVoxEngine> {
        let engine = Arc::new(LanVoxEngine::new(
            Arc::new(LocalNetwork(tokio::sync::broadcast::channel(16).0)),
            Default::default(),
        ));
        engine
            .join_room(&RoomTicket::generate(
                NetworkMode::Tailscale,
                "media caller component",
            ))
            .await
            .unwrap();
        let identity = lanvox_transport::QuicIdentity::generate().unwrap();
        let peer = lanvox_transport::QuicIdentity::generate().unwrap();
        engine
            .start_voice_session(
                &identity,
                vec![lanvox_core::TrustedVoicePeer {
                    peer_id: "unused-media-caller-peer".into(),
                    fingerprint: peer.fingerprint(),
                }],
                lanvox_core::VoiceSessionConfig {
                    local_port: 0,
                    devices: None,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        engine
    }

    fn raw_owner(
        engine: Arc<LanVoxEngine>,
    ) -> (Arc<OriginalMedia>, Arc<Mutex<ScreenShareManager>>) {
        let mut policy: Manager<OperationBundle> = Manager::default();
        let lease = policy.begin().unwrap();
        let key = lease.callback_key();
        let screen = Arc::new(Mutex::new(ScreenShareManager::default()));
        screen.lock().unwrap().linux_operation = Some(key.sequence());
        let (raw, _, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
            max_native: CaptureSize {
                width: 160,
                height: 90,
            },
            max_fps: 15,
        })
        .unwrap();
        let media = OriginalMedia::new(raw, gate, key, engine, &screen);
        (media, screen)
    }
    fn original_raw(media: &OriginalMedia) -> LinuxRawFrameCapturer {
        let mut stage = media.stage.lock().unwrap();
        match std::mem::replace(&mut *stage, Stage::Working) {
            Stage::RawOnly(raw) => raw,
            _ => panic!("test must take original raw exactly once"),
        }
    }
    fn descriptor() -> CaptureSourceDescriptor {
        CaptureSourceDescriptor {
            id: "linux-operation:retirement-component".into(),
            kind: CaptureSourceKind::LinuxPortal,
            title: "共享屏幕".into(),
            width: 160,
            height: 90,
            is_primary: false,
            source: CaptureSource::LinuxPortal {
                operation_id: "retirement-component".into(),
            },
        }
    }
    #[test]
    fn raw_only_stop_is_pending_until_original_proxy_is_destroyed() {
        let (media, screen) = raw_owner(Arc::new(LanVoxEngine::default()));
        assert_eq!(media.snapshot(), OriginalCleanup::Pending);
        media.revoke();
        assert_eq!(media.snapshot(), OriginalCleanup::Pending);
        let raw = original_raw(&media);
        let next = media.retire_raw(raw);
        assert!(matches!(next, Stage::Confirmed(Receipt::RawDestroyed)));
        assert_eq!(media.snapshot(), OriginalCleanup::Confirmed);
        // This is ONLY media absence; no portal proof or reservation release.
        assert!(screen.lock().unwrap().linux_operation.is_some());
        assert!(screen.lock().unwrap().session.is_none());
    }
    #[tokio::test]
    async fn core_only_retires_exact_lease_without_creating_join_evidence() {
        let state = crate::screen_lifecycle_tests::joined_state().await;
        let lease = state.engine.begin_local_stream().unwrap();
        let (media, screen) = raw_owner(state.engine.clone());
        let raw = original_raw(&media);
        media.revoke();
        let next = media.retire_core(CoreReserved {
            raw: Some(raw),
            lease: lease.clone(),
            descriptor: descriptor(),
        });
        assert!(matches!(next, Stage::Confirmed(Receipt::Core { .. })));
        assert_eq!(media.snapshot(), OriginalCleanup::Confirmed);
        assert!(!state.engine.is_local_stream_current(&lease));
        assert!(screen.lock().unwrap().linux_operation.is_some());
        assert!(screen.lock().unwrap().session.is_none());
    }
    #[tokio::test]
    async fn foreign_core_retirement_retains_original_lease_and_blocks() {
        let foreign = crate::screen_lifecycle_tests::joined_state().await;
        let lease = foreign.engine.begin_local_stream().unwrap();
        let (media, _) = raw_owner(Arc::new(LanVoxEngine::default()));
        let raw = original_raw(&media);
        media.revoke();
        let next = media.retire_core(CoreReserved {
            raw: Some(raw),
            lease: lease.clone(),
            descriptor: descriptor(),
        });
        let Stage::CoreReserved(held) = next else {
            panic!("failed original lease must stay held");
        };
        assert_eq!(held.lease, lease);
        assert_eq!(media.snapshot(), OriginalCleanup::Unconfirmed);
        assert!(foreign.engine.is_local_stream_current(&lease));
    }

    // Component qualification of the SAME actual media turn/session path. No
    // portal/provider/helper is supplied here and no portal success is claimed.
    async fn installed_stop_case(submit_frame: bool) {
        use lanvox_video::{CaptureEvent, LinuxRawFormat, LinuxRawLayout};
        use std::time::{Duration, Instant};
        let engine = bound_engine().await;
        let binding = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(binding) = engine.try_native_screen_share_binding() {
                    break binding;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("actual original room/voice binding");
        let mut policy: Manager<OperationBundle> = Manager::default();
        let lease = policy.begin().unwrap();
        let key = lease.callback_key();
        let screen = Arc::new(Mutex::new(ScreenShareManager::default()));
        screen.lock().unwrap().linux_operation = Some(key.sequence());
        let size = CaptureSize {
            width: 160,
            height: 90,
        };
        let (raw, ingress, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
            max_native: size,
            max_fps: 15,
        })
        .unwrap();
        let media = OriginalMedia::new(raw, gate.clone(), key.clone(), engine.clone(), &screen);
        let observed = Arc::downgrade(&media);
        gate.install_observer(Arc::new(move |event| {
            if matches!(
                event,
                CaptureEvent::Closed(_) | CaptureEvent::EpochRetired(_)
            ) {
                if let Some(original) = observed.upgrade() {
                    original.revoke();
                }
            }
        }))
        .unwrap();
        ingress.format_ready(1, size, LinuxRawFormat::Rgbx).unwrap();
        media.turn(&binding); // actual context reservation
        assert!(matches!(
            *media.stage.lock().unwrap(),
            Stage::CoreReserved(_)
        ));
        media.turn(&binding); // actual pipeline + original forwarder
        assert!(matches!(
            *media.stage.lock().unwrap(),
            Stage::ForwarderOwned(_)
        ));
        media.turn(&binding); // original OS encoder handle installed in manager
        assert!(matches!(*media.stage.lock().unwrap(), Stage::Installed(_)));
        assert!(screen
            .lock()
            .unwrap()
            .session
            .as_ref()
            .unwrap()
            .worker
            .is_some());
        assert_eq!(media.progress(), 1);
        assert_eq!(media.snapshot(), OriginalCleanup::Pending);
        if submit_frame {
            let pixels = vec![51; size.width as usize * size.height as usize * 4];
            let ticket = ingress.reserve_buffer(1).unwrap();
            assert!(ingress
                .submit_rows(
                    ticket,
                    LinuxRawLayout {
                        size,
                        format: LinuxRawFormat::Rgbx,
                        row_stride: size.width as i32 * 4,
                        chunk_offset: 0,
                        chunk_size: pixels.len()
                    },
                    &pixels
                )
                .unwrap());
            let deadline = Instant::now() + Duration::from_secs(5);
            while media.progress() != 2 {
                assert!(Instant::now() < deadline, "actual first local IDR commit");
                media.turn(&binding);
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert!(engine.snapshot().room_state.members["local"]
                .active_stream
                .is_some());
        } else {
            assert!(engine.snapshot().room_state.members["local"]
                .active_stream
                .is_none());
        }
        media.revoke();
        assert_eq!(media.snapshot(), OriginalCleanup::Pending);
        let deadline = Instant::now() + Duration::from_secs(5);
        while media.snapshot() == OriginalCleanup::Pending {
            assert!(Instant::now() < deadline, "actual original dual retirement");
            media.turn(&binding);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(media.snapshot(), OriginalCleanup::Confirmed);
        assert!(!media.root.fence().is_current());
        assert!(engine.snapshot().room_state.members["local"]
            .active_stream
            .is_none());
        {
            let screen = screen.lock().unwrap();
            assert!(screen.session.is_none());
            assert!(screen.descriptor_source.is_none());
            assert_eq!(
                screen.linux_operation,
                Some(key.sequence()),
                "portal cleanup is still separate"
            );
            assert!(!screen.last_telemetry.capture_cleanup_confirmed);
        }
        engine.leave_room().await.unwrap();
    }
    #[tokio::test]
    async fn actual_installed_session_stops_before_first_frame_and_joins_both() {
        installed_stop_case(false).await;
    }
    #[tokio::test]
    async fn actual_installed_session_commits_idr_then_stops_and_joins_both() {
        installed_stop_case(true).await;
    }
    #[tokio::test]
    async fn opaque_context_reservation_none_never_becomes_raw_only_success() {
        use lanvox_video::LinuxRawFormat;
        use std::time::Duration;
        let foreign = bound_engine().await;
        let binding = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(binding) = foreign.try_native_screen_share_binding() {
                    break binding;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut policy: Manager<OperationBundle> = Manager::default();
        let lease = policy.begin().unwrap();
        let key = lease.callback_key();
        let screen = Arc::new(Mutex::new(ScreenShareManager::default()));
        screen.lock().unwrap().linux_operation = Some(key.sequence());
        let size = CaptureSize {
            width: 160,
            height: 90,
        };
        let (raw, ingress, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
            max_native: size,
            max_fps: 15,
        })
        .unwrap();
        let clear = ingress.slot_handle();
        gate.install_observer(Arc::new(move |_| clear.clear()))
            .unwrap();
        ingress.format_ready(1, size, LinuxRawFormat::Rgbx).unwrap();
        let media = OriginalMedia::new(raw, gate, key, Arc::new(LanVoxEngine::default()), &screen);
        media.turn(&binding); // real foreign binding returns None
        assert_eq!(media.snapshot(), OriginalCleanup::Unconfirmed);
        assert!(matches!(
            *media.stage.lock().unwrap(),
            Stage::ReservationUnconfirmed(_)
        ));
        media.turn(&binding);
        assert_eq!(media.snapshot(), OriginalCleanup::Unconfirmed);
        assert!(screen.lock().unwrap().linux_operation.is_some());
        assert!(screen.lock().unwrap().session.is_none());
        foreign.leave_room().await.unwrap();
    }
}
