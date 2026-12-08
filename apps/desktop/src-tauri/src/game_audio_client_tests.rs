//! Explicit device fixture. Mount as a child of game_audio_client, Windows tests only.
//! The shell launches the tone helper as a sibling; this test never spawns an
//! audio descendant, captures a default endpoint, or bypasses production pins.
use super::*;
use crate::{global_ptt::GlobalPttManager, screen_share_encoder_config, VideoPacketForwarder};
use lanvox_net::{
    adapters::StdUdpDatagramSocket, AsyncDatagramSocket, LocalEndpoint, NetError, NetworkAdapter,
    PeerNodeInfo, PeerTopologyEvent, TunnelPrivilegeMode,
};
use lanvox_proto::{NetworkMode, RoomTicket};
use lanvox_video::{CaptureSourceKind, SyntheticCapturer};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const OPT_IN: &str = "LANVOX_EXPLICIT_MANAGER_TONE_E2E";
const HELPER_OPT_IN: &str = "LANVOX_TASK_OWNED_MANAGER_TONE_HELPER";

fn token() -> String {
    let value =
        std::env::var("LANVOX_MANAGER_TONE_TOKEN").expect("shell supplies unique helper token");
    assert!((16..=80).contains(&value.len()));
    assert!(value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    value
}

fn ready_path() -> PathBuf {
    let path =
        PathBuf::from(std::env::var_os("LANVOX_MANAGER_TONE_READY").expect("ready file path"));
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let parent = path.parent().unwrap().canonicalize().unwrap();
    assert!(
        parent.starts_with(workspace.join(".packaging")),
        "fixture files stay in ignored workspace"
    );
    parent.join(path.file_name().unwrap())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HelperReady {
    token: String,
    pid: u32,
    hwnd: u64,
    executable: PathBuf,
}

struct ToneOutput {
    output: HWAVEOUT,
    header: Box<WAVEHDR>,
    _pcm: Vec<i16>,
    prepared: bool,
}
impl Drop for ToneOutput {
    fn drop(&mut self) {
        unsafe {
            let _ = waveOutReset(self.output);
            if self.prepared {
                let _ = waveOutUnprepareHeader(
                    self.output,
                    &mut *self.header,
                    std::mem::size_of::<WAVEHDR>() as u32,
                );
            }
            let _ = waveOutClose(self.output);
        }
    }
}
struct HelperWindow(HWND);
impl Drop for HelperWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

#[test]
#[ignore = "shell-only task-owned sibling tone HWND; explicit helper env required"]
fn task_owned_sibling_tone_helper() {
    assert_eq!(std::env::var(HELPER_OPT_IN).as_deref(), Ok("1"));
    let token = token();
    let title: Vec<u16> = format!("LanVoxTaskOwnedTone-{token}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // A stock hidden top-level window identifies only this test-owned process.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE::default(),
            0,
            0,
            160,
            90,
            HWND::default(),
            HMENU::default(),
            HINSTANCE(GetModuleHandleW(None).unwrap().0),
            None,
        )
    };
    assert_ne!(hwnd.0, 0);
    let window = HelperWindow(hwnd);
    let mut pcm = Vec::with_capacity(48_000 * 2);
    for n in 0..48_000 {
        let t = n as f32 / 48_000.0;
        pcm.push(((std::f32::consts::TAU * 400.0 * t).sin() * 6500.0) as i16);
        pcm.push(((std::f32::consts::TAU * 800.0 * t).sin() * 6500.0) as i16);
    }
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 2,
        nSamplesPerSec: 48_000,
        nAvgBytesPerSec: 192_000,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let mut output = HWAVEOUT::default();
    assert_eq!(
        unsafe { waveOutOpen(Some(&mut output), WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) },
        0
    );
    let header = Box::new(WAVEHDR {
        lpData: windows::core::PSTR(pcm.as_mut_ptr().cast()),
        dwBufferLength: (pcm.len() * 2) as u32,
        dwFlags: WHDR_BEGINLOOP | WHDR_ENDLOOP,
        dwLoops: 90,
        ..Default::default()
    });
    let mut tone = ToneOutput {
        output,
        header,
        _pcm: pcm,
        prepared: false,
    };
    let size = std::mem::size_of::<WAVEHDR>() as u32;
    assert_eq!(
        unsafe { waveOutPrepareHeader(output, &mut *tone.header, size) },
        0
    );
    tone.prepared = true;
    assert_eq!(unsafe { waveOutWrite(output, &mut *tone.header, size) }, 0);
    let ready = HelperReady {
        token,
        pid: std::process::id(),
        hwnd: hwnd.0 as u64,
        executable: std::env::current_exe().unwrap().canonicalize().unwrap(),
    };
    // Never overwrite an existing file. The shell supplies a fresh per-run path.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(ready_path())
        .unwrap();
    serde_json::to_writer(file, &ready).unwrap();
    let until = Instant::now() + Duration::from_secs(90);
    while Instant::now() < until && !ready_path().with_extension("stop").exists() {
        unsafe {
            let mut message = MSG::default();
            for _ in 0..16 {
                if !PeekMessageW(&mut message, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(tone);
    drop(window);
}

struct LocalPairAdapter {
    id: &'static str,
    ip: Ipv4Addr,
    peer: PeerNodeInfo,
    events: tokio::sync::broadcast::Sender<PeerTopologyEvent>,
}
#[async_trait::async_trait]
impl NetworkAdapter for LocalPairAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::Tailscale
    }
    async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        Ok(LocalEndpoint {
            peer_id: self.id.into(),
            virtual_addr: (self.ip, 19443).into(),
            mode: self.mode(),
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: vec![],
        })
    }
    async fn disconnect(&self) -> Result<(), NetError> {
        Ok(())
    }
    fn subscribe_peers(&self) -> tokio::sync::broadcast::Receiver<PeerTopologyEvent> {
        self.events.subscribe()
    }
    async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
        Some(vec![self.peer.clone()])
    }
    async fn bind_datagram_socket(
        &self,
        port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        Ok(Arc::new(
            StdUdpDatagramSocket::bind(SocketAddr::from((self.ip, port))).await?,
        ))
    }
}
fn engine(id: &'static str, host: u8, peer_id: &str, peer_host: u8) -> Arc<LanVoxEngine> {
    Arc::new(LanVoxEngine::new(
        Arc::new(LocalPairAdapter {
            id,
            ip: Ipv4Addr::new(127, 0, 0, host),
            peer: PeerNodeInfo {
                peer_id: peer_id.into(),
                virtual_addr: (Ipv4Addr::new(127, 0, 0, peer_host), 19443).into(),
                is_direct_p2p: true,
                rtt_ms: 1.0,
                route_cost: 1,
                next_hop_peer_id: None,
            },
            events: tokio::sync::broadcast::channel(16).0,
        }),
        Default::default(),
    ))
}

fn metadata(engine: &LanVoxEngine) -> Option<lanvox_proto::StreamMetadata> {
    engine
        .snapshot()
        .room_state
        .members
        .get("manager-a")?
        .active_stream
        .clone()
}
fn stereo_energy(frame: &lanvox_audio::StereoAudioFrame, channel: usize, hz: f64) -> f64 {
    let (mut sin, mut cos) = (0.0, 0.0);
    for (n, sample) in frame.samples.iter().enumerate() {
        let phase = std::f64::consts::TAU * hz * n as f64 / 48_000.0;
        sin += f64::from(sample[channel]) * phase.sin();
        cos += f64::from(sample[channel]) * phase.cos();
    }
    sin * sin + cos * cos
}

/// Publish one real software H264 IDR, then hold subsequent video frames until
/// actual loopback PCM has reached the production pending activation queue.
struct PausedSyntheticVideo {
    inner: SyntheticCapturer,
    first: bool,
    release: Arc<AtomicBool>,
}
impl lanvox_video::FrameCapturer for PausedSyntheticVideo {
    fn capture_frame(&mut self) -> Result<lanvox_video::CapturedFrame, lanvox_video::VideoError> {
        self.inner.capture_frame()
    }
    fn poll_capture(&mut self) -> Result<lanvox_video::CapturePoll, lanvox_video::VideoError> {
        if !self.first && !self.release.load(Ordering::Acquire) {
            return Ok(lanvox_video::CapturePoll::Pending);
        }
        self.first = false;
        self.capture_frame().map(|frame| {
            lanvox_video::CapturePoll::Ready(lanvox_video::CaptureSample {
                frame,
                stamp: None,
                timing: None,
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real task-owned sibling audio -> manager -> H264 publication -> authenticated QUIC stereo; explicit env required"]
async fn task_owned_manager_to_real_peer_stereo_and_exact_stop() {
    assert_eq!(std::env::var(OPT_IN).as_deref(), Ok("1"));
    let ready: HelperReady =
        serde_json::from_reader(std::fs::File::open(ready_path()).unwrap()).unwrap();
    assert_eq!(ready.token, token());
    assert_eq!(
        ready.pid,
        std::env::var("LANVOX_MANAGER_TONE_PID")
            .expect("shell-owned helper PID")
            .parse::<u32>()
            .unwrap()
    );
    assert_ne!(ready.pid, std::process::id());
    assert_eq!(
        ready.executable,
        std::env::current_exe().unwrap().canonicalize().unwrap()
    );
    let hwnd = HWND(isize::try_from(ready.hwnd).unwrap());
    let mut pid = 0;
    assert_ne!(unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) }, 0);
    assert_eq!(
        pid, ready.pid,
        "only the shell-owned helper may be selected"
    );
    let mut title = [0u16; 128];
    let count = unsafe { GetWindowTextW(hwnd, &mut title) };
    assert!(count > 0);
    assert_eq!(
        String::from_utf16(&title[..count as usize]).unwrap(),
        format!("LanVoxTaskOwnedTone-{}", ready.token)
    );
    // Production rejects LanVox descendants here. A child helper is never allowed.
    let process =
        LoopbackSelection::from_window(ready.hwnd).expect("production sibling process pin");
    let a = engine("manager-a", 2, "manager-b", 3);
    let b = engine("manager-b", 3, "manager-a", 2);
    let screen: Arc<Mutex<ScreenShareManager>> = Arc::default();
    let manager = GameAudioManager::new(a.clone(), screen.clone());
    let ptt = GlobalPttManager::new(a.clone());
    let weak = Arc::downgrade(&manager);
    manager.set_lifecycle_gate(
        ptt.install_lifecycle_observer(Arc::new(move || {
            if let Some(manager) = weak.upgrade() {
                manager.revoke();
            }
        }))
        .expect("actual lifecycle owner initialization"),
    );

    let aa = a.clone();
    let bb = b.clone();
    let owner = manager.clone();
    let capture = screen.clone();
    let mut body = tokio::spawn(async move {
        let ticket = RoomTicket::generate(NetworkMode::Tailscale, "task-owned manager stereo");
        for engine in [&aa, &bb] {
            engine.join_room(&ticket).await.unwrap();
            // No microphone or speaker device is opened; voice remains manually muted.
            engine.update_audio_state(true, false, lanvox_core::NoiseSuppressionMode::Off);
            engine
                .start_room_voice(lanvox_core::VoiceSessionConfig {
                    devices: None,
                    ..Default::default()
                })
                .await
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                if aa.game_audio_available()
                    && bb.game_audio_available()
                    && !aa.voice_codec_status().await.is_empty()
                    && !bb.voice_codec_status().await.is_empty()
                    && bb.snapshot().member_sync_status.get("manager-a")
                        == Some(&lanvox_core::MemberSyncStatus::Fresh)
                    && owner.lifecycle_ready()
                {
                    break;
                }
                tokio::time::sleep(TICK).await;
            }
        })
        .await
        .expect("actual authenticated presence, QUIC and lifecycle ready");
        let descriptor = CaptureSourceDescriptor {
            id: "task-owned:manager-tone".into(),
            title: "Task-owned tone fixture".into(),
            kind: CaptureSourceKind::Window,
            width: 160,
            height: 90,
            is_primary: false,
            source: CaptureSource::Window {
                hwnd: ready.hwnd,
                title: "Task-owned tone fixture".into(),
            },
        };
        let release_video = Arc::new(AtomicBool::new(false));
        {
            let mut screen = capture.lock().unwrap();
            screen
                .start_with_capturer(
                    &descriptor,
                    Box::new(PausedSyntheticVideo {
                        inner: SyntheticCapturer::new(160, 90).unwrap(),
                        first: true,
                        release: release_video.clone(),
                    }),
                    screen_share_encoder_config(160, 90, 30),
                    VideoPacketForwarder::start(aa.clone()),
                )
                .unwrap();
            screen.descriptor_process = Some(process);
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while metadata(&aa).is_none() {
                tokio::time::sleep(TICK).await;
            }
        })
        .await
        .unwrap();
        assert!(!metadata(&aa).unwrap().has_game_audio);
        let publication = owner.publication().unwrap().0;
        let predecessor = publication.lease.lock().unwrap().clone();
        let choices = owner.selections().unwrap();
        assert_eq!(
            choices.selections.len(),
            1,
            "registry contains only pinned helper"
        );
        let started = owner
            .start(StartGameAudioRequest {
                mode: GameAudioMode::IncludeProcessTree,
                selection_id: Some(choices.selections[0].selection_id.clone()),
                share_binding_id: choices.share_binding_id.unwrap(),
            })
            .unwrap();
        let operation_id = started.operation_id.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while publication.game.lock().unwrap().pending.is_none() {
                tokio::time::sleep(TICK).await;
            }
        })
        .await
        .expect("actual PCM and Opus reach pending publication");
        let waiting = owner.status();
        assert!(waiting.captured_blocks.parse::<u64>().unwrap() > 0);
        assert!(waiting.encoded_packets.parse::<u64>().unwrap() > 0);
        assert!(matches!(
            waiting.publication_state,
            PublicationState::Preparing
        ));
        assert_eq!(predecessor, *publication.lease.lock().unwrap());
        assert!(
            !metadata(&aa).unwrap().has_game_audio,
            "PCM alone cannot publish without a fresh video IDR"
        );
        release_video.store(true, Ordering::Release);
        let channels = bb.voice_audio_channels().await.unwrap();
        let mut good = 0;
        let mut selected = false;
        let mut video_ready = false;
        let mut energy = [0.0f64; 4];
        let media_progress = tokio::time::timeout(Duration::from_secs(12), async {
            while good < 4 || !video_ready {
                if !selected {
                    selected = bb.select_game_audio_peer(Some("manager-a".into()));
                }
                while let Some(frame) = channels.try_render() {
                    let current = [
                        stereo_energy(&frame, 0, 400.0),
                        stereo_energy(&frame, 0, 800.0),
                        stereo_energy(&frame, 1, 400.0),
                        stereo_energy(&frame, 1, 800.0),
                    ];
                    if current[0] > 10.0
                        && current[3] > 10.0
                        && current[0] > current[1] * 4.0
                        && current[3] > current[2] * 4.0
                    {
                        good += 1;
                        for (sum, value) in energy.iter_mut().zip(current) {
                            *sum += value;
                        }
                    }
                }
                // Audio rendering and video decoding have separate workers.
                // Require actual progress from both before inspecting the
                // committed publication; stereo alone is not a decode barrier.
                let decoded = bb
                    .list_remote_video_peers()
                    .await
                    .iter()
                    .any(|peer| peer.peer_id == "manager-a" && peer.frames_decoded > 0);
                video_ready = decoded
                    && bb
                        .remote_video_preview("manager-a")
                        .await
                        .is_some_and(|frame| {
                            frame.width == 160 && frame.height == 90 && frame.validate().is_ok()
                        });
                tokio::time::sleep(TICK).await;
            }
        })
        .await;
        if let Err(error) = media_progress {
            panic!("real manager media absent: {error}; stereo_good={good}, video_ready={video_ready}; phase={}, reason={:?}, captured={}, encoded={}, admitted={}, receivers={:?}, video={:?}, peer_metadata={:?}, member_sync={:?}",
                serde_json::to_value(owner.status().phase).unwrap(), owner.status().reason, owner.status().captured_blocks,
                owner.status().encoded_packets, owner.status().admitted_packets, serde_json::to_value(bb.game_audio_receive_status().1.iter().map(|r| (&r.peer_id, r.received_packets, r.decoded_frames, r.rendered_frames)).collect::<Vec<_>>()).unwrap(),
                bb.list_remote_video_peers().await, metadata(&bb), bb.snapshot().member_sync_status.get("manager-a"));
        }
        let status = owner.status();
        assert!(matches!(status.phase, CapturePhase::Live));
        assert!(matches!(
            status.publication_state,
            PublicationState::Committed
        ));
        assert!(status.captured_blocks.parse::<u64>().unwrap() >= 4);
        assert!(status.encoded_packets.parse::<u64>().unwrap() >= 4);
        assert!(status.admitted_packets.parse::<u64>().unwrap() >= 4);
        assert!(metadata(&aa).unwrap().has_game_audio && metadata(&bb).unwrap().has_game_audio);
        let active = publication.lease.lock().unwrap().clone();
        assert_ne!(
            predecessor, active,
            "first PCM requires a fresh IDR publication generation"
        );
        assert!(!aa.is_local_stream_current(&predecessor));
        let native_generation = owner
            .state
            .lock()
            .unwrap()
            .slot
            .as_ref()
            .unwrap()
            .operation
            .lease
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .share_generation();
        assert_eq!(status.share_generation, Some(native_generation.to_string()));
        let preview = bb
            .remote_video_preview("manager-a")
            .await
            .expect("real peer decoded the publication video");
        assert_eq!((preview.width, preview.height), (160, 90));
        preview.validate().unwrap();
        assert!(bb
            .list_remote_video_peers()
            .await
            .iter()
            .any(|peer| peer.peer_id == "manager-a" && peer.frames_decoded > 0));
        let counts = bb.game_audio_receive_status().1;
        assert!(counts.iter().any(|r| r.peer_id == "manager-a"
            && r.received_packets >= 4
            && r.decoded_frames >= 4
            && r.rendered_frames >= 4));
        owner.stop("stale-operation");
        assert!(matches!(
            owner.status().publication_state,
            PublicationState::Committed
        ));
        owner.stop(&operation_id);
        let operation = owner
            .state
            .lock()
            .unwrap()
            .slot
            .as_ref()
            .unwrap()
            .operation
            .clone();
        assert!(
            !operation.current(),
            "exact stop synchronously revokes source/fence"
        );
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let status = owner.status();
                let local_false = metadata(&aa).is_some_and(|m| !m.has_game_audio);
                let peer_false = metadata(&bb).is_some_and(|m| !m.has_game_audio);
                if status.cleanup_confirmed && status.can_retry && local_false && peer_false {
                    break;
                }
                tokio::time::sleep(TICK).await;
            }
        })
        .await
        .expect("exact owner join and false metadata reach both engines");
        assert!(!operation.source.is_current() && !operation.fence.is_current());
        while channels.try_render().is_some() {}
        for _ in 0..8 {
            tokio::time::sleep(TICK).await;
            while let Some(frame) = channels.try_render() {
                assert!(
                    stereo_energy(&frame, 0, 400.0) < 1.0 && stereo_energy(&frame, 1, 800.0) < 1.0,
                    "retired game source cannot render while helper keeps playing"
                );
            }
        }
        eprintln!("task-owned manager E2E: captured={} encoded={} admitted={} L400/L800/R400/R800={energy:?}, exact join + peer metadata false confirmed", status.captured_blocks, status.encoded_packets, status.admitted_packets);
    });
    let result = tokio::time::timeout(Duration::from_secs(40), &mut body).await;
    if result.is_err() {
        body.abort();
        let _ = body.await;
    }
    // Cleanup runs even if the fixture body panicked. Never stop the shell-owned
    // helper or touch its normal siblings from inside the capture test.
    manager.shutdown();
    screen.lock().unwrap().stop();
    let joined = tokio::time::timeout(Duration::from_secs(10), manager.shutdown_io()).await;
    let ptt_joined = ptt.join().await;
    let rooms = tokio::time::timeout(Duration::from_secs(10), async {
        a.leave_room().await.unwrap();
        b.leave_room().await.unwrap();
    })
    .await;
    assert!(
        joined.is_ok() && ptt_joined && rooms.is_ok(),
        "fixture cleanup must be confirmed"
    );
    assert!(
        matches!(result, Ok(Ok(()))),
        "manager fixture failed: {result:?}"
    );
}
