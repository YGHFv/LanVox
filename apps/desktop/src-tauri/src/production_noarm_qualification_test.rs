// Independent cfg-test case; reuses original positive wire support.
#[test]
#[ignore = "actual packaged helper/config, owned private provider/bus/Xvfb, root-owned test executable required"]
fn private_x11_parent_portal_native_noarm() {
    use crate::linux_child_lifetime::{Cause, CleanupReceipt, State as ActualChild};
    use crate::linux_portal_parent::combined_fixture::TestParentOwner;
    use crate::linux_portal_parent::ReleaseOutcome;
    use crate::linux_portal_session::{child, CustodyState, EndReason};
    use gtk::prelude::*;
    use production_positive_support as wire;
    use std::os::fd::OwnedFd;
    use std::time::Instant;

    assert_eq!(std::env::var("CI").unwrap(), "true");
    let case = std::env::var("LANVOX_P1_CASE").unwrap();
    assert_eq!(case, "native-no-arm3s");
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
                let prepared = child::noarm::prepare_window(window).unwrap();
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
                let operation = match prepared.start() { Ok(operation) => operation, Err(_retained) => panic!("runtime disappeared before original start") };
                let custody = operation.custody();
                let mut cleanup = operation.cleanup();
                let mut announced = None;
                let (probe_pid, mut child) = loop {
                    assert!(Instant::now() < whole);
                    announced = announced.or_else(|| operation.announced_child());
                    if let (Some(pid), Some(child)) = (announced, operation.child()) {
                        let mut bind = [0; 32];
                        bind[..4].copy_from_slice(&pid.to_be_bytes());
                        bind[4..8].copy_from_slice(&std::process::id().to_be_bytes());
                        bind[8..16].copy_from_slice(&7u64.to_be_bytes());
                        bind[16..24].copy_from_slice(&11u64.to_be_bytes());
                        wire::send(&channel, 3, bind);
                        break (pid, child);
                    }
                    assert!(cleanup.snapshot().is_none());
                    tokio::time::sleep(Duration::from_millis(1)).await;
                };
                let link = wire::receive(&channel, 4).await;
                assert!(link[..16].chunks_exact(4).all(|id| { let id = u32::from_be_bytes(id.try_into().unwrap()); id != 0 && id != u32::MAX }));
                assert_eq!(&link[16..], &[0; 16]);
                let mut ready = false;
                let summary = loop {
                    assert!(Instant::now() < whole);
                    assert_eq!(child.snapshot(), ActualChild::Running);
                    assert_eq!(custody.snapshot(), CustodyState::Pending);
                    assert!(cleanup.snapshot().is_none());
                    assert!(operation.is_current());
                    match operation.poll().unwrap() {
                        child::noarm::NoArmProgress::Pending => {},
                        child::noarm::NoArmProgress::Ready(node) => { assert!(!ready); assert_eq!(node, source); ready = true; },
                        child::noarm::NoArmProgress::Sample(summary) => { assert!(ready); break summary; },
                        child::noarm::NoArmProgress::Stopped => panic!("premature native Stop"),
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                };
                assert!(summary.elapsed_ns >= 3_000_000_000 && summary.steps >= 2);
                assert_eq!(summary.input, u32::from_be_bytes(link[4..8].try_into().unwrap()), "same independently linked actual native input node");
                assert!(summary.input != 0 && summary.input != source && summary.input != u32::MAX);
                wire::send(&channel, 7, [0; 32]);
                assert_eq!(wire::receive(&channel, 8).await, [0; 32]);
                // Source disarm is not proof of continued original liveness.
                assert_eq!(child.snapshot(), ActualChild::Running);
                assert_eq!(custody.snapshot(), CustodyState::Pending);
                assert!(cleanup.snapshot().is_none());
                assert!(operation.is_current());
                operation.stop_after_sample().unwrap();
                let stopped_until = Instant::now() + Duration::from_secs(2);
                loop {
                    assert!(Instant::now() < stopped_until);
                    match operation.poll().unwrap() {
                        child::noarm::NoArmProgress::Pending => {},
                        child::noarm::NoArmProgress::Stopped => break,
                        _ => panic!("duplicate native metadata/sample"),
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                // No Session.cancel manufactures this outcome: the probe exits0.
                let final_child = tokio::time::timeout(Duration::from_secs(5), child.finished()).await.unwrap();
                let ActualChild::Finished { child: waited, cleanup: finalized } = final_child else { panic!("actual original wait/finalizer missing") };
                assert!(waited.spawned && waited.reaped() && waited.wait_error.is_none());
                assert!(waited.exit.is_some_and(|exit| exit.success()));
                assert!(!waited.kill_attempted && waited.kill_error.is_none() && waited.kill_raw_error.is_none() && !waited.kill_succeeded);
                assert_eq!(waited.cause, Cause::Exited);
                assert_eq!(finalized, CleanupReceipt::ReturnedOk);
                operation.verify_eof_after_actual_wait().unwrap();
                tokio::time::timeout(Duration::from_secs(3), fake.observed.entered.notified()).await.unwrap();
                assert!(cleanup.snapshot().is_none());
                assert_eq!(custody.snapshot(), CustodyState::Pending);
                assert_eq!(child::admitted_sessions(), 1);
                assert_eq!(fake.observed.session_closes.load(Ordering::Relaxed), 0);
                fake.observed.release.send_replace(true);
                let receipt = tokio::time::timeout(Duration::from_secs(5), cleanup.wait()).await.unwrap().unwrap();
                assert_eq!(receipt.child, Some(final_child));
                let actual = receipt.cleanup.expect("actual original Session async cleanup");
                assert_eq!(actual.reason, EndReason::SupervisorFailed);
                assert_eq!(actual.parent, ReleaseOutcome::Released);
                combined_cleanup(actual, EndReason::SupervisorFailed, &fake);
                assert_eq!(custody.snapshot(), CustodyState::Completed);
                assert_eq!(operation.original_cleanup_status(), crate::linux_portal_session::OriginalCleanupStatus::OriginalLifecycleComplete);
                assert_eq!(child::admitted_sessions(), 0);
                wire::send(&channel, 5, [0; 32]);
                let stopped = wire::receive(&channel, 6).await;
                let value = |at| u64::from_be_bytes(stopped[at..at + 8].try_into().unwrap());
                assert_eq!(value(0), value(8)); assert_eq!(value(16), 0);
                assert!(value(24) >= 1, "independent linked provider actually filled a frame");
                fake.close().await;
                println!();
                println!("production-noarm-receipt:case={case};op=7;epoch=11;helper={probe_pid};input={};elapsed_ns={};steps={};dequeued=0;queued=0;copied=0;queue_errors=0;request=0;generation=1;held_close=true;actual_wait=true;async_cleanup=true", summary.input, summary.elapsed_ns, summary.steps);
                println!("production-noarm-case-complete:{case}");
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
