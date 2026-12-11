//! Opt-in fresh-exec FD import and native-init qualification. Never a product helper.
#[cfg(target_os = "linux")]
#[path = "../linux_child_lifetime.rs"]
mod linux_child_lifetime;
#[cfg(target_os = "linux")]
#[path = "../linux_fd_import.rs"]
mod linux_fd_import;
#[cfg(all(target_os = "linux", feature = "native-init-fixture"))]
#[path = "../linux_fixed_control.rs"]
mod linux_fixed_control;
#[cfg(all(target_os = "linux", feature = "native-init-fixture"))]
#[path = "../linux_native_control.rs"]
mod linux_native_control;
#[cfg(all(target_os = "linux", feature = "native-init-fixture"))]
#[path = "../linux_native_init_fixture.rs"]
mod linux_native_init_fixture;

#[cfg(all(target_os = "linux", feature = "native-stream-fixture"))]
#[path = "../linux_native_stream_fixture.rs"]
mod linux_native_stream_fixture;
#[cfg(all(target_os = "linux", feature = "native-stream-fixture"))]
#[path = "../linux_stream_control.rs"]
mod linux_stream_control;

#[cfg(all(target_os = "linux", feature = "native-frame-fixture"))]
#[path = "../linux_frame_control.rs"]
#[allow(dead_code)] // shared parent/child codec; each uses its own entrypoints
mod linux_frame_control;
#[cfg(all(target_os = "linux", feature = "native-frame-fixture"))]
#[path = "../linux_native_frame_fixture.rs"]
mod linux_native_frame_fixture;

