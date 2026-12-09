// Candidate integration test included inside android_screen_share::native.
// The sole adapter is the Android consent/JNI acknowledgement edge. Frames,
// ScreenSharePipeline, OpenH264, publication, QUIC, and remote decode are real.

#[cfg(test)]
mod android_screen_share_tests {
    use super::*;
    use async_trait::async_trait;
    use lanvox_net::{
        AsyncDatagramSocket, LocalEndpoint, NetError, NetworkAdapter, PeerNodeInfo,
        TunnelPrivilegeMode,
    };
    use lanvox_proto::{NetworkMode, RoomTicket};
    use std::collections::BTreeMap;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, RwLock};
    use std::time::Duration;

    const ALICE: &str = "android-share-alice";
    const BOB: &str = "android-share-bob";
    type Routes = Arc<RwLock<BTreeMap<SocketAddr, SocketAddr>>>;

    struct RoutedSocket {
        socket: tokio::net::UdpSocket,
        logical: SocketAddr,
        routes: Routes,
    }

    #[async_trait]
    impl AsyncDatagramSocket for RoutedSocket {
        fn local_addr(&self) -> Result<SocketAddr, NetError> {
            Ok(self.logical)
        }

        async fn send_to(&self, bytes: &[u8], target: SocketAddr) -> Result<usize, NetError> {
            let physical = self.routes.read().unwrap().get(&target).copied();
            let Some(physical) = physical else {
                // Overlay datagrams to an unbound media port are ordinary UDP loss.
                return Ok(bytes.len());
            };
            Ok(self.socket.send_to(bytes, physical).await?)
        }

        async fn recv_from(&self, bytes: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
            loop {
                let (length, physical) = self.socket.recv_from(bytes).await?;
                let logical = self
                    .routes
                    .read()
                    .unwrap()
                    .iter()
                    .find_map(|(logical, actual)| (*actual == physical).then_some(*logical));
                if let Some(logical) = logical {
                    return Ok((length, logical));
                }
                // Delayed data from an old physical QUIC socket is not a new peer.
            }
        }
    }

    struct LocalMediaAdapter {
        id: String,
        endpoint: LocalEndpoint,
        peers: RwLock<Vec<PeerNodeInfo>>,
        events: tokio::sync::broadcast::Sender<lanvox_net::PeerTopologyEvent>,
        routes: Routes,
        connected: AtomicBool,
        media_binds: AtomicUsize,
    }

    impl LocalMediaAdapter {
        fn new(id: &str, last_octet: u8, routes: Routes) -> Arc<Self> {
            let endpoint = LocalEndpoint {
                peer_id: id.into(),
                virtual_addr: SocketAddr::new(
                    IpAddr::V4(Ipv4Addr::new(127, 0, 0, last_octet)),
                    19443,
                ),
                mode: NetworkMode::Tailscale,
                privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
                listen_urls: vec![],
            };
            Arc::new(Self {
                id: id.into(),
                endpoint,
                peers: RwLock::new(Vec::new()),
                events: tokio::sync::broadcast::channel(16).0,
                routes,
                connected: AtomicBool::new(false),
                media_binds: AtomicUsize::new(0),
            })
        }

        fn add_peer(&self, peer: &LocalMediaAdapter) {
            let info = PeerNodeInfo {
                peer_id: peer.id.clone(),
                virtual_addr: peer.endpoint.virtual_addr,
                is_direct_p2p: true,
                rtt_ms: 1.0,
                route_cost: 1,
                next_hop_peer_id: None,
            };
            self.peers.write().unwrap().push(info.clone());
            let _ = self
                .events
                .send(lanvox_net::PeerTopologyEvent::PeerJoined(info));
        }
    }

    #[async_trait]
    impl NetworkAdapter for LocalMediaAdapter {
        fn mode(&self) -> NetworkMode {
            NetworkMode::Tailscale
        }

        async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
            self.connected.store(true, Ordering::Release);
            Ok(self.endpoint.clone())
        }

        async fn disconnect(&self) -> Result<(), NetError> {
            self.connected.store(false, Ordering::Release);
            Ok(())
        }

        fn subscribe_peers(
            &self,
        ) -> tokio::sync::broadcast::Receiver<lanvox_net::PeerTopologyEvent> {
            self.events.subscribe()
        }

        async fn local_endpoint(&self) -> Option<LocalEndpoint> {
            self.connected
                .load(Ordering::Acquire)
                .then(|| self.endpoint.clone())
        }

        async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
            Some(self.peers.read().unwrap().clone())
        }

        async fn bind_datagram_socket(
            &self,
            port: u16,
        ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
            assert!(matches!(port, 19443 | 19444));
            let logical = SocketAddr::new(self.endpoint.virtual_addr.ip(), port);
            // Keep overlay addresses stable while each media rebuild gets a
            // fresh physical port. Delayed datagrams from a retired endpoint
            // must not enter its successor through host socket port reuse.
            let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
            self.routes
                .write()
                .unwrap()
                .insert(logical, socket.local_addr()?);
            if port == 19443 {
                self.media_binds.fetch_add(1, Ordering::AcqRel);
            }
            Ok(Arc::new(RoutedSocket {
                socket,
                logical,
                routes: self.routes.clone(),
            }))
        }
    }

    struct ConsentEdge {
        stop_requested: tokio::sync::mpsc::UnboundedSender<String>,
    }

    impl NativeProjection for ConsentEdge {
        fn prepare(
            &self,
            _: String,
            _: AndroidScreenShareConfig,
        ) -> NativeTask<'_, Result<(), ()>> {
            Box::pin(async { Ok(()) })
        }

        fn stop(&self, operation: String) -> NativeTask<'_, ()> {
            let sender = self.stop_requested.clone();
            Box::pin(async move {
                let _ = sender.send(operation);
            })
        }
    }

    fn participant_diagnostics(
        participants: [(&LanVoxEngine, &LocalMediaAdapter); 2],
    ) -> Vec<String> {
        participants
            .iter()
            .map(|(engine, adapter)| {
                let snapshot = engine.snapshot();
                let messages: Vec<_> = snapshot
                    .logs
                    .iter()
                    .rev()
                    .take(24)
                    .map(|entry| entry.message.as_str())
                    .collect();
                format!(
                    "id={} media_binds={} freshness={:?} latest_messages={messages:?}",
                    adapter.id,
                    adapter.media_binds.load(Ordering::Acquire),
                    snapshot.member_sync_status
                )
            })
            .collect()
    }

    async fn establish_confirmed_voice(
        alice: &Arc<LanVoxEngine>,
        bob: &Arc<LanVoxEngine>,
        participants: [(&LanVoxEngine, &LocalMediaAdapter); 2],
        bob_binds_before_rejoin: Option<usize>,
    ) {
        let mut phase = "confirm both member sessions";
        // One total connection budget includes confirmation, actual rebuild,
        // voice requests and both peer statuses. No stable-time sleep or retry
        // conceals source retirement; core's controlled first-Response test
        // separately covers immediate voice startup and old connector revoke.
        tokio::time::timeout(Duration::from_secs(12), async {
            while alice.snapshot().member_sync_status.get(BOB)
                != Some(&lanvox_core::MemberSyncStatus::Fresh)
                || bob.snapshot().member_sync_status.get(ALICE)
                    != Some(&lanvox_core::MemberSyncStatus::Fresh)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            phase = "request confirmed room voice";
            alice
                .start_room_voice(lanvox_core::VoiceSessionConfig {
                    local_port: 19443,
                    devices: None,
                    ..Default::default()
                })
                .await
                .unwrap();
            if bob_binds_before_rejoin.is_none() {
                bob.start_room_voice(lanvox_core::VoiceSessionConfig {
                    local_port: 19443,
                    devices: None,
                    ..Default::default()
                })
                .await
                .unwrap();
            }
            if let Some(previous) = bob_binds_before_rejoin {
                phase = "Bob replaces media for rejoined member session";
                // Alice's voice request advertises its new media address.
                // Presence-only announcements can have voice_addr=None, so
                // Bob cannot be required to bind before that request exists.
                while participants[1].1.media_binds.load(Ordering::Acquire) <= previous {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            phase = "both installed media instances connect";
            loop {
                if alice
                    .voice_codec_status()
                    .await
                    .iter()
                    .any(|status| status.peer_id == BOB)
                    && bob
                        .voice_codec_status()
                        .await
                        .iter()
                        .any(|status| status.peer_id == ALICE)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|error| {
            panic!(
                "confirmed media stage={phase} failed: {error}; participants={:?}",
                participant_diagnostics(participants)
            )
        });
    }

    async fn wait_remote_video(
        engine: &LanVoxEngine,
        peer: &str,
        width: u32,
        height: u32,
        minimum_decoded_frames: u64,
        driver: &mut FrameDriver<'_>,
    ) -> lanvox_video::CapturedFrame {
        // The first strict publication can precede remote decoder admission.
        // Keep offering real ingress frames so receiver PLI can cause the
        // production sender to emit a recovery IDR; never alter receiver policy.
        let mut next_frame = tokio::time::Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if tokio::time::Instant::now() >= next_frame {
                    driver
                        .submit_next()
                        .expect("bounded RGBA ingress submission");
                    next_frame = tokio::time::Instant::now() + Duration::from_millis(80);
                }
                let preview = engine.remote_video_preview(peer).await;
                let stats = engine
                    .list_remote_video_peers()
                    .await
                    .into_iter()
                    .find(|stats| stats.peer_id == peer);
                let snapshot = engine.snapshot();
                let metadata = snapshot
                    .room_state
                    .members
                    .get(peer)
                    .and_then(|member| member.active_stream.as_ref());
                if let (Some(frame), Some(stats), Some(metadata)) = (preview, stats, metadata) {
                    if frame.width == width
                        && frame.height == height
                        && stats.frames_decoded >= minimum_decoded_frames
                        && u32::from(metadata.width) == width
                        && u32::from(metadata.height) == height
                    {
                        return frame;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        match result {
            Ok(frame) => frame,
            Err(error) => {
                let status = driver.manager.status();
                panic!(
                "pixel stage={} peer {peer} did not decode/publish {width}x{height}: accepted={} rejected={} manager=(phase={}, publication={}, reason={:?}, cleanup={}, active={}, capture={}, encoded={}, last_error={:?}) member={:?}, decoder={:?}, participants={:?}, error={error}",
                driver.stage, driver.accepted, driver.rejected,
                status.phase, status.publication, status.reason, status.cleanup_confirmed,
                status.telemetry.active, status.telemetry.capture_state,
                status.telemetry.encoded_frames, status.telemetry.last_error,
                engine.snapshot().room_state.members.get(peer),
                engine.list_remote_video_peers().await.into_iter().find(|stats| stats.peer_id == peer),
                participant_diagnostics(driver.participants)
            )
            }
        }
    }

    fn rgba(size: CaptureSize, phase: u8) -> Vec<u8> {
        let mut bytes = vec![0; size.width as usize * size.height as usize * 4];
        for y in 0..size.height {
            for x in 0..size.width {
                let index = ((y * size.width + x) * 4) as usize;
                bytes[index] = (x as u8)
                    .wrapping_mul(7)
                    .wrapping_add(phase.wrapping_mul(47));
                bytes[index + 1] = (y as u8)
                    .wrapping_mul(11)
                    .wrapping_add(phase.wrapping_mul(31));
                bytes[index + 2] = (x as u8)
                    .wrapping_add(y as u8)
                    .wrapping_mul(3)
                    .wrapping_add(phase.wrapping_mul(73));
                bytes[index + 3] = 255;
            }
        }
        bytes
    }

    fn submit_rgba(
        manager: &AndroidScreenShareManager,
        operation: &str,
        generation: u64,
        size: CaptureSize,
        phase: u8,
        timestamp_ns: u64,
    ) -> Result<bool, ()> {
        let Some(nonce) = manager.reserve(operation, generation)? else {
            return Ok(false);
        };
        let Some(ticket) = manager.consume(operation, generation, nonce)? else {
            return Ok(false);
        };
        manager.submit(
            operation,
            ticket,
            AndroidRgbaLayout {
                size,
                row_stride: size.width as usize * 4,
                pixel_stride: 4,
                offset: 0,
            },
            &rgba(size, phase),
            timestamp_ns,
        )
    }

    struct FrameDriver<'a> {
        participants: [(&'a LanVoxEngine, &'a LocalMediaAdapter); 2],
        stage: &'static str,
        accepted: u64,
        rejected: u64,
        manager: &'a AndroidScreenShareManager,
        operation: &'a str,
        generation: u64,
        size: CaptureSize,
        phase: u8,
        timestamp_ns: u64,
    }

    impl FrameDriver<'_> {
        fn submit_next(&mut self) -> Result<bool, ()> {
            let admitted = submit_rgba(
                self.manager,
                self.operation,
                self.generation,
                self.size,
                self.phase,
                self.timestamp_ns,
            )?;
            if admitted {
                self.accepted += 1;
            } else {
                self.rejected += 1;
            }
            self.phase = self.phase.wrapping_add(1);
            self.timestamp_ns = self
                .timestamp_ns
                .checked_add(80_000_000)
                .expect("test frame timestamp remains bounded");
            Ok(admitted)
        }
    }

    async fn cleanup_operation(
        manager: &AndroidScreenShareManager,
        id: &str,
        stopped: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
    ) {
        manager.stop(id);
        manager.supervise().await;
        let requested = tokio::time::timeout(Duration::from_secs(3), stopped.recv())
            .await
            .expect("native stop request arrives")
            .expect("stop sender is still installed");
        assert_eq!(requested, id);
        manager.closed(id); // Fake only the Java/MediaProjection close acknowledgement.
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                manager.supervise().await;
                let status = manager.status();
                if status.cleanup_confirmed && matches!(status.phase.as_str(), "stopped" | "failed")
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("exact Rust join and Java close acknowledgement complete cleanup");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn android_rgba_publication_resize_old_ticket_and_context_fence_cross_real_quic() {
        let routes = Arc::new(RwLock::new(BTreeMap::new()));
        let alice_net = LocalMediaAdapter::new(ALICE, 2, routes.clone());
        let bob_net = LocalMediaAdapter::new(BOB, 3, routes);
        alice_net.add_peer(&bob_net);
        bob_net.add_peer(&alice_net);

        let alice = Arc::new(LanVoxEngine::new(alice_net.clone(), Default::default()));
        let bob = Arc::new(LanVoxEngine::new(bob_net.clone(), Default::default()));
        let room = RoomTicket::generate(NetworkMode::Tailscale, "Android projection media test");
        alice.join_room(&room).await.unwrap();
        bob.join_room(&room).await.unwrap();
        alice.start_room_presence().await.unwrap();
        bob.start_room_presence().await.unwrap();
        let participants = [(&*alice, &*alice_net), (&*bob, &*bob_net)];
        establish_confirmed_voice(&alice, &bob, participants, None).await;

        let screen = Arc::new(Mutex::new(ScreenShareManager::default()));
        let manager = AndroidScreenShareManager::new(alice.clone(), screen);
        let (stop_tx, mut stopped) = tokio::sync::mpsc::unbounded_channel();
        assert!(manager
            .native
            .set(Arc::new(ConsentEdge {
                stop_requested: stop_tx
            }))
            .is_ok());
        let first_context = manager
            .status()
            .context_id
            .expect("installed real room voice");
        let first = manager
            .start(AndroidScreenShareConfig {
                context_id: first_context.clone(),
                max_width: 160,
                max_height: 90,
                target_fps: 15,
            })
            .unwrap();
        let first_id = first.operation_id.unwrap();
        assert!(manager.ready(&first_id, 1, 160, 90).unwrap());

        let initial_size = CaptureSize {
            width: 160,
            height: 90,
        };
        let mut first_frames = FrameDriver {
            participants,
            stage: "initial",
            accepted: 0,
            rejected: 0,
            manager: &manager,
            operation: &first_id,
            generation: 1,
            size: initial_size,
            phase: 1,
            timestamp_ns: 100_000_000,
        };
        assert!(first_frames.submit_next().unwrap());
        let initial = wait_remote_video(&bob, ALICE, 160, 90, 1, &mut first_frames).await;
        let decoded_before_change = bob
            .list_remote_video_peers()
            .await
            .into_iter()
            .find(|stats| stats.peer_id == ALICE)
            .unwrap()
            .frames_decoded;
        first_frames.stage = "changed pixels";
        let changed = wait_remote_video(
            &bob,
            ALICE,
            160,
            90,
            decoded_before_change.saturating_add(1),
            &mut first_frames,
        )
        .await;
        assert_ne!(
            initial.rgba, changed.rgba,
            "changing ingress pixels reach the decoder"
        );

        // Hold a real original-stamp ticket over resize. It cannot be rebound to
        // the next epoch, even though that epoch belongs to the same operation.
        let old_nonce = manager.reserve(&first_id, 1).unwrap().unwrap();
        let old_ticket = manager.consume(&first_id, 1, old_nonce).unwrap().unwrap();
        let next_generation = manager.resize(&first_id, 1).unwrap().unwrap();
        assert_eq!(next_generation, 2);
        assert!(manager.ready(&first_id, next_generation, 128, 72).unwrap());
        first_frames.generation = next_generation;
        first_frames.size = CaptureSize {
            width: 128,
            height: 72,
        };
        assert!(!manager
            .submit(
                &first_id,
                old_ticket,
                AndroidRgbaLayout {
                    size: initial_size,
                    row_stride: 160 * 4,
                    pixel_stride: 4,
                    offset: 0,
                },
                &rgba(initial_size, 3),
                first_frames.timestamp_ns,
            )
            .unwrap());
        let resized = CaptureSize {
            width: 128,
            height: 72,
        };
        // An authenticated metadata change replaces the receive decoder and its
        // counters, so this milestone is the new stream's first decoded frame.
        first_frames.stage = "resized";
        let resized_frame = wait_remote_video(&bob, ALICE, 128, 72, 1, &mut first_frames).await;
        assert_ne!(changed.rgba, resized_frame.rgba);

        // Preserve one consumed JNI ticket across operation shutdown. Its late
        // submit must still be keyed to the original operation below.
        let late_nonce = manager
            .reserve(&first_id, next_generation)
            .unwrap()
            .unwrap();
        let late_ticket = manager
            .consume(&first_id, next_generation, late_nonce)
            .unwrap()
            .unwrap();

        cleanup_operation(&manager, &first_id, &mut stopped).await;
        let bob_binds_before_rejoin = bob_net.media_binds.load(Ordering::Acquire);
        alice.leave_room().await.unwrap();
        alice.join_room(&room).await.unwrap();
        alice.start_room_presence().await.unwrap();
        establish_confirmed_voice(&alice, &bob, participants, Some(bob_binds_before_rejoin)).await;
        let next_context = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(context) = manager.status().context_id {
                    if context != first_context {
                        return context;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("rejoined room and replacement media instance mint a fresh context");

        let second = manager
            .start(AndroidScreenShareConfig {
                context_id: next_context,
                max_width: 160,
                max_height: 90,
                target_fps: 15,
            })
            .unwrap();
        let second_id = second.operation_id.unwrap();
        assert_ne!(first_id, second_id);
        assert!(manager.ready(&second_id, 1, 160, 90).unwrap());
        let mut successor_frames = FrameDriver {
            participants,
            stage: "successor after rejoin",
            accepted: 0,
            rejected: 0,
            manager: &manager,
            operation: &second_id,
            generation: 1,
            size: initial_size,
            phase: 32,
            timestamp_ns: 100_000_000,
        };
        let decoded_before_successor = bob
            .list_remote_video_peers()
            .await
            .into_iter()
            .find(|stats| stats.peer_id == ALICE)
            .map_or(0, |stats| stats.frames_decoded);
        assert!(successor_frames.submit_next().unwrap());
        let _successor_frame = wait_remote_video(
            &bob,
            ALICE,
            160,
            90,
            decoded_before_successor.saturating_add(1),
            &mut successor_frames,
        )
        .await;

        // Late old callbacks stay attached to their original operation. Neither
        // its original ticket nor exact stop can revoke the current successor.
        assert!(!manager
            .submit(
                &first_id,
                late_ticket,
                AndroidRgbaLayout {
                    size: resized,
                    row_stride: 128 * 4,
                    pixel_stride: 4,
                    offset: 0,
                },
                &rgba(resized, 6),
                600_000_000,
            )
            .unwrap());
        manager.stop(&first_id);
        let current = manager.operation(&second_id).unwrap();
        assert!(manager.current(&current));
        assert_eq!(
            manager.status().operation_id.as_deref(),
            Some(second_id.as_str())
        );
        cleanup_operation(&manager, &second_id, &mut stopped).await;
        alice.leave_room().await.unwrap();
        bob.leave_room().await.unwrap();
    }
}
