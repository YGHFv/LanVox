//! Device-free real engine/codec tests for publication transactions.
use super::*;
use lanvox_audio::{GameAudioOpusCodec, GameAudioSourceGate, StereoAudioFrame};
use lanvox_net::{LocalEndpoint, NetError, NetworkAdapter, PeerTopologyEvent};
use lanvox_proto::RoomTicket;
use lanvox_video::{
    capture_test_support::SyntheticStampedCapture, CapturePoll, SyntheticCapturer, VideoEncoder,
};

struct GameRoomAdapter(tokio::sync::broadcast::Sender<PeerTopologyEvent>);
#[async_trait::async_trait]
impl NetworkAdapter for GameRoomAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::Tailscale
    }
    async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        Ok(LocalEndpoint {
            peer_id: "game-local".into(),
            virtual_addr: "127.0.0.1:0".parse().unwrap(),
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
    async fn bind_datagram_socket(
        &self,
        _: u16,
    ) -> Result<Arc<dyn lanvox_net::AsyncDatagramSocket>, NetError> {
        Ok(Arc::new(
            lanvox_net::adapters::StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                .await?,
        ))
    }
}

async fn game_engine() -> Arc<LanVoxEngine> {
    let engine = Arc::new(LanVoxEngine::new(
        Arc::new(GameRoomAdapter(tokio::sync::broadcast::channel(8).0)),
        Default::default(),
    ));
    engine
        .join_room(&RoomTicket::generate(
            NetworkMode::Tailscale,
            "publication game fixture",
        ))
        .await
        .unwrap();
    engine
        .start_voice_session(
            &lanvox_transport::QuicIdentity::generate().unwrap(),
            vec![lanvox_core::TrustedVoicePeer {
                peer_id: "unused-task-peer".into(),
                fingerprint: lanvox_transport::QuicIdentity::generate()
                    .unwrap()
                    .fingerprint(),
            }],
            lanvox_core::VoiceSessionConfig {
                local_port: 0,
                devices: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(engine.game_audio_available());
    engine
}

fn publication(
    engine: Arc<LanVoxEngine>,
    root: Option<Arc<MediaSendAuthority>>,
) -> Arc<StreamPublication> {
    Arc::new(StreamPublication {
        lease: Mutex::new(engine.begin_local_stream().unwrap()),
        engine,
        feedback: Mutex::default(),
        game: Mutex::default(),
        keyframe_requested: Arc::new(AtomicBool::new(false)),
        strict: Mutex::new(root.as_ref().map(|_| StrictPublicationState {
            epoch: None,
            child: None,
            metadata: None,
            terminal: false,
        })),
        source_authority: root,
    })
}

struct Frames {
    encoder: lanvox_video::h264::H264ScreenEncoder,
    packetizer: VideoPacketizer,
}
impl Frames {
    fn new(publication: &StreamPublication) -> Self {
        Self {
            encoder: lanvox_video::h264::H264ScreenEncoder::new(&VideoEncoderConfig {
                width: 160,
                height: 90,
                ..Default::default()
            })
            .unwrap()
            .with_frame_timeline(publication.frame_timeline()),
            packetizer: VideoPacketizer::with_max_payload_bytes(2, QUIC_VIDEO_MAX_PAYLOAD_BYTES)
                .unwrap(),
        }
    }
    fn make(
        &mut self,
        width: u32,
        height: u32,
        key: bool,
        stamp: Option<CaptureStamp>,
    ) -> OutboundVideoFrame {
        let pixels = SyntheticCapturer::new(width, height)
            .unwrap()
            .capture_frame()
            .unwrap();
        let encoded = self.encoder.encode(&pixels, key).unwrap();
        assert_eq!(encoded.keyframe, key);
        OutboundVideoFrame {
            packets: self.packetizer.packetize(&encoded).unwrap(),
            metadata: StreamMetadata {
                stream_id: 2,
                codec: "lanvox-screen".into(),
                width: width as u16,
                height: height as u16,
                fps: 30,
                max_bitrate_kbps: 10000,
                has_game_audio: false,
            },
            first_frame_id: encoded.frame_id,
            keyframe: encoded.keyframe,
            capture_stamp: stamp,
        }
    }
}

type PendingReply =
    tokio::sync::oneshot::Receiver<Result<lanvox_core::LocalGameAudioLease, String>>;
fn queue_game(
    publication: &StreamPublication,
) -> (GameAudioSourceGate, MediaSendFence, PendingReply) {
    let authority = publication.game_authority().unwrap();
    let fence = authority.fence();
    let source = GameAudioSourceGate::new();
    source
        .install_observer(Arc::new(move || authority.revoke()))
        .unwrap();
    let current = publication.lease.lock().unwrap().clone();
    let voice = publication.engine.game_audio_client_context().1.unwrap();
    let preparation = publication
        .prepare_game_audio(&current, &voice, source.clone(), fence.clone())
        .unwrap();
    let pcm = StereoAudioFrame {
        samples: std::array::from_fn(|n| {
            let t = n as f32 / 48000.0;
            [
                0.2 * (std::f32::consts::TAU * 800.0 * t).sin(),
                0.2 * (std::f32::consts::TAU * 1200.0 * t).sin(),
            ]
        }),
    };
    let first = GameAudioOpusCodec::new(128)
        .unwrap()
        .encode(&source.stamp().unwrap().frame(pcm, 0).unwrap())
        .unwrap();
    let reply =
        publication.queue_game_audio_activation(preparation, source.clone(), fence.clone(), first);
    (source, fence, reply)
}

fn metadata(engine: &LanVoxEngine) -> Option<StreamMetadata> {
    engine.snapshot().room_state.members["game-local"]
        .active_stream
        .clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn monitor_game_waits_for_idr_and_metadata_resize_retires_audio_then_keeps_exact_delta_lease()
{
    let engine = game_engine().await;
    let publication = publication(engine.clone(), None);
    let mut frames = Frames::new(&publication);
    let original = publication
        .admit_game_frame(&mut frames.make(160, 90, true, None))
        .unwrap();
    let (source, fence, mut reply) = queue_game(&publication);
    assert!(publication
        .admit_game_frame(&mut frames.make(160, 90, false, None))
        .is_none());
    assert!(reply.try_recv().is_err());
    assert!(!metadata(&engine).unwrap().has_game_audio);
    let active_share = publication
        .admit_game_frame(&mut frames.make(160, 90, true, None))
        .unwrap();
    let active = reply.await.unwrap().unwrap();
    assert_ne!(original, active_share);
    assert!(active.is_current() && metadata(&engine).unwrap().has_game_audio);
    // A target-FPS change is a real metadata change without requiring H.264
    // dimensions to change mid-GOP. It must take the same revoke/IDR path.
    let mut changed_delta = frames.make(160, 90, false, None);
    changed_delta.metadata.fps = 20;
    assert!(publication.admit_game_frame(&mut changed_delta).is_none());
    assert!(!source.is_current() && !fence.is_current() && !active.is_current());
    let resized = publication
        .admit_game_frame(&mut frames.make(80, 60, true, None))
        .unwrap();
    assert_ne!(active_share, resized);
    assert_eq!(
        (
            metadata(&engine).unwrap().width,
            metadata(&engine).unwrap().height
        ),
        (80, 60)
    );
    assert!(!metadata(&engine).unwrap().has_game_audio);
    let delta = publication
        .admit_game_frame(&mut frames.make(80, 60, false, None))
        .unwrap();
    assert_eq!(
        resized, delta,
        "post-transition delta must not use a stale forwarder metadata cache"
    );
    publication.stop();
    engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_activation_reply_retires_committed_audio_and_next_idr_publishes_false() {
    let engine = game_engine().await;
    let publication = publication(engine.clone(), None);
    let mut frames = Frames::new(&publication);
    publication
        .admit_game_frame(&mut frames.make(160, 90, true, None))
        .unwrap();
    let (source, fence, reply) = queue_game(&publication);
    drop(reply);
    let enabled = publication
        .admit_game_frame(&mut frames.make(160, 90, true, None))
        .unwrap();
    assert!(!source.is_current() && !fence.is_current());
    assert!(publication.game.lock().unwrap().stopping);
    assert!(publication.game.lock().unwrap().deadline.is_some());
    assert!(publication
        .admit_game_frame(&mut frames.make(160, 90, false, None))
        .is_none());
    let disabled = publication
        .admit_game_frame(&mut frames.make(160, 90, true, None))
        .unwrap();
    assert_ne!(enabled, disabled);
    assert!(!metadata(&engine).unwrap().has_game_audio);
    assert_eq!(
        disabled,
        publication
            .admit_game_frame(&mut frames.make(160, 90, false, None))
            .unwrap()
    );
    publication.stop();
    engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_first_pcm_cannot_commit_and_exact_stop_does_not_stop_a_successor() {
    let engine = game_engine().await;
    let publication = publication(engine.clone(), None);
    let mut frames = Frames::new(&publication);
    let original = publication
        .admit_game_frame(&mut frames.make(160, 90, true, None))
        .unwrap();
    let (source, fence, reply) = queue_game(&publication);
    source.close();
    assert_eq!(
        original,
        publication
            .admit_game_frame(&mut frames.make(160, 90, false, None))
            .unwrap()
    );
    assert!(reply.await.unwrap().is_err());
    assert!(!fence.is_current() && engine.is_local_stream_current(&original));
    assert!(!metadata(&engine).unwrap().has_game_audio);
    assert!(publication.game.lock().unwrap().deadline.is_none());
    let (next_source, next_fence, reply) = queue_game(&publication);
    // Delayed cleanup for the canceled source cannot clear its successor.
    publication.cancel_game_audio_preparation(&source, &fence);
    assert!(next_source.is_current() && next_fence.is_current());
    publication
        .admit_game_frame(&mut frames.make(160, 90, true, None))
        .unwrap();
    assert!(reply.await.unwrap().unwrap().is_current());
    assert!(metadata(&engine).unwrap().has_game_audio);
    let successor = engine.begin_local_stream().unwrap();
    publication.stop();
    assert!(engine.is_local_stream_current(&successor));
    engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exact_precommit_cancel_clears_expired_deadline_and_allows_same_share_retry() {
    let engine = game_engine().await;
    let publication = publication(engine.clone(), None);
    let mut frames = Frames::new(&publication);
    let original = publication
        .admit_game_frame(&mut frames.make(160, 90, true, None))
        .unwrap();
    let (source, fence, reply) = queue_game(&publication);
    publication.game.lock().unwrap().deadline = Some(Instant::now() - Duration::from_secs(1));
    publication.cancel_game_audio_preparation(&source, &fence);
    assert!(reply.await.unwrap().is_err());
    assert!(publication.game.lock().unwrap().deadline.is_none());
    assert!(!publication.expire_game_audio_transition());
    assert_eq!(
        original,
        publication
            .admit_game_frame(&mut frames.make(160, 90, false, None))
            .unwrap()
    );
    assert!(!metadata(&engine).unwrap().has_game_audio);
    let (_, _, reply) = queue_game(&publication);
    assert!(
        !publication.expire_game_audio_transition(),
        "an expired canceled predecessor cannot stop a fresh preparation"
    );
    publication
        .admit_game_frame(&mut frames.make(160, 90, true, None))
        .unwrap();
    assert!(reply.await.unwrap().unwrap().is_current());
    publication.stop();
    engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strict_resize_retires_game_sibling_before_replacement_and_rejects_queued_old_stamp() {
    let engine = game_engine().await;
    let root = Arc::new(MediaSendAuthority::new());
    let publication = publication(engine.clone(), Some(root.clone()));
    let (mut capture, gate, driver) = SyntheticStampedCapture::new(CaptureSize {
        width: 160,
        height: 90,
    })
    .unwrap();
    install_source_observer(
        &gate,
        root.clone(),
        Some(Arc::downgrade(&publication)),
        Arc::new(|| {}),
        Arc::new(Mutex::new(None)),
    )
    .unwrap();
    let stamp = match capture.poll_capture().unwrap() {
        CapturePoll::Ready(sample) => sample.stamp.unwrap(),
        _ => panic!("synthetic epoch ready"),
    };
    let mut frames = Frames::new(&publication);
    publication
        .admit_game_frame(&mut frames.make(160, 90, true, Some(stamp.clone())))
        .unwrap();
    let (source, fence, reply) = queue_game(&publication);
    let share = publication
        .admit_game_frame(&mut frames.make(160, 90, true, Some(stamp.clone())))
        .unwrap();
    let active = reply.await.unwrap().unwrap();
    assert!(active.is_current());
    let mut queued_old = frames.make(160, 90, true, Some(stamp));
    driver
        .resize(CaptureSize {
            width: 80,
            height: 60,
        })
        .unwrap();
    assert!(!source.is_current() && !fence.is_current() && !active.is_current());
    assert!(
        root.fence().is_current(),
        "resize closes children, not source lifetime"
    );
    assert!(
        engine.is_local_stream_current(&share),
        "resize preserves pending predecessor identity"
    );
    assert!(metadata(&engine).is_none());
    assert!(publication.admit_game_frame(&mut queued_old).is_none());
    let next_stamp = match capture.poll_capture().unwrap() {
        CapturePoll::Ready(sample) => sample.stamp.unwrap(),
        _ => panic!("new synthetic epoch ready"),
    };
    let replacement = publication
        .admit_game_frame(&mut frames.make(80, 60, true, Some(next_stamp.clone())))
        .unwrap();
    assert_ne!(share, replacement);
    assert!(!metadata(&engine).unwrap().has_game_audio);
    let (new_source, new_fence, reply) = queue_game(&publication);
    let enabled_replacement = publication
        .admit_game_frame(&mut frames.make(80, 60, true, Some(next_stamp)))
        .unwrap();
    let new_active = reply.await.unwrap().unwrap();
    assert!(publication.admit_game_frame(&mut queued_old).is_none());
    assert!(
        new_source.is_current() && new_fence.is_current() && new_active.is_current(),
        "a queued retired epoch cannot cancel its successor's explicitly enabled audio"
    );
    driver.close();
    assert!(!root.fence().is_current() && !engine.is_local_stream_current(&enabled_replacement));
    engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_forwarder_deadline_stops_share_when_first_pcm_never_gets_a_new_idr() {
    let engine = game_engine().await;
    let forwarder = VideoPacketForwarder::start(engine.clone()).unwrap();
    let publication = forwarder.publication.as_ref().unwrap().clone();
    let mut frames = Frames::new(&publication);
    forwarder
        .sender
        .send(frames.make(160, 90, true, None))
        .await
        .unwrap_or_else(|_| panic!("forwarder open"));
    tokio::time::timeout(Duration::from_secs(2), async {
        while metadata(&engine).is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (source, fence, reply) = queue_game(&publication);
    let exact = publication.lease.lock().unwrap().clone();
    // Set the already-tested deadline to elapsed. The production periodic
    // worker still has to observe it and execute real stop/retirement.
    publication.game.lock().unwrap().deadline = Some(Instant::now() - Duration::from_secs(1));
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.is_local_stream_current(&exact) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!source.is_current() && !fence.is_current());
    assert!(reply.await.unwrap().is_err());
    assert!(metadata(&engine).is_none());
    drop(forwarder);
    engine.leave_room().await.unwrap();
}
