// Included by the real screen_lifecycle_tests fixture. Authored, not executed.
struct DropBeforeReceipt {
    dropped: Arc<AtomicBool>,
    inner: SyntheticCapturer,
}
impl FrameCapturer for DropBeforeReceipt {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        self.inner.capture_frame()
    }
}
impl Drop for DropBeforeReceipt {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

#[tokio::test]
async fn actual_spawn_error_preserves_original_forwarder_then_awaits_it() {
    let state = joined_state().await;
    let forwarder = VideoPacketForwarder::start(state.engine.clone()).unwrap();
    let publication = forwarder.publication.clone().unwrap();
    let outbound = forwarder.sender.clone();
    let dropped = Arc::new(AtomicBool::new(false));
    let mut pipeline = ScreenSharePipeline::new(
        Box::new(DropBeforeReceipt {
            dropped: dropped.clone(),
            inner: SyntheticCapturer::new(160, 90).unwrap(),
        }),
        screen_share_encoder_config(160, 90, 15),
        lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
    )
    .unwrap();
    pipeline.start();
    let session = ScreenShareSession::prepare_media_session(pipeline, Some(forwarder));
    let packetizer = Arc::new(Mutex::new(
        VideoPacketizer::with_max_payload_bytes(
            lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
            QUIC_VIDEO_MAX_PAYLOAD_BYTES,
        )
        .unwrap(),
    ));
    let failure = match session.spawn_with(packetizer, |_original_worker| {
        Err(std::io::Error::other("actual spawn error branch"))
    }) {
        Err(failure) => failure,
        Ok(_) => panic!("injected spawn must return the original bundle"),
    };
    assert_eq!(failure.error, "actual spawn error branch");
    assert!(failure.session.worker.is_none());
    assert!(failure.session.encoder_presence == EncoderPresence::NotSpawned);
    let original = failure.session.forwarder.as_ref().unwrap();
    assert!(
        original.worker.is_some(),
        "original handle must survive Err"
    );
    assert!(Arc::ptr_eq(
        original.publication.as_ref().unwrap(),
        &publication
    ));
    assert!(!dropped.load(Ordering::Acquire));
    let mut retained = retirement_begin(*failure.session);
    let report = tokio::time::timeout(Duration::from_secs(5), retained.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.encoder(), EncoderJoin::NeverSpawned);
    assert!(matches!(
        report.forwarder(),
        ForwarderJoin::Returned | ForwarderJoin::Cancelled
    ));
    assert!(report.confirms(&publication));
    assert!(outbound.is_closed());
    assert!(
        dropped.load(Ordering::Acquire),
        "raw/capturer destruction precedes visible receipt"
    );
}

#[tokio::test]
async fn missing_spawned_encoder_never_inherits_not_spawned_proof() {
    let state = joined_state().await;
    let forwarder = VideoPacketForwarder::start(state.engine.clone()).unwrap();
    let publication = forwarder.publication.clone().unwrap();
    let mut session = retirement_session(
        Box::new(SyntheticCapturer::new(160, 90).unwrap()),
        Some(forwarder),
    );
    session.request_stop();
    let original = session.worker.take().unwrap();
    // The test genuinely joins it, then deliberately removes that receipt from
    // the original retirement owner. Missing evidence must still fail closed.
    original.join().unwrap();
    assert!(session.encoder_presence == EncoderPresence::Spawned);
    let mut retained = retirement_begin(session);
    let report = tokio::time::timeout(Duration::from_secs(5), retained.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.encoder(), EncoderJoin::Missing);
    assert!(!report.joins_settled());
    assert!(!report.confirms(&publication));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn original_raw_h264_linux_identity_and_first_idr_transaction() {
    use lanvox_video::{
        prepare_linux_raw_capture, LinuxRawCaptureOptions, LinuxRawFormat, LinuxRawLayout,
    };
    let state = joined_state().await;
    let size = CaptureSize {
        width: 160,
        height: 90,
    };
    let (raw, ingress, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
        max_native: size,
        max_fps: 15,
    })
    .unwrap();
    assert!(raw.format_observation().is_none());
    let clear = ingress.slot_handle();
    gate.install_observer(Arc::new(move |_| clear.clear()))
        .unwrap();
    ingress.format_ready(1, size, LinuxRawFormat::Bgrx).unwrap();
    assert_eq!(raw.format_observation(), Some((1, size)));
    let root = Arc::new(MediaSendAuthority::new());
    let child = root.child().unwrap();
    let lease = state
        .engine
        .begin_local_stream_guarded(child.fence())
        .unwrap();
    let forwarder = VideoPacketForwarder::start_reserved(
        state.engine.clone(),
        Some(root.clone()),
        Some(lease.clone()),
    )
    .unwrap();
    let publication = forwarder.publication.clone().unwrap();
    let descriptor = CaptureSourceDescriptor {
        id: "linux-operation:component".into(),
        kind: CaptureSourceKind::LinuxPortal,
        title: "共享屏幕".into(),
        width: size.width,
        height: size.height,
        is_primary: false,
        source: CaptureSource::LinuxPortal {
            operation_id: "component".into(),
        },
    };
    let mut pipeline = prepare_screen_pipeline(
        &descriptor,
        Box::new(raw),
        screen_share_encoder_config(1920, 1080, 15),
        Some(&gate),
        lease.frame_timeline(),
    )
    .unwrap();
    assert_eq!(
        pipeline.telemetry().capture_backend,
        "linux_portal_pipewire_cpu"
    );
    assert_eq!(pipeline.telemetry().target_fps, 15);
    pipeline.start();
    let pixels: Vec<u8> = (0..size.width as usize * size.height as usize * 4)
        .map(|n| (n.wrapping_mul(17) % 251) as u8)
        .collect();
    let ticket = ingress.reserve_buffer(1).unwrap();
    assert!(ingress
        .submit_rows(
            ticket,
            LinuxRawLayout {
                size,
                format: LinuxRawFormat::Bgrx,
                row_stride: size.width as i32 * 4,
                chunk_offset: 0,
                chunk_size: pixels.len()
            },
            &pixels
        )
        .unwrap());
    let packets = pipeline.poll_outbound_at(Instant::now()).unwrap().unwrap();
    let info = pipeline.last_outbound_frame_info().unwrap();
    assert!(info.keyframe);
    let mut first = OutboundVideoFrame {
        packets,
        metadata: StreamMetadata {
            stream_id: lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
            codec: "lanvox-screen".into(),
            width: info.width as u16,
            height: info.height as u16,
            fps: 15,
            max_bitrate_kbps: 8000,
            has_game_audio: false,
        },
        first_frame_id: info.frame_id,
        keyframe: false,
        capture_stamp: pipeline.last_outbound_capture_stamp(),
    };
    assert!(publication.admit_strict_frame(&first).is_none());
    assert!(!publication.strict_commit_observation());
    assert!(state.engine.snapshot().room_state.members["local"]
        .active_stream
        .is_none());
    assert!(state.engine.is_local_stream_current(&lease));
    first.keyframe = true;
    let committed = publication.admit_strict_frame(&first).unwrap();
    assert_ne!(committed, lease);
    assert!(publication.strict_commit_observation());
    assert_eq!(
        state.engine.snapshot().room_state.members["local"]
            .active_stream
            .as_ref()
            .unwrap()
            .fps,
        15
    );
    // Actual metadata rejection happens AFTER exact lease replacement. It must
    // clear publication and latch terminal rather than expose a half commit.
    first.metadata.codec = "invalid-screen-codec".into();
    assert!(publication.admit_strict_frame(&first).is_none());
    assert!(!publication.strict_commit_observation());
    assert!(!state.engine.is_local_stream_current(&committed));
    assert!(state.engine.snapshot().room_state.members["local"]
        .active_stream
        .is_none());
    assert!(
        publication
            .strict
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .terminal
    );
    first.metadata.codec = "lanvox-screen".into();
    assert!(publication.admit_strict_frame(&first).is_none());
    // Same stamped IDR cannot revive a revoked original authority.
    root.revoke();
    assert!(publication.admit_strict_frame(&first).is_none());
    assert!(!publication.strict_commit_observation());
    drop(pipeline);
    let session = ScreenShareSession::prepare_media_session(
        ScreenSharePipeline::new(
            Box::new(SyntheticCapturer::new(160, 90).unwrap()),
            screen_share_encoder_config(160, 90, 15),
            lanvox_core::VIDEO_MEDIA_STREAM_ID as u8,
        )
        .unwrap(),
        Some(forwarder),
    );
    let mut retained = retirement_begin(session);
    let report = tokio::time::timeout(Duration::from_secs(5), retained.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(report.confirms(&publication));
}
