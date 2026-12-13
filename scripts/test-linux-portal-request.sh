#!/usr/bin/env bash
# Opt-in fake-portal lifecycle tests on an owned private bus. No desktop bus,
# activation directories, keyring, portal installation, or capture. Explicit
# --parent-x11 / --parent-portal additionally own a private Xvfb for real GTK tests.
set -Eeuo pipefail
umask 077
[[ "$(uname -s)" == Linux ]] || { printf 'Use a native Linux host.\n' >&2; exit 1; }
command -v python3 >/dev/null || { printf 'Missing preinstalled python3.\n' >&2; exit 1; }
repo=$(git -C "$(dirname -- "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)
exec python3 -B - "$repo" "$@" <<'PY'
import ctypes
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
from xml.sax.saxutils import escape

options = sys.argv[2:]
manager_cancel = bool(options and options[0] == "--manager-cancel")
manager_success = bool(options and options[0] == "--manager-success")
production_noarm = bool(options and options[0] == "--native-no-arm")
production_inflight = bool(options and options[0] == "--production-inflight")
production_fault = bool(options and options[0] == "--production-fault")
production_live = production_noarm or production_inflight or production_fault or bool(options and options[0] == "--production-live")
installed_mode = production_live or manager_cancel or manager_success
production_manifest = None
if installed_mode:
    if len(options) != 4:
        raise SystemExit("Use --manager-success | --manager-cancel | --native-no-arm | --production-live | --production-fault | --production-inflight INSTALLED_MANIFEST CASE NEW_EVIDENCE_DIR")
    supplied_manifest = Path(options[1])
    production_manifest = supplied_manifest.resolve(strict=True)
    if manager_cancel or manager_success:
        if os.geteuid() == 0 or os.environ.get("CI") != "true":
            raise SystemExit("Explicit nonroot disposable CI required")
        if supplied_manifest != production_manifest:
            raise SystemExit("Canonical absolute installed manifest required")
    production_case = options[2]
    if production_case not in (("before-first-frame", "after-first-idr") if manager_success else ("pending-picker-cancel",) if manager_cancel else ("native-no-arm3s",) if production_noarm else ("inflight-revoke", "stop-slot-contention") if production_inflight else ("control-disconnect",) if production_fault else ("static12s", "bgrx256x128", "rgbx256x128")):
        raise SystemExit("One exact finite production case required")
    production_output = Path(options[3])
    if not production_output.is_absolute() or production_output.exists():
        raise SystemExit("Exact new absolute evidence directory required")
    production_output.parent.resolve(strict=True)
    if (manager_cancel or manager_success) and production_output.resolve(strict=False) != production_output:
        raise SystemExit("Canonical absolute new evidence directory required")
    production_output.mkdir(mode=0o700)
    installed = json.loads(production_manifest.read_text(encoding="utf-8"))
portal_child = bool(options and options[0] == "--portal-child")
native_init = bool(options and options[0] == "--native-init")
raw_stream = bool(options and options[0] == "--raw-stream")
owned_frames = bool(options and options[0] == "--owned-frames")
compiled_child = installed_mode or portal_child or native_init or raw_stream or owned_frames
child_inputs = None
if installed_mode:
    child_inputs = [installed["test_binary"], installed["test_sha256"],
                    "/usr/lib/lanvox-qualification/lanvox-linux-capture-helper", installed["helper_sha256"]]
    if production_noarm:
        child_inputs[2:] = [installed["noarm_binary"], installed["noarm_sha256"]]
    options = ["--manager-success"] if manager_success else ["--manager-cancel"] if manager_cancel else ["--production-live"]
elif compiled_child and "--self-test" not in options:
    if len(options) != 5:
        raise SystemExit("Use --portal-child | --native-init | --raw-stream | --owned-frames TEST_EXE TEST_SHA256 HELPER_EXE HELPER_SHA256")
    child_inputs = options[1:]
    options = [options[0]]
parent_x11 = "--parent-x11" in options
parent_portal = "--parent-portal" in options
session_custody = "--session-custody" in options
with_x11 = parent_x11 or parent_portal or session_custody or compiled_child
remote_fd = "--remote-fd" in options
if options not in (["--manager-success"], ["--manager-cancel"], ["--production-live"], [], ["--self-test"], ["--parent-x11"], ["--parent-x11", "--self-test"],
                   ["--remote-fd"], ["--remote-fd", "--self-test"],
                   ["--parent-portal"], ["--parent-portal", "--self-test"],
                   ["--session-custody"], ["--session-custody", "--self-test"],
                   ["--portal-child"], ["--portal-child", "--self-test"],
                   ["--native-init"], ["--native-init", "--self-test"],
                   ["--raw-stream"], ["--raw-stream", "--self-test"],
                   ["--owned-frames"], ["--owned-frames", "--self-test"]):
    raise SystemExit("Use [--parent-x11 | --remote-fd | --parent-portal | --session-custody | --portal-child | --native-init | --raw-stream | --owned-frames TEST_EXE TEST_SHA256 HELPER_EXE HELPER_SHA256] [--self-test]")
