// Included in screen_lifecycle_tests to reuse its real joined-state fixture.
use super::media_retirement::{
    EncoderJoin, ForwarderJoin, PublicationFailure, RetainedMediaRetirement,
};

struct RetirementBlockedCapturer {
    entered: Option<tokio::sync::oneshot::Sender<()>>,
    release: std::sync::mpsc::Receiver<()>,
    inner: SyntheticCapturer,
    panic_after_release: bool,
}

impl lanvox_video::FrameCapturer for RetirementBlockedCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
            // The original encoder is deliberately in an actual capture call.
            // Sender Drop releases it even if an assertion unwinds the test.
            let _ = self.release.recv();
            assert!(!self.panic_after_release, "actual capture worker panic");
        }
        self.inner.capture_frame()
    }
}

fn retirement_session(
    capturer: Box<dyn lanvox_video::FrameCapturer>,
    forwarder: Option<VideoPacketForwarder>,
) -> ScreenShareSession {
    let mut pipeline = ScreenSharePipeline::new(
        capturer,
        screen_share_encoder_config(160, 90, 60),
        lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
    )
    .unwrap();
    pipeline.start();
    ScreenShareSession::start(
        pipeline,
        forwarder,
        Arc::new(Mutex::new(
            VideoPacketizer::with_max_payload_bytes(
                lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
                QUIC_VIDEO_MAX_PAYLOAD_BYTES,
            )
            .unwrap(),
        )),
    )
    .unwrap()
    .0
}

fn retirement_blocked_session(
    forwarder: VideoPacketForwarder,
    panic_after_release: bool,
) -> (
    ScreenShareSession,
    tokio::sync::oneshot::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let (entered, received) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    let session = retirement_session(
        Box::new(RetirementBlockedCapturer {
            entered: Some(entered),
            release: released,
            inner: SyntheticCapturer::new(160, 90).unwrap(),
            panic_after_release,
        }),
        Some(forwarder),
    );
    (session, received, release)
}

fn retirement_begin(session: ScreenShareSession) -> RetainedMediaRetirement {
    match session.begin_retirement() {
        Ok(retained) => retained,
        Err(_) => panic!("test must retain its live original runtime"),
    }
}

#[tokio::test]
async fn media_retirement_revokes_before_join_and_cancelled_observation_keeps_custody() {
    let state = joined_state().await;
    let forwarder = VideoPacketForwarder::start(state.engine.clone()).unwrap();
    let publication = forwarder.publication.clone().unwrap();
    let lease = publication.lease.lock().unwrap().clone();
    let sender = forwarder.sender.clone();
    let (session, entered, release) = retirement_blocked_session(forwarder, false);
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    let mut retained = retirement_begin(session);
    assert!(!state.engine.is_local_stream_current(&lease));
    assert!(retained.snapshot().is_none());
    // Poll then cancel an actual waiting observer while the original join is
    // still impossible. The reaper must survive that observation cancellation.
    assert!(
        tokio::time::timeout(Duration::from_millis(20), retained.wait())
            .await
            .is_err()
    );
    assert!(retained.snapshot().is_none());
    let mut successor_observer = retained.clone();
    drop(retained);
    release.send(()).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(5), successor_observer.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.encoder(), EncoderJoin::Returned);
    assert!(matches!(
        report.forwarder(),
        ForwarderJoin::Returned | ForwarderJoin::Cancelled
    ));
    assert!(report.joins_settled());
    assert!(!report.panicked());
    assert!(report.confirms(&publication));
    assert_eq!(report.publication_failure(), None);
    assert!(!report.telemetry().active);
    assert!(sender.is_closed());
}

#[tokio::test]
async fn media_retirement_uses_final_replaced_lease_and_rejects_foreign_publication() {
    let state = joined_state().await;
    let forwarder = VideoPacketForwarder::start(state.engine.clone()).unwrap();
    let publication = forwarder.publication.clone().unwrap();
    let startup = publication.lease.lock().unwrap().clone();
    let (session, entered, release) = retirement_blocked_session(forwarder, false);
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    assert!(publication.publish(
        StreamMetadata {
            stream_id: lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
            codec: "lanvox-screen".into(),
            width: 160,
            height: 90,
            fps: 60,
            max_bitrate_kbps: 8_000,
            has_game_audio: false,
        },
        1,
        true,
    ));
    let final_lease = publication.lease.lock().unwrap().clone();
    assert_ne!(startup, final_lease);
    let mut retained = retirement_begin(session);
    assert!(!state.engine.is_local_stream_current(&final_lease));
    release.send(()).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(5), retained.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(report.confirms(&publication));
    // The same engine now has a real successor; old evidence cannot identify it
    // or stop it. A separate publication Arc cannot be rebound to old proof.
    let successor = VideoPacketForwarder::start(state.engine.clone()).unwrap();
    let successor_publication = successor.publication.clone().unwrap();
    assert!(!report.confirms(&successor_publication));
    assert!(successor_publication.is_current());
    assert!(report.confirms(&publication));
    drop(successor);
}

