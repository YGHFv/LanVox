//! Linux production raw ingress, real OpenH264 and pinned QUIC. No portal,
//! PipeWire, native screen owner, soundcard, or capture-test-support feature.
use super::*;
use crate::{LanVoxEngine, LocalStreamLease};
use lanvox_transport::MediaSendAuthority;
use lanvox_video::{
    h264::H264ScreenEncoder, prepare_linux_raw_capture, CaptureEvent, CaptureSize, CaptureStamp,
    LinuxRawCaptureIngress, LinuxRawCaptureOptions, LinuxRawFormat, LinuxRawLayout,
    OutboundFrameInfo, ScreenSharePipeline, VideoEncoderConfig, VideoError,
};

const ALICE: &str = "linux-raw-alice";
const BOB: &str = "linux-raw-bob";

fn layout(size: CaptureSize) -> LinuxRawLayout {
    LinuxRawLayout {
        size,
        format: LinuxRawFormat::Bgrx,
        row_stride: (size.width * 4) as i32,
        chunk_offset: 0,
        chunk_size: (size.width * size.height * 4) as usize,
    }
}

fn pixels(size: CaptureSize, rgb: [u8; 3]) -> Vec<u8> {
    // Deliberately BGRX with a non-alpha X byte: the production ingress must
    // normalize channel order and alpha before the actual H.264 conversion.
    [rgb[2], rgb[1], rgb[0], 7].repeat((size.width * size.height) as usize)
}

struct RawDriver {
    ingress: LinuxRawCaptureIngress,
    pipeline: ScreenSharePipeline,
    generation: u64,
    size: CaptureSize,
}

impl RawDriver {
    async fn encode(
        &mut self,
        rgb: [u8; 3],
    ) -> (Vec<VideoPacket>, OutboundFrameInfo, CaptureStamp) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                // Raw ingress uses its real Instant acquisition clock. Respect
                // both 30fps ingress and pipeline pacing without test-only time.
                tokio::time::sleep(Duration::from_millis(50)).await;
                let ticket = self.ingress.reserve_buffer(self.generation).unwrap();
                assert!(self
                    .ingress
                    .submit_rows(ticket, layout(self.size), &pixels(self.size, rgb))
                    .unwrap());
                self.pipeline.request_keyframe();
                if let Some(packets) = self.pipeline.poll_outbound().unwrap() {
                    assert!(packets[0].payload.starts_with(b"LVH4"));
                    let info = self.pipeline.last_outbound_frame_info().unwrap();
                    let stamp = self.pipeline.last_outbound_capture_stamp().unwrap();
                    assert!(info.keyframe && stamp.is_current());
                    assert_eq!(
                        (info.width, info.height),
                        (self.size.width, self.size.height)
                    );
                    assert_eq!(stamp.native_size(), self.size);
                    let preview = self.pipeline.latest_preview_frame().unwrap();
                    assert_eq!(&preview.rgba[..4], &[rgb[0], rgb[1], rgb[2], 255]);
                    return (packets, info, stamp);
                }
                // OpenH264 may legitimately skip a rate-controlled frame. Only
                // a fresh real acquisition is offered next, never a fake frame.
            }
        })
        .await
        .expect("production raw ingress emits an actual H.264 keyframe")
    }
}

fn metadata(info: OutboundFrameInfo) -> lanvox_proto::StreamMetadata {
    lanvox_proto::StreamMetadata {
        stream_id: VIDEO_MEDIA_STREAM_ID as u8,
        codec: "lanvox-screen".into(),
        width: info.width as u16,
        height: info.height as u16,
        fps: 30,
        max_bitrate_kbps: 4000,
        has_game_audio: false,
    }
}