kind = "parent" if with_x11 else "portal"
prefix = f"LANVOX_{kind.upper()}_TEST_"
MARKER = f"LanVox isolated {kind} test fixture v1\n"
# Remote FD tests share C2's portal fixture identity and unsolicited-reply policy.
TEST = ("linux_portal_request::tests::private_x11_original_manager_success_stop" if manager_success else
        "linux_portal_request::tests::private_x11_original_manager_pending_picker_cancel" if manager_cancel else
        "linux_portal_request::tests::private_x11_parent_portal_native_noarm" if production_noarm else
        "linux_portal_request::tests::private_x11_parent_portal_production_stop_contention" if production_inflight and production_case == "stop-slot-contention" else
        "linux_portal_request::tests::private_x11_parent_portal_production_inflight_revoke" if production_inflight else
        "linux_portal_request::tests::private_x11_parent_portal_production_control_disconnect" if production_fault else
        "linux_portal_request::tests::private_x11_parent_portal_production_positive" if production_live else
        "linux_portal_request::tests::private_x11_parent_portal_owned_frames" if owned_frames else
        "linux_portal_request::tests::private_x11_parent_portal_raw_stream" if raw_stream else
        "linux_portal_request::tests::private_x11_parent_portal_native_init" if native_init else
        "linux_portal_request::tests::private_x11_parent_portal_child_handoff" if portal_child else
        "linux_portal_request::tests::private_x11_parent_portal_session_runtime_custody" if session_custody else
        "linux_portal_request::tests::private_x11_parent_portal_session_lifecycle" if parent_portal else
        "linux_portal_parent::tests::private_x11_parent_lifecycle" if parent_x11 else
        "linux_portal_request::tests::private_bus_owned_remote_fd_lifecycle" if remote_fd else
        "linux_portal_request::tests::private_bus_owned_request_lifecycle")
repo = Path(sys.argv[1]).resolve(strict=True)
runner_temp = os.environ.get("RUNNER_TEMP")
parent = ((Path(runner_temp).resolve(strict=True) / f"lanvox-{kind}-tests")
          if runner_temp else repo / ".packaging" / f"linux-{kind}-tests")
target = repo / ".packaging" / "build-target"
os.umask(0o077)


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def checked_child_executables():
    require(child_inputs is not None, "Missing compiled child fixture identity")
    if installed_mode:
        def checked_installed(path, digest):
            path = Path(path)
            require(path.parent == Path("/usr/lib/lanvox-qualification") and
                    path.resolve(strict=True) == path and os.access(path, os.X_OK), "Exact installed test/helper")
            for ancestor in (path, *path.parents):
                info = ancestor.lstat()
                require(not stat.S_ISLNK(info.st_mode) and info.st_uid == 0 and info.st_gid == 0 and not info.st_mode & 0o022,
                        "Installed root ancestors required")
                if ancestor != path:
                    require(stat.S_ISDIR(info.st_mode), "Installed ancestor directory required")
            leaf = path.lstat()
            require(stat.S_ISREG(leaf.st_mode) and leaf.st_nlink == 1 and stat.S_IMODE(leaf.st_mode) == 0o755,
                    "Installed single-link regular exact0755 required")
            require(hashlib.sha256(path.read_bytes()).hexdigest() == digest, "Installed hash differs")
            return path
        return [checked_installed(child_inputs[0], child_inputs[1]),
                checked_installed(child_inputs[2], child_inputs[3])]
    paths = []
    for supplied, expected in zip(child_inputs[::2], child_inputs[1::2]):
        path = Path(supplied)
        require(path.is_absolute() and path.resolve(strict=True) == path and
                not path.is_symlink() and path.is_file(), "Invalid compiled executable path")
        relative = path.relative_to(repo / ".packaging")
        require(len(relative.parts) >= 4 and
                relative.parts[0].startswith("owner-lifecycle-ci-") and
                relative.parts[1] == "target", "Executable outside diagnostic target")
        mode = path.stat()
        require(mode.st_uid == os.getuid() and mode.st_nlink == 1 and
                mode.st_mode & 0o7022 == 0 and
                os.access(path, os.X_OK), "Executable owner/mode mismatch")
        current = repo / ".packaging"
        for component in relative.parts[:-1]:
            current = current / component
            directory = current.lstat()
            require(stat.S_ISDIR(directory.st_mode) and directory.st_uid == os.getuid() and
                    directory.st_mode & 0o022 == 0,
                    "Executable parent must be an owned, non-writable real directory")
        require(re.fullmatch(r"[0-9a-f]{64}", expected), "Invalid executable SHA256")
        digest = hashlib.sha256()
        with path.open("rb") as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(block)
        require(digest.hexdigest() == expected, "Compiled executable SHA256 mismatch")
        paths.append(path)
    require(paths[0] != paths[1] and paths[1].name == "lanvox-fd-import-fixture",
            "Unexpected helper identity")
    return paths


def checked_manager_manifest():
    import runpy
    binder = runpy.run_path(str(repo / "scripts/prepare-linux-production-qualification.py"))
    info = binder["verify_installed_manifest"](repo, production_manifest)
    require(info == installed, "Installed manager provenance changed")
    if manager_success:
        required = ("apps/desktop/src-tauri/src/linux_screen_share_success_test.rs",
                    "apps/desktop/src-tauri/src/linux_screen_share_manager.rs",
                    "apps/desktop/src-tauri/src/linux_screen_share_policy.rs",
                    "apps/desktop/src-tauri/src/linux_screen_share_media.rs",
                    "apps/desktop/src-tauri/src/linux_portal_request_tests.rs",
                    "scripts/pipewire-qualification/coordinate-manager-success.py",
                    "scripts/pipewire-qualification/run-diagnostic.py",
                    ".github/workflows/ci.yml")
        require(all(name in info["source_hashes"] for name in required),
                "Original manager-success source closure required")
    return info


