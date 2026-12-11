//! Continuous original-parent helper driver. No capture/submit authority is created here.
use super::production_control_codec::{self as v1, Direction, Identity, Negotiated, Nodes};
use super::production_control_v2::{self as control, Record};
use super::production_native::{Connected, Setup};
use super::production_native_abi::{self as abi, Format as NativeFormat, Status};
use super::production_pixel_codec::{self as pixel, Credit, Format, Layout};
use super::production_transport::HelperChannels;
use crate::linux_fd_import::{ImportIdentity, ImportReceiver};
use std::io;
use std::num::NonZeroU64;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

const TWO_SECONDS: Duration = Duration::from_secs(2);
const EMPTY_WINDOW: Duration = Duration::from_millis(100);
const TURN: Duration = Duration::from_millis(1);
fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn deadline() -> io::Error {
    io::ErrorKind::TimedOut.into()
}
fn generation() -> NonZeroU64 {
    NonZeroU64::new(1).expect("protocol generation1")
}
fn parent_current(parent: libc::pid_t) -> io::Result<()> {
    // SAFETY: scalar query only; parentdeath registration was installed in fresh main.
    if unsafe { libc::getppid() } != parent {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}
fn before(now: Instant, until: Instant) -> io::Result<()> {
    if now >= until {
        Err(deadline())
    } else {
        Ok(())
    }
}
fn make(
    identity: Identity,
    record: Record,
    after: After,
    now: Instant,
    cap: Option<Instant>,
) -> io::Result<Outbound> {
    let bytes = control::encode(identity, record).map_err(|_| invalid())?;
    let until = now.checked_add(TWO_SECONDS).ok_or_else(deadline)?;
    Ok(Outbound {
        bytes,
        until: cap.map_or(until, |cap| cap.min(until)),
        after,
    })
}
#[derive(Clone, Copy)]
enum After {
    Hello,
    Format,
    Ready,
    Pong,
    Empty,
    Stopped,
}
struct Outbound {
    bytes: [u8; 64],
    until: Instant,
    after: After,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Negotiating,
    SendingHello,
    SendingFormat,
    AwaitAccepted,
    SendingReady,
    Running,
    Stopping,
}
struct Active {
    credit: Credit,
    until: Instant,
    armed_at: Instant,
    baseline: Status,
    offset: u32,
    staged: Option<u32>,
    empty_pending: bool,
}
struct Driver {
    identity: Identity,
    source: u32,
    parent: libc::pid_t,
    startup_until: Instant,
    phase: Phase,
    native_format: Option<NativeFormat>,
    accepted: Option<Negotiated>,
    regular: Option<Outbound>,
    pong: Option<Outbound>,
    active: Option<Active>,
    last_credit: u64,
    last_ping: u64,
    parent_until: Option<Instant>,
    payload: Vec<u8>,
    header: [u8; 64],
}
impl Driver {
    fn new(
        identity: Identity,
        source: u32,
        parent: libc::pid_t,
        startup_until: Instant,
    ) -> io::Result<Self> {
        if abi::CHUNK_BYTES != pixel::MAX_PAYLOAD_BYTES
            || abi::MAX_FRAME_BYTES as u64 != pixel::MAX_FRAME_BYTES
        {
            return Err(invalid());
        }
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(pixel::MAX_PAYLOAD_BYTES)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        payload.resize(pixel::MAX_PAYLOAD_BYTES, 0);
        Ok(Self {
            identity,
            source,
            parent,
            startup_until,
            phase: Phase::Negotiating,
            native_format: None,
            accepted: None,
            regular: None,
            pong: None,
            active: None,
            last_credit: 0,
            last_ping: 0,
            parent_until: None,
            payload,
            header: [0; 64],
        })
    }
    fn budgets(&self, now: Instant) -> io::Result<()> {
        parent_current(self.parent)?;
        if self.phase != Phase::Running && self.phase != Phase::Stopping {
            before(now, self.startup_until)?;
        }
        if let Some(until) = self.parent_until {
            before(now, until)?;
        }
        if let Some(active) = &self.active {
            before(now, active.until)?;
        }
        for pending in [&self.regular, &self.pong].into_iter().flatten() {
            before(now, pending.until)?;
        }
        Ok(())
    }
    fn negotiated(&self) -> io::Result<Negotiated> {
        self.accepted.ok_or_else(invalid)
    }
    fn healthy_status(&self, status: Status) -> io::Result<()> {
        if status.error != 0
            || status.queue_errors != 0
            || status.dequeued != status.queued
            || status.phase > 2
        {
            return Err(invalid());
        }
        if let Some(accepted) = self.accepted {
            if status.input_node != accepted.nodes().input()
                || status.generation != 1
                || !matches!(status.stream_state, 2 | 3)
            {
                return Err(invalid());
            }
        }
        Ok(())
    }
    fn find_format(
        &mut self,
        native: &mut Connected,
        status: Status,
        now: Instant,
    ) -> io::Result<()> {
        let Some(format) = native.format()? else {
            return Ok(());
        };
        if self.phase != Phase::Negotiating {
            if self.native_format != Some(format) {
                return Err(invalid());
            }
            return Ok(());
        }
        if !matches!(status.stream_state, 2 | 3) {
            return Ok(());
        }
        if format.source_node != self.source
            || format.generation != 1
            || format.reserved != 0
            || format.input_node > i32::MAX as u32
        {
            return Err(invalid());
        }
        let nodes = Nodes::new(self.source, format.input_node).map_err(|_| invalid())?;
        let pixel_format = match format.format {
            1 => Format::Bgrx,
            2 => Format::Rgbx,
            _ => return Err(invalid()),
        };
        let layout =
            Layout::new(format.width, format.height, pixel_format).map_err(|_| invalid())?;
        if layout.stride() != format.stride || layout.bytes() != format.bytes as usize {
            return Err(invalid());
        }
        self.native_format = Some(format);
        self.accepted = Some(Negotiated::new(nodes, layout));
        self.regular = Some(make(
            self.identity,
            Record::Existing(v1::Record::Hello(nodes)),
            After::Hello,
            now,
            Some(self.startup_until),
        )?);
        self.phase = Phase::SendingHello;
        Ok(())
    }
    fn receive(
        &mut self,
        record: Record,
        native: &mut Connected,
        status: Status,
        now: Instant,
    ) -> io::Result<()> {
        match record {
            Record::Existing(v1::Record::Stop { sequence, .. }) => {
                if self.phase == Phase::Stopping {
                    return Err(invalid());
                }
                // Stop wins before any subsequent data. Pending telemetry can be discarded;
                // neither native teardown nor Stopped authorizes parent resource release.
                self.phase = Phase::Stopping;
                self.regular = None;
                self.pong = None;
                let stopped = native.stop()?;
                self.regular = Some(make(
                    self.identity,
                    Record::Existing(v1::Record::Stopped {
                        sequence,
                        generation: generation(),
                        dequeued: stopped.dequeued,
                        queued: stopped.queued,
                        errors: 0,
                    }),
                    After::Stopped,
                    now,
                    None,
                )?);
            }
            Record::Existing(v1::Record::FormatAccepted {
                generation: got,
                accepted,
            }) => {
                if self.phase != Phase::AwaitAccepted
                    || got != generation()
                    || accepted != self.negotiated()?
                {
                    return Err(invalid());
                }
                native.accept(&self.native_format.ok_or_else(invalid)?)?;
                self.regular = Some(make(
                    self.identity,
                    Record::Existing(v1::Record::Ready {
                        generation: got,
                        accepted,
                    }),
                    After::Ready,
                    now,
                    Some(self.startup_until),
                )?);
                self.phase = Phase::SendingReady;
            }
            Record::Existing(v1::Record::Credit {
                request,
                generation: got,
                frame_bytes,
            }) => {
                if self.phase != Phase::Running
                    || self.active.is_some()
                    || self.regular.is_some()
                    || got != generation()
                    || request.get() <= self.last_credit
                    || frame_bytes as usize != self.negotiated()?.layout().bytes()
                    || status.phase != 0
                    || status.request != 0
                {
                    return Err(invalid());
                }
                let credit = Credit::new(
                    self.identity.operation(),
                    self.identity.epoch(),
                    request.get(),
                    got.get(),
                )
                .map_err(|_| invalid())?;
                let until = now.checked_add(TWO_SECONDS).ok_or_else(deadline)?;
                self.active = Some(Active {
                    credit,
                    until,
                    armed_at: now,
                    baseline: status,
                    offset: 0,
                    staged: None,
                    empty_pending: false,
                });
                self.last_credit = request.get();
                native.arm(request.get(), got.get())?;
            }
            Record::Existing(v1::Record::Ping {
                sequence,
                generation: got,
            }) => {
                if self.phase != Phase::Running
                    || got != generation()
                    || self.pong.is_some()
                    || sequence.get() <= self.last_ping
                {
                    return Err(invalid());
                }
                self.healthy_status(status)?;
                self.last_ping = sequence.get();
                self.parent_until = Some(now.checked_add(TWO_SECONDS).ok_or_else(deadline)?);
                self.pong = Some(make(
                    self.identity,
                    Record::Existing(v1::Record::Pong {
                        sequence,
                        generation: got,
                    }),
                    After::Pong,
                    now,
                    None,
                )?);
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
    fn sent(&mut self, after: After, now: Instant) -> io::Result<bool> {
        match after {
            After::Hello => {
                self.regular = Some(make(
                    self.identity,
                    Record::Existing(v1::Record::Format {
                        generation: generation(),
                        accepted: self.negotiated()?,
                    }),
                    After::Format,
                    now,
                    Some(self.startup_until),
                )?);
                self.phase = Phase::SendingFormat;
            }
            After::Format => self.phase = Phase::AwaitAccepted,
            After::Ready => {
                self.phase = Phase::Running;
                self.parent_until = Some(now.checked_add(TWO_SECONDS).ok_or_else(deadline)?);
            }
            After::Pong => {}
            After::Empty => {
                let active = self.active.take().ok_or_else(invalid)?;
                if !active.empty_pending || active.staged.is_some() || active.offset != 0 {
                    return Err(invalid());
                }
            }
            After::Stopped => return Ok(true),
        }
        Ok(false)
    }
    fn send_control(&mut self, channels: &HelperChannels, now: Instant) -> io::Result<bool> {
        let urgent = self.pong.is_some();
        let pending = if urgent {
            self.pong.take()
        } else {
            self.regular.take()
        };
        let Some(pending) = pending else {
            return Ok(false);
        };
        before(now, pending.until)?;
        match channels.send_control(&pending.bytes) {
            Ok(()) => {
                // A syscall may return after a deadline. Parent still independently rejects
                // stale telemetry, and local state must not accept new work after expiry.
                let now = Instant::now();
                before(now, pending.until)?;
                self.budgets(now)?;
                self.sent(pending.after, now)
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if urgent {
                    self.pong = Some(pending);
                } else {
                    self.regular = Some(pending);
                }
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
    fn data(
        &mut self,
        native: &mut Connected,
        channels: &HelperChannels,
        status: Status,
        now: Instant,
    ) -> io::Result<()> {
        let layout = self.negotiated()?.layout();
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        if active.empty_pending {
            return Ok(());
        }
        if status.request != active.credit.request()
            || status.generation != active.credit.generation()
        {
            return Err(invalid());
        }
        if status.phase == 1 {
            if status.dequeued != active.baseline.dequeued
                || status.queued != active.baseline.queued
                || status.copied != active.baseline.copied
                || active.offset != 0
                || active.staged.is_some()
            {
                return Err(invalid());
            }
            if now.duration_since(active.armed_at) < EMPTY_WINDOW {
                return Ok(());
            }
            if let Some(empty) =
                native.cancel_empty(active.credit.request(), active.credit.generation())?
            {
                if empty.dequeued != active.baseline.dequeued
                    || empty.queued != active.baseline.queued
                    || self.regular.is_some()
                {
                    return Err(invalid());
                }
                active.empty_pending = true;
                self.regular = Some(make(
                    self.identity,
                    Record::NoFrame {
                        request: NonZeroU64::new(empty.request).ok_or_else(invalid)?,
                        generation: NonZeroU64::new(empty.generation).ok_or_else(invalid)?,
                        dequeued: empty.dequeued,
                        queued: empty.queued,
                        errors: empty.errors,
                    },
                    After::Empty,
                    now,
                    Some(active.until),
                )?);
            }
            return Ok(());
        }
        if status.phase != 2
            || status.dequeued
                != active
                    .baseline
                    .dequeued
                    .checked_add(1)
                    .ok_or_else(invalid)?
            || status.queued != active.baseline.queued.checked_add(1).ok_or_else(invalid)?
            || status.copied != active.baseline.copied.checked_add(1).ok_or_else(invalid)?
        {
            return Err(invalid());
        }
        if active.staged.is_none() {
            let count = native.read(
                active.credit.request(),
                active.credit.generation(),
                active.offset,
                &mut self.payload,
            )?;
            self.header =
                super::production_pixel_header::encode(active.credit, layout, active.offset, count)
                    .ok_or_else(invalid)?;
            active.staged = Some(count);
        }
        let count = active.staged.ok_or_else(invalid)?;
        let now = Instant::now();
        before(now, active.until)?;
        if let Some(until) = self.parent_until {
            before(now, until)?;
        }
        for pending in [&self.regular, &self.pong].into_iter().flatten() {
            before(now, pending.until)?;
        }
        parent_current(self.parent)?;
        match channels.send_data(&self.header, &self.payload[..count as usize]) {
            Ok(()) => {
                let now = Instant::now();
                before(now, active.until)?;
                if let Some(until) = self.parent_until {
                    before(now, until)?;
                }
                for pending in [&self.regular, &self.pong].into_iter().flatten() {
                    before(now, pending.until)?;
                }
                parent_current(self.parent)?;
                native.commit(
                    active.credit.request(),
                    active.credit.generation(),
                    active.offset,
                    count,
                )?;
                // Native return/scheduler delay cannot retire an expired Credit.
                // Keep the original active transaction through this final check.
                let now = Instant::now();
                before(now, active.until)?;
                if let Some(until) = self.parent_until {
                    before(now, until)?;
                }
                for pending in [&self.regular, &self.pong].into_iter().flatten() {
                    before(now, pending.until)?;
                }
                parent_current(self.parent)?;
                active.offset = active.offset.checked_add(count).ok_or_else(invalid)?;
                active.staged = None;
                if active.offset as usize == layout.bytes() {
                    self.active = None;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }
    fn run(mut self, mut native: Connected, channels: HelperChannels) -> io::Result<()> {
        self.budgets(Instant::now())?;
        native.start()?;
        loop {
            self.budgets(Instant::now())?;
            if self.phase != Phase::Stopping {
                let status = native.step()?;
                self.budgets(Instant::now())?;
                self.healthy_status(status)?;
                self.find_format(&mut native, status, Instant::now())?;
                for _ in 0..8 {
                    self.budgets(Instant::now())?;
                    let Some(bytes) = channels.receive_control()? else {
                        break;
                    };
                    // A delayed syscall/turn must not let a late Ping revive the
                    // previous helper-side conversation deadline.
                    self.budgets(Instant::now())?;
                    let record = control::decode(&bytes, self.identity, Direction::ToHelper)
                        .map_err(|_| invalid())?;
                    self.receive(record, &mut native, status, Instant::now())?;
                    if self.phase == Phase::Stopping {
                        break;
                    }
                }
                if self.phase == Phase::Running {
                    // Fresh status after native arm/accept, and before any Pong/data send.
                    let current = native.step()?;
                    self.budgets(Instant::now())?;
                    self.healthy_status(current)?;
                    if native.format()? != self.native_format {
                        return Err(invalid());
                    }
                    if self.send_control(&channels, Instant::now())? {
                        return Err(invalid());
                    }
                    self.budgets(Instant::now())?;
                    self.data(&mut native, &channels, current, Instant::now())?;
                } else if self.send_control(&channels, Instant::now())? {
                    native.finish();
                    return Ok(());
                }
            } else if self.send_control(&channels, Instant::now())? {
                native.finish();
                return Ok(());
            }
            std::thread::sleep(TURN);
        }
    }
}

fn number(value: &std::ffi::OsStr) -> io::Result<u64> {
    let value = value.to_str().ok_or_else(invalid)?;
    if value.is_empty()
        || value.starts_with('0')
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid());
    }
    value.parse().map_err(|_| invalid())
}
fn remote_shape(resource: &OwnedFd) -> io::Result<()> {
    use rustix::net::{getpeername, sockopt, AddressFamily, SocketType};
    if resource.as_raw_fd() <= 2
        || sockopt::socket_domain(resource).map_err(|_| invalid())? != AddressFamily::UNIX
        || sockopt::socket_type(resource).map_err(|_| invalid())? != SocketType::STREAM
        || getpeername(resource).map_err(|_| invalid())?.is_none()
    {
        return Err(invalid());
    }
    Ok(())
}
pub fn execute(started: Instant) -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().take(7).collect();
    if arguments.len() != 6 || arguments[1] != "--production-capture" {
        return Err(invalid());
    }
    let parent = i32::try_from(number(&arguments[2])?).map_err(|_| invalid())?;
    let operation = number(&arguments[3])?;
    let epoch = number(&arguments[4])?;
    let source = u32::try_from(number(&arguments[5])?).map_err(|_| invalid())?;
    if parent <= 1 || source == 0 || source > i32::MAX as u32 {
        return Err(invalid());
    }
    let identity = Identity::new(operation, epoch).map_err(|_| invalid())?;
    // SAFETY: fresh single-thread executable, scalar parentdeath registration;
    // original owner keeps creating parent thread alive until actual child wait.
    if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    parent_current(parent)?;
    let until = started
        .checked_add(Duration::from_secs(10))
        .ok_or_else(deadline)?;
    before(Instant::now(), until)?;
    // SAFETY: original launcher exclusively transfers fd0; no stdin()/dup/logger exists.
    let stdin = unsafe { OwnedFd::from_raw_fd(0) };
    let receiver = ImportReceiver::production_from_stdin(stdin, parent)?;
    // SAFETY: original fresh launch, PDEATHSIG installed and fd0 exclusively owned;
    // bridge owns fd1/2 exactly once and validates all three distinct endpoints.
    let channels = unsafe { HelperChannels::from_original_stdio(parent) }?;
    let driver = Driver::new(identity, source, parent, until)?;
    let setup = Setup::new(abi::Config {
        abi: abi::ABI,
        source_node: source,
        operation,
        epoch,
        reserved: [0; 2],
    })?;
    let announce_until = Instant::now()
        .checked_add(TWO_SECONDS)
        .ok_or_else(deadline)?
        .min(until);
    loop {
        parent_current(parent)?;
        before(Instant::now(), announce_until)?;
        match receiver.production_announce_armed() {
            Ok(()) => {
                before(Instant::now(), announce_until)?;
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(TURN),
            Err(error) => return Err(error),
        }
    }
    let import_until = Instant::now()
        .checked_add(TWO_SECONDS)
        .ok_or_else(deadline)?
        .min(until);
    loop {
        parent_current(parent)?;
        before(Instant::now(), import_until)?;
        if receiver.production_readable_now()? {
            break;
        }
        std::thread::sleep(TURN);
    }
    let imported = receiver
        .receive(ImportIdentity::new(
            NonZeroU64::new(operation).ok_or_else(invalid)?,
            NonZeroU64::new(epoch).ok_or_else(invalid)?,
        ))
        .map_err(|_| invalid())?;
    let (_, resource) = imported.into_parts();
    parent_current(parent)?;
    before(Instant::now(), import_until)?;
    before(Instant::now(), until)?;
    remote_shape(&resource)?;
    let native = setup.connect(resource);
    driver.run(native, channels)
}
#[cfg(test)]
#[path = "production_helper_tests.rs"]
mod tests;