async fn publish_and_decode(
    alice: &LanVoxEngine,
    bob: &LanVoxEngine,
    lease: &LocalStreamLease,
    packets: Vec<VideoPacket>,
    info: OutboundFrameInfo,
    rgb: [u8; 3],
) -> CapturedFrame {
    let declaration = metadata(info);
    if alice.snapshot().room_state.members[ALICE]
        .active_stream
        .is_none()
    {
        assert!(alice.publish_local_stream(lease, declaration.clone(), info.frame_id));
    } else {
        assert_eq!(
            alice.snapshot().room_state.members[ALICE]
                .active_stream
                .as_ref(),
            Some(&declaration)
        );
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while bob.snapshot().room_state.members[ALICE]
            .active_stream
            .as_ref()
            != Some(&declaration)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("authenticated declaration reaches actual remote admission policy");
    // A contended connections.try_lock legitimately admits zero. Each peer's
    // whole frame is admitted atomically: only retry zero admission, and stop
    // after the sole successful admission. The decoder below proves delivery.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let admitted = alice
                .send_video_packets_for_stream(lease, packets.clone())
                .await;
            if admitted > 0 {
                assert_eq!(admitted, packets.len());
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("actual pinned QUIC admits one complete H.264 frame");
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(frame) = bob.remote_video_preview(ALICE).await {
                if frame.width == info.width
                    && frame.height == info.height
                    && color_matches(&frame, rgb)
                {
                    assert!(bob
                        .list_remote_video_peers()
                        .await
                        .iter()
                        .any(|peer| { peer.peer_id == ALICE && peer.frames_decoded > 0 }));
                    return frame;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("real remote H.264 decoder receives current dimensions and changed color")
}

fn color_matches(frame: &CapturedFrame, expected: [u8; 3]) -> bool {
    let count = (frame.width * frame.height) as f64;
    let mut sums = [0_u64; 3];
    for pixel in frame.rgba.chunks_exact(4) {
        for channel in 0..3 {
            sums[channel] += u64::from(pixel[channel]);
        }
        if pixel[3] != 255 {
            return false;
        }
    }
    // H.264's actual RGB->I420->RGB path is lossy. Uniform, widely separated
    // colors permit a useful pixel assertion without demanding byte identity.
    (0..3).all(|channel| (sums[channel] as f64 / count - f64::from(expected[channel])).abs() < 12.0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn linux_raw_pixels_resize_and_retirement_cross_real_h264_pinned_quic() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let routes = VoiceTestRoutes::default();
        let mut aa = UdpAdapter::new(ALICE);
        let mut ba = UdpAdapter::new(BOB);
        for (adapter, ip) in [(&mut aa, "127.0.0.2"), (&mut ba, "127.0.0.3")] {
            let adapter = Arc::get_mut(adapter).unwrap();
            adapter.ip = ip.parse().unwrap();
            adapter.routes = Some(routes.clone());
        }
        let alice = Arc::new(LanVoxEngine::new(aa.clone(), Default::default()));
        let bob = Arc::new(LanVoxEngine::new(ba.clone(), Default::default()));
        let room = RoomTicket::generate(NetworkMode::EasyTier, "Linux raw media test");
        alice.join_room(&room).await.unwrap();
        bob.join_room(&room).await.unwrap();
        for (adapter, peer) in [(&aa, &ba), (&ba, &aa)] {
            adapter
                .events
                .send(PeerTopologyEvent::PeerJoined(lanvox_net::PeerNodeInfo {
                    peer_id: peer.id.clone(),
                    virtual_addr: SocketAddr::from((peer.ip, 19443)),
                    is_direct_p2p: true,
                    rtt_ms: 1.0,
                    route_cost: 1,
                    next_hop_peer_id: None,
                }))
                .unwrap();
        }
        alice.start_room_presence().await.unwrap();
        bob.start_room_presence().await.unwrap();
        // This test isolates raw pixel/publication ownership. The separate
        // first-confirmation regression covers immediate media startup races.
        tokio::time::timeout(Duration::from_secs(6), async {
            while alice.snapshot().member_sync_status.get(BOB)
                != Some(&crate::MemberSyncStatus::Fresh)
                || bob.snapshot().member_sync_status.get(ALICE)
                    != Some(&crate::MemberSyncStatus::Fresh)
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("real UDP challenge exchange confirms both member sessions");
        for engine in [&alice, &bob] {
            engine
                .start_room_voice(VoiceSessionConfig {
                    local_port: 19443,
                    ..config()
                })
                .await
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(12), async {
            while alice.voice_codec_status().await.is_empty()
                || bob.voice_codec_status().await.is_empty()
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|error| {
            panic!(
                "pinned room QUIC: {error}; A={:?}; B={:?}",
                room_voice_fixture_messages(&alice),
                room_voice_fixture_messages(&bob)
            )
        });

        let size = CaptureSize {
            width: 160,
            height: 96,
        };
        let (capturer, ingress, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
            max_native: size,
            max_fps: 30,
        })
        .unwrap();
        let root = MediaSendAuthority::new();
        let child = root.child().unwrap().fence();
        let original_child = child.clone();
        let active_child = Arc::new(Mutex::new(Some(child.clone())));
        let observer_child = active_child.clone();
        let observer_root = root.fence();
        let observer_slot = ingress.slot_handle();
        gate.install_observer(Arc::new(move |event| {
            if let Some(child) = observer_child.lock().unwrap().take() {
                child.retire();
            }
            if matches!(event, CaptureEvent::Closed(_)) {
                observer_root.retire();
            }
            observer_slot.clear();
        }))
        .unwrap();
        let binding = alice.try_native_screen_share_binding().unwrap();
        let retired_gate = gate.clone();
        let retired_slot = ingress.slot_handle();
        let mut lease = alice
            .begin_local_stream_for_context(
                &binding,
                root.fence(),
                child,
                Arc::new(move || {
                    retired_gate.cancel();
                    retired_slot.clear();
                }),
            )
            .unwrap();
        ingress.format_ready(1, size, LinuxRawFormat::Bgrx).unwrap();
        let encoder_config = VideoEncoderConfig {
            width: 160,
            height: 96,
            target_fps: 30,
            max_bitrate_kbps: 4000,
            ..Default::default()
        };
        let encoder = H264ScreenEncoder::new(&encoder_config)
            .unwrap()
            .with_frame_timeline(lease.frame_timeline());
        let mut pipeline = ScreenSharePipeline::with_components(
            Box::new(capturer),
            Box::new(encoder),
            Box::new(LanVoxScreenCodec::new()),
            encoder_config,
            VIDEO_MEDIA_STREAM_ID as u8,
        )
        .unwrap();
        // with_components starts active; no restart or test-only clock drives
        // the real ingress/pacer/encoder transaction.
        pipeline.set_capture_gate(gate.clone(), true);
        pipeline.set_capture_identity("linux_raw_cpu", "synthetic-core-owner".into());
        pipeline.set_max_payload_bytes(1100).unwrap();
        assert!(pipeline.poll_outbound().unwrap().is_none());
        assert!(pipeline.latest_preview_frame().is_none());
        let mut driver = RawDriver {
            ingress,
            pipeline,
            generation: 1,
            size,
        };
        let red = [190, 35, 45];
        let blue = [30, 65, 195];
        let green = [40, 185, 65];
        let (packets, info, first_stamp) = driver.encode(red).await;
        let first = publish_and_decode(&alice, &bob, &lease, packets, info, red).await;
        let (old_packets, info, _) = driver.encode(blue).await;
        let old_frame_id = info.frame_id;
        let changed =
            publish_and_decode(&alice, &bob, &lease, old_packets.clone(), info, blue).await;
        assert_ne!(first.rgba, changed.rgba);

        let old_lease = lease.clone();
        let old_ticket = driver.ingress.reserve_buffer(1).unwrap();
        assert_eq!(driver.ingress.begin_resize(1), Some(2));
        assert!(!first_stamp.is_current());
        assert!(driver.pipeline.latest_preview_frame().is_none());
        assert!(alice.suspend_local_stream_for_resize(&lease));
        let next_child = root.child().unwrap().fence();
        lease = alice
            .replace_local_stream_guarded(&lease, next_child.clone())
            .unwrap();
        *active_child.lock().unwrap() = Some(next_child);
        let resized = CaptureSize {
            width: 128,
            height: 72,
        };
        driver
            .ingress
            .format_ready(2, resized, LinuxRawFormat::Bgrx)
            .unwrap();
        assert!(!driver
            .ingress
            .submit_rows(old_ticket, layout(size), &pixels(size, red))
            .unwrap());
        driver.generation = 2;
        driver.size = resized;
        let (packets, info, current_stamp) = driver.encode(green).await;
        assert!(info.frame_id > old_frame_id);
        assert_ne!(first_stamp, current_stamp);
        let decoded = publish_and_decode(&alice, &bob, &lease, packets, info, green).await;
        assert_eq!((decoded.width, decoded.height), (128, 72));
        assert_eq!(
            alice
                .send_video_packets_for_stream(&lease, old_packets.clone())
                .await,
            0,
            "the published replacement frame floor rejects pre-resize frame IDs"
        );
        assert!(!original_child.is_current());
        assert_eq!(
            alice
                .send_video_packets_for_stream(&old_lease, old_packets)
                .await,
            0,
            "the original lease/fence rejects its old batch after replacement publication"
        );

        // Keep encoded output, a queued owned sample, and an original ticket
        // across actual installed-voice retirement. All three must stay fenced.
        let (held_packets, _, _) = driver.encode(blue).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let queued = driver.ingress.reserve_buffer(2).unwrap();
        assert!(driver
            .ingress
            .submit_rows(queued, layout(resized), &pixels(resized, red))
            .unwrap());
        let late_ticket = driver.ingress.reserve_buffer(2).unwrap();
        alice
            .voice_audio_channels()
            .await
            .unwrap()
            .controls()
            .retire_transmit();
        assert!(!binding.is_current(&alice));
        assert!(!current_stamp.is_current() && !root.fence().is_current());
        assert!(!driver
            .ingress
            .submit_rows(late_ticket, layout(resized), &pixels(resized, blue))
            .unwrap());
        assert!(driver.ingress.reserve_buffer(2).is_none());
        assert!(driver.pipeline.latest_preview_frame().is_none());
        assert!(matches!(
            driver.pipeline.poll_outbound(),
            Err(VideoError::CaptureTerminated(_))
        ));
        assert_eq!(
            alice
                .send_video_packets_for_stream(&lease, held_packets)
                .await,
            0
        );
        assert!(alice.stop_local_stream(&lease));
        tokio::time::timeout(Duration::from_secs(3), async {
            while bob.remote_video_preview(ALICE).await.is_some()
                || bob.snapshot().room_state.members[ALICE]
                    .active_stream
                    .is_some()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("authenticated source stop clears the remote decoder and publication");
        drop(driver);
        alice.leave_room().await.unwrap();
        bob.leave_room().await.unwrap();
        assert!(!alice.audio_telemetry().running && !bob.audio_telemetry().running);
        assert_eq!(aa.disconnects.load(Ordering::Relaxed), 1);
        assert_eq!(ba.disconnects.load(Ordering::Relaxed), 1);
        assert!(
            routes.read().unwrap().is_empty(),
            "actual media/presence socket owners released"
        );
    })
    .await
    .expect("bounded Linux raw ingress to real H.264/pinned QUIC decode and teardown");
}
