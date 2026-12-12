// Included only inside original linux_portal_request::tests under cfg(test,
// native-frame-fixture). Actual Wry window and original production constructor.
mod production_positive_support {
    use super::*;
    use std::os::fd::OwnedFd;
    use std::time::Instant;

    pub(super) fn packet(kind: u16, payload: [u8; 32]) -> [u8; 64] {
        let mut bytes = [0; 64];
        bytes[..4].copy_from_slice(b"LVPQ");
        bytes[4..6].copy_from_slice(&1u16.to_be_bytes());
        bytes[6..8].copy_from_slice(&kind.to_be_bytes());
        // Fixture-source coordination only; NEVER production capture labels.
        bytes[8..16].copy_from_slice(&7u64.to_be_bytes());
        bytes[16..24].copy_from_slice(&11u64.to_be_bytes());
        bytes[32..].copy_from_slice(&payload);
        bytes
    }
    pub(super) fn send(channel: &OwnedFd, kind: u16, payload: [u8; 32]) {
        crate::linux_fixed_control::send_record(channel, &packet(kind, payload)).unwrap();
    }
    pub(super) async fn receive(channel: &OwnedFd, kind: u16) -> [u8; 32] {
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            assert!(
                Instant::now() < end,
                "original source coordination deadline"
            );
            if let Some(bytes) = crate::linux_fixed_control::try_receive::<64>(channel).unwrap() {
                let payload: [u8; 32] = bytes[32..].try_into().unwrap();
                assert_eq!(bytes, packet(kind, payload));
                return payload;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    pub(super) fn frame(sample: &lanvox_video::CaptureSample, gate: &lanvox_video::CaptureGate) {
        sample.frame.validate().unwrap();
        assert_eq!((sample.frame.width, sample.frame.height), (256, 128));
        assert_eq!(sample.frame.rgba.len(), 131_072);
        assert!(gate.is_current(sample.stamp.as_ref().expect("actual original raw stamp")));
        let n = sample.frame.rgba[2];
        for y in 0..128usize {
            for x in 0..256usize {
                let at = (y * 256 + x) * 4;
                assert_eq!(
                    sample.frame.rgba[at..at + 4],
                    [
                        (x as u8)
                            .wrapping_add(y as u8)
                            .wrapping_add(n.wrapping_mul(3)),
                        y as u8 ^ n,
                        (x as u8).wrapping_add(n),
                        255,
                    ]
                );
            }
        }
    }
}

#[test]
#[ignore = "actual packaged helper/config, owned private provider/bus/Xvfb, root-owned test executable required"]
fn private_x11_parent_portal_production_positive() {
    use crate::linux_child_lifetime::production_qualification_install;
    use crate::linux_child_lifetime::{Cause, CleanupReceipt, State as ActualChild};
    use crate::linux_portal_parent::combined_fixture::TestParentOwner;
    use crate::linux_portal_parent::ReleaseOutcome;
    use crate::linux_portal_session::{child, CustodyState, EndReason};
    use gtk::prelude::*;
    use lanvox_video::{CapturePoll, FrameCapturer};
    use production_positive_support as wire;
    use std::os::fd::OwnedFd;
    use std::time::Instant;

    assert_eq!(std::env::var("CI").unwrap(), "true");
    let case = std::env::var("LANVOX_P1_CASE").unwrap();
    assert!(matches!(
        case.as_str(),
        "static12s" | "bgrx256x128" | "rgbx256x128"
    ));
    // Reuse original confinement checks BEFORE GTK/service/native connections.
    // This creates no substitute parent lease: prepare_window below gets Wry.
    TestParentOwner::assert_confinement();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::<tauri::Wry>::default()
        .any_thread()
        .build(context)
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(
        &app,
        "production-qualification",
        tauri::WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .title("LanVox actual production qualification")
    .inner_size(256.0, 128.0)
    .build()
    .unwrap();
    let native_window = window.gtk_window().unwrap();
    native_window.show_all();
    let until = Instant::now() + Duration::from_secs(3);
    while !native_window.is_mapped() || native_window.window().is_none() {
        assert!(Instant::now() < until, "actual Wry GTK mapping deadline");
        gtk::glib::MainContext::default().iteration(false);
        std::thread::yield_now();
    }
    let xid = native_window
        .window()
        .unwrap()
        .downcast::<gdkx11::X11Window>()
        .unwrap()
        .xid();
    assert_ne!(xid, 0);
    let expected_parent = format!("x11:{xid:x}");
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let application = app.handle().clone();
    let worker = std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let whole = Instant::now() + Duration::from_secs(28);
                assert_eq!(child::admitted_sessions(), 0);
                let evidence = production_qualification_install();
                let (prepared, mut capturer, gate) = crate::linux_child_lifetime::prepare_production_window(window).unwrap();
                let closes = Arc::new(AtomicUsize::new(0));
                let seen_closes = closes.clone();
                gate.install_observer(Arc::new(move |event| {
                    if matches!(event, lanvox_video::CaptureEvent::Closed(_)) {
                        seen_closes.fetch_add(1, Ordering::SeqCst);
                    }
                })).unwrap();
                let channel = raw_stream_support::factory_channel();
                wire::send(&channel, 1, [0; 32]);
                let payload = wire::receive(&channel, 2).await;
                let source = u32::from_be_bytes(payload[..4].try_into().unwrap());
                let port = u32::from_be_bytes(payload[4..8].try_into().unwrap());
                assert!((1..=i32::MAX as u32).contains(&source));
                assert!(port != 0 && port != u32::MAX && port != source);
                assert_eq!(&payload[8..], &[0; 24]);
                let endpoint: OwnedFd = std::os::unix::net::UnixStream::connect(
                    PathBuf::from(std::env::var_os("LANVOX_STREAM_SOURCE_RUNTIME").unwrap()).join("lanvox-p1-fixture"),
                ).unwrap().into();
                let fake = FakePortal::start_with_native_source(&address, expected_parent, source, endpoint).await;
                let operation = prepared.start().unwrap();
                let custody = operation.qualification_custody();
                let mut cleanup = operation.observe_cleanup();
                let mut child = loop {
                    assert!(Instant::now() < whole);
                    let observed = evidence.snapshot();
                    if let Some(child) = operation.qualification_child() {
                        if observed.helper != 0 {
                            let mut bind = [0; 32];
                            bind[..4].copy_from_slice(&observed.helper.to_be_bytes());
                            bind[4..8].copy_from_slice(&std::process::id().to_be_bytes());
                            bind[8..16].copy_from_slice(&observed.operation.to_be_bytes());
                            bind[16..24].copy_from_slice(&observed.epoch.to_be_bytes());
                            wire::send(&channel, 3, bind);
                            break child;
                        }
                    }
                    assert!(cleanup.snapshot().is_none());
                    tokio::time::sleep(Duration::from_millis(1)).await;
                };
                let link = wire::receive(&channel, 4).await;
                assert!(link[..16].chunks_exact(4).all(|id| {
                    let id = u32::from_be_bytes(id.try_into().unwrap()); id != 0 && id != u32::MAX
                }));
                assert_eq!(&link[16..], &[0; 16]);
                let mut captures = 0u64;
                let mut previous_sample: Option<(u64, u8)> = None;
                loop {
                    assert!(Instant::now() < whole, "positive case original total budget");
                    assert_eq!(child.snapshot(), ActualChild::Running);
                    assert_eq!(custody.snapshot(), CustodyState::Pending);
                    assert!(cleanup.snapshot().is_none());
                    match capturer.poll_capture().unwrap() {
                        CapturePoll::Pending => {},
                        CapturePoll::Ready(sample) => {
                            assert_ne!(case, "static12s");
                            wire::frame(&sample, &gate);
                            let ordinal_byte = sample.frame.rgba[2];
                            if let Some((timestamp, ordinal)) = previous_sample {
                                assert!(sample.frame.timestamp_us > timestamp);
                                assert_ne!(ordinal_byte, ordinal);
                            }
                            previous_sample = Some((sample.frame.timestamp_us, ordinal_byte));
                            captures += 1;
                        }
                    }
                    let actual = evidence.snapshot();
                    if case == "static12s" {
                        assert_eq!((actual.chunk, actual.submitted, captures), (0, 0, 0));
                        if actual.elapsed_since_ready_ms >= 12_000 {
                            assert_eq!(actual.ready, 1);
                            assert!(actual.pong >= 10 && actual.empty >= 30);
                            break;
                        }
                    } else if captures >= 2 {
                        assert_eq!(actual.ready, 1);
                        assert!(actual.submitted >= 2 && actual.chunk >= 6);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                let final_probe = evidence.snapshot();
                // Explicit source-owned terminal barrier BEFORE revocation:
                // normal helper input removal may now follow actual kill/wait.
                wire::send(&channel, 7, [0; 32]);
                assert_eq!(wire::receive(&channel, 8).await, [0; 32]);
                // Source disarm ACK does not prove continued parent liveness.
                // Recheck the actual original operation after that await.
                assert_eq!(child.snapshot(), ActualChild::Running);
                assert_eq!(custody.snapshot(), CustodyState::Pending);
                assert!(cleanup.snapshot().is_none());
                assert!(gate.terminal_reason().is_none());
                operation.cancel();
                assert!(capturer.poll_capture().is_err(), "original raw authority revoked synchronously");
                fake.observed.release.send_replace(true);
                let receipt = tokio::time::timeout(Duration::from_secs(5), cleanup.wait()).await.unwrap().unwrap();
                let final_child = child.finished().await;
                let ActualChild::Finished { child: waited, cleanup: finalized } = final_child else { panic!("actual original child wait/finalizer missing") };
                assert!(waited.spawned && waited.reaped() && waited.wait_error.is_none());
                assert!(matches!(waited.cause, Cause::StopRequested | Cause::AuthorityRevoked | Cause::Exited));
                assert_eq!(finalized, CleanupReceipt::ReturnedOk);
                assert_eq!(receipt.child, Some(final_child));
                let actual = receipt.cleanup.expect("actual original Session async cleanup");
                assert_eq!(actual.reason, EndReason::Cancelled);
                assert_eq!(actual.parent, ReleaseOutcome::Released);
                combined_cleanup(actual, EndReason::Cancelled, &fake);
                assert_eq!(custody.snapshot(), CustodyState::Completed);
                assert_eq!(operation.original_cleanup_status(),
                    crate::linux_portal_session::OriginalCleanupStatus::OriginalLifecycleComplete,
                    "same actual operation must consume its own sealed lifecycle evidence");
                assert_eq!(child::admitted_sessions(), 0);
                assert!(closes.load(Ordering::SeqCst) >= 1);
                // Only now stop the independently owned provider and require its wait.
                wire::send(&channel, 5, [0; 32]);
                let stopped = wire::receive(&channel, 6).await;
                let value = |at| u64::from_be_bytes(stopped[at..at + 8].try_into().unwrap());
                assert_eq!(value(0), value(8));
                assert_eq!(value(16), 0);
                if case == "static12s" { assert_eq!(value(24), 0); } else { assert!(value(24) >= 2); }
                fake.close().await;
                println!(); // libtest's initial test-name prefix must end first
                println!("production-positive-receipt:case={case};op={};epoch={};helper={};ready={};pong={};empty={};chunks={};submitted={};captures={captures};ready_elapsed_ms={};actual_wait=true;async_cleanup=true", final_probe.operation, final_probe.epoch, final_probe.helper, final_probe.ready, final_probe.pong, final_probe.empty, final_probe.chunk, final_probe.submitted, final_probe.elapsed_since_ready_ms);
                println!("production-positive-case-complete:{case}");
            });
        }));
        application.exit(if result.is_ok() { 0 } else { 1 });
        result
    });
    let status = app.run_return(|_, _| {});
    assert_eq!(status, 0);
    if let Err(error) = worker.join().unwrap() {
        std::panic::resume_unwind(error);
    }
}
