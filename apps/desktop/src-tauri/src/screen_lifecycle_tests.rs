use super::*;
use lanvox_net::{LocalEndpoint, NetError, NetworkAdapter, PeerTopologyEvent};
use lanvox_proto::RoomTicket;
use lanvox_video::{CaptureSource, CaptureSourceKind, SyntheticCapturer};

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

async fn joined_state() -> AppState {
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
        engine,
        ..Default::default()
    }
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
