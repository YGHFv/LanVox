use super::*;
use lanvox_net::{LocalEndpoint, NetError, NetworkAdapter, PeerTopologyEvent};
use lanvox_proto::RoomTicket;
use lanvox_video::{CaptureSource, CaptureSourceKind, SyntheticCapturer, VideoNetworkFeedback};

struct LocalRoomAdapter(tokio::sync::broadcast::Sender<PeerTopologyEvent>);

#[async_trait::async_trait]
impl NetworkAdapter for LocalRoomAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::Tailscale
    }
    async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        Ok(LocalEndpoint {
            peer_id: "local".into(),
            virtual_addr: "127.0.0.1:0".parse().unwrap(),
            mode: NetworkMode::Tailscale,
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
    async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        None
    }
    async fn bind_datagram_socket(
        &self,
        _: u16,
    ) -> Result<Arc<dyn lanvox_net::AsyncDatagramSocket>, NetError> {
        Err(NetError::NotConnected)
    }
}

pub(super) async fn joined_state() -> AppState {
    let engine = Arc::new(LanVoxEngine::new(
        Arc::new(LocalRoomAdapter(tokio::sync::broadcast::channel(8).0)),
        Default::default(),
    ));
    let ticket = RoomTicket::generate(NetworkMode::Tailscale, "share lifecycle");
    engine
        .join_room_uri(&ticket.to_uri().unwrap(), "Local".into())
        .await
        .unwrap();
    AppState {
        ptt: global_ptt::GlobalPttManager::new(engine.clone()),
        engine,
        ..Default::default()
    }
}

#[tokio::test]
async fn network_mailbox_consumes_once_and_rejects_expired_or_replaced_leases() {
    let state = joined_state().await;
    let lease = state.engine.begin_local_stream().unwrap();
    let publication = StreamPublication {
        engine: state.engine.clone(),
        lease: Mutex::new(lease.clone()),
        feedback: Mutex::new(NetworkFeedbackMailbox::default()),
        game: Mutex::default(),
        keyframe_requested: Arc::new(AtomicBool::new(false)),
        source_authority: None,
        strict: Mutex::new(None),
    };
    assert!(publication.publish(
        StreamMetadata {
            stream_id: 2,
            codec: "lanvox-screen".into(),
            width: 160,
            height: 90,
            fps: 60,
            max_bitrate_kbps: 8_000,
            has_game_audio: false,
        },
        0,
        false
    ));
    let envelope = state
        .engine
        .video_feedback_for_stream(&lease)
        .await
        .unwrap();
    let mut pipeline = ScreenSharePipeline::new(
        Box::new(SyntheticCapturer::new(160, 90).unwrap()),
        VideoEncoderConfig {
            width: 160,
            height: 90,
            max_bitrate_kbps: 8_000,
            ..Default::default()
        },
        2,
    )
    .unwrap();
    pipeline.start();
    let now = Instant::now();
    publication.feedback.lock().unwrap().pending = Some(QueuedVideoFeedback {
        lease: lease.clone(),
        envelope: envelope.clone(),
    });
    assert!(publication.apply_feedback(&mut pipeline, now));
    assert_eq!(pipeline.target_bitrate_kbps(), 8_000);
    // Replaying a valid immutable envelope cannot invoke the controller twice.
    publication.feedback.lock().unwrap().pending = Some(QueuedVideoFeedback {
        lease: lease.clone(),
        envelope: envelope.clone(),
    });
    assert!(!publication.apply_feedback(&mut pipeline, now));
    assert_eq!(pipeline.target_bitrate_kbps(), 8_000);
    publication.feedback.lock().unwrap().pending = Some(QueuedVideoFeedback {
        lease: lease.clone(),
        envelope: envelope.clone(),
    });
    assert!(!publication.apply_feedback(&mut pipeline, now + Duration::from_secs(2)));
    assert_eq!(pipeline.target_bitrate_kbps(), 8_000);
    let replacement = state.engine.replace_local_stream(&lease).unwrap();
    *publication.lease.lock().unwrap() = replacement;
    publication.feedback.lock().unwrap().pending = Some(QueuedVideoFeedback { lease, envelope });
    assert!(!publication.apply_feedback(&mut pipeline, now));
    assert_eq!(pipeline.target_bitrate_kbps(), 8_000);
    publication.stop();
    assert!(publication.feedback.lock().unwrap().pending.is_none());
    state.engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn poisoned_feedback_publication_still_revokes_its_stream_on_drop() {
    let state = joined_state().await;
    let lease = state.engine.begin_local_stream().unwrap();
    let publication = Arc::new(StreamPublication {
        engine: state.engine.clone(),
        lease: Mutex::new(lease.clone()),
        feedback: Mutex::new(NetworkFeedbackMailbox::default()),
        game: Mutex::default(),
        keyframe_requested: Arc::new(AtomicBool::new(false)),
        source_authority: None,
        strict: Mutex::new(None),
    });
    assert!(publication.publish(
        StreamMetadata {
            stream_id: 2,
            codec: "lanvox-screen".into(),
            width: 160,
            height: 90,
            fps: 60,
            max_bitrate_kbps: 8_000,
            has_game_audio: false,
        },
        0,
        false
    ));
    // An injected encoder can unwind while the publication lease is held.
    // Exercise exactly that poisoned-lock state, including the mailbox, before
    // running the production drop guard used by both owned workers.
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _lease = publication.lease.lock().unwrap();
        let _mailbox = publication.feedback.lock().unwrap();
        panic!("injected publication panic");
    }))
    .is_err());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        drop(StopStreamOnDrop(Some(publication.clone())));
        publication.stop();
    }))
    .is_ok());
    assert!(!state.engine.is_local_stream_current(&lease));
    assert!(state.engine.snapshot().room_state.members["local"]
        .active_stream
        .is_none());
    state.engine.leave_room().await.unwrap();
}

