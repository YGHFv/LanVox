#!/usr/bin/env python3
"""Explicit CI-only build/diagnosis. Unknown binaries are never production-approved."""
import argparse
import errno
import hashlib
import json
import os
from pathlib import Path
import platform
import selectors
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
MARKER = b"LV-C5-PRECALL\n"
MAX_PEER_BYTES = 1024 * 1024


def digest(path):
    with open(path, "rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest() if hasattr(hashlib, "file_digest") else hash_stream(stream)


def hash_stream(stream):
    value = hashlib.sha256()
    for block in iter(lambda: stream.read(1024 * 1024), b""):
        value.update(block)
    return value.hexdigest()


def checked(arguments, **kwargs):
    return subprocess.run(arguments, check=True, capture_output=True, timeout=30,
                          text=True, encoding="utf-8", **kwargs).stdout.strip()


class _NativeMappingsChanged(RuntimeError):
    pass


def library_identity(pid, deadline):
    """Require a fully revalidated stable snapshot within the original deadline."""
    for attempt in range(3):
        if time.monotonic() >= deadline:
            raise RuntimeError("library identity deadline exceeded")
        try:
            values = _library_identity_snapshot(pid, deadline)
        except _NativeMappingsChanged:
            if attempt == 2:
                raise
        else:
            if time.monotonic() >= deadline:
                raise RuntimeError("library identity deadline exceeded")
            return values


def _library_identity_snapshot(pid, deadline):
    """Local manifest includes real paths, but normal event logs never print them."""
    records = {}
    maps_before = Path(f"/proc/{pid}/maps").read_text(encoding="utf-8")
    for line in maps_before.splitlines():
        columns = line.split(None, 5)
        if len(columns) != 6 or not columns[5].startswith("/"):
            continue
        address, permissions, offset, device, inode, name = columns
        base = Path(name).name
        if not any(s in base for s in ("libpipewire", "libspa-")):
            continue
        if name.endswith(" (deleted)"):
            raise RuntimeError("loaded library mapping was deleted")
        path = Path(name).resolve(strict=True)
        major, minor = (int(s, 16) for s in device.split(":"))
        if str(path) in records:
            continue
        with path.open("rb") as stream:
            before = os.fstat(stream.fileno())
            if before.st_ino != int(inode) or (os.major(before.st_dev), os.minor(before.st_dev)) != (major, minor):
                raise RuntimeError("loaded library mapping identity mismatch")
            file_hash = hash_stream(stream)
            after = os.fstat(stream.fileno())
            signature = lambda s: (s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns)
            if signature(before) != signature(after) or signature(after) != signature(path.stat()):
                raise RuntimeError("loaded library changed during hash")
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RuntimeError("library identity deadline exceeded")
        package = subprocess.run(["dpkg-query", "-S", name], capture_output=True,
                                 text=True, encoding="utf-8", timeout=min(2.0, remaining))
        if package.returncode:
            raise RuntimeError("loaded library has no distribution package identity")
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RuntimeError("library identity deadline exceeded")
        notes = subprocess.run(["readelf", "-n", str(path)], check=True, capture_output=True,
                               text=True, encoding="utf-8", timeout=min(2.0, remaining)).stdout
        build_ids = [s.strip().split(":", 1)[1].strip() for s in notes.splitlines()
                     if "Build ID:" in s]
        if signature(path.stat()) != signature(after):
            raise RuntimeError("loaded library changed during identity commands")
        records[str(path)] = {"path": str(path), "sha256": file_hash,
                             "build_ids": build_ids, "package_owner": package.stdout.strip(),
                             "mapped_inode": int(inode), "mapped_device": device}
    values = list(records.values())
    maps_after = Path(f"/proc/{pid}/maps").read_text(encoding="utf-8")
    relevant = lambda text: sorted(line for line in text.splitlines()
                                   if "libpipewire" in line or "libspa-" in line)
    if relevant(maps_before) != relevant(maps_after):
        raise _NativeMappingsChanged("loaded native mappings changed during identity snapshot")
    for needed in ("libpipewire-0.3.so", "libpipewire-module-protocol-native.so", "libspa-support.so"):
        if not any(needed in Path(x["path"]).name for x in values):
            raise RuntimeError("required loaded native library absent")
    return values


class Observer:
    def __init__(self, process, peer):
        self.process, self.peer = process, peer
        self.selector = selectors.DefaultSelector()
        os.set_blocking(process.stdout.fileno(), False)
        peer.setblocking(False)
        self.selector.register(process.stdout, selectors.EVENT_READ, "event")
        self.selector.register(peer, selectors.EVENT_READ, "peer")
        os.set_blocking(process.stderr.fileno(), False)
        self.selector.register(process.stderr, selectors.EVENT_READ, "stderr")
        self.events, self.pending = [], b""
        self.peer_bytes, self.prefix, self.eof = 0, b"", False
        self.stream_ended = False
        self.stderr_bytes, self.stderr_total = bytearray(), 0
        self.deadline = time.monotonic() + 9.0

    def step(self, duration=0.05):
        if time.monotonic() >= self.deadline:
            raise RuntimeError("child total deadline exceeded")
        for key, _ in self.selector.select(min(duration, max(0, self.deadline - time.monotonic()))):
            if key.data == "stderr":
                data = os.read(self.process.stderr.fileno(), 4096)
                if not data:
                    self.selector.unregister(self.process.stderr)
                    continue
                self.stderr_total += len(data)
                self.stderr_bytes.extend(data[:max(0, 32768 - len(self.stderr_bytes))])
                if self.stderr_total > 1024 * 1024:
                    raise RuntimeError("child stderr limit exceeded")
                continue
            if key.data == "event":
                data = os.read(self.process.stdout.fileno(), 4096)
                if not data:
                    self.selector.unregister(self.process.stdout)
                    self.stream_ended = True
                    continue
                self.pending += data
                if len(self.pending) > 8192:
                    raise RuntimeError("event record limit exceeded")
                while b"\n" in self.pending:
                    line, self.pending = self.pending.split(b"\n", 1)
                    item = json.loads(line.decode("utf-8"))
                    if set(item) != {"event", "value"} or not isinstance(item["value"], int):
                        raise RuntimeError("invalid child event")
                    if item["event"] not in {"fatal", "native_module_count", "context_ready", "connect_null", "connect_nonnull",
                                             "disconnected", "native_error", "clean_exit"}:
                        raise RuntimeError("unknown child event")
                    self.events.append(item)
                    if len(self.events) > 16 or item["event"] == "fatal":
                        raise RuntimeError("child reported failure")
            else:
                data = self.peer.recv(16384)
                if not data:
                    self.eof = True
                    self.selector.unregister(self.peer)
                else:
                    self.peer_bytes += len(data)
                    self.prefix = (self.prefix + data)[:len(MARKER)]
                    if self.peer_bytes > MAX_PEER_BYTES:
                        raise RuntimeError("peer byte limit exceeded")

    def until(self, condition, seconds):
        deadline = min(self.deadline, time.monotonic() + seconds)
        while not condition():
            if time.monotonic() >= deadline:
                raise RuntimeError("observation deadline exceeded")
            if self.process.poll() is not None:
                raise RuntimeError("child exited before observation barrier")
            self.step(min(0.05, deadline - time.monotonic()))

    def event(self, name, seconds=3.0):
        self.until(lambda: any(x["event"] == name for x in self.events), seconds)
        return next(x for x in self.events if x["event"] == name)

    def command(self, value):
        if self.process.poll() is not None:
            raise RuntimeError("child exited before command")
        self.process.stdin.write(value)
        self.process.stdin.flush()


def run_case(binary, case, env, report, output):
    peer, child_socket = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
    child_socket.setblocking(False)
    process = None
    observer = None
    try:
        process = subprocess.Popen([str(binary), case, str(child_socket.fileno())],
                                   pass_fds=(child_socket.fileno(),), stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env,
                                   start_new_session=True)
        child_socket.close() # No parent duplicate may mask EOF.
        observer = Observer(process, peer)
        observer.event("context_ready")
        if observer.event("native_module_count")["value"] != 1:
            raise RuntimeError("effective module enumeration mismatch")
        report["effective_modules"] = ["libpipewire-module-protocol-native"]
        observer.until(lambda: observer.prefix == MARKER, 1.0)
        report["libraries"] = library_identity(process.pid, observer.deadline)
        observer.command(b"c")
        if case in ("early", "late"):
            result = observer.event("connect_null")
            expected_errno = errno.ENOTSUP if case == "early" else errno.EEXIST
            if result["value"] != expected_errno:
                raise RuntimeError("failure route did not produce expected errno")
            end = time.monotonic() + 0.35
            while time.monotonic() < end:
                if process.poll() is not None:
                    raise RuntimeError("child exited during NULL ownership observation")
                observer.step(min(0.05, max(0, end - time.monotonic())))
            report["null_observation"] = "eof_while_child_alive" if observer.eof else "no_eof_in_350ms"
            # No branch closes/reclaims the ambiguous raw descriptor.
        else:
            observer.event("connect_nonnull")
            if observer.eof:
                raise RuntimeError("unexpected EOF before cleanup/error trigger")
            if case == "halfclose":
                peer.shutdown(socket.SHUT_WR) # Its read half remains open.
                observer.command(b"r")
                observer.event("native_error")
                observer.until(lambda: observer.eof, 1.0)
                report["eof_before_explicit_disconnect"] = True
            observer.command(b"d")
            result = observer.event("disconnected")
            if result["value"] < 0:
                raise RuntimeError("native disconnect failed")
            observer.until(lambda: observer.eof, 1.0)
            report["eof_while_context_and_child_alive"] = True
        if process.poll() is not None:
            raise RuntimeError("child died before final EOF barrier")
        report["libraries_after_call"] = library_identity(process.pid, observer.deadline)
        if report["libraries"] != report["libraries_after_call"]:
            raise RuntimeError("native library tuple changed during case")
        observer.command(b"x")
        code = process.wait(timeout=2)
        if code:
            raise RuntimeError("child returned failure")
        report.update({"mechanics_complete": True, "child_reaped": True,
                       "events": observer.events, "peer_bytes": observer.peer_bytes})
        return report
    except Exception as error:
        report["failure_type"] = type(error).__name__
        if type(error) is RuntimeError:
            report["failure_stage"] = str(error) # Only fixed local messages above.
        raise
    finally:
        if process is not None:
            if process.poll() is None:
                process.kill() # Only the Popen-owned child; no name-based kill.
            process.wait(timeout=3)
            report["child_reaped"] = True
            report["child_returncode"] = process.returncode
            process.stdin.close()
            process.stdout.close()
            if observer is not None:
                while len(observer.stderr_bytes) < 32768:
                    try:
                        remaining = os.read(process.stderr.fileno(), 32768 - len(observer.stderr_bytes))
                    except BlockingIOError:
                        break
                    if not remaining:
                        break
                    observer.stderr_total += len(remaining)
                    observer.stderr_bytes.extend(remaining)
            process.stderr.close()
        if observer is not None:
            (output / (case + "-stderr.log")).write_bytes(observer.stderr_bytes)
            report["stderr_saved_bytes"] = len(observer.stderr_bytes)
            report["stderr_observed_bytes"] = observer.stderr_total
            report["events"] = observer.events
            report["peer_bytes"] = observer.peer_bytes
            report["peer_eof_observed"] = observer.eof
            observer.selector.close()
        child_socket.close()
        peer.close()



def prepare_paths(requested_output):
    """Validate the actual checkout and ignored containment before any mkdir."""
    root = Path(checked(["git", "-C", str(HERE), "rev-parse", "--show-toplevel"])).resolve(strict=True)
    if not HERE.is_relative_to(root) or not (root / "Cargo.toml").is_file() or not (root / "apps/desktop/src-tauri/Cargo.toml").is_file():
        raise RuntimeError("not the expected LanVox checkout structure")
    workspace = os.environ.get("GITHUB_WORKSPACE")
    if workspace and Path(workspace).resolve(strict=True) != root:
        raise RuntimeError("CI workspace does not match source checkout")
    packaging = root / ".packaging"
    if packaging.is_symlink() or packaging.resolve() != packaging:
        raise RuntimeError("packaging directory must not be redirected")
    ignored = subprocess.run(["git", "-C", str(root), "check-ignore", "--quiet", "--",
                              ".packaging/pipewire-qualification.lock"], timeout=10)
    if ignored.returncode != 0:
        raise RuntimeError("packaging directory must be git-ignored")
    if requested_output.exists() or requested_output.is_symlink():
        raise RuntimeError("evidence output already exists")
    output = requested_output.resolve()
    if output == packaging or not output.is_relative_to(packaging):
        raise RuntimeError("evidence output must be inside checkout packaging directory")
    if output.exists():
        raise RuntimeError("resolved evidence output already exists")
    return root, packaging, output


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--linux-ci-tools-ready", action="store_true")
    parser.add_argument("--output", type=Path, required=True,
                        help="New evidence directory inside this checkout ignored .packaging")
    args = parser.parse_args()
    if not args.linux_ci_tools_ready or sys.platform != "linux" or os.environ.get("CI") != "true":
        parser.error("requires explicit Linux CI tool readiness and CI=true")
    for tool in ("git", "cc", "pkg-config", "readelf", "dpkg-query"):
        if not shutil.which(tool):
            parser.error("required preinstalled tool missing: " + tool)
    try:
        root, packaging, output = prepare_paths(args.output)
    except Exception:
        parser.error("checkout/output validation failed; require a new path in ignored .packaging")
    import fcntl
    packaging.mkdir(exist_ok=True)
    # Fixed checkout-wide lock lives in ignored packaging, never next to source.
    lock_fd = os.open(packaging / "pipewire-qualification.lock",
                      os.O_WRONLY | os.O_CREAT | os.O_CLOEXEC | os.O_NOFOLLOW, 0o600)
    lock = os.fdopen(lock_fd, "a", encoding="utf-8")
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        # Re-check under the serial lock; mkdir is exclusive and never overwrites.
        if output.exists() or output.is_symlink():
            raise FileExistsError("evidence output already exists")
        output.mkdir(parents=True, exist_ok=False, mode=0o700)
    except (BlockingIOError, FileExistsError):
        lock.close()
        parser.error("serial resource window busy or evidence output already exists")
    manifest = {"production_approved": False, "status": "incomplete", "cases": [],
                "ci_receipt": {name: os.environ.get(name) for name in
                               ("GITHUB_SHA", "GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT")},
                "checkout_root": str(root),
                "platform": platform.platform(), "architecture": platform.machine(),
                "os_release": Path("/etc/os-release").read_text(encoding="utf-8"),
                "sources": {n: digest(HERE / n) for n in
                            ("native-diagnostic.c", "client-diagnostic.conf", "run-diagnostic.py")}}
    try:
        meminfo = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines())
        available = int(meminfo["MemAvailable"].split()[0]) * 1024
        # Respect common cgroup limits in addition to host MemAvailable.
        for limit_file, used_file in (("/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory.current"),
                ("/sys/fs/cgroup/memory/memory.limit_in_bytes", "/sys/fs/cgroup/memory/memory.usage_in_bytes")):
            if Path(limit_file).is_file() and Path(used_file).is_file():
                limit = Path(limit_file).read_text(encoding="utf-8").strip()
                if limit != "max":
                    available = min(available, max(0, int(limit) - int(Path(used_file).read_text(encoding="utf-8"))))
        free_disk = shutil.disk_usage(output).free
        manifest["resource_gate"] = {"available_memory_bytes": available, "free_disk_bytes": free_disk,
                                     "required_memory_bytes": 4 * 1024**3, "required_disk_bytes": 20 * 1024**3,
                                     "serial_lock": True}
        if available < 4 * 1024**3 or free_disk < 20 * 1024**3:
            raise RuntimeError("resource window below required RAM/disk")
        clean = {"PATH": "/usr/bin:/bin", "LANG": "C", "LC_ALL": "C"}
        manifest["pkg_config_version"] = checked(["pkg-config", "--modversion", "libpipewire-0.3"], env=clean)
        manifest["packages"] = checked(["dpkg-query", "-W",
            "-f=${binary:Package}\t${Version}\t${source:Package}\t${source:Version}\n",
            "libpipewire-0.3-*", "libspa-0.2-*"], env=clean)
        manifest["compiler"] = checked(["cc", "--version"], env=clean).splitlines()[0]
        with tempfile.TemporaryDirectory(prefix="lanvox-c5-", dir=output) as temp:
            scratch = Path(temp)
            config = scratch / "client-diagnostic.conf"
            shutil.copyfile(HERE / "client-diagnostic.conf", config)
            for name in ("home", "runtime", "config"):
                (scratch / name).mkdir(mode=0o700)
            env = dict(clean, HOME=str(scratch / "home"), XDG_CONFIG_HOME=str(scratch / "config"),
                       XDG_RUNTIME_DIR=str(scratch / "runtime"), PIPEWIRE_CONFIG_NAME=str(config),
                       PIPEWIRE_DEBUG="0")
            flags = shlex.split(checked(["pkg-config", "--cflags", "--libs", "libpipewire-0.3"], env=clean))
            binary = output / "native-diagnostic"
            command = ["cc", "-std=c11", "-O1", "-g", "-Wall", "-Wextra",
                       "-Werror", str(HERE / "native-diagnostic.c"), "-o", str(binary), *flags]
            manifest["compiler_command"] = command
            compile_result = subprocess.run(command,
                env=clean, capture_output=True, timeout=60)
            (output / "compiler.log").write_bytes(compile_result.stdout + compile_result.stderr)
            compile_result.check_returncode()
            manifest["executable_sha256"] = digest(binary)
            manifest["configuration"] = {"explicit_absolute_config": True,
                "private_home_runtime_config": True, "environment_allowlist": sorted(env),
                "native_only": True, "main_loop_single_owner": True}
            for case in ("early", "late", "success", "halfclose"):
                report = {"case": case, "classification": "diagnostic-only", "production_approved": False}
                manifest["cases"].append(report)
                run_case(binary, case, env, report, output)
                print(json.dumps({"case": case, "mechanics_complete": True, "production_approved": False}), flush=True)
        manifest["status"] = "diagnostic-complete-not-approved"
        return 0
    except Exception as error:
        # Record category only; paths, descriptor integers and library messages
        # must not spill into the normal event log.
        manifest["failure_type"] = type(error).__name__
        if type(error) is RuntimeError:
            manifest["failure_stage"] = str(error)
        print(json.dumps({"status": "diagnostic-failed", "production_approved": False}), flush=True)
        return 1
    finally:
        (output / "identity-and-results.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n")
        lock.close()


if __name__ == "__main__":
    raise SystemExit(main())
