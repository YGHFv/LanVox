//! Owner-private no-arm mechanism qualification. Only original window input.
use super::*;
#[path = "production_noarm_wire.rs"]
pub(super) mod wire;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::mpsc;
use wire::{abi::Format, Record};
const CONFIG: &str = "/usr/share/lanvox/pipewire/capture-client.conf";
#[derive(Debug)]
pub(crate) enum NoArmError {
    Runtime,
    Installation,
    Parent,
    Transport,
    Unavailable,
    Protocol,
}
struct Resources {
    parent: ParentLease,
    permit: SessionPermit,
    launch: NoArmLaunch,
}
pub(crate) struct PreparedNoArm {
    authority: Option<CaptureAuthority>,
    resources: Option<Resources>,
    announced: Option<mpsc::Receiver<u32>>,
}
pub(super) struct NoArmLaunch {
    executable: PathBuf,
    child_control: OwnedFd,
    control: Arc<Mutex<NoArmControl>>,
    announce: mpsc::SyncSender<u32>,
}
pub(super) struct NoArmControl {
    channel: OwnedFd,
    phase: u8,
    source: u32,
    format: Option<Format>,
    sample: Option<NoArmSummary>,
    _binding: CaptureAuthorityBinding,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NoArmSummary {
    pub elapsed_ns: u64,
    pub steps: u64,
    pub input: u32,
}
pub(crate) enum NoArmProgress {
    Pending,
    Ready(u32),
    Sample(NoArmSummary),
    Stopped,
}
pub(crate) struct NoArmOperation {
    session: DiagnosticSession,
    control: Arc<Mutex<NoArmControl>>,
    announced: Mutex<mpsc::Receiver<u32>>,
}
fn installed(path: &Path, mode: u32) -> Result<(), NoArmError> {
    use std::os::unix::fs::MetadataExt;
    for ancestor in path.ancestors() {
        let m = std::fs::symlink_metadata(ancestor).map_err(|_| NoArmError::Installation)?;
        if m.file_type().is_symlink() || m.uid() != 0 || m.gid() != 0 || m.mode() & 0o022 != 0 {
            return Err(NoArmError::Installation);
        }
        if ancestor == path {
            if !m.is_file() || m.nlink() != 1 || m.mode() & 0o7777 != mode {
                return Err(NoArmError::Installation);
            }
        } else if !m.is_dir() {
            return Err(NoArmError::Installation);
        }
    }
    Ok(())
}
pub(crate) fn prepare_window(original: tauri::WebviewWindow) -> Result<PreparedNoArm, NoArmError> {
    tokio::runtime::Handle::try_current().map_err(|_| NoArmError::Runtime)?;
    let permit = SessionPermit::reserve().map_err(|_| NoArmError::Parent)?;
    let exe = std::env::current_exe().map_err(|_| NoArmError::Installation)?;
    let directory = exe.parent().ok_or(NoArmError::Installation)?;
    let executable = directory.join("lanvox-production-noarm-qualification");
    installed(&executable, 0o755)?;
    installed(Path::new(CONFIG), 0o644)?;
    for extra in [
        "/usr/share/lanvox/pipewire/capture-client.conf.d",
        "/usr/share/lanvox/pipewire/client.conf",
    ] {
        match std::fs::symlink_metadata(extra) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(NoArmError::Installation),
        }
    }
    let (channel, child_control) = wire::pair().map_err(|_| NoArmError::Transport)?;
    let (announce, announced) = mpsc::sync_channel(1);
    let (authority, binding) = CaptureAuthority::pair();
    let guard = AuthorityGuard::new(Some(authority.clone()));
    let control = Arc::new(Mutex::new(NoArmControl {
        channel,
        phase: 0,
        source: 0,
        format: None,
        sample: None,
        _binding: binding,
    }));
    let parent = ParentLease::begin_with_authority(original, Some(authority.clone()))
        .map_err(|_| NoArmError::Parent)?;
    let launch = NoArmLaunch {
        executable,
        child_control,
        control,
        announce,
    };
    guard.disarm();
    Ok(PreparedNoArm {
        authority: Some(authority),
        resources: Some(Resources {
            parent,
            permit,
            launch,
        }),
        announced: Some(announced),
    })
}
impl PreparedNoArm {
    pub(crate) fn start(mut self) -> Result<NoArmOperation, Box<Self>> {
        if tokio::runtime::Handle::try_current().is_err() {
            return Err(Box::new(self));
        }
        let guard = AuthorityGuard::new(self.authority.clone());
        let Resources {
            parent,
            permit,
            launch,
        } = self.resources.take().expect("sole noarm preparation");
        let control = launch.control.clone();
        // Announcement receiver is installed at preparation, never a numeric PID source.
        let announced = self
            .announced
            .take()
            .expect("original announcement receiver");
        let session = super::begin_configured(
            parent,
            async { Connection::session().await },
            permit,
            Launch::NativeNoArm(Box::new(launch)),
            TestFault::None,
        );
        self.authority.take();
        guard.disarm();
        Ok(NoArmOperation {
            session,
            control,
            announced: Mutex::new(announced),
        })
    }
}
impl Drop for PreparedNoArm {
    fn drop(&mut self) {
        if let Some(authority) = &self.authority {
            authority.invalidate();
        }
    }
}
impl NoArmLaunch {
    pub(super) fn command(
        self,
        source: u32,
        receiver: crate::linux_fd_import::ImportReceiver,
    ) -> (
        Command,
        Duration,
        Option<mpsc::SyncSender<u32>>,
        Arc<Mutex<NoArmControl>>,
    ) {
        self.control
            .lock()
            .expect("original unpublished native source")
            .source = source;
        let mut command = Command::new(self.executable);
        command
            .args([
                "--native-no-arm".to_owned(),
                std::process::id().to_string(),
                source.to_string(),
            ])
            .env_clear()
            .stdin(receiver.into_original_stdio())
            .stdout(self.child_control)
            .stderr(Stdio::null());
        (
            command,
            Duration::from_secs(10),
            Some(self.announce),
            self.control,
        )
    }
}
impl NoArmOperation {
    pub(crate) fn announced_child(&self) -> Option<u32> {
        self.announced.lock().ok()?.try_recv().ok()
    }
    pub(crate) fn child(&self) -> Option<Observation> {
        self.session.child()
    }
    pub(crate) fn custody(&self) -> CustodyObservation {
        self.session.observe_custody()
    }
    pub(crate) fn cleanup(&self) -> RetainedTask<ChildCleanup> {
        self.session.observe_cleanup()
    }
    pub(crate) fn original_cleanup_status(&self) -> OriginalCleanupStatus {
        self.session.original_cleanup_status()
    }
    pub(crate) fn is_current(&self) -> bool {
        self.session.shared.probe_remote_current().is_ok()
    }
    pub(crate) fn poll(&self) -> Result<NoArmProgress, NoArmError> {
        let mut c = self.control.lock().map_err(|_| NoArmError::Unavailable)?;
        let Some(record) = wire::receive(&c.channel).map_err(|_| NoArmError::Transport)? else {
            return Ok(NoArmProgress::Pending);
        };
        match (c.phase, record) {
            (0, Record::Ready(f)) => {
                wire::format(f, c.source).map_err(|_| NoArmError::Transport)?;
                c.format = Some(f);
                c.phase = 1;
                Ok(NoArmProgress::Ready(f.source_node))
            }
            (
                1,
                Record::Sample {
                    status,
                    elapsed_ns,
                    steps,
                },
            ) => {
                let f = c.format.ok_or(NoArmError::Protocol)?;
                wire::live(status, f.input_node).map_err(|_| NoArmError::Transport)?;
                if elapsed_ns < wire::OBSERVE_NS || steps < 2 || status.stream_state != 3 {
                    return Err(NoArmError::Protocol);
                }
                let summary = NoArmSummary {
                    elapsed_ns,
                    steps,
                    input: f.input_node,
                };
                c.sample = Some(summary);
                c.phase = 2;
                Ok(NoArmProgress::Sample(summary))
            }
            (3, Record::Stopped(status)) => {
                wire::stopped(status).map_err(|_| NoArmError::Transport)?;
                c.phase = 4;
                Ok(NoArmProgress::Stopped)
            }
            _ => {
                c.phase = 5;
                Err(NoArmError::Protocol)
            }
        }
    }
    pub(crate) fn verify_eof_after_actual_wait(&self) -> Result<(), NoArmError> {
        let c = self.control.lock().map_err(|_| NoArmError::Unavailable)?;
        if c.phase != 4 {
            return Err(NoArmError::Protocol);
        }
        match wire::receive(&c.channel) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
            _ => Err(NoArmError::Protocol),
        }
    }
    pub(crate) fn stop_after_sample(&self) -> Result<(), NoArmError> {
        if !self.is_current() {
            return Err(NoArmError::Unavailable);
        }
        let mut c = self.control.lock().map_err(|_| NoArmError::Unavailable)?;
        if c.phase != 2 || c.sample.is_none() {
            return Err(NoArmError::Protocol);
        }
        wire::send(&c.channel, Record::Stop).map_err(|_| NoArmError::Transport)?;
        c.phase = 3;
        Ok(())
    }
}
