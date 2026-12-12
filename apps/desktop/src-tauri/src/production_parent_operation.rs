//! Closed original operation factory under owner-private production_driver.
//! Runtime/helper installation and the complete P1 path remain qualification gates.
use super::production_transport::{self, HelperChannels, ParentChannels};
use super::{binding::ProductionFrameBinding, production_control_codec::Identity};
use crate::linux_portal_parent::{ParentError, ParentLease};
use crate::linux_portal_session::{child, SessionPermit};
use lanvox_video::{
    prepare_linux_raw_capture_with_authority, CaptureAuthority, CaptureGate, CaptureSize,
    LinuxRawCaptureIngress, LinuxRawCaptureOptions, LinuxRawFrameCapturer,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_OPERATION: AtomicU64 = AtomicU64::new(1);
const CONFIG: &str = "/usr/share/lanvox/pipewire/capture-client.conf";
#[derive(Debug)]
pub(crate) enum PreparationError {
    Unavailable,
    Parent(ParentError),
    Raw,
    Transport,
    Installation,
}

/// All source inputs are internally acquired; caller supplies original window only.
pub(crate) struct PreparedProduction {
    authority: Option<CaptureAuthority>,
    resources: Option<PreparedResources>,
}
struct PreparedResources {
    parent: ParentLease,
    permit: SessionPermit,
    launch: ProductionLaunch,
}
/// Original Session can hold/consume this opaque launch, never recombine fields.
pub(crate) struct ProductionLaunch {
    identity: Identity,
    ingress: LinuxRawCaptureIngress,
    parent_channels: ParentChannels,
    helper_channels: HelperChannels,
    executable: PathBuf,
}
pub(crate) struct ProductionOperation {
    session: child::DiagnosticSession,
}
impl ProductionOperation {
    /// Own sealed lifecycle evidence only; not media join/manager confirmation.
    pub(crate) fn original_cleanup_status(
        &self,
    ) -> crate::linux_portal_session::OriginalCleanupStatus {
        self.session.original_cleanup_status()
    }
    #[cfg(test)]
    pub(crate) fn qualification_child(&self) -> Option<crate::linux_child_lifetime::Observation> {
        self.session.child()
    }
    #[cfg(test)]
    pub(crate) fn qualification_custody(&self) -> crate::linux_portal_session::CustodyObservation {
        self.session.observe_custody()
    }
    pub(crate) fn cancel(&self) {
        self.session.cancel();
    }
    pub(crate) fn observe_cleanup(
        &self,
    ) -> crate::linux_retained_task::RetainedTask<child::ChildCleanup> {
        self.session.observe_cleanup()
    }
    pub(crate) async fn stop_and_wait(
        self,
    ) -> Result<child::ChildCleanup, crate::linux_retained_task::WorkerFailure> {
        self.session.stop_and_wait().await
    }
}

// Internal fixed installation check, not a caller path/config override. Exact
// package allowlist and dependency no-stderr contract still require main review.
fn installed_file(path: &Path) -> Result<(), PreparationError> {
    use std::os::unix::fs::MetadataExt;
    for ancestor in path.ancestors() {
        let metadata =
            std::fs::symlink_metadata(ancestor).map_err(|_| PreparationError::Installation)?;
        if metadata.file_type().is_symlink() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0
        {
            return Err(PreparationError::Installation);
        }
    }
    if !path.is_file() {
        return Err(PreparationError::Installation);
    }
    Ok(())
}
fn installed_helper() -> Result<PathBuf, PreparationError> {
    let application = std::env::current_exe().map_err(|_| PreparationError::Installation)?;
    let executable = application
        .parent()
        .ok_or(PreparationError::Installation)?
        .join("lanvox-linux-capture-helper");
    installed_file(&executable)?;
    installed_file(Path::new(CONFIG))?;
    // A .d directory or alternate client.conf changes native configuration;
    // package installation must reject those override candidates explicitly.
    for extra in [
        "/usr/share/lanvox/pipewire/capture-client.conf.d",
        "/usr/share/lanvox/pipewire/client.conf",
    ] {
        match std::fs::symlink_metadata(extra) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(PreparationError::Installation),
        }
    }
    Ok(executable)
}
pub(crate) fn prepare_window(
    original: tauri::WebviewWindow,
) -> Result<(PreparedProduction, LinuxRawFrameCapturer, CaptureGate), PreparationError> {
    tokio::runtime::Handle::try_current().map_err(|_| PreparationError::Unavailable)?;
    let permit = SessionPermit::reserve().map_err(PreparationError::Parent)?;
    let executable = installed_helper()?;
    let (authority, binding) = CaptureAuthority::pair();
    let guard = crate::linux_capture_authority::AuthorityGuard::new(Some(authority.clone()));
    let (capturer, ingress, gate) = prepare_linux_raw_capture_with_authority(
        LinuxRawCaptureOptions {
            max_native: CaptureSize {
                width: 3840,
                height: 2160,
            },
            max_fps: 15,
        },
        binding,
    )
    .map_err(|_| PreparationError::Raw)?;
    let (parent_channels, helper_channels) =
        production_transport::factory().map_err(|_| PreparationError::Transport)?;
    let operation = NEXT_OPERATION
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |next| {
            next.checked_add(1)
        })
        .map_err(|_| PreparationError::Unavailable)?;
    // Epoch1 belongs to this unique process-lifetime operation; IDs correlate,
    // original parent/raw/Session authority remains the authorization.
    let identity = Identity::new(operation, 1).map_err(|_| PreparationError::Unavailable)?;
    #[cfg(test)]
    super::qualification::allocated(identity);
    let parent = ParentLease::begin_with_authority(original, Some(authority.clone()))
        .map_err(PreparationError::Parent)?;
    let prepared = PreparedProduction {
        authority: Some(authority),
        resources: Some(PreparedResources {
            parent,
            permit,
            launch: ProductionLaunch {
                identity,
                ingress,
                parent_channels,
                helper_channels,
                executable,
            },
        }),
    };
    guard.disarm();
    Ok((prepared, capturer, gate))
}
impl PreparedProduction {
    #[cfg(all(test, feature = "fd-import-fixture"))]
    pub(crate) fn start(self) -> Result<ProductionOperation, PreparationError> {
        tokio::runtime::Handle::try_current().map_err(|_| PreparationError::Unavailable)?;
        Ok(self.start_in_original_runtime())
    }
    // Caller has checked and retained the original runtime before dispatch.
    fn start_in_original_runtime(mut self) -> ProductionOperation {
        let guard = crate::linux_capture_authority::AuthorityGuard::new(self.authority.clone());
        let PreparedResources {
            parent,
            permit,
            launch,
        } = self.resources.take().expect("original preparation");
        let session = child::begin_production(parent, permit, launch);
        drop(self.authority.take());
        guard.disarm();
        ProductionOperation { session }
    }
}
impl Drop for PreparedProduction {
    fn drop(&mut self) {
        if let Some(authority) = &self.authority {
            authority.invalidate();
        }
    }
}
impl ProductionLaunch {
    pub(crate) fn install_original(
        self,
        mut bundle: child::PortalChildBundle,
        receiver: crate::linux_fd_import::ImportReceiver,
    ) -> Result<
        (
            super::ProductionDriver,
            crate::linux_child_escrow::CleanupObserver<child::PortalChildBundle>,
        ),
        Box<child::PortalChildBundle>,
    > {
        let source = match bundle.production_source_node() {
            Ok(source) => source,
            Err(_) => return Err(Box::new(bundle)),
        };
        let authority = bundle.production_original_authority();
        let (command, binding, access, identity) = match self.into_original(source, receiver) {
            Ok(parts) => parts,
            Err(_) => {
                authority.invalidate();
                return Err(Box::new(bundle));
            }
        };
        if bundle.install_production_binding(binding, &access).is_err() {
            authority.invalidate();
            return Err(Box::new(bundle));
        }
        super::ProductionDriver::start_actual(command, bundle, authority, access, identity, source)
    }
    pub(crate) fn import_identity(&self) -> crate::linux_fd_import::ImportIdentity {
        crate::linux_fd_import::ImportIdentity::new(
            std::num::NonZeroU64::new(self.identity.operation()).unwrap(),
            std::num::NonZeroU64::new(self.identity.epoch()).unwrap(),
        )
    }
    /// Original acquired portal node is supplied by the actual Session owner,
    /// not an external source selector. Source maximum follows native 0.3.48 %d.
    fn into_original(
        self,
        source_node: u32,
        receiver: crate::linux_fd_import::ImportReceiver,
    ) -> Result<
        (
            Command,
            ProductionFrameBinding,
            super::DriverAccess,
            Identity,
        ),
        PreparationError,
    > {
        if source_node == 0 || source_node > i32::MAX as u32 {
            return Err(PreparationError::Unavailable);
        }
        let (control_child, data_child) = self.helper_channels.into_stdio();
        let (binding, access) = ProductionFrameBinding::from_original_factory(
            self.ingress,
            self.identity,
            source_node,
            self.parent_channels,
        )
        .map_err(|_| PreparationError::Transport)?;
        let mut command = Command::new(self.executable);
        command
            .args([
                "--production-capture".to_owned(),
                std::process::id().to_string(),
                self.identity.operation().to_string(),
                self.identity.epoch().to_string(),
                source_node.to_string(),
            ])
            .env_clear()
            .stdin(receiver.into_original_stdio())
            .stdout(control_child)
            .stderr(data_child);
        Ok((command, binding, access, self.identity))
    }
}

#[path = "linux_screen_share_manager.rs"]
pub(crate) mod manager;