def owned_directory(path):
    require(path.resolve(strict=True) == path, f"Symlink/escaped directory: {path}")
    mode = path.stat()
    require(stat.S_ISDIR(mode.st_mode) and mode.st_uid == os.getuid(),
            f"Directory not owned by this user: {path}")
    require(mode.st_mode & 0o077 == 0, f"Directory is not private: {path}")


def checked_native_inputs():
    values = {}
    for variable, relative in [
        ("LANVOX_NATIVE_IDENTITY_SCRIPT", "scripts/pipewire-qualification/snapshot-native.py"),
        ("LANVOX_NATIVE_INIT_CONFIG", "scripts/pipewire-qualification/client-diagnostic.conf"),
    ]:
        path = Path(os.environ.get(variable, ""))
        require(path.is_absolute() and path == repo / relative and
                path.resolve(strict=True) == path and not path.is_symlink(),
                "Unexpected native qualification input")
        mode = path.stat()
        require(stat.S_ISREG(mode.st_mode) and mode.st_uid == os.getuid() and
                mode.st_mode & 0o7022 == 0, "Writable native qualification input")
        values[variable] = str(path)
    utility = repo / "scripts/pipewire-qualification/run-diagnostic.py"
    expected = os.environ.get("LANVOX_NATIVE_IDENTITY_SOURCE_SHA256", "")
    require(re.fullmatch(r"[0-9a-f]{64}", expected) and
            hashlib.sha256(utility.read_bytes()).hexdigest() == expected,
            "Shared native identity utility hash mismatch")
    values["LANVOX_NATIVE_IDENTITY_SOURCE_SHA256"] = expected
    evidence = Path(os.environ.get("LANVOX_NATIVE_INIT_EVIDENCE", ""))
    require(evidence.is_absolute() and evidence.resolve(strict=True) == evidence and
            evidence.parent.parent == repo / ".packaging" and
            evidence.parent.name.startswith("owner-lifecycle-ci-") and
            evidence.name == "native-init-evidence", "Unexpected native evidence directory")
    owned_directory(evidence.parent)
    owned_directory(evidence)
    require(not list(evidence.iterdir()), "Native evidence directory must begin empty")
    values["LANVOX_NATIVE_INIT_EVIDENCE"] = str(evidence)
    require(os.environ.get("CI") == "true", "Explicit native CI qualification required")
    return values


def checked_stream_inputs():
    # Keep original native-init paths and evidence checks unchanged. This is the
    # additional explicit real-stream feature; it never selects ambient paths.
    values = {}
    for variable, relative in [
        ("LANVOX_NATIVE_IDENTITY_SCRIPT", "scripts/pipewire-qualification/snapshot-native.py"),
        ("LANVOX_STREAM_CLIENT_CONFIG", "scripts/pipewire-qualification/stream-client.conf"),
    ]:
        path = Path(os.environ.get(variable, ""))
        require(path.is_absolute() and path == repo / relative and path.resolve(strict=True) == path,
                "Unexpected raw-stream source input")
        mode = path.lstat()
        require(stat.S_ISREG(mode.st_mode) and mode.st_uid == os.getuid() and mode.st_mode & 0o7022 == 0,
                "Raw-stream source input ownership/type/mode")
        values[variable] = str(path)
    utility = repo / "scripts/pipewire-qualification/run-diagnostic.py"
    expected = os.environ.get("LANVOX_NATIVE_IDENTITY_SOURCE_SHA256", "")
    require(re.fullmatch(r"[0-9a-f]{64}", expected) and hashlib.sha256(utility.read_bytes()).hexdigest() == expected,
            "Raw-stream identity utility hash mismatch")
    values["LANVOX_NATIVE_IDENTITY_SOURCE_SHA256"] = expected
    evidence = Path(os.environ.get("LANVOX_STREAM_EVIDENCE", ""))
    require(evidence.is_absolute() and evidence.resolve(strict=True) == evidence
            and evidence.parent.parent == repo / ".packaging"
            and evidence.parent.name.startswith("owner-lifecycle-ci-")
            and evidence.name == ("owned-frame-evidence" if owned_frames else "raw-stream-evidence"), "Unexpected raw-stream evidence directory")
    owned_directory(evidence.parent)
    owned_directory(evidence)
    require(not list(evidence.iterdir()), "Raw-stream evidence begins empty")
    values["LANVOX_STREAM_EVIDENCE"] = str(evidence)
    binary = Path(os.environ.get("LANVOX_STREAM_SOURCE_BIN", ""))
    digest = os.environ.get("LANVOX_STREAM_SOURCE_SHA256", "")
    require(binary.is_absolute() and binary.resolve(strict=True) == binary
            and binary.is_relative_to(evidence.parent / "target")
            and binary.name == "lanvox-native-source-fixture", "Unexpected private source executable")
    mode = binary.lstat()
    require(stat.S_ISREG(mode.st_mode) and mode.st_uid == os.getuid() and mode.st_nlink == 1
            and stat.S_IMODE(mode.st_mode) == 0o500
            and re.fullmatch(r"[0-9a-f]{64}", digest)
            and hashlib.sha256(binary.read_bytes()).hexdigest() == digest,
            "Exact source executable snapshot identity/mode")
    current = binary.parent
    while current != repo / ".packaging":
        mode = current.lstat()
        require(stat.S_ISDIR(mode.st_mode) and mode.st_uid == os.getuid() and mode.st_mode & 0o7022 == 0,
                "Source executable parent ownership/mode")
        current = current.parent
    values.update(LANVOX_STREAM_SOURCE_BIN=str(binary), LANVOX_STREAM_SOURCE_SHA256=digest,
                  RUNNER_TEMP=os.environ["RUNNER_TEMP"])
    require(os.environ.get("CI") == "true", "Explicit raw-stream CI qualification required")
    return values


