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

fn assert_private_x11_fixture() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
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
        assert_eq!(std::fs::metadata(&process).unwrap().uid(), uid);
        assert_eq!(
            std::fs::read_link(process.join("exe"))
                .unwrap()
                .file_name()
                .unwrap(),
            executable
        );
        let identity = || {
            let stat = std::fs::read_to_string(process.join("stat")).unwrap();
            let (head, fields) = stat.rsplit_once(") ").unwrap();
            assert!(head.starts_with(&format!("{pid} (")));
            assert_eq!(
                fields.split_whitespace().nth(19).unwrap().parse::<u64>(),
                Ok(starttime)
            );
        };
        identity();
        let command = std::fs::read(process.join("cmdline")).unwrap();
        let actual: Vec<_> = command
            .split(|byte| *byte == 0)
            .filter(|field| !field.is_empty())
            .skip(1)
            .collect();
        let expected: Vec<_> = arguments.iter().map(String::as_bytes).collect();
        assert_eq!(actual, expected);
        identity();
        if prefix == "XVFB" {
            let lock = PathBuf::from(format!("/tmp/.X{number}-lock"));
            let metadata = std::fs::symlink_metadata(&lock).unwrap();
            assert!(metadata.is_file() && !metadata.file_type().is_symlink());
            assert_eq!(metadata.uid(), uid);
            assert_eq!(
                std::fs::read_to_string(lock).unwrap().trim().parse::<u32>(),
                Ok(pid)
            );
        }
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
    window.hide();
    assert!(!control.current(&parent));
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