#[cfg(target_os = "linux")]
fn execute(started: std::time::Instant) -> std::io::Result<u8> {
    let _ = started; // Original modes retain their existing budgets.
    #[cfg(feature = "native-stream-fixture")]
    let stream_deadline = started + std::time::Duration::from_secs(8);
    use linux_fd_import::{ImportIdentity, ImportReceiver};
    use std::io::{Read, Write};
    use std::num::NonZeroU64;
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let arguments: Vec<_> = std::env::args().take(8).collect();
    let stream_mode = cfg!(feature = "native-stream-fixture")
        && arguments.get(1).is_some_and(|mode| mode == "native-stream");
    let frame_mode = cfg!(feature = "native-frame-fixture")
        && arguments.get(1).is_some_and(|mode| mode == "native-frame");
    if arguments.len() != if stream_mode || frame_mode { 7 } else { 5 } {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let parent: libc::pid_t = arguments[2]
        .parse()
        .map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let operation: NonZeroU64 = arguments[3]
        .parse()
        .map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let epoch: NonZeroU64 = arguments[4]
        .parse()
        .map_err(|_| std::io::ErrorKind::InvalidInput)?;
    if parent <= 1 {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let native_init_mode = cfg!(feature = "native-init-fixture")
        && matches!(arguments[1].as_str(), "native-missing" | "native-object");
    let native_mode = native_init_mode || stream_mode || frame_mode;
    // SAFETY: scalar prctl in a fresh executable. Owner keeps the actual creator
    // thread alive through wait; getppid by itself does not close that race.
    if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) } != 0
        || unsafe { libc::getppid() } != parent
    {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    // SAFETY: reset/unblock the fixture's independent alarm before any wait.
    unsafe {
        let mut set = std::mem::zeroed::<libc::sigset_t>();
        if libc::sigemptyset(&mut set) != 0
            || libc::sigaddset(&mut set, libc::SIGALRM) != 0
            || libc::sigprocmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut()) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        libc::signal(libc::SIGALRM, libc::SIG_DFL);
        libc::alarm(if native_mode { 9 } else { 8 });
    }
    // SAFETY: explicit fixture launch transfers fd0 exclusively. No stdin() or
    // dup exists in this executable. Wrong descriptor shape fails after owning it.
    let channel = unsafe { OwnedFd::from_raw_fd(0) };
    if arguments[1] == "supervise" {
        use linux_child_lifetime::{Owner, Plan};
        use std::process::{Command, Stdio};
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args([
                "hold-received".to_owned(),
                std::process::id().to_string(),
                operation.to_string(),
                epoch.to_string(),
            ])
            .env_clear()
            .stdin(Stdio::from(channel))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (announce, receive) = std::sync::mpsc::sync_channel(1);
        let (authority, _binding) = lanvox_video::CaptureAuthority::pair();
        let owner = Owner::start(
            Plan {
                command,
                deadline: Duration::from_secs(7),
                announce_fixture_child: Some(announce),
                #[cfg(test)]
                fault: linux_child_lifetime::TestFault::None,
            },
            authority,
            (),
            |(), receipt| if receipt.reaped() { Ok(()) } else { Err(()) },
        )
        .map_err(|_| std::io::ErrorKind::Other)?;
        let child = receive
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| std::io::ErrorKind::TimedOut)?;
        // Private root fixture pipe only; PID is correlation, not authority.
        writeln!(std::io::stdout(), "{child}")?;
        std::io::stdout().flush()?;
        std::thread::sleep(Duration::from_secs(7));
        drop(owner);
        return Ok(0);
    }
    if !native_mode
        && !matches!(
            arguments[1].as_str(),
            "exchange" | "reject" | "hold-received" | "hold-unread"
        )
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let receiver = ImportReceiver::fixture_from_stdin(channel)?;
    receiver.fixture_announce_armed()?;
    if arguments[1] == "hold-unread" {
        // A deterministic no-recv phase: only owner cancellation/alarm ends it.
        std::thread::sleep(Duration::from_secs(7));
        drop(receiver);
        return Ok(0);
    }
    let expected = if arguments[1] == "reject" {
        ImportIdentity::new(
            NonZeroU64::new(
                operation
                    .get()
                    .checked_add(1)
                    .ok_or(std::io::ErrorKind::InvalidInput)?,
            )
            .ok_or(std::io::ErrorKind::InvalidInput)?,
            epoch,
        )
    } else {
        ImportIdentity::new(operation, epoch)
    };
    receiver.fixture_wait_readable()?;
    let imported = match receiver.receive(expected) {
        Err(linux_fd_import::ImportError::InvalidRecord) if arguments[1] == "reject" => {
            // Distinct exit code proves the expected real parser rejection.
            return Ok(74);
        }
        Ok(imported) if arguments[1] != "reject" => imported,
        _ => return Err(std::io::ErrorKind::InvalidData.into()),
    };
    let (_, resource) = imported.into_parts();
    #[cfg(feature = "native-init-fixture")]
    if native_mode {
        use std::os::fd::AsRawFd;
        if resource.as_raw_fd() == 1 {
            // A malformed launch with closed fd1 may let recvmsg allocate the
            // imported capability at 1. Never create a second owner for it.
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: F_GETFD reads metadata only and has no variadic argument.
        if unsafe { libc::fcntl(1, libc::F_GETFD) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the native launch factory transfers its independent private
        // nonblocking SEQPACKET endpoint exclusively as fd1. No stdout handle
        // is constructed in these modes. The import parser already consumed
        // its distinct fd0 channel; it is never duplicated for native control.
        let control = unsafe { OwnedFd::from_raw_fd(1) };
        #[cfg(feature = "native-stream-fixture")]
        if stream_mode || frame_mode {
            let source_node: u32 = arguments[5]
                .parse()
                .map_err(|_| std::io::ErrorKind::InvalidInput)?;
            if source_node == 0
                || source_node == u32::MAX
                || arguments[6].len() != 32
                || !arguments[6]
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(std::io::ErrorKind::InvalidInput.into());
            }
            #[cfg(feature = "native-frame-fixture")]
            if frame_mode {
                return linux_native_frame_fixture::execute(
                    resource,
                    control,
                    operation,
                    epoch,
                    source_node,
                    &arguments[6],
                    stream_deadline,
                );
            }
            return linux_native_stream_fixture::execute(
                resource,
                control,
                operation,
                epoch,
                source_node,
                &arguments[6],
                stream_deadline,
            );
        }
        return linux_native_init_fixture::execute(
            resource,
            control,
            operation,
            epoch,
            arguments[1] == "native-missing",
        );
    }
    let mut capability = UnixStream::from(resource);
    capability.set_read_timeout(Some(Duration::from_secs(2)))?;
    capability.set_write_timeout(Some(Duration::from_secs(2)))?;
    capability.write_all(b"CAP")?;
    if arguments[1] == "hold-received" {
        std::thread::sleep(Duration::from_secs(7));
    } else {
        let mut token = [0; 3];
        capability.read_exact(&mut token)?;
        if &token != b"ACK" {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
    }
    drop(capability);
    Ok(0)
}

fn main() {
    #[cfg(target_os = "linux")]
    let started = std::time::Instant::now();
    #[cfg(target_os = "linux")]
    let status = i32::from(execute(started).unwrap_or(73));
    #[cfg(not(target_os = "linux"))]
    let status = 73;
    std::process::exit(status);
}