def checked_parent(path):
    require(path.resolve() == path, f"Symlink/escaped parent: {path}")
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    require(path.resolve(strict=True) == path, f"Parent changed: {path}")


def assert_fixture(fixture, env):
    require(fixture.parent == parent and fixture.name.startswith("fixture-"),
            "Unexpected fixture parent/name")
    owned_directory(fixture)
    marker = fixture / f".lanvox-{kind}-fixture"
    require(not marker.is_symlink() and marker.is_file() and
            marker.stat().st_uid == os.getuid() and
            marker.read_text(encoding="utf-8") == MARKER, "Invalid fixture marker")
    require(env.get(prefix + "FIXTURE") == str(fixture), "Invalid fixture env")
    for variable, leaf in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                           ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
                           ("XDG_STATE_HOME", "state"),
                           ("XDG_RUNTIME_DIR", "runtime"), ("XDG_CONFIG_DIRS", "config"),
                           ("XDG_DATA_DIRS", "data")]:
        require(env.get(variable) == str(fixture / leaf), f"Unisolated {variable}")
        owned_directory(fixture / leaf)
    expected = f"unix:path={fixture}/bus"
    require(env.get("DBUS_SESSION_BUS_ADDRESS") == expected, "Unisolated session bus")
    require(env.get("DBUS_SYSTEM_BUS_ADDRESS") == expected, "Unisolated system bus override")
    require(not any(key.startswith("DBUS_STARTER_") for key in env), "Inherited starter bus")


def fixture_env(fixture):
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("DBUS_", "XDG_", "LANVOX_PORTAL_TEST_", "LANVOX_PARENT_TEST_",
                                  "LANVOX_NATIVE_", "LANVOX_STREAM_")) and
           key not in ("DISPLAY", "WAYLAND_DISPLAY", "GNOME_KEYRING_CONTROL",
                       "GNOME_KEYRING_PID", "SSH_AUTH_SOCK", "GDK_BACKEND", "XAUTHORITY",
                       "LANVOX_FD_IMPORT_FIXTURE_BIN")}
    # Toolchain/cache remain available; application HOME/config remain isolated.
    original_home = Path(os.environ["HOME"])
    env["CARGO_HOME"] = os.environ.get("CARGO_HOME", str(original_home / ".cargo"))
    env["RUSTUP_HOME"] = os.environ.get("RUSTUP_HOME", str(original_home / ".rustup"))
    for variable, leaf in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                           ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
                           ("XDG_STATE_HOME", "state"),
                           ("XDG_RUNTIME_DIR", "runtime"), ("XDG_CONFIG_DIRS", "config"),
                           ("XDG_DATA_DIRS", "data")]:
        env[variable] = str(fixture / leaf)
    env[prefix + "FIXTURE"] = str(fixture)
    env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={fixture}/bus"
    env["DBUS_SYSTEM_BUS_ADDRESS"] = env["DBUS_SESSION_BUS_ADDRESS"]
    env.update(CARGO_TARGET_DIR=str(target), CARGO_BUILD_JOBS="2", CARGO_INCREMENTAL="0",
               CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_TEST_DEBUG="0")
    if with_x11:
        env["GDK_BACKEND"] = "x11"
    return env


def make_fixture():
    checked_parent(parent)
    owned_directory(parent)
    fixture = Path(tempfile.mkdtemp(prefix="fixture-", dir=parent))
    for leaf in ("home", "config", "cache", "data", "state", "runtime"):
        (fixture / leaf).mkdir(mode=0o700)
    (fixture / f".lanvox-{kind}-fixture").write_text(MARKER, encoding="utf-8")
    return fixture


def remove_fixture(fixture, env):
    # Never remove an unchecked computed path, even on failure or interruption.
    assert_fixture(fixture, env)
    require(not (fixture / "process-cleanup-pending").exists(), "Process cleanup unconfirmed")
    shutil.rmtree(fixture)


def self_test():
    fixture = make_fixture()
    env = fixture_env(fixture)
    checks = 0
    try:
        assert_fixture(fixture, env)
        for key, value in [("HOME", str(repo)), ("XDG_RUNTIME_DIR", "/tmp"),
                           ("DBUS_SESSION_BUS_ADDRESS", env["DBUS_SESSION_BUS_ADDRESS"] + ";unix:path=/tmp/user"),
                           ("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/run/dbus/system_bus_socket"),
                           ("DBUS_STARTER_ADDRESS", "unix:path=/tmp/user"),
                           (prefix + "FIXTURE", str(parent))]:
            invalid = dict(env, **{key: value})
            try:
                assert_fixture(fixture, invalid)
            except RuntimeError:
                checks += 1
            else:
                raise RuntimeError(f"Guard accepted invalid {key}")
        marker = fixture / f".lanvox-{kind}-fixture"
        marker.unlink()
        marker.symlink_to(fixture / "home")
        try:
            assert_fixture(fixture, env)
        except RuntimeError:
            checks += 1
        else:
            raise RuntimeError("Guard accepted symlink marker")
        marker.unlink()
        marker.write_text(MARKER, encoding="utf-8")
        runtime = fixture / "runtime"
        runtime.rmdir()
        runtime.symlink_to(fixture / "home", target_is_directory=True)
        try:
            assert_fixture(fixture, env)
        except RuntimeError:
            checks += 1
        else:
            raise RuntimeError("Guard accepted symlink runtime")
        runtime.unlink()
        runtime.mkdir(mode=0o700)
        print(f"Private portal fixture guards passed: {checks} rejected invalid cases; no bus or Cargo started.")
    finally:
        remove_fixture(fixture, env)


