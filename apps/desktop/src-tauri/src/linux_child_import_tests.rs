use super::super::linux_child_lifetime::{Cause, CleanupReceipt, Owner, Plan, State, TestFault};
use super::super::linux_fd_import::{import_pair, ImportIdentity};
use lanvox_video::CaptureAuthority;
use std::io::{Read, Write};
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[test]
#[ignore = "requires fd-import-fixture explicitly built Linux binary; isolated serial process"]
fn actual_child_import_matrix() {
    let path = PathBuf::from(
        std::env::var_os("LANVOX_FD_IMPORT_FIXTURE_BIN").expect("explicit fixture executable"),
    );
    assert!(path.is_absolute());
    let metadata = std::fs::symlink_metadata(&path).unwrap();
    assert!(metadata.is_file() && !metadata.file_type().is_symlink());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for mode in ["exchange", "reject", "hold-unread", "hold-received"] {
        let (sender, receiver) = import_pair().unwrap();
        let (transfer, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        peer.set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (keepalive, mut keepalive_peer) = UnixStream::pair().unwrap();
        keepalive_peer
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (authority, _binding) = CaptureAuthority::pair();
        let finalizer_authority = authority.clone();
        let finalized = Arc::new(AtomicBool::new(false));
        let finalizer_flag = finalized.clone();
        let mut command = Command::new(&path);
        command
            .args([mode, &std::process::id().to_string(), "7", "11"])
            .env_clear()
            .stdin(receiver.fixture_into_stdio())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let owner = match Owner::start(
            Plan {
                command,
                deadline: Duration::from_secs(6),
                announce_fixture_child: None,
                fault: TestFault::None,
            },
            authority.clone(),
            keepalive,
            move |keepalive, receipt| {
                if !receipt.reaped() || finalizer_authority.is_current() {
                    return Err(());
                }
                drop(keepalive);
                finalizer_flag.store(true, Ordering::SeqCst);
                Ok(())
            },
        ) {
            Ok(owner) => owner,
            Err(_) => panic!("fixture owner admission failed"),
        };
        let mut observation = owner.observe();
        sender.fixture_wait_armed().unwrap();
        assert!(authority.is_current());
        sender
            .send(
                ImportIdentity::new(NonZeroU64::new(7).unwrap(), NonZeroU64::new(11).unwrap()),
                OwnedFd::from(transfer),
            )
            .unwrap();
        if matches!(mode, "exchange" | "hold-received") {
            let mut token = [0; 3];
            peer.read_exact(&mut token).unwrap();
            assert_eq!(&token, b"CAP");
            if mode == "exchange" {
                peer.write_all(b"ACK").unwrap();
            }
        }
        if matches!(mode, "hold-unread" | "hold-received") {
            // Actual public owner: dropping the unpolled stop cannot lose wait.
            drop(owner.stop_and_wait());
            assert!(!authority.is_current());
        } else {
            // Keep Owner alive until natural exit, not accidental Drop cancellation.
            let result = runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(4), observation.finished())
                    .await
                    .unwrap()
            });
            assert!(matches!(result, State::Finished { .. }));
            drop(owner);
        }
        let state = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(4), observation.finished())
                .await
                .unwrap()
        });
        let State::Finished { child, cleanup } = state else {
            panic!("missing actual wait/cleanup receipt")
        };
        assert!(child.reaped());
        assert_eq!(cleanup, CleanupReceipt::ReturnedOk);
        if mode == "exchange" {
            assert!(child.exit.unwrap().success());
            assert!(!child.kill_attempted);
        } else if mode == "reject" {
            assert_eq!(child.exit.unwrap().code(), Some(74));
            assert!(!child.kill_attempted);
        } else {
            assert_eq!(child.cause, Cause::StopRequested);
            assert!(child.kill_attempted && child.kill_succeeded);
        }
        assert!(!authority.is_current());
        assert!(finalized.load(Ordering::SeqCst));
        assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0, "capability EOF: {mode}");
        assert_eq!(keepalive_peer.read(&mut [0; 1]).unwrap(), 0);
        println!("\nfd-import-case-complete:{mode}");
    }
}