#[tokio::test]
async fn media_retirement_all_observers_dropped_still_retires_the_original_session() {
    let state = joined_state().await;
    let forwarder = VideoPacketForwarder::start(state.engine.clone()).unwrap();
    let (session, entered, release) = retirement_blocked_session(forwarder, false);
    let original_shared = session.shared.clone();
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    let retained = retirement_begin(session);
    drop(retained);
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        // This is object-release observation, not a manager cleanup receipt.
        // Original worker and retained Session must both have released shared.
        while Arc::strong_count(&original_shared) != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!original_shared.lock().unwrap().pipeline.telemetry().active);
}

#[tokio::test]
async fn media_retirement_records_actual_caught_worker_panic_despite_successful_os_join() {
    let state = joined_state().await;
    let forwarder = VideoPacketForwarder::start(state.engine.clone()).unwrap();
    let publication = forwarder.publication.clone().unwrap();
    let (session, entered, release) = retirement_blocked_session(forwarder, true);
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    let mut retained = retirement_begin(session);
    release.send(()).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(5), retained.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.encoder(), EncoderJoin::CaughtPanic);
    assert!(report.panicked());
    assert!(report.joins_settled());
    assert!(report.confirms(&publication));
    assert_eq!(
        report.telemetry().last_error.as_deref(),
        Some("screen-share worker panicked")
    );
}

#[tokio::test]
async fn media_retirement_poisoned_publication_never_becomes_confirmed() {
    let state = joined_state().await;
    let forwarder = VideoPacketForwarder::start(state.engine.clone()).unwrap();
    let publication = forwarder.publication.clone().unwrap();
    let (session, entered, release) = retirement_blocked_session(forwarder, false);
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    let poison = publication.clone();
    assert!(thread::spawn(move || {
        let _lease = poison.lease.lock().unwrap();
        panic!("original publication lease poison");
    })
    .join()
    .is_err());
    let mut retained = retirement_begin(session);
    release.send(()).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(5), retained.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(report.joins_settled());
    assert!(!report.confirms(&publication));
    assert_eq!(
        report.publication_failure(),
        Some(PublicationFailure::Poisoned)
    );
    assert!(publication.lease.is_poisoned());
}

#[tokio::test]
async fn media_retirement_missing_original_forwarder_cannot_claim_completion() {
    let session = retirement_session(Box::new(SyntheticCapturer::new(160, 90).unwrap()), None);
    let mut retained = retirement_begin(session);
    let report = tokio::time::timeout(Duration::from_secs(5), retained.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.encoder(), EncoderJoin::Returned);
    assert_eq!(report.forwarder(), ForwarderJoin::Missing);
    assert!(!report.joins_settled());
    assert_eq!(
        report.publication_failure(),
        Some(PublicationFailure::Missing)
    );
    assert!(!report.telemetry().active);
}

#[test]
fn media_retirement_without_runtime_returns_the_original_stopped_bundle() {
    assert!(tokio::runtime::Handle::try_current().is_err());
    let session = retirement_session(Box::new(SyntheticCapturer::new(160, 90).unwrap()), None);
    let original_shared = session.shared.clone();
    let mut returned = match session.begin_retirement() {
        Err(returned) => returned,
        Ok(_) => panic!("no live runtime may take the original handles"),
    };
    assert!(Arc::ptr_eq(&original_shared, &returned.shared));
    assert!(returned.stop_flag.load(Ordering::Relaxed));
    assert!(returned.worker.is_some());
    assert!(!returned.stop().active);
    assert!(returned.worker.is_none());
    assert!(!returned.stop().active);
}

#[test]
fn media_retirement_preserves_original_synchronous_stop_telemetry_and_single_join() {
    let mut session = retirement_session(Box::new(SyntheticCapturer::new(160, 90).unwrap()), None);
    assert!(session.worker.is_some());
    let stopped = session.stop();
    assert!(!stopped.active);
    assert!(session.worker.is_none());
    assert!(session.forwarder.is_none());
    assert!(session.preview_snapshot(false).is_none());
    let repeated = session.stop();
    assert!(!repeated.active);
    assert_eq!(stopped.last_error, repeated.last_error);
}

#[test]
fn media_retirement_runtime_loss_cannot_turn_pending_join_into_success() {
    use super::media_retirement::ObservationFailure;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (entered, received) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    let session = retirement_session(
        Box::new(RetirementBlockedCapturer {
            entered: Some(entered),
            release: released,
            inner: SyntheticCapturer::new(160, 90).unwrap(),
            panic_after_release: false,
        }),
        None,
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), received)
            .await
            .unwrap()
            .unwrap();
    });
    let retained = {
        let _entered = runtime.enter();
        retirement_begin(session)
    };
    assert!(retained.snapshot().is_none());
    runtime.shutdown_background();
    // No success can have been observed: the original encoder was blocked until
    // after runtime destruction. Release it so this fault test leaves no worker.
    let _ = release.send(());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match retained.snapshot() {
            Some(Err(ObservationFailure::ReaperLost)) => break,
            Some(Ok(_)) => panic!("destroyed pending reaper must not claim retirement"),
            None if Instant::now() < deadline => thread::yield_now(),
            None => panic!("lost reaper must close its observation channel"),
        }
    }
}
