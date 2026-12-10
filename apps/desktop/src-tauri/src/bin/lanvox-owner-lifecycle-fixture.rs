//! Native-free test child only. No SCM_RIGHTS, C8a import or PipeWire claim.
#[cfg(target_os = "linux")]
#[path = "../linux_child_lifetime.rs"]
mod linux_child_lifetime;

#[cfg(target_os = "linux")]
fn execute() -> std::io::Result<()> {
    use std::io::Write;
    use std::os::fd::FromRawFd;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;
    let arguments: Vec<_> = std::env::args().take(4).collect();
    if arguments.len() != 3 {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let parent: libc::pid_t = arguments[2]
        .parse()
        .map_err(|_| std::io::ErrorKind::InvalidInput)?;
    if parent <= 1 {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: fresh exec, only scalar Linux prctl arguments. The actual creator
    // thread in linux_child_lifetime stays alive through Child.wait. PID equality
    // alone is NOT a cure for a creator-thread-before-registration gap.
    if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) } != 0
        || unsafe { libc::getppid() } != parent
    {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    // SIGKILL is noncatchable. A separate alarm bounds this fixture if its root
    // runner fails; unblock/reset the inherited alarm disposition explicitly.
    unsafe {
        let mut set = std::mem::zeroed::<libc::sigset_t>();
        if libc::sigemptyset(&mut set) != 0
            || libc::sigaddset(&mut set, libc::SIGALRM) != 0
            || libc::sigprocmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut()) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        libc::signal(libc::SIGALRM, libc::SIG_DFL);
        libc::alarm(8);
    }
    // SAFETY: fixture's stdin is a socket exclusively transferred by Command;
    // no stdin handle or descriptor aliases are created by this executable.
    let mut channel = unsafe { UnixStream::from_raw_fd(0) };
    if arguments[1] == "supervise" {
        use linux_child_lifetime::{Owner, Plan};
        use std::os::fd::OwnedFd;
        use std::process::{Command, Stdio};
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["hold".to_owned(), std::process::id().to_string()])
            .env_clear()
            .stdin(Stdio::from(OwnedFd::from(channel)))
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
            |(), _| Ok(()),
        )
        .map_err(|_| std::io::ErrorKind::Other)?;
        let child = receive
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| std::io::ErrorKind::TimedOut)?;
        // Only a private fixture pipe receives this known-owned identity. It is
        // never authentication and the root excludes it from evidence logs.
        writeln!(std::io::stdout(), "{child}")?;
        std::io::stdout().flush()?;
        std::thread::sleep(Duration::from_secs(7));
        drop(owner);
        return Ok(());
    }
    channel.set_write_timeout(Some(Duration::from_secs(1)))?;
    channel.write_all(b"ARMED")?;
    match arguments[1].as_str() {
        "exit" => std::thread::sleep(Duration::from_millis(50)),
        "hold" => std::thread::sleep(Duration::from_secs(7)),
        _ => return Err(std::io::ErrorKind::InvalidInput.into()),
    }
    Ok(())
}

fn main() {
    #[cfg(target_os = "linux")]
    let status = if execute().is_ok() { 0 } else { 73 };
    #[cfg(not(target_os = "linux"))]
    let status = 73;
    std::process::exit(status);
}
