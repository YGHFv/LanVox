// Independent cfg-test case; reuses original positive wire support.
#[test]
#[ignore = "actual packaged helper/config, owned private provider/bus/Xvfb, root-owned test executable required"]
fn private_x11_parent_portal_production_stop_contention() {
    use crate::linux_child_lifetime::{
        production_stop_contention_install, production_qualification_install,
    };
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
    assert_eq!(case, "stop-slot-contention");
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
                let fault = production_stop_contention_install(); // armed before any Credit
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
                loop {
                    assert!(Instant::now() < whole, "real partial-frame barrier budget");
                    assert_eq!(child.snapshot(), ActualChild::Running);
                    assert_eq!(custody.snapshot(), CustodyState::Pending);
                    assert!(cleanup.snapshot().is_none());
                    assert!(gate.terminal_reason().is_none());
                    assert!(matches!(capturer.poll_capture().unwrap(), CapturePoll::Pending));
                    assert_eq!(evidence.snapshot().submitted, 0);
                    let partial = fault.snapshot();
                    assert_eq!(partial.raw_accepted, 0);
                    if partial.held {
                        assert!(partial.request > 0 && partial.generation == 1);
                        assert_eq!(evidence.snapshot().ready, 1);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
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
                // The barrier is outside Slot; original ticket is still pending.
                let before = fault.snapshot();
                assert!(before.held && before.request > 0 && before.generation == 1);
                assert_eq!(before.raw_accepted, 0);
                let lock_before = fault.contention();
                assert!(lock_before.acquired && !lock_before.released && !lock_before.rescue);
                // Real user Stop: Shared.cancel revokes and wakes wait_remote.
                // Keep drive held: its cancelled borrow must not release holder.
                operation.cancel();
                assert!(gate.terminal_reason().is_some());
                assert!(capturer.poll_capture().is_err());
                let waited_before_release = loop {
                    assert!(Instant::now() < whole, "actual ChildFinished budget");
                    assert!(fault.snapshot().held);
                    let lock = fault.contention();
                    assert!(lock.acquired && !lock.released && !lock.rescue);
                    assert!(cleanup.snapshot().is_none());
                    assert_eq!(custody.snapshot(), CustodyState::Pending);
                    match child.snapshot() {
                        ActualChild::ChildFinished(receipt) => break receipt,
                        ActualChild::Running => {},
                        other => panic!("unexpected original wait state: {other:?}"),
                    }
                    tokio::time::timeout(Duration::from_secs(3), child.changed()).await.unwrap();
                };
                assert!(waited_before_release.spawned && waited_before_release.reaped());
                assert!(waited_before_release.exit.is_some() && waited_before_release.wait_error.is_none());
                assert!(matches!(waited_before_release.cause, Cause::StopRequested | Cause::AuthorityRevoked | Cause::Exited));
                let busy = fault.contention();
                // At the actual WouldBlock return, a late already-waited child
                // fails this case. No retry or pre-cancel Running substitution.
                assert_eq!((busy.busy, busy.busy_running, busy.busy_revoked), (1, 1, 1));
                assert_eq!((busy.poisoned, busy.binding_entered), (0, 0));
                assert_eq!(fault.snapshot().raw_accepted, 0);
                assert_eq!(evidence.snapshot().submitted, 0);
                assert!(fault.snapshot().held && !fault.contention().released);
                fault.release_after_actual_child_finished().await;
                let terminal_probe = evidence.snapshot();
                assert!(terminal_probe.chunk >= 1);
                assert_eq!(terminal_probe.submitted, 0);
                // The original Session.Close must be held after original finalizer.
                tokio::time::timeout(Duration::from_secs(3), fake.observed.entered.notified()).await.unwrap();
                assert!(cleanup.snapshot().is_none());
                assert_eq!(custody.snapshot(), CustodyState::Pending);
                assert_eq!(child::admitted_sessions(), 1);
                assert_eq!(fake.observed.session_closes.load(Ordering::Relaxed), 0);
                fake.observed.release.send_replace(true);
                let receipt = tokio::time::timeout(Duration::from_secs(5), cleanup.wait()).await.unwrap().unwrap();
                let final_child = child.finished().await;
                let ActualChild::Finished { child: waited, cleanup: finalized } = final_child else { panic!("actual original child wait/finalizer missing") };
                assert!(waited.spawned && waited.reaped() && waited.wait_error.is_none());
                assert!(matches!(waited.cause, Cause::StopRequested | Cause::AuthorityRevoked | Cause::Exited));
                assert_eq!(waited, waited_before_release);
                assert_eq!(finalized, CleanupReceipt::ReturnedOk);
                assert_eq!(receipt.child, Some(final_child));
                let actual = receipt.cleanup.expect("actual original Session async cleanup");
                assert_eq!(actual.reason, EndReason::Cancelled);
                assert_eq!(actual.parent, ReleaseOutcome::Released);
                combined_cleanup(actual, EndReason::Cancelled, &fake);
                assert_eq!(custody.snapshot(), CustodyState::Completed);
                assert_eq!(operation.original_cleanup_status(),
                    crate::linux_portal_session::OriginalCleanupStatus::OriginalLifecycleComplete,
                    "same failed operation must read its original finalized lifecycle evidence");
                assert_eq!(child::admitted_sessions(), 0);
                assert!(closes.load(Ordering::SeqCst) >= 1);
                let final_probe = evidence.snapshot();
                assert!(final_probe.chunk >= 1);
                assert_eq!(final_probe.submitted, 0);
                let final_fault = fault.snapshot();
                assert_eq!(final_fault.raw_accepted, 0);
                assert_eq!(final_fault.stop_attempts, 1);
                assert_eq!((final_fault.request, final_fault.generation), (before.request, before.generation));
                assert!(capturer.poll_capture().is_err());
                // Only now stop the independently owned provider and require its wait.
                wire::send(&channel, 5, [0; 32]);
                let stopped = wire::receive(&channel, 6).await;
                let value = |at| u64::from_be_bytes(stopped[at..at + 8].try_into().unwrap());
                assert_eq!(value(0), value(8));
                assert_eq!(value(16), 0);
                assert!(value(24) >= 1, "actual moving provider filled a frame");
                fake.close().await;
                let lock = fault.contention();
                assert!(lock.acquired && lock.released && !lock.rescue);
                assert_eq!((lock.busy, lock.busy_running, lock.busy_revoked), (1, 1, 1));
                assert_eq!((lock.poisoned, lock.binding_entered), (0, 0));
                println!(); // libtest's initial test-name prefix must end first
                println!("production-stop-contention-evidence:case={case};op={};epoch={};partial_request={};generation={};acquired=true;busy=1;busy_running=1;busy_revoked=1;poisoned=0;binding_entered=0;child_finished_before_release=true;released=true;holder_joined=true;rescue=false;reason=cancelled", final_probe.operation, final_probe.epoch, final_fault.request, final_fault.generation);
                println!("production-inflight-receipt:case={case};op={};epoch={};helper={};ready={};pong={};empty={};chunks={};submitted={};captures=0;partial_request={};generation={};raw_accepted={};stop_attempts={};revoked_while_held=true;ready_elapsed_ms={};actual_wait=true;async_cleanup=true", final_probe.operation, final_probe.epoch, final_probe.helper, final_probe.ready, final_probe.pong, final_probe.empty, final_probe.chunk, final_probe.submitted, final_fault.request, final_fault.generation, final_fault.raw_accepted, final_fault.stop_attempts, final_probe.elapsed_since_ready_ms);
                println!("production-inflight-case-complete:{case}");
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
