use super::*;

fn identifier(id: u64) -> ParentIdentifier {
    x11_identifier(id, 0xabc).unwrap()
}

#[test]
fn xid_is_hex_nonzero_and_scoped_to_an_acquisition() {
    assert_eq!(x11_identifier(7, 0).err(), Some(ParentError::Unavailable));
    let parent = x11_identifier(7, 0xfedcba).unwrap();
    assert_eq!(parent.as_str(), "x11:fedcba");
    assert_eq!(parent.operation, 7);
    assert_eq!(parent.surface_generation, 7);
    assert!(parent != x11_identifier(8, 0xfedcba).unwrap());
}

#[test]
fn queued_cancel_is_not_a_release_ack_before_owner_dispatch() {
    let control = Control::new().unwrap();
    control.revoke(ParentError::Cancelled);
    assert_eq!(control.parent().err(), Some(ParentError::Cancelled));
    assert!(control.state.lock().unwrap().release.is_none());
    // The actual acquisition closure calls this only once it observes cancel,
    // before acquiring any GTK object. Queue acceptance alone never calls it.
    control.finish_empty(ParentError::Cancelled);
    assert_eq!(
        control.state.lock().unwrap().release,
        Some(ReleaseOutcome::Released)
    );
}

#[test]
fn cancellation_during_native_acquire_rejects_publication_but_retains_release_debt() {
    let control = Control::new().unwrap();
    control.revoke(ParentError::Cancelled);
    assert!(!control.install(identifier(1)));
    assert_eq!(control.state.lock().unwrap().phase, Phase::Owned);
    assert!(control.state.lock().unwrap().release.is_none());
    assert!(!control.current(&identifier(1)));
    control.finish_release(ReleaseOutcome::Released);
    assert_eq!(control.state.lock().unwrap().phase, Phase::Released);
}

#[test]
fn revocation_invalidates_a_previously_copied_parent_synchronously() {
    let control = Control::new().unwrap();
    let parent = identifier(3);
    assert!(control.install(parent.clone()));
    assert!(control.current(&parent));
    assert!(!control.current(&identifier(4)));
    let mut forged = parent.clone();
    forged.value = "x11:def".into();
    assert!(!control.current(&forged));
    control.revoke(ParentError::SurfaceInvalidated);
    assert!(!control.current(&parent));
    assert_eq!(
        control.parent().err(),
        Some(ParentError::SurfaceInvalidated)
    );
    assert!(control.state.lock().unwrap().release.is_none());
    control.finish_release(ReleaseOutcome::WindowGone);
    assert_eq!(
        control.state.lock().unwrap().release,
        Some(ReleaseOutcome::WindowGone)
    );
}

#[test]
fn repeated_stop_enqueues_once_and_dispatch_failure_can_be_retried() {
    let control = Control::new().unwrap();
    assert!(control.install(identifier(1)));
    control.revoke(ParentError::Cancelled);
    assert!(control.claim_dispatch());
    assert!(!control.claim_dispatch());
    assert!(control.state.lock().unwrap().release.is_none());
    control.rejected_dispatch();
    assert!(control.claim_dispatch());
    assert!(!control.claim_dispatch());
    control.finish_release(ReleaseOutcome::Released);
    assert!(!control.claim_dispatch());
}

#[test]
fn timeout_revocation_survives_later_cancel_and_never_fabricates_release() {
    let control = Control::new().unwrap();
    assert!(control.install(identifier(9)));
    control.revoke(ParentError::TimedOut);
    assert!(control.claim_dispatch());
    // A blocked UI leaves both its release debt and registry slot intact.
    control.revoke(ParentError::Cancelled);
    assert_eq!(control.parent().err(), Some(ParentError::TimedOut));
    assert_eq!(control.state.lock().unwrap().phase, Phase::Owned);
    assert!(control.state.lock().unwrap().release.is_none());
}

#[test]
fn original_surface_remains_quarantined_until_exact_entry_is_removed() {
    let mut owners = OwnerTable::new();
    assert!(owners
        .insert(1, "original-surface", "original-owner")
        .is_ok());
    assert_eq!(
        owners.insert(2, "original-surface", "successor"),
        Err(("original-surface", "successor"))
    );
    assert!(owners.remove(2).is_none());
    assert_eq!(
        owners.remove(1),
        Some(("original-surface", "original-owner"))
    );
    assert!(owners.insert(2, "original-surface", "successor").is_ok());
    // A late old release never removes the replacement's entry.
    assert!(owners.remove(1).is_none());
    assert_eq!(owners.remove(2), Some(("original-surface", "successor")));
}

