//! Opt-in private native source diagnostic. Never a product helper.
//! The factory passes one endpoint at its exact fd>=3, without stdio aliases.

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::{CString, OsStr};
    use std::io;
    use std::marker::PhantomData;
    use std::num::NonZeroU64;
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::str::FromStr;
    use std::time::{Duration, Instant};

    #[repr(C)]
    struct NativeServer {
        _opaque: [u8; 0],
    }

    #[repr(C)]
    struct ServerOptions {
        control_fd: libc::c_int,
        config_file: *const libc::c_char,
        runtime_dir: *const libc::c_char,
        marker: *const libc::c_char,
        operation: u64,
        epoch: u64,
        mode: u32,
    }

    unsafe extern "C" {
        fn pw_init(argc: *mut libc::c_int, argv: *mut *mut *mut libc::c_char);
        fn pw_deinit();
        fn lanvox_production_provider_create(options: *const ServerOptions) -> *mut NativeServer;
        fn lanvox_production_provider_step(server: *mut NativeServer) -> libc::c_int;
        fn lanvox_production_provider_destroy(server: *mut NativeServer);
    }

    /// Neither native initialization nor its destructor moves to another thread.
    struct PipeWire {
        _same_thread: PhantomData<Rc<()>>,
    }

    impl PipeWire {
        fn initialize() -> Self {
            // SAFETY: one fresh executable, original main thread, no argument
            // rewriting requested. This guard outlives its only server object.
            unsafe { pw_init(std::ptr::null_mut(), std::ptr::null_mut()) };
            Self {
                _same_thread: PhantomData,
            }
        }
    }

    impl Drop for PipeWire {
        fn drop(&mut self) {
            // SAFETY: server has already been destroyed on this same thread.
            unsafe { pw_deinit() };
        }
    }

    /// Exact native owner only. No PID, process supervision or portal authority.
    struct Server {
        pointer: NonNull<NativeServer>,
        _same_thread: PhantomData<Rc<()>>,
    }

    impl Server {
        fn create(control: OwnedFd, options: &ServerOptions) -> io::Result<Self> {
            if control.as_raw_fd() != options.control_fd {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            // SAFETY: options matches the reviewed C ABI; CString storage lives
            // through create, and the original-thread C module borrows the fd
            // until success. On NULL C retains no ownership of this endpoint.
            let pointer = NonNull::new(unsafe { lanvox_production_provider_create(options) })
                .ok_or_else(io::Error::last_os_error)?;
            // A nonNULL result transfers the endpoint to C. There is no await,
            // fallible action or duplicate handle between success and disarm.
            let _ = control.into_raw_fd();
            Ok(Self {
                pointer,
                _same_thread: PhantomData,
            })
        }

        fn step(&mut self) -> libc::c_int {
            // SAFETY: exclusive live original-thread owner; nonblocking step.
            unsafe { lanvox_production_provider_step(self.pointer.as_ptr()) }
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            // SAFETY: exact original-thread owner, destroyed once, C releases
            // only its own graph/control resources. This is not child wait.
            unsafe { lanvox_production_provider_destroy(self.pointer.as_ptr()) };
        }
    }

    fn parse<T: FromStr>(argument: &OsStr) -> io::Result<T> {
        argument
            .to_str()
            .ok_or(io::ErrorKind::InvalidInput)?
            .parse()
            .map_err(|_| io::ErrorKind::InvalidInput.into())
    }

    fn absolute_c_path(argument: &OsStr) -> io::Result<CString> {
        if !Path::new(argument).is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        CString::new(argument.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
    }

    fn arm_lifetime(parent: libc::pid_t) -> io::Result<()> {
        // SAFETY: scalar Linux prctl in a fresh executable. The root Python
        // creator thread remains alive through actual wait. getppid alone does
        // not resolve a creator-thread-before-registration gap.
        if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: read only current parent identity, never signal a numeric PID.
        if unsafe { libc::getppid() } != parent {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // SAFETY: restore and unblock this fixture's independent alarm on the
        // original main thread before native initialization or loop iteration.
        unsafe {
            let mut set = std::mem::zeroed::<libc::sigset_t>();
            if libc::sigemptyset(&mut set) != 0
                || libc::sigaddset(&mut set, libc::SIGALRM) != 0
                || libc::sigprocmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut()) != 0
                || libc::signal(libc::SIGALRM, libc::SIG_DFL) == libc::SIG_ERR
            {
                return Err(io::Error::last_os_error());
            }
            libc::alarm(31);
        }
        Ok(())
    }

    fn take_control(raw: libc::c_int) -> io::Result<OwnedFd> {
        if raw < 3 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: F_GETFD reads the factory's inherited descriptor metadata;
        // never create an owner for a nonexistent descriptor or a stdio fd.
        let flags = unsafe { libc::fcntl(raw, libc::F_GETFD) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the private fresh-exec factory exclusively transfers this
        // exact inherited endpoint. No stdio handle or dup is made here.
        let control = unsafe { OwnedFd::from_raw_fd(raw) };
        // pass_fds intentionally clears CLOEXEC for exec. Restore it now on
        // this sole owner, preserving existing descriptor bits. C independently
        // validates AF_UNIX/connected SEQPACKET/PASSCRED0 and both flags.
        if unsafe { libc::fcntl(raw, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: F_GETFL reads metadata, without mutating the parent's endpoint.
        let status = unsafe { libc::fcntl(raw, libc::F_GETFL) };
        if status < 0 {
            return Err(io::Error::last_os_error());
        }
        if status & libc::O_NONBLOCK == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(control)
    }

    pub(super) fn execute() -> io::Result<u8> {
        // Exact factory CLI; take one extra argument to reject any suffix.
        // serve EXPECTED_PARENT OP EPOCH MARKER CONTROL_FD CONFIG_ABS RUNTIME_ABS
        let arguments: Vec<_> = std::env::args_os().take(11).collect();
        if arguments.len() != 10 || arguments[1] != "serve" {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let parent: libc::pid_t = parse(&arguments[2])?;
        if parent <= 1 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let operation: NonZeroU64 = parse(&arguments[3])?;
        let epoch: NonZeroU64 = parse(&arguments[4])?;
        let marker_bytes = arguments[5].as_bytes();
        if marker_bytes.len() != 32
            || !marker_bytes
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let marker = CString::new(marker_bytes).map_err(|_| io::ErrorKind::InvalidInput)?;
        let raw: libc::c_int = parse(&arguments[6])?;
        let config = absolute_c_path(&arguments[7])?;
        let runtime = absolute_c_path(&arguments[8])?;
        let mode: u32 = parse(&arguments[9])?;
        if !(1..=3).contains(&mode) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        arm_lifetime(parent)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let control = take_control(raw)?;
        let options = ServerOptions {
            control_fd: control.as_raw_fd(),
            config_file: config.as_ptr(),
            runtime_dir: runtime.as_ptr(),
            marker: marker.as_ptr(),
            operation: operation.get(),
            epoch: epoch.get(),
            mode,
        };
        // Declaration order ensures server Drop before pw_deinit on every
        // ordinary exit. Setup failure still drops the exact Rust fd owner.
        let _pipewire = PipeWire::initialize();
        let mut server = Server::create(control, &options)?;
        loop {
            if Instant::now() >= deadline {
                return Ok(74);
            }
            match server.step() {
                0 => std::thread::sleep(Duration::from_millis(1)),
                1 => return Ok(if Instant::now() < deadline { 0 } else { 74 }),
                _ => return Ok(74),
            }
        }
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    let status = i32::from(linux::execute().unwrap_or(73));
    #[cfg(not(target_os = "linux"))]
    let status = 73;
    // execute returned and its native/Rust owners already dropped. A zero exit
    // alone is never qualification: parent must validate SourceReady/Stopped
    // records, library identity and exact wait under its own fixture deadline.
    std::process::exit(status);
}