#[test]
fn rate_adjustments_keep_stream_metadata_at_the_user_ceiling() {
    let mut pipeline = ScreenSharePipeline::new(
        Box::new(SyntheticCapturer::new(160, 90).unwrap()),
        VideoEncoderConfig {
            width: 160,
            height: 90,
            max_bitrate_kbps: 8_000,
            ..Default::default()
        },
        2,
    )
    .unwrap();
    pipeline.start();
    let now = Instant::now();
    pipeline
        .apply_network_feedback_at(
            VideoNetworkFeedback {
                observed_at: now,
                status: lanvox_video::VideoNetworkStatus::Congested {
                    rtt_ms: 50,
                    loss_ratio: 0.2,
                },
            },
            now,
        )
        .unwrap();
    assert!(pipeline.target_bitrate_kbps() < 8_000);
    let packets = pipeline.poll_outbound_at(now).unwrap().unwrap();
    let mut packetizer =
        VideoPacketizer::with_max_payload_bytes(2, QUIC_VIDEO_MAX_PAYLOAD_BYTES).unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(2);
    queue_video_frame(&mut pipeline, packets, &mut packetizer, &sender);
    let frame = receiver.try_recv().unwrap();
    assert_eq!(frame.metadata.max_bitrate_kbps, 8_000);
    assert!(frame.keyframe);
}

struct CountCapture {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    source: SyntheticCapturer,
}

