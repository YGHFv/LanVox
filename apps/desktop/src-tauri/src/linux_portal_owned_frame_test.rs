// Opt-in original paired-ingress qualification; requires the owned native runner.
// Reuses the original combined test support and owned Python source bridge.
#[cfg(feature = "native-frame-fixture")]
#[test]
#[ignore = "requires exact native-frame helper, paired actual raw ingress, private source, owned Xvfb/bus/bridge"]
fn private_x11_parent_portal_owned_frames() {
    use crate::linux_child_lifetime::{Cause, CleanupReceipt, State as ChildState};
    use crate::linux_portal_parent::combined_fixture::TestParentOwner;
    use crate::linux_portal_session::{child, CustodyState, EndReason};
    use crate::linux_stream_bridge::{self as bridge, Record as Bridge};
    use child::{FrameProgress, FrameTerminal};
    use gtk::prelude::ApplicationExt;
    use lanvox_video::{CapturePoll, CapturedFrame, FrameCapturer};
    use native_init_support as native;
    use raw_stream_support as stream;
    use sha2::{Digest, Sha256};
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::MetadataExt;
    use std::sync::mpsc::{sync_channel, TryRecvError};
    use std::time::Instant;

    async fn progress(session: &mut child::DiagnosticSession, deadline: Instant) -> FrameProgress {
        let end = deadline.min(Instant::now() + Duration::from_secs(2));
        loop {
            assert!(Instant::now() < end, "actual frame progress deadline");
            match session
                .frame_poll()
                .expect("actual custody frame operation")
            {
                FrameProgress::Pending => tokio::time::sleep(Duration::from_millis(1)).await,
                progress => return progress,
            }
        }
    }
    fn actual_rgba(frame: &CapturedFrame, ordinal: u32) -> String {
        frame.validate().unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.rgba.len()),
            (32, 24, 3072)
        );
        assert!((1..256).contains(&ordinal));
        let n = ordinal as u8;
        for y in 0..24usize {
            for x in 0..32usize {
                let offset = (y * 32 + x) * 4;
                assert_eq!(
                    frame.rgba[offset..offset + 4],
                    [
                        (x as u8)
                            .wrapping_add(y as u8)
                            .wrapping_add(n.wrapping_mul(3)),
                        y as u8 ^ n,
                        (x as u8).wrapping_add(n),
                        255,
                    ],
                    "actual captured RGBA at x={x}/y={y}"
                );
            }
        }
        format!("{:x}", Sha256::digest(&frame.rgba))
    }

    assert_eq!(std::env::var("CI").unwrap(), "true");
    let executable = native::checked_path("LANVOX_NATIVE_INIT_FIXTURE_BIN", true);
    let script = native::checked_path("LANVOX_NATIVE_IDENTITY_SCRIPT", true);
    let config = native::checked_path("LANVOX_STREAM_CLIENT_CONFIG", true);
    let evidence = native::checked_path("LANVOX_STREAM_EVIDENCE", false);
    let home = native::checked_path("HOME", false);
    let runtime_path = native::checked_path("XDG_RUNTIME_DIR", false);
    let config_home = native::checked_path("XDG_CONFIG_HOME", false);
    let source_runtime = native::checked_path("LANVOX_STREAM_SOURCE_RUNTIME", false);
    let metadata = std::fs::metadata(&source_runtime).unwrap();
    assert_eq!(
        metadata.uid(),
        std::fs::metadata("/proc/self").unwrap().uid()
    );
    assert_eq!(metadata.mode() & 0o777, 0o700);
    assert!(std::fs::read_dir(&source_runtime).unwrap().next().is_none());
    let listener = source_runtime.join("lanvox-c8f-fixture");
    assert!(listener.as_os_str().len() < 108);
    let marker = std::env::var("LANVOX_STREAM_MARKER").unwrap();
    assert!(
        marker.len() == 32
            && marker
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .canonicalize()
        .unwrap();
    assert_eq!(
        script,
        root.join("scripts/pipewire-qualification/snapshot-native.py")
    );
    assert_eq!(
        config,
        root.join("scripts/pipewire-qualification/stream-client.conf")
    );
    assert!(evidence.starts_with(root.join(".packaging")));
    let source_sha = std::env::var("LANVOX_NATIVE_IDENTITY_SOURCE_SHA256").unwrap();
    assert!(source_sha.len() == 64 && source_sha.bytes().all(|b| b.is_ascii_hexdigit()));
    let channel = stream::factory_channel();
    let application = TestParentOwner::application(); // confinement BEFORE GTK/connect
    assert_eq!(child::admitted_sessions(), 0);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (mut parent, prepared, mut capturer, gate) = {
        let _entered = runtime.enter();
        child::prepare_fixture(&application).unwrap()
    };
    gate.install_observer(std::sync::Arc::new(|_| {})).unwrap();
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    // GTK + Tokio + parent are warm before Python spends source's fixed8s.
    bridge::send(&channel, Bridge::Prepared).unwrap();
    let requested = Instant::now();
    let ready = runtime
        .block_on(combined_drive(
            &mut parent,
            bridge::receive(&channel, requested + Duration::from_secs(2)),
        ))
        .unwrap();
    let Bridge::SourceReady {
        node: source_node,
        port: source_port,
        remaining_ms,
    } = ready
    else {
        panic!("expected SourceReady")
    };
    // Using the PRE-receive local instant conservatively subtracts all transit
    // and parsing time. A50ms margin does not enlarge the source's deadline.
    let deadline = requested + Duration::from_millis(u64::from(remaining_ms).saturating_sub(50));
    stream::deadline(deadline);
    let endpoint = std::os::unix::net::UnixStream::connect(&listener).unwrap();
    let endpoint: OwnedFd = endpoint.into();
    let expected_parent = parent.expected_parent().to_owned();
    let fake = runtime.block_on(combined_drive(
        &mut parent,
        FakePortal::start_with_native_source(&address, expected_parent, source_node, endpoint),
    ));
    let (announce, announced) = sync_channel(1);
    let stderr = evidence.join("owned-two-frames-stderr.log");
    let mut session = {
        let _entered = runtime.enter();
        prepared
            .start(child::FrameNativeConfig {
                executable,
                home,
                runtime: runtime_path,
                config_home,
                config_file: config,
                source_node,
                marker,
                announce,
                stderr: native::new_file(&stderr),
            })
            .unwrap()
    };
    let custody = session.observe_custody();
    let mut receipt = session.observe_cleanup();
    let (pid, observation) = runtime.block_on(combined_drive(&mut parent, async {
        let pid = loop {
            stream::deadline(deadline);
            match announced.try_recv() {
                Ok(pid) => break pid,
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => panic!("actual Owner announcement missing"),
            }
            assert!(receipt.snapshot().is_none());
            tokio::time::sleep(Duration::from_millis(1)).await;
        };
        loop {
            stream::deadline(deadline);
            match session.startup() {
                child::Startup::Queued => break,
                child::Startup::NotStarted => {}
                other => panic!("actual Session import failed: {other:?}"),
            }
            assert!(receipt.snapshot().is_none());
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        (pid, session.child().expect("actual Owner observation"))
    }));
    assert!(pid > 1 && pid != std::process::id());
    bridge::send(
        &channel,
        Bridge::HelperAnnounced {
            helper: pid,
            connector: std::process::id(),
        },
    )
    .unwrap();
    let (input_node, patterns, quiesced, source_filled) =
        runtime.block_on(combined_drive(&mut parent, async {
            assert_eq!(
                progress(&mut session, deadline).await,
                FrameProgress::ContextReady
            );
            let barrier = tokio::time::Instant::now();
            assert_eq!(observation.snapshot(), ChildState::Running);
            assert!(gate.terminal_reason().is_none());
            native::snapshot(
                &script,
                &source_sha,
                &evidence,
                "owned-two-frames",
                "before",
                pid,
                barrier,
            )
            .await;
            stream::deadline(deadline);
            assert_eq!(session.frame_connect().unwrap(), FrameProgress::Pending);
            let FrameProgress::InputStarted(input_node) = progress(&mut session, deadline).await
            else {
                panic!("actual InputStarted required")
            };
            let Bridge::LinkActive {
                client,
                node,
                port,
                link,
            } = bridge::receive(&channel, deadline).await.unwrap()
            else {
                panic!("actual LinkActive required")
            };
            assert_eq!(node, input_node);
            let ids = [source_node, source_port, client, node, port, link];
            let unique: std::collections::HashSet<_> = ids.into_iter().collect();
            assert_eq!(
                unique.len(),
                ids.len(),
                "six real distinct source/input/link IDs"
            );
            assert_eq!(
                progress(&mut session, deadline).await,
                FrameProgress::FormatReady(input_node)
            );
            assert!(matches!(
                capturer.poll_capture().unwrap(),
                CapturePoll::Pending
            ));
            let mut patterns: Vec<(u32, String, u64)> = Vec::with_capacity(2);
            for request in 1..=2u64 {
                loop {
                    stream::deadline(deadline);
                    match session.reserve_frame_credit().unwrap() {
                        FrameProgress::Pending => {
                            tokio::time::sleep(Duration::from_millis(1)).await
                        }
                        FrameProgress::CreditQueued(actual) => {
                            assert_eq!(actual, request);
                            break;
                        }
                        other => panic!("actual credit admission required: {other:?}"),
                    }
                }
                let FrameProgress::FrameAccepted {
                    request: actual,
                    ordinal,
                } = progress(&mut session, deadline).await
                else {
                    panic!("actual original submit_rows acceptance required")
                };
                assert_eq!(actual, request);
                let CapturePoll::Ready(sample) = capturer.poll_capture().unwrap() else {
                    panic!("actual raw capturer must expose the accepted sample")
                };
                assert!(
                    gate.is_current(sample.stamp.as_ref().expect("actual original source stamp"))
                );
                let digest = actual_rgba(&sample.frame, ordinal);
                if let Some((last, last_digest, last_us)) = patterns.last() {
                    assert!(ordinal > *last);
                    assert_ne!(&digest, last_digest);
                    assert!(
                        sample.frame.timestamp_us.saturating_sub(*last_us) >= 33_333,
                        "original real reserve times must respect 30fps"
                    );
                }
                patterns.push((ordinal, digest, sample.frame.timestamp_us));
                assert!(matches!(
                    capturer.poll_capture().unwrap(),
                    CapturePoll::Pending
                ));
            }
            assert_eq!(session.frame_quiesce().unwrap(), FrameProgress::Pending);
            let FrameProgress::Quiesced(quiesced) = progress(&mut session, deadline).await else {
                panic!("healthy exact2 native quiesce required")
            };
            assert_eq!(
                (
                    quiesced.dequeued,
                    quiesced.queued,
                    quiesced.queue_errors,
                    quiesced.copied
                ),
                (2, 2, 0, 2)
            );
            assert_eq!(observation.snapshot(), ChildState::Running);
            assert!(gate.terminal_reason().is_none());
            bridge::send(&channel, Bridge::StopSource).unwrap();
            let Bridge::SourceWait {
                dequeued,
                queued,
                errors,
                filled,
            } = bridge::receive(&channel, deadline).await.unwrap()
            else {
                panic!("server actual wait0 required")
            };
            assert_eq!(dequeued, queued);
            assert_eq!(errors, 0);
            assert!(u64::from(patterns[1].0) <= filled && filled < 256);
            stream::deadline(deadline);
            // Teardown only, AFTER Python's actual original source wait0.
            assert_eq!(session.frame_finish_stop().unwrap(), FrameProgress::Pending);
            // Terminal record+EOF are drained non-authoritatively only after
            // actual helper wait, without racing a live currentness check.
            (input_node, patterns, quiesced, filled)
        }));
    // Actual helper Owner wait remains independent of Python's server wait.
    runtime.block_on(combined_drive(
        &mut parent,
        fake.observed.entered.notified(),
    ));
    let ChildState::Finished {
        child: actual,
        cleanup: CleanupReceipt::ReturnedOk,
    } = observation.snapshot()
    else {
        panic!("actual helper wait before held Close")
    };
    assert!(actual.spawned && actual.reaped());
    assert_eq!(actual.cause, Cause::Exited);
    assert_eq!(actual.exit.and_then(|s| s.code()), Some(0));
    assert_eq!(actual.wait_error, None);
    assert!(!actual.kill_attempted && !actual.kill_succeeded);
    assert!(gate.terminal_reason().is_some());
    assert_eq!(custody.snapshot(), CustodyState::Pending);
    assert!(receipt.snapshot().is_none());
    assert!(parent.registered());
    assert_eq!(parent.release_commands(), 0);
    assert_eq!(child::admitted_sessions(), 1);
    assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
    assert!(
        fake.observed.remote_peers.lock().unwrap().is_empty(),
        "real native endpoint, no substitute socketpair witness"
    );
    assert_eq!(
        fake.observed.actual_parent.lock().unwrap().as_deref(),
        Some(parent.expected_parent())
    );
    fake.observed.release.send_replace(true);
    let result = runtime
        .block_on(combined_drive(&mut parent, receipt.wait()))
        .unwrap();
    assert_eq!(result.startup, child::Startup::Queued);
    assert_eq!(
        result.frame_terminal,
        Some(FrameTerminal::Confirmed(quiesced))
    );
    assert_eq!(
        result.child,
        Some(ChildState::Finished {
            child: actual,
            cleanup: CleanupReceipt::ReturnedOk
        })
    );
    combined_cleanup(
        result.cleanup.expect("original actual async cleanup"),
        EndReason::SupervisorFailed,
        &fake,
    );
    assert_eq!(custody.snapshot(), CustodyState::Completed);
    assert_eq!(parent.release_commands(), 1);
    assert!(!parent.registered());
    assert_eq!(child::admitted_sessions(), 0);
    runtime
        .block_on(combined_drive(&mut parent, bridge::terminal_eof(&channel)))
        .unwrap();
    drop(channel); // root now independently observes our terminal factory EOF
    native::bounded_log(&stderr);
    let output = evidence.join("owned-two-frames.json");
    let report = serde_json::json!({"schema":1,"case":"owned-two-frames",
        "passed":true,"production_approved":false,
        "terminal_confirmed":matches!(result.frame_terminal, Some(FrameTerminal::Confirmed(summary)) if summary == quiesced),
        "helper_cause":match actual.cause { Cause::Exited => "exited", _ => panic!("actual exited receipt required") },
        "helper_spawned":actual.spawned,"helper_reaped":actual.reaped(),
        "helper_kill_attempted":actual.kill_attempted,"helper_kill_succeeded":actual.kill_succeeded,
        "helper_wait_error":actual.wait_error,
        "source_node":source_node,"source_port":source_port,"input_node":input_node,
        "helper_pid":pid,"connector_pid":std::process::id(),
        "captures":patterns.iter().map(|(ordinal,digest,timestamp_us)|serde_json::json!({"ordinal":ordinal,"rgba_sha256":digest,"timestamp_us":timestamp_us})).collect::<Vec<_>>(),
        "dequeued":quiesced.dequeued,"queued":quiesced.queued,"queue_errors":quiesced.queue_errors,
        "copied":quiesced.copied,"source_filled":source_filled,
        "actual_helper_wait":true,"helper_exit_code":actual.exit.and_then(|status| status.code()),"held_close_order":true,
        "original_session_cleanup":true,"parent_registry_released":true,"session_admission":0,
        "pixel_ingress_qualified":true,"actual_ingress_accepted":2,"actual_rgba_verified":true});
    use std::io::Write;
    native::new_file(&output)
        .write_all(serde_json::to_string_pretty(&report).unwrap().as_bytes())
        .unwrap();
    runtime.block_on(fake.close());
    parent.finish();
    drop(session);
    drop(capturer);
    drop(runtime);
    application.quit();
    println!("\nowned-frame-case-complete:owned-two-frames");
}
