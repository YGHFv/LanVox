// Included in the original request tests; --manager-cancel selects this exact
// ignored qualification. No synthetic parent/cleanup port is used.
mod original_manager_qualification {
    use super::*;
    use lanvox_net::{
        adapters::StdUdpDatagramSocket, AsyncDatagramSocket, LocalEndpoint, NetError,
        NetworkAdapter, PeerNodeInfo, PeerTopologyEvent, TunnelPrivilegeMode,
    };
    use lanvox_proto::{NetworkMode, RoomTicket};
    use std::net::{Ipv4Addr, SocketAddr};
    struct LocalNetwork {
        events: tokio::sync::broadcast::Sender<PeerTopologyEvent>,
    }
    #[async_trait::async_trait]
    impl NetworkAdapter for LocalNetwork {
        fn mode(&self) -> NetworkMode {
            NetworkMode::Tailscale
        }
        async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
            Ok(LocalEndpoint {
                peer_id: "linux-manager-qualification".into(),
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
            self.events.subscribe()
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
    pub(super) async fn engine() -> Arc<lanvox_core::LanVoxEngine> {
        let engine = Arc::new(lanvox_core::LanVoxEngine::new(
            Arc::new(LocalNetwork {
                events: tokio::sync::broadcast::channel(16).0,
            }),
            Default::default(),
        ));
        engine
            .join_room(&RoomTicket::generate(
                NetworkMode::Tailscale,
                "Linux manager qualification",
            ))
            .await
            .unwrap();
        let identity = lanvox_transport::QuicIdentity::generate().unwrap();
        let peer = lanvox_transport::QuicIdentity::generate().unwrap();
        engine
            .start_voice_session(
                &identity,
                vec![lanvox_core::TrustedVoicePeer {
                    peer_id: "unused-linux-manager-peer".into(),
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
}

#[test]
#[ignore = "actual root-owned helper/config, private bus/Xvfb, Wry and 46bf34e confinement repair required"]
fn private_x11_original_manager_pending_picker_cancel() {
    use crate::linux_child_lifetime::LinuxScreenShareManager;
    use crate::linux_portal_parent::combined_fixture::TestParentOwner;
    use gtk::prelude::*;
    use std::time::Instant;
    assert_eq!(std::env::var("CI").unwrap(), "true");
    // Requires the already-pushed GTK repair: only Wry creates Application.
    TestParentOwner::assert_confinement();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::<tauri::Wry>::default()
        .any_thread()
        .build(context)
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(
        &app,
        "linux-manager-qualification",
        tauri::WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .build()
    .unwrap();
    let native = window.gtk_window().unwrap();
    native.show_all();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !native.is_mapped() || native.window().is_none() {
        assert!(Instant::now() < deadline, "original Wry mapping deadline");
        gtk::glib::MainContext::default().iteration(false);
        std::thread::yield_now();
    }
    let xid = native
        .window()
        .unwrap()
        .downcast::<gdkx11::X11Window>()
        .unwrap()
        .xid();
    assert_ne!(xid, 0);
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let application = app.handle().clone();
    let worker = std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                tokio::time::timeout(Duration::from_secs(25), async move {
                    let engine = original_manager_qualification::engine().await;
                    let screen = Arc::new(Mutex::new(crate::ScreenShareManager::default()));
                    let manager = LinuxScreenShareManager::new(engine.clone(), screen.clone());
                    let fake = FakePortal::start_with_parent(
                        &address,
                        Behavior {
                            // The ScreenCast picker is presented by Start, after a
                            // successful CreateSession and SelectSources response.
                            hold: Some("Start"),
                            deny: Some(("Start", 1)),
                            ..Default::default()
                        },
                        format!("x11:{xid:x}"),
                    )
                    .await;
                    let binding_deadline = Instant::now() + Duration::from_secs(3);
                    while engine.try_native_screen_share_binding().is_none() {
                        assert!(Instant::now() < binding_deadline);
                        tokio::task::yield_now().await;
                    }
                    let first = manager.qualification_reserve(window.clone()).unwrap();
                    assert_eq!(first.phase, "preparing");
                    assert_eq!(first.cleanup, "pending");
                    assert!(!first.can_start);
                    assert_eq!(first.publication, "none");
                    assert!(
                        manager.qualification_reserve(window).is_err(),
                        "duplicate cannot replace original"
                    );
                    let operation = first.operation_id.as_ref().unwrap();
                    let entered = Instant::now() + Duration::from_secs(5);
                    while fake.observed.held_call.lock().unwrap().is_none() {
                        assert!(
                            Instant::now() < entered,
                            "original ScreenCast picker dispatch"
                        );
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    let held_call = fake.observed.held_call.lock().unwrap().clone().unwrap();
                    assert_eq!(
                        held_call.header().member().unwrap().as_str(),
                        "Start",
                        "picker is pending only after original ScreenCast Start dispatch"
                    );
                    assert_eq!(
                        fake.observed.calls.load(Ordering::SeqCst),
                        3,
                        "CreateSession and SelectSources succeeded before the held picker request"
                    );
                    let waiting_format = Instant::now() + Duration::from_secs(3);
                    let pending = loop {
                        let status = manager.qualification_snapshot();
                        if status.phase == "waiting_format" {
                            break status;
                        }
                        assert!(
                            Instant::now() < waiting_format,
                            "held picker remains attached to the original manager before format"
                        );
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    };
                    assert_eq!(pending.instance_id, first.instance_id);
                    assert_eq!(pending.operation_id.as_deref(), Some(operation.as_str()));
                    assert_eq!(pending.cleanup, "pending");
                    assert_eq!(pending.publication, "none");
                    assert!(!pending.can_start);
                    let stopped = manager.stop(&first.instance_id, operation).unwrap();
                    assert_eq!(stopped.phase, "stopping");
                    assert_eq!(stopped.cleanup, "pending");
                    assert!(screen.lock().unwrap().linux_operation.is_some());
                    assert!(manager.stop("foreign-instance", operation).is_err());
                    // A real typed denial settles the held original method; neither
                    // cancelling nor joining a local task manufactures remote absence.
                    fake.observed.release.send_replace(true);
                    let until = Instant::now() + Duration::from_secs(10);
                    loop {
                        let status = manager.qualification_snapshot();
                        assert_ne!(
                            status.phase, "blocked",
                            "original cleanup remained unconfirmed"
                        );
                        if status.cleanup == "confirmed" {
                            assert_eq!(status.phase, "stopped");
                            assert_eq!(status.publication, "none");
                            break;
                        }
                        assert!(Instant::now() < until, "original manager cleanup deadline");
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    {
                        let share = screen.lock().unwrap();
                        assert!(share.linux_operation.is_none());
                        assert!(share.session.is_none());
                    }
                    assert_eq!(
                        fake.observed.opens.load(Ordering::SeqCst),
                        0,
                        "no remote/helper import on genuine denied picker"
                    );
                    fake.close().await;
                    engine.leave_room().await.unwrap();
                })
                .await
                .expect("original coordinator qualification bound");
            });
        }));
        application.exit(if result.is_ok() { 0 } else { 1 });
        result
    });
    let status = app.run_return(|_, _| {});
    if let Err(error) = worker.join().unwrap() {
        std::panic::resume_unwind(error);
    }
    assert_eq!(status, 0);
    drop(app);
    println!("\nmanager-cancel-case-complete:pending-picker-cancel");
}
