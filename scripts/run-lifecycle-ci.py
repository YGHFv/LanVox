#!/usr/bin/env python3
"""Opt-in Linux CI diagnostics, including explicit native-init qualification.

Fresh fixture helpers alone call PipeWire; no production capture or packaging.
"""
import argparse
import ctypes
import fcntl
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
import time

TEST = "linux_child_lifetime::tests::actual_child_lifecycle_matrix"
ESCROW_TEST = "linux_child_escrow::tests::actual_child_escrow_matrix"
ESCROW_CASES = ("admission-return", "exit", "spawn-failure", "concurrent-take",
                "unpolled-stop", "runtime-unpolled", "runtime-pending", "owner-panic",
                "observer-lost-before", "observer-lost-after", "ambiguous-wait", "global-capacity")
IMPORT_TEST = "linux_child_import::tests::actual_child_import_matrix"
IMPORT_CASES = ("exchange", "reject", "hold-unread", "hold-received")


def sha(path):
    with path.open("rb") as stream:
        digest = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
        return digest.hexdigest()


def executable_snapshot(source, destination, expected, evidence):
    """Freeze completed Cargo output as one private, independently owned file.

    Cargo may hard-link its debug entrypoint to deps. The portal runner requires
    a single-link executable, so never pass that build-cache alias directly.
    """
    def signature(value):
        return (value.st_dev, value.st_ino, value.st_uid, value.st_mode,
                value.st_nlink, value.st_size, value.st_mtime_ns, value.st_ctime_ns)

    def metadata(value):
        return {"uid": value.st_uid, "mode": stat.S_IMODE(value.st_mode),
                "links": value.st_nlink, "size": value.st_size,
                "device": value.st_dev, "inode": value.st_ino}

    fd = os.open(source, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
    with os.fdopen(fd, "rb") as original:
        before = os.fstat(original.fileno())
        evidence["source"] = metadata(before)
        if (not stat.S_ISREG(before.st_mode) or before.st_uid != os.getuid()
                or before.st_mode & 0o7000 or not before.st_mode & 0o100):
            raise RuntimeError("invalid Cargo executable snapshot source")
        with destination.open("xb") as copied:
            shutil.copyfileobj(original, copied, length=1024 * 1024)
            copied.flush()
            os.fchmod(copied.fileno(), 0o500)
        if (signature(os.fstat(original.fileno())) != signature(before)
                or signature(source.lstat()) != signature(before)):
            raise RuntimeError("Cargo executable changed during snapshot")
    copied = destination.lstat()
    evidence["snapshot"] = metadata(copied)
    evidence["sha256"] = sha(destination)
    if (not stat.S_ISREG(copied.st_mode) or copied.st_uid != os.getuid()
            or copied.st_nlink != 1 or stat.S_IMODE(copied.st_mode) != 0o500
            or evidence["sha256"] != expected):
        raise RuntimeError("private executable snapshot identity mismatch")
    return destination


def owned_children():
    # This isolated single-threaded root launches one process at a time and is
    # the exclusive subreaper. These are its direct/adopted owned children, not
    # a process-name scan or a global waitpid(-1).
    return [int(value) for value in Path(
        f"/proc/self/task/{os.getpid()}/children"
    ).read_text(encoding="utf-8").split()]


def reap_remaining():
    receipts = []
    deadline = time.monotonic() + 12
    while True:
        children = owned_children()
        if not children:
            return receipts
        for pid in children:
            # Exclusive wait ownership retains the PID even after child exit.
            handle = os.pidfd_open(pid)
            try:
                try:
                    signal.pidfd_send_signal(handle, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                while True:
                    got, status = os.waitpid(pid, os.WNOHANG)
                    if got == pid:
                        receipts.append({"actual_wait": True,
                                         "status": os.waitstatus_to_exitcode(status)})
                        break
                    if time.monotonic() >= deadline:
                        raise TimeoutError("owned subtree cleanup wait unconfirmed")
                    time.sleep(0.01)
            finally:
                os.close(handle)


def run(command, path, seconds, receipts, env):
    record = {"log": path.name, "command": command, "timeout": False}
    receipts.append(record)
    process = None
    with path.open("xb") as log:
        try:
            process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT,
                                       stdin=subprocess.DEVNULL, env=env, close_fds=True)
            try:
                record["returncode"] = process.wait(timeout=seconds)
            except subprocess.TimeoutExpired:
                record["timeout"] = True
                process.kill()
                record["returncode"] = process.wait(timeout=5)
                raise TimeoutError("diagnostic command deadline")
            if record["returncode"]:
                raise RuntimeError(f"{path.name} command failed")
        finally:
            try:
                if process is not None and process.returncode is None:
                    process.kill()
                    record["returncode"] = process.wait(timeout=5)
            finally:
                record["adopted_cleanup"] = reap_remaining()
    if record["adopted_cleanup"]:
        raise RuntimeError("command left adopted children; cleanup was required")


# These are actual compiled feature tests, run in three fresh processes.
# Socket cases use the original ingress/ticket; they do not qualify child custody.
OWNED_UNIT_GATES = (
    ("frame-codec", "linux_frame_control::tests::", (
        "nine_controls_roundtrip_and_header_identity",
        "control_unused_bytes_are_canonical",
        "zero_ids_invalid_nodes_and_format_layout_are_rejected",
        "summary_mismatches_and_queue_errors_are_rejected",
        "frame_roundtrip_borrows_original_owned_packet",
        "frame_header_zero_ids_nodes_and_layout_are_rejected",
        "every_bgrx_filler_byte_is_validated_on_encode_and_decode",
    )),
    ("frame-socket", "linux_portal_session::child::frame_factory::socket_tests::", (
        "actual_socket_backpressure_retains_original_ticket_after_failed_send",
        "complete_matching_packet_uses_original_ticket_and_capturer",
        "rejected_wire_records_keep_original_pending_and_publish_no_capture",
        "original_authority_revocation_rejects_even_complete_matching_response",
    )),
    ("frame-probe", "linux_portal_session::tests::frame_probe_", (
        "does_not_publish_or_revoke_for_missing_original_capabilities",
        "refuses_acquisition_and_preserves_original_sticky_reason",
    )),
)


def validate_owned_unit_log(text, test_filter, names):
    expected_names = {test_filter + name for name in names}
    actual_names = re.findall(r"^test ([^\r\n]+) \.\.\. ok\r?$", text, re.M)
    summaries = re.findall(
        r"^test result: ok\. ([0-9]+) passed; 0 failed; 0 ignored;[^\r\n]*\r?$", text, re.M)
    if (len(actual_names) != len(expected_names)
            or set(actual_names) != expected_names or summaries != [str(len(expected_names))]):
        raise RuntimeError("actual owned-frame unit gate evidence mismatch")


def main():
    def interrupt(signum, _frame):
        raise InterruptedError(f"received signal {signum}")

    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGINT, interrupt)
    parser = argparse.ArgumentParser()
    parser.add_argument("--linux-ci-tools-ready", action="store_true", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--fd-import", action="store_true")
    parser.add_argument("--portal-child", action="store_true")
    parser.add_argument("--native-init", action="store_true")
    parser.add_argument("--native-source", action="store_true")
    parser.add_argument("--native-stream", action="store_true")
    parser.add_argument("--owned-frames", action="store_true")
    args = parser.parse_args()
    if args.portal_child and not args.fd_import:
        parser.error("--portal-child requires --fd-import")
    if args.native_init and not args.portal_child:
        parser.error("--native-init requires --portal-child and --fd-import")
    if args.native_source and not args.native_init:
        parser.error("--native-source requires --native-init")
    if args.native_stream and not args.native_source:
        parser.error("--native-stream requires --native-source")
    if args.owned_frames and not args.native_stream:
        parser.error("--owned-frames requires --native-stream")
    root = Path(__file__).resolve().parents[1]
    if sys.platform != "linux" or not (root / ".git").exists():
        raise SystemExit("Linux checkout required")
    # Cargo's new target directories must satisfy the same private executable
    # ancestry contract as the fixture runner, regardless of the CI host umask.
    os.umask(0o077)
    packaging = root / ".packaging"
    packaging.mkdir(exist_ok=True)
    packaging_mode = packaging.lstat().st_mode
    if not stat.S_ISDIR(packaging_mode) or packaging.is_symlink():
        raise SystemExit("real .packaging directory required")
    packaging_real = packaging.resolve(strict=True)
    if packaging_real != packaging:
        raise SystemExit("resolved .packaging path mismatch")
    output = args.output
    if (not output.is_absolute() or ".." in output.parts
            or output.parent != packaging or output.name in ("", ".", "..")):
        raise SystemExit("output must be one direct .packaging child; '..' rejected")
    if output.exists() or output.is_symlink():
        raise SystemExit("new output directory required; refusing overwrite or symlink")
    # One fixed checkout lock; no concurrent Cargo/fixtures through this runner.
    lock_path = packaging / ".owner-lifecycle.lock"
    if not hasattr(os, "O_NOFOLLOW"):
        raise SystemExit("Linux O_NOFOLLOW support required")
    lock_fd = os.open(
        lock_path,
        os.O_CREAT | os.O_RDWR | os.O_CLOEXEC | os.O_NOFOLLOW,
        0o600,
    )
    try:
        lock_stat = os.fstat(lock_fd)
        lock_real = Path(f"/proc/self/fd/{lock_fd}").resolve(strict=True)
        if (not stat.S_ISREG(lock_stat.st_mode) or lock_stat.st_nlink != 1
                or lock_real.parent != packaging_real):
            raise SystemExit("lock must be a single-link regular file in .packaging")
        lock_file = os.fdopen(lock_fd, "r+", encoding="utf-8")
    except BaseException:
        os.close(lock_fd)
        raise
    with lock_file as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        # The parent is the already-verified real .packaging directory. mkdir
        # is the atomic no-overwrite operation; no symlinked intermediate path
        # or nested parent is accepted.
        output.mkdir(mode=0o700, parents=False, exist_ok=False)
        if output.is_symlink() or output.resolve(strict=True) != output:
            raise SystemExit("created output did not resolve to its requested path")
        evidence = {"production_approved": False, "passed": False, "commands": []}
        try:
            memory = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text(
                encoding="utf-8").splitlines())
            if int(memory["MemAvailable"].split()[0]) < 4194304:
                raise RuntimeError("RAM below 4 GiB")
            if shutil.disk_usage(packaging).free < 20 * 1024**3:
                raise RuntimeError("disk below 20 GiB")
            if not hasattr(os, "pidfd_open") or not hasattr(signal, "pidfd_send_signal"):
                raise RuntimeError("existing pidfd APIs required")
            libc = ctypes.CDLL(None, use_errno=True)
            libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong,
                                   ctypes.c_ulong, ctypes.c_ulong]
            libc.prctl.restype = ctypes.c_int
            if libc.prctl(36, 1, 0, 0, 0) != 0:
                raise OSError(ctypes.get_errno(), "isolated subreaper registration")
            if owned_children():
                raise RuntimeError("isolated root must begin without children")
            env = dict(os.environ, CARGO_TERM_COLOR="never", CARGO_BUILD_JOBS="2")
            os.chdir(root)
            evidence["python"] = sys.version
            evidence["kernel"] = os.uname().release
            sources = ["apps/desktop/src-tauri/Cargo.toml", "apps/desktop/src-tauri/Cargo.lock",
                       "apps/desktop/src-tauri/src/lib.rs",
                       "apps/desktop/src-tauri/src/linux_child_lifetime.rs",
                       "apps/desktop/src-tauri/src/linux_child_lifetime_tests.rs",
                       "apps/desktop/src-tauri/src/linux_child_escrow.rs",
                       "apps/desktop/src-tauri/src/linux_child_escrow_tests.rs",
                       "apps/desktop/src-tauri/src/bin/lanvox-owner-lifecycle-fixture.rs",
                       "scripts/run-lifecycle-ci.py", "scripts/run-parent-death.py"]
            if args.fd_import:
                sources.extend([
                    "apps/desktop/src-tauri/src/linux_fd_import.rs",
                    "apps/desktop/src-tauri/src/linux_fd_import_fixture.rs",
                    "apps/desktop/src-tauri/src/linux_child_import.rs",
                    "apps/desktop/src-tauri/src/linux_child_import_tests.rs",
                    "apps/desktop/src-tauri/src/bin/lanvox-fd-import-fixture.rs",
                ])
            if args.portal_child:
                sources.extend([
                    "apps/desktop/src-tauri/src/linux_portal_session.rs",
                    "apps/desktop/src-tauri/src/linux_portal_session_child.rs",
                    "apps/desktop/src-tauri/src/linux_portal_session_tests.rs",
                    "apps/desktop/src-tauri/src/linux_portal_parent.rs",
                    "apps/desktop/src-tauri/src/linux_portal_request.rs",
                    "apps/desktop/src-tauri/src/linux_portal_request_tests.rs",
                    "apps/desktop/src-tauri/src/linux_portal_cleanup_evidence.rs",
                    "apps/desktop/src-tauri/src/linux_portal_cleanup_proof.rs",
                    "scripts/test-linux-portal-request.sh",
                ])
            if args.native_init:
                sources.extend([
                    "apps/desktop/src-tauri/build.rs",
                    "apps/desktop/src-tauri/src/linux_native_control.rs",
                    "apps/desktop/src-tauri/src/linux_fixed_control.rs",
                    "apps/desktop/src-tauri/src/linux_native_init_fixture.rs",
                    "apps/desktop/src-tauri/src/native/native-init.c",
                    "apps/desktop/src-tauri/src/native/native-init.h",
                    "apps/desktop/src-tauri/src/native/native-stream.inc",
                    "scripts/pipewire-qualification/run-diagnostic.py",
                    "scripts/pipewire-qualification/snapshot-native.py",
                    "scripts/pipewire-qualification/client-diagnostic.conf",
                ])
            if args.native_source:
                sources.extend([
                    "apps/desktop/src-tauri/src/native/fixture-server.c",
                    "apps/desktop/src-tauri/src/native/fixture-server.h",
                    "apps/desktop/src-tauri/src/bin/lanvox-native-source-fixture.rs",
                    "scripts/pipewire-qualification/source-bootstrap.conf",
                    "scripts/pipewire-qualification/run-source-bootstrap.py",
                ])
            if args.native_stream:
                sources.extend([
                    "apps/desktop/src-tauri/src/linux_stream_control.rs",
                    "apps/desktop/src-tauri/src/linux_stream_bridge.rs",
                    "apps/desktop/src-tauri/src/linux_native_stream_fixture.rs",
                    "apps/desktop/src-tauri/src/linux_portal_raw_stream_test.rs",
                    "scripts/pipewire-qualification/stream-client.conf",
                    "scripts/pipewire-qualification/run-raw-stream.py",
                ])
            if args.owned_frames:
                sources.extend([
                    "apps/desktop/src-tauri/src/linux_frame_factory.rs",
                    "apps/desktop/src-tauri/src/linux_frame_control.rs",
                    "apps/desktop/src-tauri/src/linux_frame_control_tests.rs",
                    "apps/desktop/src-tauri/src/linux_frame_factory_socket_tests.rs",
                    "apps/desktop/src-tauri/src/linux_native_frame_fixture.rs",
                    "apps/desktop/src-tauri/src/linux_portal_owned_frame_test.rs",
                    "scripts/pipewire-qualification/run-owned-frames.py",
                ])
            evidence["source_sha256"] = {p: sha(root / p) for p in sources}
            commands = evidence["commands"]
            run(["rustc", "--version"], output / "rustc.log", 15, commands, env)
            run(["cargo", "--version"], output / "cargo.log", 15, commands, env)
            # Per-run target prevents diagnostic artifacts entering the regular
            # product target. Cache sharing can be reviewed after first evidence.
            target = output / "target"
            common = ["--manifest-path", "apps/desktop/src-tauri/Cargo.toml", "--locked",
                      "--target-dir", str(target), "--features",
                      "native-frame-fixture" if args.owned_frames else
                      "native-stream-fixture" if args.native_stream else
                      "native-source-fixture" if args.native_source else
                      "native-init-fixture" if args.native_init else
                      "fd-import-fixture" if args.fd_import else "owner-lifecycle-fixture"]
            bins = ["--bin", "lanvox-owner-lifecycle-fixture"]
            if args.fd_import:
                bins += ["--bin", "lanvox-fd-import-fixture"]
            if args.native_source:
                bins += ["--bin", "lanvox-native-source-fixture"]
            run(["cargo", "clippy", *common, "--lib", "--tests", *bins, "--", "-D", "warnings"],
                output / "clippy.log", 1200, commands, env)
            run(["cargo", "build", *common, *bins],
                output / "build.log", 1200, commands, env)
            run(["cargo", "test", *common, "--lib", "--no-run", "--message-format=json"],
                output / "test-build.log", 1200, commands, env)
            artifacts = []
            for line in (output / "test-build.log").read_text(encoding="utf-8").splitlines():
                if not line.startswith("{"):
                    continue
                item = json.loads(line)
                if (item.get("reason") == "compiler-artifact" and item.get("executable")
                        and item.get("profile", {}).get("test")
                        and item.get("target", {}).get("name") == "lanvox_desktop_lib"):
                    artifacts.append(Path(item["executable"]))
            if len(artifacts) != 1:
                raise RuntimeError("expected exactly one actual library test executable")
            fixture = target / "debug/lanvox-owner-lifecycle-fixture"
            test = artifacts[0]
            import_fixture = target / "debug/lanvox-fd-import-fixture"
            executables = [fixture, test] + ([import_fixture] if args.fd_import else [])
            source_fixture = target / "debug/lanvox-native-source-fixture"
            if args.native_source:
                executables.append(source_fixture)
            for path in executables:
                if path.is_symlink() or not path.is_file() or not path.resolve().is_relative_to(target):
                    raise RuntimeError("unexpected diagnostic executable")
            evidence["executables"] = {p.name: sha(p) for p in executables}
            env["LANVOX_LIFECYCLE_FIXTURE_BIN"] = str(fixture)
            run([str(test), TEST, "--exact", "--ignored", "--test-threads=1"],
                output / "matrix.log", 60, commands, env)
            text = (output / "matrix.log").read_text(encoding="utf-8")
            if (len(re.findall(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", text, re.M)) != 1
                    or f"test {TEST} ... ok" not in text):
                raise RuntimeError("exact one passed / zero ignored test evidence missing")
            run([sys.executable, "-B", str(root / "scripts/run-parent-death.py"), str(fixture)],
                output / "parent-death.log", 45, commands, env)
            receipt = json.loads((output / "parent-death.log").read_text(encoding="utf-8"))
            for key, value in {"passed": True, "stage": "complete", "supervisor_wait": -9,
                               "worker_wait": -9, "supervisor_reaped": True,
                               "worker_reaped": True, "socket_eof": True,
                               "cleanup_errors": [], "production_approved": False}.items():
                if receipt.get(key) != value:
                    raise RuntimeError(f"parent-death receipt mismatch: {key}")
            if receipt.get("executable_sha256") != sha(fixture):
                raise RuntimeError("parent-death executable identity mismatch")
            evidence["owner_lifecycle_passed"] = True
            # A fresh test process isolates the real global custody permits and
            # deliberately quarantined resources from the other matrices.
            run([str(test), ESCROW_TEST, "--exact", "--ignored", "--test-threads=1", "--nocapture"],
                output / "escrow-matrix.log", 90, commands, env)
            text = (output / "escrow-matrix.log").read_text(encoding="utf-8")
            if len(re.findall(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", text, re.M)) != 1:
                raise RuntimeError("exact escrow matrix evidence missing")
            cases = re.findall(r"^escrow-case-complete:([a-z-]+)$", text, re.M)
            if tuple(cases) != ESCROW_CASES:
                raise RuntimeError("ordered escrow case evidence missing")
            evidence["escrow_cases"] = list(cases)
            evidence["escrow_matrix_passed"] = True
            if args.fd_import:
                env["LANVOX_FD_IMPORT_FIXTURE_BIN"] = str(import_fixture)
                run([str(test), IMPORT_TEST, "--exact", "--ignored", "--test-threads=1", "--nocapture"],
                    output / "fd-import-matrix.log", 90, commands, env)
                text = (output / "fd-import-matrix.log").read_text(encoding="utf-8")
                if len(re.findall(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", text, re.M)) != 1:
                    raise RuntimeError("exact import matrix evidence missing")
                cases = re.findall(r"^fd-import-case-complete:(exchange|reject|hold-unread|hold-received)$",
                                   text, re.M)
                if tuple(cases) != IMPORT_CASES:
                    raise RuntimeError("ordered four-case import evidence missing")
                evidence["fd_import_cases"] = list(cases)
                evidence["fd_import_matrix_passed"] = True
                run([sys.executable, "-B", str(root / "scripts/run-parent-death.py"),
                     str(import_fixture), "--fd-import"],
                    output / "fd-import-parent-death.log", 45, commands, env)
                receipt = json.loads((output / "fd-import-parent-death.log").read_text(encoding="utf-8"))
                for key, value in {"passed": True, "stage": "complete", "supervisor_wait": -9,
                                   "worker_wait": -9, "supervisor_reaped": True,
                                   "worker_reaped": True, "socket_eof": True,
                                   "control_socket_eof": True,
                                   "capability_received": True, "capability_eof": True,
                                   "cleanup_errors": [], "production_approved": False}.items():
                    if receipt.get(key) != value:
                        raise RuntimeError(f"import parent-death receipt mismatch: {key}")
                if receipt.get("executable_sha256") != sha(import_fixture):
                    raise RuntimeError("import parent-death executable identity mismatch")
                evidence["fd_import_parent_death_passed"] = True
            if args.portal_child:
                run([str(test), "linux_fd_import::fixture::armed_tests::", "--test-threads=1"],
                    output / "armed-parser.log", 30, commands, env)
                text = (output / "armed-parser.log").read_text(encoding="utf-8")
                if len(re.findall(r"^test result: ok\. 3 passed; 0 failed; 0 ignored;", text, re.M)) != 1:
                    raise RuntimeError("actual three-case ARMED parser evidence missing")
                admission_test = "linux_portal_session::tests::shared_admission_has_one_reservation_and_observer_does_not_keep_it"
                run([str(test), admission_test, "--exact", "--test-threads=1"],
                    output / "shared-admission.log", 30, commands, env)
                text = (output / "shared-admission.log").read_text(encoding="utf-8")
                if len(re.findall(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", text, re.M)) != 1:
                    raise RuntimeError("actual shared Session admission evidence missing")
                evidence["armed_parser_passed"] = True
                evidence["shared_admission_passed"] = True
                # Finish every Cargo command before freezing these bytes. The
                # consumer retains its strict path/mode/single-link/hash checks.
                snapshots = target / "portal-child"
                snapshots.mkdir(mode=0o700, parents=False, exist_ok=False)
                evidence["portal_child_snapshots"] = snapshot_evidence = {}
                snapshot_evidence["test"] = {}
                frozen_test = executable_snapshot(
                    test, snapshots / test.name, evidence["executables"][test.name],
                    snapshot_evidence["test"])
                snapshot_evidence["helper"] = {}
                frozen_helper = executable_snapshot(
                    import_fixture, snapshots / import_fixture.name,
                    evidence["executables"][import_fixture.name], snapshot_evidence["helper"])
                expected = {
                    "test": "linux_portal_request::tests::private_x11_parent_portal_child_handoff",
                    "test_sha256": evidence["executables"][test.name],
                    "helper_sha256": evidence["executables"][import_fixture.name],
                    "cases": ["explicit-stop", "spawn-rollback", "runtime-before-take", "runtime-after-take",
                              "ambiguous-wait"],
                    "owned_processes_reaped": True, "production_approved": False,
                }
                run(["bash", str(root / "scripts/test-linux-portal-request.sh"), "--portal-child",
                     str(frozen_test), expected["test_sha256"], str(frozen_helper), expected["helper_sha256"]],
                    output / "portal-child-matrix.log", 340, commands, env)
                text = (output / "portal-child-matrix.log").read_text(encoding="utf-8")
                rows = re.findall(r"^portal-child-runner-receipt:([^\r\n]*)$", text, re.M)
                if len(rows) != 1 or json.loads(rows[0]) != expected:
                    raise RuntimeError("portal child actual runner receipt mismatch")
                evidence["portal_child"] = expected
                evidence["portal_child_matrix_passed"] = True
                if args.native_init:
                    protocol_test = "linux_native_control::tests::actual_seqpacket_control_matrix"
                    run([str(test), protocol_test, "--exact", "--test-threads=1"],
                        output / "native-control.log", 30, commands, env)
                    text = (output / "native-control.log").read_text(encoding="utf-8")
                    if (len(re.findall(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", text, re.M)) != 1
                            or f"test {protocol_test} ... ok" not in text):
                        raise RuntimeError("actual native control parser matrix evidence missing")
                    evidence["native_control_passed"] = True
                    run(["readelf", "-d", str(frozen_helper)], output / "native-helper-dynamic.log", 15, commands, env)
                    run(["readelf", "-d", str(frozen_test)], output / "native-test-dynamic.log", 15, commands, env)
                    helper_dynamic = (output / "native-helper-dynamic.log").read_text(encoding="utf-8")
                    test_dynamic = (output / "native-test-dynamic.log").read_text(encoding="utf-8")
                    if "Shared library: [libpipewire-0.3.so.0]" not in helper_dynamic or "libpipewire" in test_dynamic:
                        raise RuntimeError("native shim must link only into the feature helper")
                    evidence["native_helper_link_only"] = True
                    native_output = output / "native-init-evidence"
                    native_output.mkdir(mode=0o700, parents=False, exist_ok=False)
                    env.update(
                        LANVOX_NATIVE_IDENTITY_SCRIPT=str(root / "scripts/pipewire-qualification/snapshot-native.py"),
                        LANVOX_NATIVE_IDENTITY_SOURCE_SHA256=sha(root / "scripts/pipewire-qualification/run-diagnostic.py"),
                        LANVOX_NATIVE_INIT_CONFIG=str(root / "scripts/pipewire-qualification/client-diagnostic.conf"),
                        LANVOX_NATIVE_INIT_EVIDENCE=str(native_output),
                    )
                    native_expected = dict(expected,
                        test="linux_portal_request::tests::private_x11_parent_portal_native_init",
                        cases=["missing-protocol", "object-disconnect"])
                    run(["bash", str(root / "scripts/test-linux-portal-request.sh"), "--native-init",
                         str(frozen_test), expected["test_sha256"], str(frozen_helper), expected["helper_sha256"]],
                        output / "native-init-matrix.log", 100, commands, env)
                    text = (output / "native-init-matrix.log").read_text(encoding="utf-8")
                    rows = re.findall(r"^native-init-runner-receipt:([^\r\n]*)$", text, re.M)
                    if len(rows) != 1 or json.loads(rows[0]) != native_expected:
                        raise RuntimeError("native init actual runner receipt mismatch")
                    identities = {}
                    for name in ("missing-protocol-before", "object-disconnect-before", "object-disconnect-after"):
                        path = native_output / (name + ".json")
                        if path.is_symlink() or not path.is_file() or path.stat().st_size > 128 * 1024:
                            raise RuntimeError("native snapshot evidence missing or oversized")
                        receipt = json.loads(path.read_text(encoding="utf-8"))
                        if (receipt.get("source_sha256") != env["LANVOX_NATIVE_IDENTITY_SOURCE_SHA256"]
                                or receipt.get("process_identity_stable") is not True
                                or receipt.get("production_approved") is not False
                                or not receipt.get("libraries")):
                            raise RuntimeError("native snapshot identity receipt mismatch")
                        identities[name] = receipt["libraries"]
                    if identities["object-disconnect-before"] != identities["object-disconnect-after"]:
                        raise RuntimeError("native libraries changed across connect/disconnect")
                    for path in native_output.glob("*.log"):
                        if path.is_symlink() or path.stat().st_size > 32768:
                            raise RuntimeError("native diagnostic stderr exceeds fixed bound")
                    evidence["native_init"] = native_expected
                    evidence["native_init_matrix_passed"] = True
            if args.native_source:
                source_snapshots = target / "source-bootstrap"
                source_snapshots.mkdir(mode=0o700, parents=False, exist_ok=False)
                evidence["source_bootstrap_snapshot"] = source_snapshot = {}
                frozen_source = executable_snapshot(
                    source_fixture, source_snapshots / source_fixture.name,
                    evidence["executables"][source_fixture.name], source_snapshot)
                run(["readelf", "-d", str(frozen_source)],
                    output / "native-source-dynamic.log", 15, commands, env)
                if "Shared library: [libpipewire-0.3.so.0]" not in (
                        output / "native-source-dynamic.log").read_text(encoding="utf-8"):
                    raise RuntimeError("native source executable needs explicit native link")
                source_output = output / "source-bootstrap-evidence"
                run([sys.executable, "-B", str(root / "scripts/pipewire-qualification/run-source-bootstrap.py"),
                     "--linux-ci-tools-ready", "--executable", str(frozen_source),
                     "--sha256", source_snapshot["sha256"], "--output", str(source_output)],
                    output / "source-bootstrap-matrix.log", 100, commands, env)
                text = (output / "source-bootstrap-matrix.log").read_text(encoding="utf-8")
                cases = ["stop", "wrong-header", "wrong-epoch", "reserved", "short",
                         "unknown-kind", "rights", "eof"]
                if re.findall(r"^source-bootstrap-case-complete:([^\r\n]*)$", text, re.M) != cases:
                    raise RuntimeError("actual ordered source bootstrap cases missing")
                expected_source = {
                    "passed": True, "production_approved": False, "cases": cases,
                    "executable_sha256": source_snapshot["sha256"],
                    "config_sha256": sha(root / "scripts/pipewire-qualification/source-bootstrap.conf"),
                    "identity_source_sha256": sha(root / "scripts/pipewire-qualification/run-diagnostic.py"),
                    "actual_waits": len(cases), "pixel_delivery_qualified": False,
                }
                rows = re.findall(r"^source-bootstrap-runner-receipt:([^\r\n]*)$", text, re.M)
                if len(rows) != 1 or json.loads(rows[0]) != expected_source:
                    raise RuntimeError("exact source bootstrap receipt mismatch")
                for case in cases:
                    report = json.loads((source_output / case / "receipt.json").read_text(encoding="utf-8"))
                    if (report.get("passed") is not True or report.get("actual_wait") is not True
                            or report.get("runtime_removed_after_wait") is not True
                            or report.get("cleanup_required") is not False
                            or report.get("control_eof") is not True
                            or report.get("capability_eof") is not True
                            or report.get("process_identity_stable") is not True
                            or report.get("exit_code") != (0 if case == "stop" else 74)
                            or report.get("executable_sha256") != source_snapshot["sha256"]
                            or not report.get("libraries")):
                        raise RuntimeError("actual source bootstrap case evidence incomplete")
                evidence["source_bootstrap"] = expected_source
                evidence["source_bootstrap_matrix_passed"] = True
            if args.native_stream:
                for basename, protocol_test in [
                    ("stream-control", "linux_stream_control::tests::actual_seqpacket_stream_control_matrix"),
                    ("stream-bridge", "linux_stream_bridge::tests::strict_bridge_metadata_and_phase_records"),
                ]:
                    run([str(test), protocol_test, "--exact", "--test-threads=1"],
                        output / (basename + ".log"), 30, commands, env)
                    text = (output / (basename + ".log")).read_text(encoding="utf-8")
                    if (len(re.findall(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", text, re.M)) != 1
                            or f"test {protocol_test} ... ok" not in text):
                        raise RuntimeError("actual stream pure codec gate missing")
                    evidence[basename.replace("-", "_") + "_passed"] = True
                raw_output = output / "raw-stream-evidence"
                raw_output.mkdir(mode=0o700, parents=False, exist_ok=False)
                env.update(
                    LANVOX_STREAM_CLIENT_CONFIG=str(root / "scripts/pipewire-qualification/stream-client.conf"),
                    LANVOX_STREAM_EVIDENCE=str(raw_output),
                    LANVOX_STREAM_SOURCE_BIN=str(frozen_source),
                    LANVOX_STREAM_SOURCE_SHA256=source_snapshot["sha256"],
                )
                raw_expected = dict(expected,
                    test="linux_portal_request::tests::private_x11_parent_portal_raw_stream",
                    cases=["linked-two-patterns"])
                run(["bash", str(root / "scripts/test-linux-portal-request.sh"), "--raw-stream",
                     str(frozen_test), expected["test_sha256"], str(frozen_helper), expected["helper_sha256"]],
                    output / "raw-stream-matrix.log", 100, commands, env)
                text = (output / "raw-stream-matrix.log").read_text(encoding="utf-8")
                rows = re.findall(r"^raw-stream-runner-receipt:([^\r\n]*)$", text, re.M)
                if len(rows) != 1 or json.loads(rows[0]) != raw_expected:
                    raise RuntimeError("exact raw-stream actual runner receipt mismatch")
                snapshot = json.loads((raw_output / "linked-two-patterns-before.json").read_text(encoding="utf-8"))
                if (snapshot.get("source_sha256") != env["LANVOX_NATIVE_IDENTITY_SOURCE_SHA256"]
                        or snapshot.get("process_identity_stable") is not True
                        or snapshot.get("production_approved") is not False or not snapshot.get("libraries")):
                    raise RuntimeError("actual raw helper loaded identity receipt missing")
                evidence["raw_stream"] = raw_expected
                evidence["raw_stream_matrix_passed"] = True
            if args.owned_frames:
                evidence["owned_unit_gates"] = owned_units = {}
                for basename, test_filter, names in OWNED_UNIT_GATES:
                    log = output / (basename + ".log")
                    run([str(frozen_test), test_filter, "--test-threads=1"],
                        log, 30, commands, env)
                    validate_owned_unit_log(log.read_text(encoding="utf-8"), test_filter, names)
                    owned_units[basename] = {"passed": True, "tests": [test_filter + n for n in names]}
                owned_output = output / "owned-frame-evidence"
                owned_output.mkdir(mode=0o700, parents=False, exist_ok=False)
                env["LANVOX_STREAM_EVIDENCE"] = str(owned_output)
                owned_expected = dict(expected,
                    test="linux_portal_request::tests::private_x11_parent_portal_owned_frames",
                    cases=["owned-two-frames"])
                run(["bash", str(root / "scripts/test-linux-portal-request.sh"), "--owned-frames",
                     str(frozen_test), expected["test_sha256"], str(frozen_helper), expected["helper_sha256"]],
                    output / "owned-frame-matrix.log", 100, commands, env)
                text = (output / "owned-frame-matrix.log").read_text(encoding="utf-8")
                rows = re.findall(r"^owned-frame-runner-receipt:([^\r\n]*)$", text, re.M)
                if len(rows) != 1 or json.loads(rows[0]) != owned_expected:
                    raise RuntimeError("exact owned-frame actual runner receipt mismatch")
                # The enclosing portal runner validated bounded evidence only
                # after exact test exit0, then actually reaped all owned groups.
                evidence["owned_frames"] = owned_expected
                evidence["owned_frame_matrix_passed"] = True
            evidence["passed"] = True
        except BaseException as error:
            evidence["failure"] = f"{type(error).__name__}: {error}"
        finally:
            (output / "results.json").write_text(json.dumps(evidence, indent=2) + "\n", encoding="utf-8")
        # Keep the concrete failure reason in the job log as well as the
        # hidden evidence directory; this remains diagnostic-only and avoids
        # an opaque `passed:false` when artifact upload is unavailable.
        print(json.dumps({
            "passed": evidence["passed"],
            "output": str(output),
            "failure": evidence.get("failure"),
        }))
        return 0 if evidence["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
