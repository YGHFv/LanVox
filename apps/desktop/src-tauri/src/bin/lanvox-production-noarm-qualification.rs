//! Fresh opt-in diagnostic. No production CLI mode or product capture entry.
#[cfg(target_os = "linux")]
#[path = "../linux_fd_import.rs"]
mod linux_fd_import;
#[cfg(target_os = "linux")]
#[path = "../production_noarm_wire.rs"]
pub mod production_noarm_wire;
#[cfg(target_os = "linux")]
pub use production_noarm_wire::abi as production_native_abi;
#[cfg(target_os = "linux")]
#[path = "../production_native.rs"]
pub mod production_native;

#[cfg(target_os = "linux")]
mod implementation {
    use super::*;
    use linux_fd_import::{ImportIdentity, ImportReceiver};
    use production_noarm_wire::{self as wire, Record};
    use std::io;
    use std::num::NonZeroU64;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::time::{Duration, Instant};
    fn exit(code: i32) -> ! {
        unsafe { libc::_exit(code) }
    }
    fn parent_current(parent: i32, until: Instant) -> io::Result<()> {
        if unsafe { libc::getppid() } != parent {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
    fn number(s: &str) -> io::Result<u32> {
        if s.is_empty() || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(wire::invalid());
        }
        s.parse().map_err(|_| wire::invalid())
    }
    fn send(
        channel: &OwnedFd,
        record: impl Fn() -> Record,
        parent: i32,
        total: Instant,
    ) -> io::Result<()> {
        let until = total.min(Instant::now() + Duration::from_secs(2));
        loop {
            parent_current(parent, until)?;
            match wire::send(channel, record()) {
                Ok(()) => {
                    parent_current(parent, until)?;
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(e) => return Err(e),
            }
        }
    }
    fn run(started: Instant) -> io::Result<()> {
        let args: Vec<_> = std::env::args().take(5).collect();
        if args.len() != 4 || args[1] != "--native-no-arm" {
            return Err(wire::invalid());
        }
        let parent = i32::try_from(number(&args[2])?).map_err(|_| wire::invalid())?;
        let source = number(&args[3])?;
        if parent <= 1 || source == 0 || source > i32::MAX as u32 {
            return Err(wire::invalid());
        }
        if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let total = started + Duration::from_secs(9);
        parent_current(parent, total)?;
        // Independent fresh-process cap, not a child wait receipt or hard walltime claim.
        unsafe {
            libc::signal(libc::SIGALRM, libc::SIG_DFL);
            let mut set = std::mem::zeroed::<libc::sigset_t>();
            if libc::sigemptyset(&mut set) != 0
                || libc::sigaddset(&mut set, libc::SIGALRM) != 0
                || libc::sigprocmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut()) != 0
            {
                return Err(io::Error::last_os_error());
            }
            libc::alarm(9);
        }
        let receiver =
            ImportReceiver::production_from_stdin(unsafe { OwnedFd::from_raw_fd(0) }, parent)?;
        let control = unsafe { OwnedFd::from_raw_fd(1) };
        wire::validate(&control, parent)?;
        let setup = production_native::Setup::new(production_native_abi::Config {
            abi: production_native_abi::ABI,
            source_node: source,
            operation: wire::OPERATION,
            epoch: wire::EPOCH,
            reserved: [0; 2],
        })?;
        let import_until = total.min(Instant::now() + Duration::from_secs(2));
        loop {
            parent_current(parent, import_until)?;
            match receiver.production_announce_armed() {
                Ok(()) => break,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(e) => return Err(e),
            }
        }
        while !receiver.production_readable_now()? {
            parent_current(parent, import_until)?;
            std::thread::sleep(Duration::from_millis(1));
        }
        parent_current(parent, import_until)?;
        let (_, remote) = receiver
            .receive(ImportIdentity::new(
                NonZeroU64::new(wire::OPERATION).unwrap(),
                NonZeroU64::new(wire::EPOCH).unwrap(),
            ))
            .map_err(|_| wire::invalid())?
            .into_parts();
        use rustix::net::{getpeername, sockopt, AddressFamily, SocketType};
        if remote.as_raw_fd() <= 2
            || sockopt::socket_domain(&remote).map_err(|_| wire::invalid())? != AddressFamily::UNIX
            || sockopt::socket_type(&remote).map_err(|_| wire::invalid())? != SocketType::STREAM
            || getpeername(&remote).map_err(|_| wire::invalid())?.is_none()
        {
            return Err(wire::invalid());
        }
        parent_current(parent, import_until)?;
        // Original LVFD output moves immediately into the exact same native wrapper.
        let mut native = setup.connect(remote);
        native.start()?;
        let negotiation = total.min(Instant::now() + Duration::from_secs(2));
        let accepted = loop {
            parent_current(parent, negotiation)?;
            let status = native.step()?;
            if status.dequeued != 0
                || status.queued != 0
                || status.copied != 0
                || status.queue_errors != 0
                || status.request != 0
                || status.error != 0
                || status.phase != 0
            {
                return Err(wire::invalid());
            }
            if let Some(format) = native.format()? {
                wire::format(format, source)?;
                native.accept(&format)?;
                break format;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        send(&control, || Record::Ready(accepted), parent, total)?;
        // Start the 3s clock only after the actual linked input reaches STREAMING.
        let streaming = total.min(Instant::now() + Duration::from_secs(2));
        loop {
            parent_current(parent, streaming)?;
            let status = native.step()?;
            wire::live(status, accepted.input_node)?;
            if status.stream_state == 3 {
                break;
            }
            if wire::receive(&control)?.is_some() {
                return Err(wire::invalid());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let origin = Instant::now();
        let mut steps = 0u64;
        let (sample, elapsed) = loop {
            parent_current(parent, total)?;
            let status = native.step()?;
            wire::live(status, accepted.input_node)?;
            if status.stream_state != 3 {
                return Err(wire::invalid());
            }
            steps = steps.checked_add(1).ok_or_else(wire::invalid)?;
            if wire::receive(&control)?.is_some() {
                return Err(wire::invalid());
            }
            let elapsed =
                u64::try_from(origin.elapsed().as_nanos()).map_err(|_| wire::invalid())?;
            if elapsed >= wire::OBSERVE_NS && steps >= 2 {
                break (status, elapsed);
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        send(
            &control,
            || Record::Sample {
                status: sample,
                elapsed_ns: elapsed,
                steps,
            },
            parent,
            total,
        )?;
        let stop_until = total.min(Instant::now() + Duration::from_secs(2));
        loop {
            parent_current(parent, stop_until)?;
            wire::live(native.step()?, accepted.input_node)?;
            match wire::receive(&control)? {
                Some(Record::Stop) => break,
                Some(_) => return Err(wire::invalid()),
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        parent_current(parent, stop_until)?;
        let stopped = native.stop()?;
        wire::stopped(stopped)?;
        send(&control, || Record::Stopped(stopped), parent, total)?;
        native.finish();
        Ok(())
    }
    pub(super) fn execute() {
        let started = Instant::now();
        std::panic::set_hook(Box::new(|_| exit(111)));
        exit(if run(started).is_ok() { 0 } else { 112 });
    }
}
#[cfg(target_os = "linux")]
fn main() {
    implementation::execute()
}
#[cfg(not(target_os = "linux"))]
fn main() {}
