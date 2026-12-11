// C8f2 diagnostic source only: actual original Session/portal import and native
// two-frame copy. No pixels enter parent ingress or the control protocol.
#[cfg(feature = "native-stream-fixture")]
mod raw_stream_support {
    use crate::linux_stream_control::{self as codec, Record};
    use std::io;
    use std::num::NonZeroU64;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::time::{Duration, Instant};

    pub(super) fn send(channel: &OwnedFd, record: Record) {
        codec::send(
            channel,
            NonZeroU64::new(7).unwrap(),
            NonZeroU64::new(11).unwrap(),
            record,
        )
        .unwrap();
    }
    pub(super) async fn receive(channel: &OwnedFd, deadline: Instant) -> Record {
        let end = deadline.min(Instant::now() + Duration::from_secs(2));
        loop {
            assert!(
                Instant::now() < end,
                "native stream event absolute deadline"
            );
            match codec::try_receive_record(
                channel,
                NonZeroU64::new(7).unwrap(),
                NonZeroU64::new(11).unwrap(),
            ) {
                Ok(Some(record)) => return record,
                Ok(None) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => panic!("stream control event: {error}"),
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    pub(super) fn deadline(deadline: Instant) {
        assert!(Instant::now() < deadline, "original source total budget");
    }
    pub(super) fn factory_channel() -> OwnedFd {
        use rustix::io::{fcntl_setfd, FdFlags};
        use rustix::net::SocketType;
        use std::os::fd::FromRawFd;
        let fd: i32 = std::env::var("LANVOX_STREAM_BRIDGE_FD")
            .unwrap()
            .parse()
            .unwrap();
        assert!(fd >= 3, "factory descriptor distinct from stdio");
        // SAFETY: explicit fresh-test launch pass_fds transfers one exclusive
        // endpoint. No stdio/dup/other owner is created for this descriptor.
        let channel = unsafe { OwnedFd::from_raw_fd(fd) };
        crate::linux_fixed_control::validate_socket(&channel, SocketType::SEQPACKET).unwrap();
        // SAFETY: metadata-only read while the exact descriptor remains owned.
        let flags = unsafe { libc::fcntl(channel.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0 && flags & libc::O_NONBLOCK != 0);
        fcntl_setfd(&channel, FdFlags::CLOEXEC).unwrap();
        channel
    }
}

#[cfg(feature = "native-stream-fixture")]
#[test]
#[ignore = "requires exact native-stream helper, private source, owned Xvfb/bus/factory bridge"]
fn private_x11_parent_portal_raw_stream() {
    use crate::linux_child_lifetime::{Cause, CleanupReceipt, State as ChildState};
    use crate::linux_portal_parent::combined_fixture::TestParentOwner;
    use crate::linux_portal_session::{child, reserve_test_session, CustodyState, EndReason};
    use crate::linux_stream_bridge::{self as bridge, Record as Bridge};
    use crate::linux_stream_control::Record;
    use gtk::prelude::ApplicationExt;
    use native_init_support as native;
    use raw_stream_support as stream;
    use rustix::net::{socketpair, AddressFamily, SocketFlags, SocketType};
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::MetadataExt;
    use std::sync::mpsc::{sync_channel, TryRecvError};
    use std::time::Instant;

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
    let permit = reserve_test_session().unwrap(); // BEFORE parent dispatch/connect
    let (authority, _binding) = CaptureAuthority::pair();
    let (mut parent, lease) =
        TestParentOwner::begin_with_authority(&application, Some(authority.clone()));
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
    let (control, child_control) = socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )
    .unwrap();
    crate::linux_fixed_control::validate_socket(&control, SocketType::SEQPACKET).unwrap();
    let (announce, announced) = sync_channel(1);
    let stderr = evidence.join("linked-two-patterns-stderr.log");
    let session = {
        let _entered = runtime.enter();
        child::begin_stream(
            lease,
            async move { Ok(connect(&address).await) },
            permit,
            child::StreamLaunch {
                native: child::NativeLaunch {
                    executable,
                    control: child_control,
                    home,
                    runtime: runtime_path,
                    config_home,
                    config_file: config,
                    early: false,
                    announce,
                    stderr: native::new_file(&stderr),
                },
                source_node,
                marker,
            },
        )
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
                stream::receive(&control, deadline).await,
                Record::ContextReady
            );
            let barrier = tokio::time::Instant::now();
            assert_eq!(observation.snapshot(), ChildState::Running);
            assert!(authority.is_current());
            native::snapshot(
                &script,
                &source_sha,
                &evidence,
                "linked-two-patterns",
                "before",
                pid,
                barrier,
            )
            .await;
            stream::deadline(deadline);
            stream::send(&control, Record::ConnectStart(source_node));
            let Record::InputStarted(input_node) = stream::receive(&control, deadline).await else {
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
            let mut patterns = Vec::with_capacity(2);
            for _ in 0..2 {
                stream::send(&control, Record::TakePattern);
                let Record::PatternVerified {
                    ordinal,
                    digest,
                    copied,
                } = stream::receive(&control, deadline).await
                else {
                    panic!("actual full pattern required")
                };
                if let Some((last, last_digest, last_copied)) = patterns.last() {
                    assert!(ordinal > *last && copied > *last_copied);
                    assert_ne!(&digest, last_digest);
                }
                patterns.push((ordinal, digest, copied));
            }
            stream::send(&control, Record::Quiesce);
            let Record::Quiesced(quiesced) = stream::receive(&control, deadline).await else {
                panic!("healthy Quiesced required")
            };
            assert!(quiesced.copied >= patterns[1].2);
            assert_eq!(observation.snapshot(), ChildState::Running);
            assert!(authority.is_current());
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
            // Only Python's actual server wait permits this final teardown command.
            stream::send(&control, Record::FinalStop);
            assert_eq!(
                stream::receive(&control, deadline).await,
                Record::Finished(quiesced)
            );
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
    assert!(!authority.is_current());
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
    assert_eq!(
        crate::linux_fixed_control::try_receive::<64>(&control)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::UnexpectedEof
    );
    fake.observed.release.send_replace(true);
    let result = runtime
        .block_on(combined_drive(&mut parent, receipt.wait()))
        .unwrap();
    assert_eq!(result.startup, child::Startup::Queued);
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
    let output = evidence.join("linked-two-patterns.json");
    let report = serde_json::json!({"passed":true,"production_approved":false,
        "source_node":source_node,"source_port":source_port,"input_node":input_node,
        "helper_pid":pid,"connector_pid":std::process::id(),
        "patterns":patterns.iter().map(|(ordinal,digest,copied)|serde_json::json!({"ordinal":ordinal,"digest":digest,"copied":copied})).collect::<Vec<_>>(),
        "dequeued":quiesced.dequeued,"queued":quiesced.queued,"queue_errors":quiesced.queue_errors,
        "copied":quiesced.copied,"source_filled":source_filled,
        "actual_helper_wait":true,"helper_exit_code":0,"held_close_order":true,
        "original_session_cleanup":true,"parent_registry_released":true,"session_admission":0,
        "pixel_ingress_qualified":false});
    use std::io::Write;
    native::new_file(&output)
        .write_all(serde_json::to_string_pretty(&report).unwrap().as_bytes())
        .unwrap();
    runtime.block_on(fake.close());
    parent.finish();
    drop(session);
    drop(runtime);
    application.quit();
    println!("\nraw-stream-case-complete:linked-two-patterns");
}