def child_identity(pid):
    raw = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    head, separator, tail = raw.rpartition(") ")
    fields = tail.split()
    require(separator and head.startswith(f"{pid} (") and len(fields) >= 20,
            "Invalid child process identity")
    require(int(fields[1]) == os.getpid() and int(fields[2]) == pid,
            "Not this supervisor's child process group")
    return int(fields[19])


def child_exited(child):
    # WNOWAIT pins the leader PID/group until cleanup signals have been sent;
    # never signal a reused numeric process group after reaping its leader.
    return os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT) is not None


def spawn_owned(command, children, **options):
    # Defer termination through the spawn/identity transaction, so interruption
    # cannot leave a launched but unrecorded child outside cleanup accounting.
    pending_signals = []
    previous = {sig: signal.getsignal(sig) for sig in (signal.SIGINT, signal.SIGTERM)}
    for sig in previous:
        signal.signal(sig, lambda signum, _frame: pending_signals.append(signum))
    try:
        child = subprocess.Popen(command, start_new_session=True, **options)
        children.append((child, None))
        children[-1] = (child, child_identity(child.pid))
        return child
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)
        if pending_signals:
            raise KeyboardInterrupt(f"signal {pending_signals[0]}")


def cleanup_child(child, identity):
    require(child_identity(child.pid) == identity, "Child identity changed; no signal sent")
    try:
        os.killpg(child.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    time.sleep(0.1)
    try:
        os.killpg(child.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    child.wait(timeout=3)
    # Subreaping also collects Cargo/rustc/test descendants after group kill.
    deadline = time.monotonic() + 3
    while True:
        try:
            pid, _ = os.waitpid(-child.pid, os.WNOHANG)
        except ChildProcessError:
            break
        if pid == 0:
            require(time.monotonic() < deadline, "Owned child descendants did not exit")
            time.sleep(0.02)
    try:
        os.killpg(child.pid, 0)
    except ProcessLookupError:
        return
    raise RuntimeError("Owned process group still exists after cleanup")


def run():
    for tool in ("dbus-daemon", "dbus-send") + (() if compiled_child else ("cargo",)) + (("Xvfb",) if with_x11 else ()) + (("git", "readelf", "dpkg-query") if installed_mode or native_init or raw_stream or owned_frames else ()):
        require(shutil.which(tool), f"Missing preinstalled tool: {tool}")
    # Become subreaper before starting any owned process; nothing is installed.
    libc = ctypes.CDLL(None, use_errno=True)
    require(libc.prctl(36, 1, 0, 0, 0) == 0, "Cannot become owned-child subreaper")
    checked_parent(target)
    mem = Path("/proc/meminfo").read_text(encoding="utf-8")
    available = re.search(r"^MemAvailable:\s+(\d+) kB$", mem, re.MULTILINE)
    require(available and int(available[1]) >= 4194304, "Need 4 GiB available RAM")
    require(shutil.disk_usage(repo).free >= 20 * 1024**3, "Need 20 GiB free disk")
    if manager_cancel or manager_success:
        checked_manager_manifest()
    compiled = checked_child_executables() if compiled_child else None
    native_inputs = checked_stream_inputs() if raw_stream or owned_frames else checked_native_inputs() if native_init else None
    fixture = make_fixture()
    env = fixture_env(fixture)
    if manager_cancel or manager_success:
        # No provider/coordinator bridge or caller-selected P1 case in this mode.
        for key in list(env):
            if key.startswith(("LANVOX_P1_", "LANVOX_STREAM_", "LANVOX_NATIVE_")):
                del env[key]
    if production_live or manager_success:
        require(os.environ.get("CI") == "true", "Explicit disposable CI required")
        env["LANVOX_P1_CASE"] = production_case
    if compiled:
        env["LANVOX_FD_IMPORT_FIXTURE_BIN"] = str(compiled[1])
    if native_inputs:
        env.update(native_inputs, LANVOX_NATIVE_INIT_FIXTURE_BIN=str(compiled[1]))
    children = []
    pending = fixture / "process-cleanup-pending"
    result = 1
    try:
        assert_fixture(fixture, env)
        require(len(os.fsencode(fixture / "bus")) < 104, "Fixture Unix socket path is too long")
        # No include/servicedir/standard_session_servicedirs: no activation of a
        # user's portal or any other host service, including the absent test.
        # The C2 adversarial cases must deliver foreign same-serial replies to
        # the client. An allow rule defaults requested_reply to true, so the
        # wildcard destination/sender rules alone silently reject those replies.
        # Permit only reply message types on this owned, isolated test bus; the
        # production adapter must still reject their foreign sender. C3 keeps
        # its existing policy and does not need unsolicited replies.
        reply_policy = "" if with_x11 else '''
<allow send_type="method_return" send_requested_reply="false"/>
<allow send_type="error" send_requested_reply="false"/>
<allow receive_type="method_return" receive_requested_reply="false"/>
<allow receive_type="error" receive_requested_reply="false"/>'''
        config = fixture / "bus.conf"
        config.write_text(f'''<busconfig><type>session</type>
<listen>{escape(env["DBUS_SESSION_BUS_ADDRESS"])}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow own="*"/><allow send_destination="*"/>
<allow receive_sender="*"/>{reply_policy}</policy></busconfig>''', encoding="utf-8")
        pending.write_text("Owned process cleanup has not been confirmed.\n", encoding="utf-8")
        with (fixture / "bus.log").open("wb") as bus_log:
            bus = spawn_owned(["dbus-daemon", "--nofork", f"--config-file={config}"], children,
                              env=env, stdout=bus_log, stderr=subprocess.STDOUT)
            identity = children[-1][1]
            deadline = time.monotonic() + 5
            while True:
                require(not child_exited(bus), "Private bus exited before readiness")
                try:
                    reply = subprocess.run(
                        ["dbus-send", "--session", "--print-reply", "--dest=org.freedesktop.DBus",
                         "/org/freedesktop/DBus", "org.freedesktop.DBus.GetConnectionUnixProcessID",
                         "string:org.freedesktop.DBus"], env=env, capture_output=True,
                        timeout=1, check=False)
                    owner = re.search(rb"uint32 (\d+)", reply.stdout)
                    if reply.returncode == 0 and owner and int(owner[1]) == bus.pid:
                        break
                except subprocess.TimeoutExpired:
                    pass
                require(time.monotonic() < deadline, "Private bus owner did not match owned daemon")
                time.sleep(0.05)
            env[prefix + "BUS_PID"] = str(bus.pid)
            env[prefix + "BUS_STARTTIME"] = str(identity)
            xvfb = None
            if with_x11:
                # The server allocates an unused display and writes its number
                # only after readiness. Never probe or use the caller's display.
                with (fixture / "xvfb-display").open("wb") as display_log, \
                        (fixture / "xvfb.log").open("wb") as xvfb_log:
                    xvfb = spawn_owned(
                        ["Xvfb", "-displayfd", "1", "-screen", "0", "800x600x24",
                         "-nolisten", "tcp", "-ac"], children, env=env,
                        stdout=display_log, stderr=xvfb_log)
                env[prefix + "XVFB_PID"] = str(xvfb.pid)
                env[prefix + "XVFB_STARTTIME"] = str(children[-1][1])
                deadline = time.monotonic() + 5
                while True:
                    require(not child_exited(xvfb), "Owned Xvfb exited before readiness")
                    display = (fixture / "xvfb-display").read_bytes()
                    if re.fullmatch(rb"[0-9]{1,6}\n", display):
                        env["DISPLAY"] = ":" + display.decode("ascii").strip()
                        break
                    require(time.monotonic() < deadline, "Owned Xvfb did not become ready")
                    time.sleep(0.05)
            assert_fixture(fixture, env)
            capacity_test = "linux_portal_session::tests::session_custody_capacity_and_drop_matrix"
            tests = ([(capacity_test, "capacity.log"), (TEST, "test.log")]
                     if session_custody else [(TEST, "test.log")])
            for test_name, log_name in tests:
                mem = Path("/proc/meminfo").read_text(encoding="utf-8")
                available = re.search(r"^MemAvailable:\s+(\d+) kB$", mem, re.MULTILINE)
                require(available and int(available[1]) >= 4194304, "Need 4 GiB available RAM")
                require(shutil.disk_usage(repo).free >= 20 * 1024**3, "Need 20 GiB free disk")
                assert_fixture(fixture, env)
                command = ["cargo", "test", "--manifest-path", "apps/desktop/src-tauri/Cargo.toml",
                           "--locked", "-p", "lanvox-desktop", test_name, "--", "--ignored", "--exact",
                           "--test-threads=1", "--nocapture"]
                if compiled_child:
                    checked_child_executables()
                    if manager_cancel or manager_success:
                        checked_manager_manifest()
                    command = [str(compiled[0]), test_name, "--ignored", "--exact",
                               "--test-threads=1", "--nocapture"]
                print(f"Running one opt-in test on verified private bus PID {bus.pid}: {test_name}", flush=True)
                log_path = production_output / log_name if installed_mode else fixture / log_name
                with log_path.open("wb") as log:
                    if production_live or manager_success or raw_stream or owned_frames:
                        def load_module(name, relative):
                            import importlib.util
                            spec = importlib.util.spec_from_file_location(name, repo / relative)
                            module = importlib.util.module_from_spec(spec)
                            spec.loader.exec_module(module)
                            return module
                        coordinator = (load_module("lanvox_manager_success", "scripts/pipewire-qualification/coordinate-manager-success.py") if manager_success else
                                       load_module("lanvox_production_positive", "scripts/pipewire-qualification/coordinate-noarm.py" if production_noarm else "scripts/pipewire-qualification/coordinate-inflight.py" if production_inflight else "scripts/pipewire-qualification/coordinate-fault.py" if production_fault else "scripts/pipewire-qualification/coordinate-positive.py") if production_live else
                                       load_module("lanvox_owned_frames", "scripts/pipewire-qualification/run-owned-frames.py")
                                       if owned_frames else load_module("lanvox_raw_stream", "scripts/pipewire-qualification/run-raw-stream.py"))
                        identity_module = load_module("lanvox_raw_identity", "scripts/pipewire-qualification/run-diagnostic.py")
                        def spawn_test(command, **options):
                            return spawn_owned(command, children, cwd=repo, **options)
                        if production_live or manager_success:
                            child = coordinator.coordinate(repo, command, env, log, spawn_test,
                                Path(installed["source_binary"]), installed["source_sha256"],
                                production_output / "source", identity_module, production_manifest)
                        else:
                            child = coordinator.coordinate(repo, command, env, log, spawn_test,
                                Path(env["LANVOX_STREAM_SOURCE_BIN"]), env["LANVOX_STREAM_SOURCE_SHA256"],
                                Path(env["LANVOX_STREAM_EVIDENCE"]) / "source", identity_module)
                    else:
                        child = spawn_owned(command, children, cwd=repo, env=env, stdout=log,
                                            stderr=subprocess.STDOUT)
                    # Manager-success has its own bounded coordinator protocol
                    # and two serial cases must fit the existing eight-minute
                    # workflow step even if app teardown stalls.  Keep the
                    # generic legacy gate unchanged for the other matrices.
                    deadline = time.monotonic() + (20 if owned_frames else 30 if manager_success else 300)
                    while not child_exited(child):
                        require(not child_exited(bus), "Private bus exited during lifecycle test")
                        if xvfb is not None:
                            require(not child_exited(xvfb), "Owned Xvfb exited during parent test")
                        require(time.monotonic() < deadline,
                                "Manager-success lifecycle gate exceeded 30 seconds" if manager_success
                                else "Portal lifecycle gate exceeded 300 seconds")
                        time.sleep(0.05)
                    status = os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOWAIT)
                    output = log_path.read_bytes()
                    sys.stdout.buffer.write(output)
                    sys.stdout.flush()
                    require(status.si_code == os.CLD_EXITED and status.si_status == 0,
                            "Portal lifecycle Cargo gate failed")
                    require(re.search(rb"test result: ok\. 1 passed; 0 failed;", output),
                            "Exact ignored filter did not run exactly one passing test")
                    if compiled_child:
                        require(len(re.findall(rb"^test result: ok\. 1 passed; 0 failed; 0 ignored;",
                                               output, re.MULTILINE)) == 1,
                                "Exact portal child matrix summary missing")
                        marker = (rb"manager-success-case-complete:" if manager_success else
                                  rb"manager-cancel-case-complete:" if manager_cancel else
                                  rb"production-noarm-case-complete:" if production_noarm else
                                  rb"production-inflight-case-complete:" if production_inflight else
                                  rb"production-fault-case-complete:" if production_fault else
                                  rb"production-positive-case-complete:" if production_live else
                                  rb"owned-frame-case-complete:" if owned_frames else
                                  rb"raw-stream-case-complete:" if raw_stream else
                                  rb"native-init-case-complete:" if native_init else rb"portal-child-case-complete:")
                        cases = re.findall(rb"^" + marker + rb"([^\r\n]*)$",
                                           output, re.MULTILINE)
                        expected_cases = ([production_case.encode("ascii")] if installed_mode else
                                          [b"owned-two-frames"] if owned_frames else
                                          [b"linked-two-patterns"] if raw_stream else
                                          [b"missing-protocol", b"object-disconnect"] if native_init else
                                          [b"explicit-stop", b"spawn-rollback", b"runtime-before-take",
                                           b"runtime-after-take", b"ambiguous-wait"])
                        require(cases == expected_cases,
                                "Ordered portal child cases missing")
                        checked_child_executables()
                        if production_live or manager_success:
                            coordinator.validate_artifacts(production_output / "source", output, child.pid, production_case)
                        elif owned_frames:
                            coordinator.validate_artifacts(
                                Path(env["LANVOX_STREAM_EVIDENCE"]), output, child.pid,
                                env["LANVOX_STREAM_SOURCE_SHA256"], env["LANVOX_NATIVE_IDENTITY_SOURCE_SHA256"])
                        if raw_stream:
                            evidence = Path(env["LANVOX_STREAM_EVIDENCE"])
                            helper = json.loads((evidence / "linked-two-patterns.json").read_text(encoding="utf-8"))
                            source = json.loads((evidence / "source/receipt.json").read_text(encoding="utf-8"))
                            require(helper.get("passed") is True and source.get("passed") is True
                                    and helper.get("production_approved") is False and source.get("production_approved") is False,
                                    "Exact raw source/helper receipts missing")
                            require(helper.get("actual_helper_wait") is True and helper.get("helper_exit_code") == 0
                                    and helper.get("original_session_cleanup") is True
                                    and helper.get("held_close_order") is True and helper.get("session_admission") == 0
                                    and helper.get("parent_registry_released") is True,
                                    "Original helper/Session cleanup receipt missing")
                            require(source.get("actual_source_wait") is True and source.get("source_exit_code") == 0
                                    and source.get("runtime_removed_after_wait") is True,
                                    "Independent actual source wait/cleanup missing")
                            require(helper["helper_pid"] == source["helper_pid"]
                                    and helper["connector_pid"] == source["connector_pid"]
                                    and helper["source_node"] == source["source_ready"]["node"]
                                    and helper["source_port"] == source["source_ready"]["port"]
                                    and helper["input_node"] == source["link_active"]["node"]
                                    and helper["source_filled"] == source["counters"]["filled"],
                                    "Raw exact cross-owner correlation mismatch")
                    if session_custody:
                        require(len(re.findall(rb"^test result: ok\. 1 passed; 0 failed; 0 ignored;",
                                               output, re.MULTILINE)) == 1,
                                "Exact custody matrix summary missing")
                        if test_name == capacity_test:
                            require(re.findall(rb"^session-custody-capacity-complete:([^\r\n]*)$",
                                               output, re.MULTILINE) == [b"32"],
                                    "Exact capacity32 marker missing or duplicated")
                        else:
                            cases = re.findall(rb"^session-custody-case-complete:([^\r\n]*)$",
                                               output, re.MULTILINE)
                            require(cases == [b"unpolled", b"acquisition", b"remote-ready", b"held-close"],
                                    "Ordered session custody cases missing")
                cleanup_child(child, children[-1][1])
                children.pop()
                print(f"Exact test process reaped: {test_name}", flush=True)
            result = 0
    except (Exception, KeyboardInterrupt) as error:
        print(f"Linux portal fixture: {error}", file=sys.stderr)
    finally:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        confirmed = True
        for child, identity in reversed(children):
            try:
                require(identity is not None, "Owned child initial identity was not recorded")
                cleanup_child(child, identity)
            except Exception as error:
                confirmed = False
                result = 1
                print(f"Owned child cleanup unconfirmed: {error}", file=sys.stderr)
        remaining = Path(f"/proc/self/task/{os.getpid()}/children").read_text(encoding="utf-8").strip()
        if remaining:
            confirmed = False
            result = 1
            print("Owned child descendants remain; fixture cleanup unconfirmed.", file=sys.stderr)
        if result != 0:
            # These logs belong only to this isolated synthetic fixture. Bound
            # failure evidence so CI retains display/bus startup errors too.
            for name in ("bus.log", "xvfb.log", "capacity.log", "test.log"):
                path = fixture / name
                if path.is_file():
                    with path.open("rb") as log:
                        log.seek(max(0, path.stat().st_size - 65536))
                        tail = log.read(65536)
                    print(f"Private {kind} fixture {name} tail:", file=sys.stderr, flush=True)
                    sys.stderr.buffer.write(tail)
                    sys.stderr.flush()
        if confirmed:
            pending.unlink(missing_ok=True)
            if result != 0:
                print(f"Gate failure logs retained in checked fixture: {fixture}", file=sys.stderr)
            else:
                try:
                    remove_fixture(fixture, env)
                except Exception as error:
                    result = 1
                    print(f"Fixture cleanup refused: {error}; retained {fixture}", file=sys.stderr)
        else:
            print(f"Fixture retained for unconfirmed cleanup: {fixture}", file=sys.stderr)
    require(result == 0, "Private portal lifecycle gate did not pass with confirmed cleanup")
    print(f"Isolated Linux {kind} lifecycle gate passed; owned processes reaped.")
    if manager_success:
        checked_manager_manifest()
        receipt = {"schema": 1, "test": TEST, "test_sha256": child_inputs[1],
                   "helper_sha256": child_inputs[3], "cases": [production_case],
                   "installed_manifest_sha256": hashlib.sha256(production_manifest.read_bytes()).hexdigest(),
                   "git_head": installed["git_head"], "owned_processes_reaped": True,
                   "production_approved": False,
                   "scope": "original manager successful selection and stop; local publication and worker retirement; no peer delivery claim"}
        with (production_output / "runner-receipt.json").open("x", encoding="utf-8") as stream:
            json.dump(receipt, stream, sort_keys=True); stream.write("\n")
        print("manager-success-runner-receipt:" + json.dumps(receipt, sort_keys=True), flush=True)
    elif manager_cancel:
        checked_manager_manifest()
        receipt = {"schema": 1, "test": TEST, "test_sha256": child_inputs[1],
                   "helper_sha256": child_inputs[3], "cases": [production_case],
                   "installed_manifest_sha256": hashlib.sha256(production_manifest.read_bytes()).hexdigest(),
                   "git_head": installed["git_head"], "owned_processes_reaped": True,
                   "production_approved": False,
                   "scope": "original manager dispatched picker cancellation; no provider/helper wait or media join claim"}
        with (production_output / "runner-receipt.json").open("x", encoding="utf-8") as stream:
            json.dump(receipt, stream, sort_keys=True); stream.write("\n")
        print("manager-cancel-runner-receipt:" + json.dumps(receipt, sort_keys=True), flush=True)
    elif compiled_child:
        print(("production-noarm-runner-receipt:" if production_noarm else
               "production-inflight-runner-receipt:" if production_inflight else
               "production-fault-runner-receipt:" if production_fault else
               "production-positive-runner-receipt:" if production_live else
               "owned-frame-runner-receipt:" if owned_frames else
               "raw-stream-runner-receipt:" if raw_stream else
               "native-init-runner-receipt:" if native_init else "portal-child-runner-receipt:") + json.dumps({
            "test": TEST, "test_sha256": child_inputs[1], "helper_sha256": child_inputs[3],
            "cases": ([production_case] if production_live else
                      ["owned-two-frames"] if owned_frames else
                      ["linked-two-patterns"] if raw_stream else
                      ["missing-protocol", "object-disconnect"] if native_init else
                      ["explicit-stop", "spawn-rollback", "runtime-before-take", "runtime-after-take",
                       "ambiguous-wait"]),
            "owned_processes_reaped": True, "production_approved": False,
        }, sort_keys=True), flush=True)


def interrupted(signum, _frame):
    raise KeyboardInterrupt(f"signal {signum}")


try:
    signal.signal(signal.SIGTERM, interrupted)
    if "--self-test" in options:
        self_test()
    else:
        run()
except (Exception, KeyboardInterrupt) as error:
    print(f"Linux portal fixture: {error}", file=sys.stderr)
    sys.exit(1)
PY