#[test]
fn same_operation_cannot_be_reused_and_owner_table_is_bounded() {
    let mut owners = OwnerTable::new();
    assert!(owners.insert(1, 10, 100).is_ok());
    assert_eq!(owners.insert(1, 11, 101), Err((11, 101)));
    for id in 2..=OWNER_LIMIT as u64 {
        assert!(owners.insert(id, id + 10, id).is_ok());
    }
    assert_eq!(owners.entries.len(), OWNER_LIMIT);
    assert_eq!(owners.insert(100, 1000, 100), Err((1000, 100)));
    assert!(owners.remove(1).is_some());
    assert!(owners.insert(100, 1000, 100).is_ok());
}

#[test]
fn unpolled_parent_wait_retains_cancellation_until_future_drop() {
    let control = Control::new().unwrap();
    let releases = std::cell::Cell::new(0);
    let future = await_parent_owned(
        &control,
        || releases.set(releases.get() + 1),
        MAIN_THREAD_TIMEOUT,
    );
    assert!(!control.revoked());
    assert_eq!(releases.get(), 0);
    drop(future);
    assert_eq!(control.parent().err(), Some(ParentError::Cancelled));
    assert_eq!(releases.get(), 1);
    assert!(control.state.lock().unwrap().release.is_none());
}

#[tokio::test]
async fn pending_parent_wait_drop_revokes_without_release_ack() {
    use std::task::{Context, Poll, Waker};
    let control = Control::new().unwrap();
    let releases = std::cell::Cell::new(0);
    let mut future = Box::pin(await_parent_owned(
        &control,
        || releases.set(releases.get() + 1),
        MAIN_THREAD_TIMEOUT,
    ));
    let mut context = Context::from_waker(Waker::noop());
    assert!(matches!(future.as_mut().poll(&mut context), Poll::Pending));
    assert!(!control.revoked());
    assert_eq!(releases.get(), 0);
    drop(future);
    assert_eq!(control.parent().err(), Some(ParentError::Cancelled));
    assert_eq!(releases.get(), 1);
    assert!(control.state.lock().unwrap().release.is_none());
}

#[tokio::test]
async fn successful_parent_wait_keeps_original_parent_current() {
    let control = Control::new().unwrap();
    let parent = identifier(17);
    assert!(control.install(parent.clone()));
    let releases = std::cell::Cell::new(0);
    let result = await_parent_owned(
        &control,
        || releases.set(releases.get() + 1),
        MAIN_THREAD_TIMEOUT,
    )
    .await;
    assert!(result == Ok(parent.clone()));
    assert!(control.current(&parent));
    assert_eq!(releases.get(), 0);
    assert!(control.state.lock().unwrap().release.is_none());
}

#[tokio::test]
async fn failed_parent_wait_preserves_first_reason_and_only_dispatches_release() {
    for reason in [ParentError::TimedOut, ParentError::SurfaceInvalidated] {
        let control = Control::new().unwrap();
        if reason == ParentError::SurfaceInvalidated {
            control.revoke(reason);
        }
        let releases = std::cell::Cell::new(0);
        let result = await_parent_owned(
            &control,
            || releases.set(releases.get() + 1),
            Duration::from_millis(1),
        )
        .await;
        assert_eq!(result.err(), Some(reason));
        assert_eq!(releases.get(), 1);
        control.revoke(ParentError::Cancelled);
        assert_eq!(control.parent().err(), Some(reason));
        assert!(control.state.lock().unwrap().release.is_none());
    }
}

fn bounded_fixture_read(path: &std::path::Path, limit: usize) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .expect("Cannot open fixture evidence")
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .expect("Cannot read fixture evidence");
    assert!(bytes.len() <= limit, "Fixture evidence exceeds bound");
    bytes
}

fn x11_listener_inode(raw: &str, path: &str) -> Result<u64, &'static str> {
    if raw.len() > 1024 * 1024 {
        return Err("Unix socket table exceeds byte bound");
    }
    let mut lines = raw.lines();
    let header: Vec<_> = lines
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    if header
        != [
            "Num", "RefCount", "Protocol", "Flags", "Type", "St", "Inode", "Path",
        ]
    {
        return Err("Unexpected Unix socket table header");
    }
    let mut found = None;
    for (index, line) in lines.enumerate() {
        if index >= 4096 {
            return Err("Unix socket table exceeds entry bound");
        }
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 8 || fields[7] != path {
            continue;
        }
        let flags = u32::from_str_radix(fields[3], 16).map_err(|_| "Invalid socket flags")?;
        // SO_ACCEPTCONN distinguishes the listener from accepted streams which
        // can retain the same pathname. Never accept an abstract @pathname.
        if flags & 0x0001_0000 == 0 || fields[4] != "0001" || fields[5] != "01" {
            continue;
        }
        let inode = fields[6]
            .parse::<u64>()
            .map_err(|_| "Invalid socket inode")?;
        if inode == 0 || found.replace(inode).is_some() {
            return Err("Ambiguous Unix socket listener");
        }
    }
    found.ok_or("Owned X11 listener missing")
}

