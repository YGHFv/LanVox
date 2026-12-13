// The successful-selection cases use the exact manager coordinator and its
// original portal/media owners. They remain ignored until the packaged native
// helper, private bus and owned Xvfb runner are present.
#[test]
#[ignore = "actual packaged helper/config, owned private provider/bus/Xvfb, root-owned test executable required"]
fn private_x11_original_manager_success_stop() {
    use crate::linux_child_lifetime::LinuxScreenShareManager;
    use crate::linux_child_lifetime::{production_qualification_install, Cause, CleanupReceipt};
    use crate::linux_portal_parent::combined_fixture::TestParentOwner;
    use crate::linux_portal_parent::ReleaseOutcome;
    use crate::linux_portal_session::{child, CustodyState, EndReason};
    use gtk::prelude::*;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    assert_eq!(std::env::var("CI").unwrap(), "true");
    let case = std::env::var("LANVOX_P1_CASE").unwrap();
    assert!(matches!(
        case.as_str(),
        "before-first-frame" | "after-first-idr"
    ));
    let local_stream_active = |engine: &lanvox_core::LanVoxEngine| {
        let snapshot = engine.snapshot();
        let endpoint = snapshot
            .local_endpoint
            .as_ref()
            .expect("actual local endpoint");
        snapshot
            .room_state
            .members
            .get(&endpoint.peer_id)
            .expect("actual local room member")
            .active_stream
            .is_some()
    };
    TestParentOwner::assert_confinement();

    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::<tauri::Wry>::default()
        .any_thread()
        .build(context)
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(
        &app,
        "linux-manager-success",
        tauri::WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .title("LanVox manager success qualification")
    .inner_size(256.0, 128.0)
    .build()
    .unwrap();
    let native = window.gtk_window().unwrap();
    native.show_all();
    let mapped = Instant::now() + Duration::from_secs(3);
    while !native.is_mapped() || native.window().is_none() {
        assert!(Instant::now() < mapped, "actual Wry GTK mapping deadline");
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
    let expected_parent = format!("x11:{xid:x}");
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let application = app.handle().clone();
    let case_marker = case.clone();
    let worker = std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                // Keep this below the installed source's 30-second lifetime;
                // the coordinator still needs to receive the stop counters and
                // verify its owned source wait/EOF before that source deadline.
                let receipt = tokio::time::timeout(Duration::from_secs(24), async move {
                    let deadline = Instant::now() + Duration::from_secs(24);
                assert_eq!(child::admitted_sessions(), 0);
                let evidence = production_qualification_install();
                let channel = raw_stream_support::factory_channel();
                production_positive_support::send(&channel, 1, [0; 32]);
                let payload = production_positive_support::receive(&channel, 2).await;
                let source = u32::from_be_bytes(payload[..4].try_into().unwrap());
                let port = u32::from_be_bytes(payload[4..8].try_into().unwrap());
                assert!((1..=i32::MAX as u32).contains(&source));
                assert!(port != 0 && port != u32::MAX && port != source);
                assert_eq!(&payload[8..], &[0; 24]);
                let endpoint: std::os::fd::OwnedFd = UnixStream::connect(
                    PathBuf::from(std::env::var_os("LANVOX_STREAM_SOURCE_RUNTIME").unwrap())
                        .join("lanvox-p1-fixture"),
                )
                .unwrap()
                .into();
                let fake = FakePortal::start_with_native_source(
                    &address,
                    expected_parent,
                    source,
                    endpoint,
                )
                .await;
                let screen = Arc::new(Mutex::new(crate::ScreenShareManager::default()));
                let engine = original_manager_qualification::engine().await;
                let binding_deadline = Instant::now() + Duration::from_secs(3);
                while engine.try_native_screen_share_binding().is_none() {
                    assert!(Instant::now() < binding_deadline, "original manager binding deadline");
                    tokio::task::yield_now().await;
                }
                let manager = LinuxScreenShareManager::new(engine.clone(), screen.clone());
                let first = manager.qualification_reserve(window.clone()).unwrap();
                assert_eq!(first.phase, "preparing");
                assert!(!first.can_start);
                let instance = first.instance_id.clone();
                let operation = first.operation_id.clone().expect("manager operation");
                assert!(manager.qualification_reserve(window.clone()).is_err());

                let observation = loop {
                    assert!(Instant::now() < deadline, "original manager observation deadline");
                    if let Some(observed) = manager.qualification_observe(&instance, &operation) {
                        let probe = evidence.snapshot();
                        if observed.child().is_some() && probe.helper > 1 {
                            let (observed_instance, observed_operation) = observed.labels();
                            assert_eq!(observed_instance, instance);
                            assert_eq!(observed_operation.to_string(), operation);
                            let mut bind = [0; 32];
                            bind[..4].copy_from_slice(&probe.helper.to_be_bytes());
                            bind[4..8].copy_from_slice(&std::process::id().to_be_bytes());
                            bind[8..16].copy_from_slice(&probe.operation.to_be_bytes());
                            bind[16..24].copy_from_slice(&probe.epoch.to_be_bytes());
                            production_positive_support::send(&channel, 3, bind);
                            let link = production_positive_support::receive(&channel, 4).await;
                            assert!(link[..16].chunks_exact(4).all(|id| {
                                let id = u32::from_be_bytes(id.try_into().unwrap());
                                id != 0 && id != u32::MAX
                            }));
                            assert_eq!(&link[16..], &[0; 16]);
                            break observed;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                };
                assert!(manager
                    .qualification_observe("foreign-instance", &operation)
                    .is_none());
                assert!(manager
                    .qualification_observe(&instance, "999999999")
                    .is_none());
                let child_observation = observation.child().expect("original child observer");
                let custody = observation.custody();
                let mut cleanup = observation.cleanup();
                let ready_deadline = (Instant::now() + Duration::from_secs(7)).min(deadline);
                let mut missing_pong_logged = false;
                loop {
                    assert!(
                        Instant::now() < ready_deadline,
                        "original helper Ready/Pong/Link deadline"
                    );
                    let probe = evidence.snapshot();
                    assert!(probe.helper > 1);
                    assert_eq!(probe.ready, 1);
                    if probe.pong == 0 && !missing_pong_logged {
                        missing_pong_logged = true;
                        let manager_state = manager.qualification_snapshot();
                        let child_state = child_observation.snapshot();
                        let custody_state = custody.snapshot();
                        let cleanup_state = cleanup.snapshot();
                        let media_state = observation.media();
                        eprintln!(
                            "manager-success-no-pong-observation:probe={probe:?};manager={manager_state:?};child={child_state:?};custody={custody_state:?};cleanup={cleanup_state:?};media_progress={};media_stage={};publication_confirmed={};publication_failed={};media_panicked={};encoder_join={:?};forwarder_join={:?};encoded_frames={:?};keyframes_sent={:?};telemetry_active={:?};preview_valid={:?};capture_cleanup_confirmed={:?}",
                            media_state.progress,
                            media_state.stage,
                            media_state.publication_confirmed,
                            media_state.publication_failed,
                            media_state.panicked,
                            media_state.encoder_join,
                            media_state.forwarder_join,
                            media_state.encoded_frames,
                            media_state.keyframes_sent,
                            media_state.telemetry_active,
                            media_state.preview_valid,
                            media_state.capture_cleanup_confirmed,
                        );
                    }
                    if probe.pong == 0 {
                        assert_eq!(
                            child_observation.snapshot(),
                            crate::linux_child_lifetime::State::Running
                        );
                        assert_eq!(custody.snapshot(), CustodyState::Pending);
                        tokio::time::sleep(Duration::from_millis(3)).await;
                        continue;
                    }
                    assert!(probe.pong >= 1);
                    assert_eq!(child_observation.snapshot(), crate::linux_child_lifetime::State::Running);
                    assert_eq!(custody.snapshot(), CustodyState::Pending);
                    let media = observation.media();
                    if case == "before-first-frame" {
                        if media.progress == 1 && probe.submitted == 0 && probe.chunk == 0 && probe.empty >= 1 {
                            break;
                        }
                    } else if media.progress == 2 && probe.submitted >= 1 && probe.chunk >= 3 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(3)).await;
                }
                let before = evidence.snapshot();
                let media = observation.media();
                assert_eq!(media.progress, if case == "before-first-frame" { 1 } else { 2 });
                let installed_screen = manager
                    .qualification_screen_observe(&observation)
                    .expect("same manager screen observation");
                assert!(installed_screen.reservation_held);
                assert!(installed_screen.session_present);
                assert!(installed_screen.encoder_installed, "original encoder worker installed");
                assert!(installed_screen.forwarder_installed, "original video forwarder installed");
                if case == "before-first-frame" {
                    assert_eq!((before.chunk, before.submitted), (0, 0));
                    assert!(before.empty >= 1);
                    assert!(!local_stream_active(&engine));
                } else {
                    assert!(before.chunk >= 3 && before.submitted >= 1);
                    assert!(local_stream_active(&engine));
                }
                assert_eq!(fake.observed.opens.load(std::sync::atomic::Ordering::SeqCst), 1);
                assert_eq!(fake.observed.calls.load(std::sync::atomic::Ordering::SeqCst), 3);
                assert_eq!(
                    fake.observed.actual_parent.lock().unwrap().as_deref(),
                    Some(fake.observed.expected_parent.as_str())
                );
                production_positive_support::send(&channel, 7, [0; 32]);
                assert_eq!(production_positive_support::receive(&channel, 8).await, [0; 32]);
                assert_eq!(child_observation.snapshot(), crate::linux_child_lifetime::State::Running);
                assert_eq!(custody.snapshot(), CustodyState::Pending);
                assert!(cleanup.snapshot().is_none());
                let after_disarm = evidence.snapshot();
                let after_disarm_media = observation.media();
                assert_eq!(after_disarm_media.progress, if case == "before-first-frame" { 1 } else { 2 });
                if case == "before-first-frame" {
                    assert_eq!((after_disarm.chunk, after_disarm.submitted), (0, 0));
                    assert!(after_disarm.empty >= 1);
                    assert!(!local_stream_active(&engine));
                } else {
                    assert!(after_disarm.chunk >= 3 && after_disarm.submitted >= 1);
                    assert!(local_stream_active(&engine));
                }
                let stopping = manager.stop(&instance, &operation).unwrap();
                assert_eq!(stopping.phase, "stopping");
                assert!(manager.stop("foreign-instance", &operation).is_err());
                assert!(manager.stop(&instance, "999999999").is_err());

                tokio::time::timeout(Duration::from_secs(4), fake.observed.entered.notified())
                    .await
                    .expect("actual portal Close hold deadline");
                let held = manager.qualification_snapshot();
                assert_eq!(held.phase, "stopping");
                assert_eq!(held.cleanup, "pending");
                assert_eq!(held.operation_id.as_deref(), Some(operation.as_str()));
                let held_screen = manager
                    .qualification_screen_observe(&observation)
                    .expect("exact manager reservation while portal Close is held");
                assert!(held_screen.reservation_held);
                assert!(cleanup.snapshot().is_none());
                assert_eq!(custody.snapshot(), CustodyState::Pending);
                assert!(manager.qualification_reserve(window.clone()).is_err());
                let still_held = manager.qualification_snapshot();
                assert_eq!(still_held.operation_id.as_deref(), Some(operation.as_str()));
                assert_eq!(still_held.phase, "stopping");
                assert!(manager
                    .qualification_screen_observe(&observation)
                    .expect("original operation retains reservation after rejected successor")
                    .reservation_held);
                let mut child_wait = child_observation.clone();
                let child_finished = tokio::time::timeout(Duration::from_secs(4), child_wait.finished())
                .await
                .expect("actual original child wait/finalizer deadline");
                let crate::linux_child_lifetime::State::Finished { child, cleanup: finalizer } = child_finished else {
                    panic!("original child wait/finalizer missing");
                };
                assert!(child.spawned && child.reaped() && child.wait_error.is_none());
                assert!(matches!(
                    child.cause,
                    Cause::StopRequested | Cause::AuthorityRevoked | Cause::Exited
                ));
                assert_eq!(finalizer, CleanupReceipt::ReturnedOk);
                let expected_child_state = crate::linux_child_lifetime::State::Finished {
                    child,
                    cleanup: finalizer,
                };
                let media_deadline = (Instant::now() + Duration::from_secs(6)).min(deadline);
                let media = loop {
                    assert!(Instant::now() < media_deadline, "original media retirement deadline");
                    let media = observation.media();
                    if media.stage == "confirmed-session" {
                        break media;
                    }
                    tokio::time::sleep(Duration::from_millis(3)).await;
                };
                assert!(media.publication_confirmed);
                assert!(!media.publication_failed && !media.panicked);
                assert_eq!(media.encoder_join, Some("returned"));
                assert!(matches!(media.forwarder_join, Some("returned" | "cancelled")));
                assert_eq!(media.telemetry_active, Some(false));
                assert_eq!(media.preview_valid, Some(false));
                assert_eq!(media.capture_cleanup_confirmed, Some(false));
                let retired_screen = manager
                    .qualification_screen_observe(&observation)
                    .expect("screen projection retained during portal cleanup");
                assert!(retired_screen.reservation_held);
                assert!(!retired_screen.session_present);
                assert!(!retired_screen.capture_cleanup_confirmed);
                assert!(!local_stream_active(&engine));
                assert_eq!(manager.qualification_snapshot().cleanup, "pending");
                fake.observed.release.send_replace(true);
                let receipt = tokio::time::timeout(Duration::from_secs(5), cleanup.wait())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(receipt.child, Some(expected_child_state));
                let actual = receipt.cleanup.expect("original async portal cleanup");
                assert_eq!(actual.reason, EndReason::Cancelled);
                assert_eq!(actual.parent, ReleaseOutcome::Released);
                combined_cleanup(actual, EndReason::Cancelled, &fake);
                assert_eq!(custody.snapshot(), CustodyState::Completed);
                assert_eq!(child::admitted_sessions(), 0);

                let final_status = loop {
                    assert!(Instant::now() < deadline, "manager confirmation deadline");
                    let status = manager.qualification_snapshot();
                    if status.cleanup == "confirmed" {
                        break status;
                    }
                    tokio::time::sleep(Duration::from_millis(3)).await;
                };
                assert_eq!(final_status.phase, "stopped");
                assert_eq!(final_status.publication, "none");
                assert_eq!(final_status.reason, Some("user_stopped"));
                assert!(!final_status.can_start);
                production_positive_support::send(&channel, 5, [0; 32]);
                let stopped = production_positive_support::receive(&channel, 6).await;
                let value = |at| u64::from_be_bytes(stopped[at..at + 8].try_into().unwrap());
                let source_dequeued = value(0);
                let source_queued = value(8);
                let source_errors = value(16);
                let source_filled = value(24);
                assert_eq!(source_dequeued, source_queued);
                assert_eq!(source_errors, 0);
                if case == "before-first-frame" {
                    assert_eq!(source_filled, 0);
                    assert_eq!((source_dequeued, source_queued), (0, 0));
                } else {
                    assert!(source_filled >= 1);
                }
                fake.close().await;
                let final_probe = evidence.snapshot();
                if case == "before-first-frame" {
                    assert_eq!((final_probe.chunk, final_probe.submitted), (0, 0));
                    assert!(final_probe.empty >= 1);
                } else {
                    assert!(final_probe.chunk >= 3 && final_probe.submitted >= 1);
                }
                let media = observation.media();
                let encoded = media.encoded_frames.unwrap_or(0);
                let keyframes = media.keyframes_sent.unwrap_or(0);
                if case == "before-first-frame" {
                    assert_eq!((encoded, keyframes), (0, 0));
                } else {
                    assert!(encoded >= 1 && keyframes >= 1);
                }
                engine.leave_room().await.unwrap();
                format!(
                    "manager-success-receipt:{{\"schema\":1,\"case\":\"{}\",\"manager_instance\":\"{}\",\"manager_operation\":\"{}\",\"manager_revision\":\"{}\",\"capture_operation\":\"{}\",\"capture_epoch\":\"{}\",\"helper_pid\":{},\"ready\":{},\"pong\":{},\"empty\":{},\"chunk\":{},\"submitted\":{},\"source_filled\":{},\"source_dequeued\":{},\"source_queued\":{},\"source_errors\":{},\"encoded_frames\":{},\"keyframes_sent\":{},\"portal_child_wait\":true,\"portal_finalizer\":true,\"portal_async_cleanup\":true,\"encoder_join\":\"{}\",\"forwarder_join\":\"{}\",\"publication_retired\":true,\"manager_confirmed\":true}}",
                    case,
                    instance,
                    operation,
                    final_status.sequence,
                    final_probe.operation,
                    final_probe.epoch,
                    final_probe.helper,
                    final_probe.ready,
                    final_probe.pong,
                    final_probe.empty,
                    final_probe.chunk,
                    final_probe.submitted,
                    source_filled,
                    source_dequeued,
                    source_queued,
                    source_errors,
                    encoded,
                    keyframes,
                    media.encoder_join.unwrap(),
                    media.forwarder_join.unwrap(),
                )
                })
                .await
                .expect("manager-success aggregate source deadline");
                receipt
            })
        }));
        application.exit(if result.is_ok() { 0 } else { 1 });
        result
    });
    let status = app.run_return(|_, _| {});
    let result = worker
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
    assert_eq!(status, if result.is_ok() { 0 } else { 1 });
    match result {
        Ok(receipt) => {
            println!();
            println!("{receipt}");
            println!("manager-success-case-complete:{case_marker}");
        }
        Err(error) => std::panic::resume_unwind(error),
    }
}