impl FrameCapturer for CountCapture {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.source.capture_frame()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saturated_forward_queue_skips_before_capture_and_resumes_with_a_keyframe() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut pipeline = ScreenSharePipeline::new(
        Box::new(CountCapture {
            calls: calls.clone(),
            source: SyntheticCapturer::new(160, 90).unwrap(),
        }),
        VideoEncoderConfig {
            width: 160,
            height: 90,
            target_fps: 30,
            ..Default::default()
        },
        2,
    )
    .unwrap();
    pipeline.start();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(VIDEO_FORWARD_QUEUE_CAPACITY);
    for _ in 0..VIDEO_FORWARD_QUEUE_CAPACITY {
        assert!(
            sender
                .try_send(OutboundVideoFrame {
                    packets: vec![],
                    metadata: StreamMetadata {
                        stream_id: 2,
                        codec: "lanvox-screen".into(),
                        width: 160,
                        height: 90,
                        fps: 30,
                        max_bitrate_kbps: 10_000,
                        has_game_audio: false,
                    },
                    first_frame_id: 0,
                    keyframe: true,
                    capture_stamp: None,
                })
                .is_ok(),
            "fill bounded forward queue"
        );
    }
    // Own the same production sender but hold its consumer deterministically.
    let forwarder = VideoPacketForwarder {
        sender,
        keyframe_requested: Arc::new(AtomicBool::new(false)),
        publication: None,
        worker: Some(tokio::spawn(std::future::pending())),
    };
    let packetizer = ScreenShareManager::default()
        .forwarding_packetizer()
        .unwrap();
    let (mut session, _) =
        ScreenShareSession::start(pipeline, Some(forwarder), packetizer).unwrap();
    observe(|| session.telemetry().dropped_frames >= 2).await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    receiver.recv().await.unwrap();
    observe(|| calls.load(Ordering::Relaxed) > 0).await;
    receiver.recv().await.unwrap(); // the other synthetic queue filler
    let resumed = tokio::time::timeout(Duration::from_secs(3), receiver.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(resumed.keyframe);
    assert!(!resumed.packets.is_empty());
    session.stop();
}

#[tokio::test]
async fn screen_share_restart_keeps_the_forwarding_packet_sequence() {
    let mut manager = ScreenShareManager::default();
    let mut next_sequence = 0_u16;
    let mut recovery = lanvox_transport::MediaRecoveryChannel::default();
    let sent_at = Instant::now();
    for generation in 0..2 {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(VIDEO_FORWARD_QUEUE_CAPACITY);
        let forwarder = VideoPacketForwarder {
            sender,
            keyframe_requested: Arc::new(AtomicBool::new(false)),
            publication: None,
            worker: Some(tokio::spawn(std::future::pending())),
        };
        manager
            .start_with_capturer(
                &descriptor(),
                Box::new(SyntheticCapturer::new(161, 91).unwrap()),
                VideoEncoderConfig {
                    width: 161,
                    height: 91,
                    target_fps: 30,
                    ..Default::default()
                },
                Some(forwarder),
            )
            .unwrap();
        let first = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(first.keyframe);
        manager.stop();
        // Join first, then drain every frame allocated by this worker, including
        // one that could have been queued while the test was being scheduled.
        let mut frames = vec![first];
        while let Ok(frame) = receiver.try_recv() {
            frames.push(frame);
        }
        for frame in frames {
            for packet in frame.packets {
                assert_eq!(packet.header.packet_seq, next_sequence);
                next_sequence = next_sequence.wrapping_add(1);
                let now = sent_at + Duration::from_millis(generation * 10);
                recovery.record_sent(packet.header, packet.payload.clone().into(), now);
                let repair = recovery.select_retransmissions(
                    &[(packet.header.stream_id, packet.header.packet_seq)],
                    now,
                );
                assert_eq!(repair.len(), 1);
                assert_eq!(repair[0].header.frame_id, packet.header.frame_id);
                assert_eq!(repair[0].payload.as_ref(), packet.payload.as_slice());
            }
        }
    }
    assert!(next_sequence >= 2);
}

fn descriptor() -> CaptureSourceDescriptor {
    CaptureSourceDescriptor {
        id: "synthetic:lifecycle".into(),
        title: "Lifecycle".into(),
        kind: CaptureSourceKind::Window,
        width: 161,
        height: 91,
        is_primary: false,
        source: CaptureSource::Window {
            hwnd: 1,
            title: "Lifecycle".into(),
        },
    }
}

fn start_capture(state: &AppState, capturer: Box<dyn FrameCapturer>) {
    state
        .screen_share
        .lock()
        .unwrap()
        .start_with_capturer(
            &descriptor(),
            capturer,
            screen_share_encoder_config(161, 91, 60),
            VideoPacketForwarder::start(state.engine.clone()),
        )
        .unwrap();
}

async fn observe(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("screen lifecycle condition within local budget");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_encoded_frame_publishes_actual_crop_and_stop_revokes_declaration() {
    let state = joined_state().await;
    start_capture(&state, Box::new(SyntheticCapturer::new(161, 91).unwrap()));
    observe(|| {
        state.engine.snapshot().room_state.members["local"]
            .active_stream
            .is_some()
    })
    .await;
    let snapshot = state.engine.snapshot();
    let stream = snapshot.room_state.members["local"]
        .active_stream
        .as_ref()
        .unwrap();
    assert_eq!((stream.width, stream.height), (160, 90));
    assert_eq!(stream.codec, "lanvox-screen");
    assert!(!stream.has_game_audio);
    assert!(state.get_video_preview_frame().is_some());
    assert!(!state.stop_screen_share().active);
    assert!(state.engine.snapshot().room_state.members["local"]
        .active_stream
        .is_none());
    assert!(state.get_video_preview_frame().is_none());
    state.engine.leave_room().await.unwrap();
}

struct ResizeAfterPublication {
    first: SyntheticCapturer,
    resized: SyntheticCapturer,
    engine: Arc<LanVoxEngine>,
    switched: bool,
}

impl FrameCapturer for ResizeAfterPublication {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        self.switched |= self.engine.snapshot().room_state.members["local"]
            .active_stream
            .is_some();
        if self.switched {
            self.resized.capture_frame()
        } else {
            self.first.capture_frame()
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resized_capture_republishes_actual_dimensions_with_a_new_stream_generation() {
    let state = joined_state().await;
    let mut members = state.engine.subscribe_snapshots();
    let forwarder = VideoPacketForwarder::start(state.engine.clone()).unwrap();
    let initial_lease = forwarder
        .publication
        .as_ref()
        .unwrap()
        .lease
        .lock()
        .unwrap()
        .clone();
    state
        .screen_share
        .lock()
        .unwrap()
        .start_with_capturer(
            &descriptor(),
            Box::new(ResizeAfterPublication {
                first: SyntheticCapturer::new(161, 91).unwrap(),
                resized: SyntheticCapturer::new(81, 61).unwrap(),
                engine: state.engine.clone(),
                switched: false,
            }),
            screen_share_encoder_config(161, 91, 60),
            Some(forwarder),
        )
        .unwrap();
    observe(|| {
        state.engine.snapshot().room_state.members["local"]
            .active_stream
            .as_ref()
            .is_some_and(|stream| (stream.width, stream.height) == (80, 60))
    })
    .await;
    // An initial publication and replacement each advance owned revision.
    let mut initial_revision = None;
    let mut resized_revision = None;
    while let Ok(snapshot) = members.try_recv() {
        let member = &snapshot.room_state.members["local"];
        match member
            .active_stream
            .as_ref()
            .map(|stream| (stream.width, stream.height))
        {
            Some((160, 90)) => {
                initial_revision = Some(member.state_version);
            }
            Some((80, 60)) => {
                resized_revision = Some(member.state_version);
            }
            _ => {}
        }
    }
    assert!(resized_revision.unwrap() > initial_revision.unwrap());
    {
        let share = state.screen_share.lock().unwrap();
        let publication = share
            .session
            .as_ref()
            .unwrap()
            .forwarder
            .as_ref()
            .unwrap()
            .publication
            .as_ref()
            .unwrap();
        assert!(publication.is_current());
        assert_ne!(*publication.lease.lock().unwrap(), initial_lease);
    }
    state.stop_screen_share();
    state.engine.leave_room().await.unwrap();
}

struct FailureAfterFirst {
    inner: SyntheticCapturer,
    engine: Arc<LanVoxEngine>,
    saw_publication: Arc<AtomicBool>,
    panic: bool,
}
impl FrameCapturer for FailureAfterFirst {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        if self.engine.snapshot().room_state.members["local"]
            .active_stream
            .is_none()
        {
            return self.inner.capture_frame();
        }
        self.saw_publication.store(true, Ordering::Relaxed);
        assert!(!self.panic, "injected capture panic");
        Err(VideoError::CaptureFailed(
            "persistent injected failure".into(),
        ))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_capture_failure_and_panic_clear_published_state_and_preview() {
    for panic in [false, true] {
        let state = joined_state().await;
        let saw_publication = Arc::new(AtomicBool::new(false));
        start_capture(
            &state,
            Box::new(FailureAfterFirst {
                inner: SyntheticCapturer::new(161, 91).unwrap(),
                engine: state.engine.clone(),
                saw_publication: saw_publication.clone(),
                panic,
            }),
        );
        observe(|| !state.get_video_telemetry().active).await;
        assert!(
            saw_publication.load(Ordering::Relaxed),
            "failure follows an actual published share"
        );
        assert!(state.engine.snapshot().room_state.members["local"]
            .active_stream
            .is_none());
        assert!(state.get_video_preview_frame().is_none());
        let error = state.get_video_telemetry().last_error.unwrap();
        assert!(error.contains(if panic {
            "panicked"
        } else {
            "persistent injected failure"
        }));
        state.stop_screen_share();
        state.engine.leave_room().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_and_rejoining_revokes_old_capture_without_publishing_in_new_room() {
    let state = joined_state().await;
    start_capture(&state, Box::new(SyntheticCapturer::new(161, 91).unwrap()));
    observe(|| {
        state.engine.snapshot().room_state.members["local"]
            .active_stream
            .is_some()
    })
    .await;
    state.engine.leave_room().await.unwrap();
    let ticket = RoomTicket::generate(NetworkMode::Tailscale, "next room");
    state
        .engine
        .join_room_uri(&ticket.to_uri().unwrap(), "Next".into())
        .await
        .unwrap();
    observe(|| !state.get_video_telemetry().active).await;
    assert!(state.engine.snapshot().room_state.members["local"]
        .active_stream
        .is_none());
    assert!(state.get_video_preview_frame().is_none());
    // Replacement uses a new lease; stopping the old worker is harmless.
    start_capture(&state, Box::new(SyntheticCapturer::new(161, 91).unwrap()));
    observe(|| {
        state.engine.snapshot().room_state.members["local"]
            .active_stream
            .is_some()
    })
    .await;
    state.stop_screen_share();
    state.engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn strict_publication_preserves_original_epoch_and_closes_current_exact_lease() {
    use lanvox_video::capture_test_support::SyntheticStampedCapture;
    let state = joined_state().await;
    let (capture, gate, driver) = SyntheticStampedCapture::new(CaptureSize {
        width: 2,
        height: 2,
    })
    .unwrap();
    let source = Arc::new(MediaSendAuthority::new());
    let publication = Arc::new(StreamPublication {
        engine: state.engine.clone(),
        lease: Mutex::new(state.engine.begin_local_stream().unwrap()),
        feedback: Mutex::new(NetworkFeedbackMailbox::default()),
        game: Mutex::default(),
        keyframe_requested: Arc::new(AtomicBool::new(false)),
        source_authority: Some(source.clone()),
        strict: Mutex::new(Some(StrictPublicationState {
            epoch: None,
            child: None,
            metadata: None,
            terminal: false,
        })),
    });
    install_source_observer(
        &gate,
        source.clone(),
        Some(Arc::downgrade(&publication)),
        Arc::new(|| {}),
        Arc::new(Mutex::new(None)),
    )
    .unwrap();
    let mut pipeline = ScreenSharePipeline::new(
        Box::new(capture),
        VideoEncoderConfig {
            width: 2,
            height: 2,
            target_fps: 20,
            ..Default::default()
        },
        2,
    )
    .unwrap();
    pipeline.set_capture_gate(gate.clone(), true);
    let now = Instant::now();
    let mut make_frame = |at| {
        let packets = pipeline.poll_outbound_at(at).unwrap().unwrap();
        let info = pipeline.last_outbound_frame_info().unwrap();
        OutboundVideoFrame {
            packets,
            metadata: StreamMetadata {
                stream_id: 2,
                codec: "lanvox-screen".into(),
                width: info.width as u16,
                height: info.height as u16,
                fps: 20,
                max_bitrate_kbps: 10000,
                has_game_audio: false,
            },
            first_frame_id: info.frame_id,
            keyframe: info.keyframe,
            capture_stamp: pipeline.last_outbound_capture_stamp(),
        }
    };
    let old = make_frame(now);
    let first = publication.admit_strict_frame(&old).unwrap();
    let old_snapshot = PreviewSnapshot {
        frame: Arc::new(CapturedFrame::new(2, 2, 0, vec![0; 16]).unwrap()),
        stamp: old.capture_stamp.clone(),
        fence: Some(source.fence()),
    };
    assert!(old_snapshot.is_current());
    driver
        .resize(CaptureSize {
            width: 2,
            height: 2,
        })
        .unwrap();
    assert!(!old_snapshot.is_current());
    assert!(
        state.engine.is_local_stream_current(&first),
        "resize retains exact room pending identity"
    );
    assert!(
        publication.admit_strict_frame(&old).is_none(),
        "queued old pixels never inherit current lease"
    );
    let next = make_frame(now + Duration::from_secs(1));
    assert!(next.keyframe);
    let current = publication.admit_strict_frame(&next).unwrap();
    assert_ne!(first, current, "same coded size still replaces the lease");
    assert!(!state.engine.is_local_stream_current(&first));
    driver.close();
    assert!(!source.fence().is_current());
    assert!(
        !state.engine.is_local_stream_current(&current),
        "Closed stops the replacement lease"
    );
    assert!(publication.admit_strict_frame(&next).is_none());
    let replacement = state.engine.begin_local_stream().unwrap();
    publication.stop();
    assert!(
        state.engine.is_local_stream_current(&replacement),
        "old source callback cannot stop the next share"
    );
    state.engine.leave_room().await.unwrap();
}

#[test]
fn strict_preview_never_treats_missing_or_retired_stamp_as_legacy() {
    use lanvox_video::capture_test_support::SyntheticStampedCapture;
    let (mut capture, _, driver) = SyntheticStampedCapture::new(CaptureSize {
        width: 2,
        height: 2,
    })
    .unwrap();
    let sample = match capture.poll_capture().unwrap() {
        lanvox_video::CapturePoll::Ready(sample) => sample,
        _ => panic!("expected synthetic frame"),
    };
    let root = MediaSendAuthority::new();
    let mut snapshot = PreviewSnapshot {
        frame: Arc::new(sample.frame),
        stamp: sample.stamp,
        fence: Some(root.fence()),
    };
    assert!(snapshot.is_current());
    driver
        .resize(CaptureSize {
            width: 2,
            height: 2,
        })
        .unwrap();
    assert!(!snapshot.is_current());
    snapshot.stamp = None;
    assert!(!snapshot.is_current());
}

include!("media_retirement_tests.rs");

include!("media_caller_tests.rs");