#[test]
fn x11_listener_requires_exact_path_listening_stream_and_unique_inode() {
    let header = "Num RefCount Protocol Flags Type St Inode Path\n";
    let path = "/tmp/.X11-unix/X31";
    let unrelated = "0: 2 00000000 00010000 0001 01 80 /tmp/.X11-unix/X310\n";
    let abstract_socket = "1: 2 00000000 00010000 0001 01 81 @/tmp/.X11-unix/X31\n";
    let accepted = "2: 2 00000000 00000000 0001 03 82 /tmp/.X11-unix/X31\n";
    let listener = "3: 2 00000000 00010000 0001 01 83 /tmp/.X11-unix/X31\n";
    let raw = format!("{header}{unrelated}{abstract_socket}{accepted}{listener}");
    assert_eq!(x11_listener_inode(&raw, path), Ok(83));
    assert!(x11_listener_inode(&format!("{raw}{listener}"), path).is_err());
    assert!(x11_listener_inode(&format!("{header}{accepted}{abstract_socket}"), path).is_err());
    assert!(x11_listener_inode(&format!("{header}{}", unrelated.repeat(4097)), path).is_err());
    assert!(x11_listener_inode(&"x".repeat(1024 * 1024 + 1), path).is_err());
}

pub(super) fn assert_private_x11_fixture() {
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    let uid = std::fs::metadata("/proc/self").unwrap().uid();
    let directory = |path: &Path| {
        assert_eq!(path.canonicalize().unwrap(), path);
        let metadata = std::fs::symlink_metadata(path).unwrap();
        assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
        assert_eq!(metadata.uid(), uid);
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
    };
    let root = PathBuf::from(
        std::env::var_os("LANVOX_PARENT_TEST_FIXTURE").expect("Use owned parent fixture script"),
    );
    assert!(root.is_absolute());
    directory(&root);
    assert!(root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("fixture-"));
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let checkout_parent = repo.join(".packaging/linux-parent-tests");
    let runner_parent = std::env::var_os("RUNNER_TEMP").map(|value| {
        PathBuf::from(value)
            .canonicalize()
            .unwrap()
            .join("lanvox-parent-tests")
    });
    assert!(
        root.parent() == Some(checkout_parent.as_path())
            || runner_parent
                .as_ref()
                .is_some_and(|parent| root.parent() == Some(parent.as_path()))
    );
    let marker = root.join(".lanvox-parent-fixture");
    let metadata = std::fs::symlink_metadata(&marker).unwrap();
    assert!(metadata.is_file() && !metadata.file_type().is_symlink());
    assert_eq!(metadata.uid(), uid);
    assert_eq!(
        std::fs::read_to_string(marker).unwrap(),
        "LanVox isolated parent test fixture v1\n"
    );
    for (key, suffix) in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("XDG_CONFIG_DIRS", "config"),
        ("XDG_DATA_DIRS", "data"),
    ] {
        let path = root.join(suffix);
        assert_eq!(Path::new(&std::env::var_os(key).unwrap()), path);
        directory(&path);
    }
    let bus = format!("unix:path={}", root.join("bus").display());
    assert_eq!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), bus);
    assert_eq!(std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap(), bus);
    assert!(!std::env::vars_os().any(|(key, _)| key.to_string_lossy().starts_with("DBUS_STARTER_")));
    assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
    assert_eq!(std::env::var("GDK_BACKEND").unwrap(), "x11");
    let display = std::env::var("DISPLAY").unwrap();
    let number = display.strip_prefix(':').expect("Private display number");
    assert!(!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()));
    assert_eq!(number.parse::<u32>().unwrap().to_string(), number);
    let display_record = root.join("xvfb-display");
    let metadata = std::fs::symlink_metadata(&display_record).unwrap();
    assert!(metadata.is_file() && !metadata.file_type().is_symlink());
    assert_eq!(metadata.uid(), uid);
    assert_eq!(
        std::fs::read_to_string(display_record).unwrap(),
        format!("{number}\n")
    );
    for (prefix, executable, arguments) in [
        (
            "XVFB",
            "Xvfb",
            vec![
                "-displayfd".to_owned(),
                "1".to_owned(),
                "-screen".to_owned(),
                "0".to_owned(),
                "800x600x24".to_owned(),
                "-nolisten".to_owned(),
                "tcp".to_owned(),
                "-ac".to_owned(),
            ],
        ),
        (
            "BUS",
            "dbus-daemon",
            vec![
                "--nofork".to_owned(),
                format!("--config-file={}", root.join("bus.conf").display()),
            ],
        ),
    ] {
        let pid: u32 = std::env::var(format!("LANVOX_PARENT_TEST_{prefix}_PID"))
            .unwrap()
            .parse()
            .unwrap();
        let starttime: u64 = std::env::var(format!("LANVOX_PARENT_TEST_{prefix}_STARTTIME"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(pid > 1 && starttime > 0);
        let process = PathBuf::from(format!("/proc/{pid}"));
        let identity = || {
            assert_eq!(std::fs::metadata(&process).unwrap().uid(), uid);
            assert_eq!(
                std::fs::read_link(process.join("exe"))
                    .unwrap()
                    .file_name()
                    .unwrap(),
                executable
            );
            let stat = bounded_fixture_read(&process.join("stat"), 65536);
            let stat = std::str::from_utf8(&stat).unwrap();
            let (head, fields) = stat.rsplit_once(") ").unwrap();
            assert!(head.starts_with(&format!("{pid} (")));
            assert_eq!(
                fields.split_whitespace().nth(19).unwrap().parse::<u64>(),
                Ok(starttime)
            );
            let command = bounded_fixture_read(&process.join("cmdline"), 65536);
            let actual: Vec<_> = command
                .split(|byte| *byte == 0)
                .filter(|field| !field.is_empty())
                .skip(1)
                .collect();
            let expected: Vec<_> = arguments.iter().map(String::as_bytes).collect();
            assert_eq!(actual, expected);
        };
        identity();
        if prefix == "XVFB" {
            // Xorg os/utils.c's -displayfd branch sets nolock=TRUE; readiness
            // closes displayfd (os/connection.c). A .XN-lock assumption is wrong.
            // Prove the exact filesystem listener belongs to the already checked
            // owned Xvfb via kernel socket inode/fd evidence, without connecting.
            let socket = PathBuf::from(format!("/tmp/.X11-unix/X{number}"));
            assert_eq!(socket.canonicalize().unwrap(), socket);
            let metadata = std::fs::symlink_metadata(&socket).unwrap();
            assert!(metadata.file_type().is_socket());
            assert_eq!(metadata.uid(), uid);
            let table = bounded_fixture_read(Path::new("/proc/net/unix"), 1024 * 1024);
            let inode = x11_listener_inode(
                std::str::from_utf8(&table).unwrap(),
                socket.to_str().unwrap(),
            )
            .expect("Cannot prove private X11 listener");
            let expected = PathBuf::from(format!("socket:[{inode}]"));
            let mut owned = false;
            for (index, entry) in std::fs::read_dir(process.join("fd")).unwrap().enumerate() {
                assert!(index < 4096, "Owned Xvfb descriptor bound exceeded");
                match std::fs::read_link(entry.unwrap().path()) {
                    Ok(link) => owned |= link == expected,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => panic!("Cannot inspect owned Xvfb descriptor"),
                }
            }
            assert!(owned, "X11 listener does not belong to owned Xvfb");
        }
        identity();
    }
}

fn drain_gtk_until(mut complete: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let context = gtk::glib::MainContext::default();
    while !complete() {
        assert!(std::time::Instant::now() < deadline, "GTK fixture deadline");
        context.iteration(false);
        std::thread::yield_now();
    }
}

#[test]
#[ignore = "requires an owned private Xvfb and bus parent fixture script"]
fn private_x11_parent_lifecycle() {
    // Every guard completes before gtk::init can connect to any display/bus.
    assert_private_x11_fixture();
    gtk::init().expect("Private GTK initialization failed");
    assert!(gtk::is_initialized_main_thread());
    assert!(gtk::gdk::Display::default()
        .unwrap()
        .downcast::<gdkx11::X11Display>()
        .is_ok());
    let application = gtk::Application::new(None, gtk::gio::ApplicationFlags::NON_UNIQUE);
    application
        .register(None::<&gtk::gio::Cancellable>)
        .expect("Private GTK application registration failed");
    let window = gtk::ApplicationWindow::new(&application);
    window.set_title("LanVox parent fixture");
    window.set_default_size(160, 96);
    window.show_all();
    drain_gtk_until(|| window.is_mapped() && window.window().is_some());
    let original_surface = window.window().unwrap();
    let original_xid = original_surface
        .clone()
        .downcast::<gdkx11::X11Window>()
        .unwrap()
        .xid();

    let allocate = || {
        NEXT_OPERATION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .unwrap()
    };
    let cancelled_id = allocate();
    let cancelled = Control::new().unwrap();
    cancelled.revoke(ParentError::Cancelled);
    acquire_native_window(window.clone(), cancelled_id, cancelled.clone());
    assert_eq!(Arc::strong_count(&cancelled), 1);
    assert_eq!(
        cancelled.state.lock().unwrap().release,
        Some(ReleaseOutcome::Released)
    );
    OWNERS.with(|owners| assert!(!owners.borrow().entries.contains_key(&cancelled_id)));
    let id = allocate();
    let control = Control::new().unwrap();
    acquire_native_window(window.clone(), id, control.clone());
    let parent = control.parent().unwrap().unwrap();
    assert_eq!(parent.as_str(), format!("x11:{original_xid:x}"));
    assert!(control.current(&parent));
    OWNERS.with(|owners| {
        let owners = owners.borrow();
        let (surface, entry) = &owners.entries[&id];
        assert!(surface == &original_surface && entry.window == window);
    });

    let conflict = Control::new().unwrap();
    acquire_native_window(window.clone(), allocate(), conflict.clone());
    assert_eq!(conflict.parent().err(), Some(ParentError::Busy));
    assert!(control.current(&parent));
    assert_eq!(
        conflict.state.lock().unwrap().release,
        Some(ReleaseOutcome::Released)
    );
    control.revoke(ParentError::Cancelled);
    release_native(id);
    release_native(id);
    assert_eq!(Arc::strong_count(&control), 1, "native observers detached");
    assert_eq!(
        control.state.lock().unwrap().release,
        Some(ReleaseOutcome::Released)
    );

    // Unmap revokes synchronously; until the owner idle runs, this exact native
    // surface remains quarantined, even if it is remapped immediately.
    let id = allocate();
    let control = Control::new().unwrap();
    acquire_native_window(window.clone(), id, control.clone());
    let parent = control.parent().unwrap().unwrap();
    let observer = ParentAuthorization::new(control.clone(), parent.clone()).unwrap();
    let mut invalidation = Box::pin(observer.invalidated());
    let mut poll_context = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(invalidation.as_mut().poll(&mut poll_context).is_pending());
    window.hide();
    assert!(!control.current(&parent));
    assert!(!observer.is_current());
    assert!(invalidation.as_mut().poll(&mut poll_context).is_ready());
    drop(invalidation);
    assert_eq!(
        control.parent().err(),
        Some(ParentError::SurfaceInvalidated)
    );
    assert!(control.state.lock().unwrap().release.is_none());
    window.show_all();
    assert!(window.is_mapped());
    assert!(window.window().as_ref() == Some(&original_surface));
    let conflict = Control::new().unwrap();
    acquire_native_window(window.clone(), allocate(), conflict.clone());
    assert_eq!(conflict.parent().err(), Some(ParentError::Busy));
    drain_gtk_until(|| control.state.lock().unwrap().release.is_some());
    // Observation retains only Control/permit, not the real GTK registry entry.
    OWNERS.with(|owners| assert!(!owners.borrow().entries.contains_key(&id)));
    assert!(!observer.is_current());
    drop(observer);
    assert_eq!(Arc::strong_count(&control), 1);

    // Caller control can disappear after requesting retained cleanup; real GTK
    // observers/entry keep ownership until the owner idle releases them.
    let retained_id = allocate();
    let retained = Control::new().unwrap();
    acquire_native_window(window.clone(), retained_id, retained.clone());
    assert!(retained.parent().unwrap().is_some());
    retained.revoke(ParentError::Cancelled);
    defer_release(retained_id);
    let retired = Arc::downgrade(&retained);
    drop(retained);
    assert!(retired.upgrade().is_some());
    drain_gtk_until(|| retired.upgrade().is_none());
    OWNERS.with(|owners| assert!(!owners.borrow().entries.contains_key(&retained_id)));

    dispatched_native_parent_lifecycle(&window);

    let id = allocate();
    let control = Control::new().unwrap();
    acquire_native_window(window.clone(), id, control.clone());
    let parent = control.parent().unwrap().unwrap();
    window.unrealize();
    assert!(!control.current(&parent));
    assert!(control.state.lock().unwrap().release.is_none());
    assert!(original_surface.is_destroyed());
    drain_gtk_until(|| control.state.lock().unwrap().release.is_some());
    assert_eq!(
        control.state.lock().unwrap().release,
        Some(ReleaseOutcome::WindowGone)
    );
    assert_eq!(Arc::strong_count(&control), 1);

    // A distinct GTK window with the same title gets its own native identity.
    // Late release for the old operation cannot touch this successor.
    let replacement = gtk::ApplicationWindow::new(&application);
    replacement.set_title("LanVox parent fixture");
    replacement.set_default_size(128, 72);
    replacement.show_all();
    drain_gtk_until(|| replacement.is_mapped());
    assert!(replacement.window().as_ref() != Some(&original_surface));
    let replacement_id = allocate();
    let replacement_control = Control::new().unwrap();
    acquire_native_window(
        replacement.clone(),
        replacement_id,
        replacement_control.clone(),
    );
    let replacement_parent = replacement_control.parent().unwrap().unwrap();
    release_native(id);
    assert!(replacement_control.current(&replacement_parent));
    replacement.close();
    drain_gtk_until(|| replacement_control.state.lock().unwrap().release.is_some());
    assert!(!replacement_control.current(&replacement_parent));
    assert_eq!(
        replacement_control.state.lock().unwrap().release,
        Some(ReleaseOutcome::WindowGone)
    );
    assert_eq!(Arc::strong_count(&replacement_control), 1);
    window.close();
    release_all_on_main_thread().unwrap();
    OWNERS.with(|owners| assert!(owners.borrow().entries.is_empty()));
    application.quit();
}

#[test]
fn parent_observer_requires_exact_current_acquisition() {
    let control = Control::new().unwrap();
    let parent = identifier(90);
    assert!(ParentAuthorization::new(control.clone(), parent.clone()).is_none());
    assert!(control.install(parent.clone()));
    assert!(ParentAuthorization::new(control.clone(), identifier(91)).is_none());
    let mut wrong_surface = parent.clone();
    wrong_surface.surface_generation += 1;
    assert!(ParentAuthorization::new(control.clone(), wrong_surface).is_none());
    let observer = ParentAuthorization::new(control.clone(), parent.clone()).unwrap();
    let copy = observer.clone();
    assert!(observer.is_current());
    control.revoke(ParentError::SurfaceInvalidated);
    assert!(!observer.is_current());
    assert!(!copy.is_current());
    assert!(ParentAuthorization::new(control, parent).is_none());
}

#[test]
fn dropping_parent_observation_never_cancels_acquisition_or_dispatches_release() {
    use std::task::{Context, Poll, Waker};
    let control = Control::new().unwrap();
    let parent = identifier(92);
    assert!(control.install(parent.clone()));
    let observer = ParentAuthorization::new(control.clone(), parent.clone()).unwrap();
    drop(observer.invalidated()); // Never polled.
    let mut future = Box::pin(observer.invalidated());
    let mut context = Context::from_waker(Waker::noop());
    assert!(matches!(future.as_mut().poll(&mut context), Poll::Pending));
    drop(future);
    drop(observer);
    assert!(control.current(&parent));
    let state = control.state.lock().unwrap();
    assert!(!state.release_dispatched);
    assert!(state.release.is_none());
}

#[test]
fn parent_observation_wakes_on_real_revocation_and_handles_pre_poll_invalidation() {
    use std::task::{Context, Poll, Wake, Waker};
    struct Counter(AtomicUsize);
    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    for before_poll in [false, true] {
        let control = Control::new().unwrap();
        let parent = identifier(93);
        assert!(control.install(parent.clone()));
        let observer = ParentAuthorization::new(control.clone(), parent).unwrap();
        let wake = Arc::new(Counter(AtomicUsize::new(0)));
        let waker = Waker::from(wake.clone());
        let mut context = Context::from_waker(&waker);
        let mut future = Box::pin(observer.invalidated());
        if !before_poll {
            assert!(matches!(future.as_mut().poll(&mut context), Poll::Pending));
        }
        control.revoke(ParentError::SurfaceInvalidated);
        if !before_poll {
            assert!(wake.0.load(Ordering::SeqCst) > 0);
        }
        assert!(matches!(
            future.as_mut().poll(&mut context),
            Poll::Ready(())
        ));
        assert!(!observer.is_current());
        assert!(control.state.lock().unwrap().release.is_none());
    }
}

// A bounded command mailbox stands in for dispatch scheduling only. Tests below
// use the real ParentLease state/guard; only the native fixture executes GTK.
fn queued_parent_dispatcher() -> (ParentDispatcher, std::sync::mpsc::Receiver<ParentCommand>) {
    let (sender, receiver) = std::sync::mpsc::sync_channel(2);
    let dispatch: ParentDispatcher = Arc::new(move |command| {
        sender
            .try_send(command)
            .map_err(|_| ParentError::DispatchRejected)
    });
    (dispatch, receiver)
}

#[test]
fn unpolled_parent_wait_revokes_original_dispatched_acquisition() {
    let (dispatch, receiver) = queued_parent_dispatcher();
    let lease = ParentLease::begin_dispatched(dispatch).unwrap();
    let ParentCommand::Acquire { id, control } = receiver.try_recv().unwrap() else {
        panic!("expected original acquisition");
    };
    assert_eq!(id, lease.id);
    assert!(Arc::ptr_eq(&control, &lease.control));
    drop(lease.await_parent());
    assert!(control.revoked());
    let ParentCommand::Release { id: released } = receiver.try_recv().unwrap() else {
        panic!("expected exact original release");
    };
    assert_eq!(released, id);
    assert!(control.state.lock().unwrap().release.is_none());
    // Scheduling is not acknowledgement; a late acquisition cannot install.
    assert!(!control.install(identifier(id)));
    control.finish_release(ReleaseOutcome::Released);
    drop(lease);
    assert!(receiver.try_recv().is_err());
}

#[test]
fn dropped_unpolled_parent_stop_keeps_exact_release_command() {
    let (dispatch, receiver) = queued_parent_dispatcher();
    let lease = ParentLease::begin_dispatched(dispatch).unwrap();
    let ParentCommand::Acquire { id, control } = receiver.try_recv().unwrap() else {
        panic!("expected acquisition");
    };
    assert!(control.install(identifier(id)));
    drop(lease.stop_and_wait());
    assert!(control.revoked());
    assert!(control.state.lock().unwrap().release.is_none());
    assert!(
        matches!(receiver.try_recv().unwrap(), ParentCommand::Release { id: released } if released == id)
    );
    control.finish_release(ReleaseOutcome::Released);
}

#[test]
fn inline_dispatch_can_publish_before_constructor_returns() {
    let dispatch: ParentDispatcher = Arc::new(|command| {
        if let ParentCommand::Acquire { id, control } = command {
            assert!(control.install(identifier(id)));
        }
        Ok(())
    });
    let lease = ParentLease::begin_dispatched(dispatch).unwrap();
    let parent = lease.control.parent().unwrap().unwrap();
    assert!(lease.is_current(&parent));
    lease.revoke();
    assert!(!lease.is_current(&parent));
    // This synthetic dispatcher provides no GTK release acknowledgement.
    assert!(lease.control.state.lock().unwrap().release.is_none());
}

fn dispatched_native_parent_lifecycle(window: &gtk::ApplicationWindow) {
    use std::task::{Context, Poll, Waker};
    assert!(gtk::is_initialized_main_thread());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let (dispatch, receiver) = queued_parent_dispatcher();
    let lease = ParentLease::begin_dispatched(dispatch).unwrap();
    let id = lease.id;
    let control = lease.control.clone();
    let mut wait = Box::pin(lease.await_parent());
    let mut context = Context::from_waker(Waker::noop());
    assert!(wait.as_mut().poll(&mut context).is_pending());
    let ParentCommand::Acquire {
        id: acquired,
        control: owner_control,
    } = receiver.try_recv().unwrap()
    else {
        panic!("expected acquisition");
    };
    assert_eq!(acquired, id);
    acquire_native_window(window.clone(), acquired, owner_control);
    let Poll::Ready(Ok(parent)) = wait.as_mut().poll(&mut context) else {
        panic!("native acquisition did not complete");
    };
    drop(wait);
    assert!(lease.is_current(&parent));
    let observation = lease.authorization(&parent).unwrap();
    let mut stop = Box::pin(lease.stop_and_wait());
    assert!(stop.as_mut().poll(&mut context).is_pending());
    assert!(!observation.is_current());
    assert!(control.state.lock().unwrap().release.is_none());
    OWNERS.with(|owners| assert!(owners.borrow().entries.contains_key(&id)));
    let ParentCommand::Release { id: released } = receiver.try_recv().unwrap() else {
        panic!("expected original release");
    };
    assert_eq!(released, id);
    release_native(released);
    assert_eq!(
        stop.as_mut().poll(&mut context),
        Poll::Ready(ReleaseOutcome::Released)
    );
    drop(stop);
    OWNERS.with(|owners| assert!(!owners.borrow().entries.contains_key(&id)));
    assert!(window.is_mapped());
    drop(observation);
    assert_eq!(Arc::strong_count(&control), 1);

    // Queued acquisition cancelled before dispatch runs cannot publish a parent.
    let (dispatch, receiver) = queued_parent_dispatcher();
    let lease = ParentLease::begin_dispatched(dispatch).unwrap();
    let id = lease.id;
    let control = lease.control.clone();
    drop(lease.await_parent());
    drop(lease);
    let ParentCommand::Acquire {
        id: acquired,
        control: owner_control,
    } = receiver.try_recv().unwrap()
    else {
        panic!("expected late acquisition");
    };
    assert_eq!(acquired, id);
    acquire_native_window(window.clone(), acquired, owner_control);
    assert_eq!(control.parent().err(), Some(ParentError::Cancelled));
    assert_eq!(
        control.state.lock().unwrap().release,
        Some(ReleaseOutcome::Released)
    );
    let ParentCommand::Release { id: released } = receiver.try_recv().unwrap() else {
        panic!("expected cancellation release");
    };
    assert_eq!(released, id);
    release_native(released);
    OWNERS.with(|owners| assert!(!owners.borrow().entries.contains_key(&id)));
    assert!(window.is_mapped());
    assert_eq!(Arc::strong_count(&control), 1);
}

#[test]
fn authority_is_installed_before_inline_dispatch_and_constructor_failure_revokes() {
    let (authority, _binding) = CaptureAuthority::pair();
    let witness = authority.clone();
    let dispatch: ParentDispatcher = Arc::new(move |command| {
        let ParentCommand::Acquire { control, .. } = command else {
            unreachable!()
        };
        assert!(authority::current(&control.authority));
        assert!(witness.is_current());
        control.revoke(ParentError::SurfaceInvalidated);
        assert!(!witness.is_current());
        Err(ParentError::DispatchRejected)
    });
    assert_eq!(
        ParentLease::begin_dispatched_with_authority(dispatch, Some(authority.clone())).err(),
        Some(ParentError::DispatchRejected)
    );
    assert!(!authority.is_current());

    let (rejected, _binding) = CaptureAuthority::pair();
    let dispatch: ParentDispatcher = Arc::new(|_| Err(ParentError::DispatchRejected));
    assert!(
        ParentLease::begin_dispatched_with_authority(dispatch, Some(rejected.clone())).is_err()
    );
    assert!(!rejected.is_current());
}

#[test]
fn common_revocation_never_fabricates_original_parent_failure() {
    let (authority, _binding) = CaptureAuthority::pair();
    let control = Control::new_with_authority(Some(authority.clone())).unwrap();
    let parent = identifier(991);
    assert!(control.install(parent.clone()));
    let observation = ParentAuthorization::new(control.clone(), parent).unwrap();
    authority.invalidate();
    assert!(!observation.is_current());
    assert_eq!(observation.original_failure(), None);
    control.revoke(ParentError::SurfaceInvalidated);
    assert_eq!(
        observation.original_failure(),
        Some(ParentError::SurfaceInvalidated)
    );
    control.revoke(ParentError::Cancelled);
    assert_eq!(
        observation.original_failure(),
        Some(ParentError::SurfaceInvalidated)
    );
}

#[test]
fn preclosed_authority_never_dispatches_original_window() {
    let (authority, _binding) = CaptureAuthority::pair();
    authority.invalidate();
    let dispatch: ParentDispatcher = Arc::new(|_| panic!("revoked construction dispatched"));
    assert_eq!(
        ParentLease::begin_dispatched_with_authority(dispatch, Some(authority)).err(),
        Some(ParentError::Cancelled)
    );
}

#[test]
fn original_parent_revoke_closes_authority_before_waiting_for_state_lock() {
    let (authority, _binding) = CaptureAuthority::pair();
    let control = Control::new_with_authority(Some(authority.clone())).unwrap();
    let state = control.state.lock().unwrap();
    let original = control.clone();
    let worker = std::thread::spawn(move || original.revoke(ParentError::SurfaceInvalidated));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while authority.is_current() && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    let revoked_while_locked = !authority.is_current();
    assert!(!state.revoked, "state publication is still blocked");
    drop(state);
    worker.join().unwrap();
    assert!(revoked_while_locked);
}

#[tokio::test]
async fn original_parent_wait_does_not_wake_as_failure_for_common_token() {
    use std::task::{Context, Waker};
    let (authority, _binding) = CaptureAuthority::pair();
    let control = Control::new_with_authority(Some(authority.clone())).unwrap();
    let parent = identifier(992);
    assert!(control.install(parent.clone()));
    let observation = ParentAuthorization::new(control.clone(), parent).unwrap();
    let mut wait = Box::pin(observation.original_invalidated());
    let mut context = Context::from_waker(Waker::noop());
    assert!(wait.as_mut().poll(&mut context).is_pending());
    authority.invalidate();
    assert!(wait.as_mut().poll(&mut context).is_pending());
    control.revoke(ParentError::SurfaceInvalidated);
    assert!(wait.as_mut().poll(&mut context).is_ready());
}
