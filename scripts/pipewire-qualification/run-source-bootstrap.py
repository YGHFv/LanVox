#!/usr/bin/env python3
"""Opt-in C8f1 private source graph/control qualification, never pixels."""
import argparse
import array
import errno
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import selectors
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import time

CASES = ("stop", "wrong-header", "wrong-epoch", "reserved", "short",
         "unknown-kind", "rights", "eof")
OPERATION, EPOCH = 7, 11
RECORD = struct.Struct("!4sHHQQ8s32s")


def sha(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def checked_path(path, packaging, directory=False):
    if (not path.is_absolute() or ".." in path.parts or path.resolve(strict=True) != path
            or not path.is_relative_to(packaging)):
        raise RuntimeError("path outside exact real packaging tree")
    for current in (path, *path.parents):
        value = current.lstat()
        if (stat.S_ISLNK(value.st_mode) or value.st_uid != os.getuid()
                or value.st_mode & 0o7022):
            raise RuntimeError("unexpected path ownership/mode")
        expected = stat.S_ISDIR(value.st_mode) if directory else stat.S_ISREG(value.st_mode)
        if current == path and not expected:
            raise RuntimeError("unexpected path type")
        if current == packaging:
            break
    return path


def record(kind):
    return RECORD.pack(b"LVFS", 1, kind, OPERATION, EPOCH, bytes(8), bytes(32))


def receive(channel, deadline, magic=b"LVFS"):
    with selectors.DefaultSelector() as selector:
        selector.register(channel, selectors.EVENT_READ)
        if not selector.select(max(0, deadline - time.monotonic())):
            raise TimeoutError("source control deadline")
    data, ancillary, flags, _ = channel.recvmsg(64, socket.CMSG_SPACE(4096), socket.MSG_CMSG_CLOEXEC)
    # Close every delivered descriptor before deciding any header/length result.
    for level, kind, payload in ancillary:
        if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
            rights = array.array("i")
            rights.frombytes(payload[:len(payload) - len(payload) % rights.itemsize])
            for descriptor in rights:
                os.close(descriptor)
    if ancillary or flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC) or len(data) != 64:
        raise RuntimeError(f"source event length/ancillary/EOF (bytes={len(data)}, ancillary={len(ancillary)}, flags={flags})")
    actual_magic, version, kind, operation, epoch, reserved, payload = RECORD.unpack(data)
    if (actual_magic, version, operation, epoch, reserved) != (magic, 1, OPERATION, EPOCH, bytes(8)):
        raise RuntimeError("source event header")
    return kind, payload


def send(channel, data, ancillary=()):
    # The private protocol permits no retries or hidden write queue.
    if channel.sendmsg([data], ancillary, socket.MSG_DONTWAIT | socket.MSG_NOSIGNAL) != len(data):
        raise RuntimeError("source short command send")


def identity(pid):
    proc = Path(f"/proc/{pid}")
    fields = (proc / "stat").read_text(encoding="utf-8").rsplit(")", 1)[1].split()
    if proc.stat().st_uid != os.getuid() or int(fields[1]) != os.getpid():
        raise RuntimeError("source is not actual owned child")
    return (int(fields[1]), int(fields[19]))


def run_case(binary, output, config, name, expected_sha, shared, runtime_parent):
    case = output / name
    case.mkdir(mode=0o700)
    # Native pathname sockets have a108byte limit. Evidence paths in a checkout
    # exceed that on CI; use one atomically-created owned short runtime under
    # checked RUNNER_TEMP, as the existing portal fixture does for its bus.
    runtime = Path(tempfile.mkdtemp(prefix="lvxs-", dir=runtime_parent))
    if len(os.fsencode(runtime / "lanvox-c8f-fixture")) >= 108:
        raise RuntimeError("private runtime socket pathname too long")
    home = case / "home"
    home.mkdir(mode=0o700)
    selected = case / "server.conf"
    with selected.open("xb") as copied:
        copied.write(config.read_bytes())
        os.fchmod(copied.fileno(), 0o400)
    if sha(selected) != sha(config):
        raise RuntimeError("source config copy changed")
    channel, transferred = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    channel.setblocking(False)
    transferred.setblocking(False)
    capability, passed = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
    capability.setblocking(False)
    marker = os.urandom(16).hex()
    process = None
    report = {"case": name, "runtime": str(runtime), "production_approved": False,
              "passed": False, "cleanup_required": True, "stage": "spawn"}
    deadline = time.monotonic() + 8
    try:
        # Only these explicit values survive. No inherited native/config/session
        # manager/module/DBus overrides and no ambient library-loader variables.
        env = {"HOME": str(home), "XDG_CONFIG_HOME": str(home),
               "XDG_RUNTIME_DIR": str(runtime), "PIPEWIRE_RUNTIME_DIR": str(runtime),
               "PIPEWIRE_CONFIG_NAME": str(selected), "PIPEWIRE_DEBUG": "0",
               "PATH": "/usr/bin:/bin", "CI": "true"}
        with (case / "stderr.log").open("xb") as stderr:
            process = subprocess.Popen(
                [str(binary), "serve", str(os.getpid()), str(OPERATION), str(EPOCH), marker,
                 str(transferred.fileno()), str(selected), str(runtime)],
                pass_fds=(transferred.fileno(),), env=env, stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL, stderr=stderr, close_fds=True)
            transferred.close()
            kind, payload = receive(channel, min(deadline, time.monotonic() + 2))
            if kind != 1 or payload[8:] != bytes(24):
                raise RuntimeError("actual SourceReady required")
            node, port = struct.unpack("!II", payload[:8])
            if node in (0, 0xffffffff) or port in (0, 0xffffffff) or node == port:
                raise RuntimeError("actual source endpoint IDs invalid")
            report["source_ready"] = {"node": node, "port": port}
            before = identity(process.pid)
            if sha(Path(f"/proc/{process.pid}/exe")) != expected_sha:
                raise RuntimeError("actual server executable differs")
            libraries = shared.library_identity(process.pid, min(deadline, time.monotonic() + 2))
            for needed in ("libpipewire-module-client-node.so", "libpipewire-module-link-factory.so",
                           "libpipewire-module-access.so"):
                if not any(Path(item["path"]).name == needed for item in libraries):
                    raise RuntimeError("actual source module library absent")
            if identity(process.pid) != before:
                raise RuntimeError("actual source process identity changed")
            if time.monotonic() >= deadline:
                raise TimeoutError("source identity total deadline")
            report.update(libraries=libraries, process_identity_stable=True,
                          executable_sha256=expected_sha)
            data = bytearray(record(17))
            ancillary = ()
            if name == "wrong-header":
                data[0] ^= 1
            elif name == "wrong-epoch":
                data[23] ^= 1
            elif name == "reserved":
                data[24] = 1
            elif name == "short":
                data = data[:-1]
            elif name == "unknown-kind":
                data[7] = 255
            elif name == "rights":
                ancillary = [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [passed.fileno()]))]
            if name == "eof":
                channel.shutdown(socket.SHUT_WR)
            else:
                send(channel, data, ancillary)
            passed.close()  # The only possible remaining copy is inside server.
            kind, payload = receive(channel, min(deadline, time.monotonic() + 2))
            if name == "stop":
                if kind != 3:
                    raise RuntimeError("actual Stopped required")
                dequeued, queued, errors, filled = struct.unpack("!QQQQ", payload)
                if dequeued != queued or errors or filled > dequeued:
                    raise RuntimeError("unlinked source queue/copy counts invalid")
                report["counters"] = {"dequeued": dequeued, "queued": queued,
                                      "queue_errors": errors, "filled": filled}
            elif kind != 4 or struct.unpack("!I", payload[:4])[0] != errno.EPROTO or payload[4:] != bytes(28):
                raise RuntimeError("exact terminal source Error required")
            status = process.wait(timeout=max(0.001, deadline - time.monotonic()))
            if status != (0 if name == "stop" else 74):
                raise RuntimeError("actual source child exit mismatch")
            if time.monotonic() >= deadline:
                raise TimeoutError("source total deadline")
            # Require EOF, not an arbitrary decoder error hiding an extra record.
            if channel.recv(65) != b"":
                raise RuntimeError("extra source event after child wait")
            if capability.recv(1) != b"":
                raise RuntimeError("received test capability leaked")
            if (case / "stderr.log").stat().st_size > 32768:
                raise RuntimeError("source stderr evidence exceeds bound")
            report.update(actual_wait=True, exit_code=status, control_eof=True,
                          capability_eof=True, stage="runtime-cleanup")
    finally:
        try:
            if process is not None and process.returncode is None:
                # Popen retains actual unreaped child ownership; this is not a
                # discovered PID. Cleanup can never become a success receipt.
                process.kill()
                process.wait(timeout=2)
        finally:
            channel.close()
            transferred.close()
            capability.close()
            passed.close()
            (case / "receipt.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    # C normally unlinks its listener. Only after actual wait, remove the known
    # leftover socket/lock leaves and this exact factory-owned directory. A
    # foreign entry/type/identity retains the fixture and fails; no rmtree.
    value = runtime.lstat()
    if (runtime.resolve(strict=True) != runtime or runtime.parent != runtime_parent
            or not stat.S_ISDIR(value.st_mode) or value.st_uid != os.getuid()
            or stat.S_IMODE(value.st_mode) != 0o700):
        raise RuntimeError("source runtime ownership changed")
    for leaf in runtime.iterdir():
        value = leaf.lstat()
        expected = ((leaf.name == "lanvox-c8f-fixture" and stat.S_ISSOCK(value.st_mode)) or
                    (leaf.name == "lanvox-c8f-fixture.lock" and stat.S_ISREG(value.st_mode)))
        if (not expected or value.st_uid != os.getuid() or value.st_nlink != 1
                or value.st_mode & 0o7022):
            raise RuntimeError("unexpected owned runtime leaf; retained")
        leaf.unlink()
    runtime.rmdir()
    report.update(runtime_removed_after_wait=True, passed=True, cleanup_required=False, stage="complete")
    (case / "receipt.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return report


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--linux-ci-tools-ready", action="store_true", required=True)
    parser.add_argument("--executable", type=Path, required=True)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if sys.platform != "linux" or os.environ.get("CI") != "true":
        raise RuntimeError("explicit Linux CI source qualification required")
    root = Path(__file__).resolve().parents[2]
    if not (root / ".git").exists():
        raise RuntimeError("actual checkout required")
    packaging = root / ".packaging"
    checked_path(packaging, packaging, True)
    parent = checked_path(args.output.parent, packaging, True)
    if (parent.parent != packaging or not parent.name.startswith("owner-lifecycle-ci-")
            or args.output.name != "source-bootstrap-evidence" or args.output.exists()
            or args.output.is_symlink()):
        raise RuntimeError("new exact lifecycle source evidence path required")
    binary = checked_path(args.executable, packaging)
    metadata = binary.stat()
    if (not binary.is_relative_to(parent / "target") or metadata.st_nlink != 1
            or stat.S_IMODE(metadata.st_mode) != 0o500 or sha(binary) != args.sha256):
        raise RuntimeError("exact private source executable snapshot required")
    runtime_parent = Path(os.environ["RUNNER_TEMP"])
    value = runtime_parent.lstat()
    if (not runtime_parent.is_absolute() or runtime_parent.resolve(strict=True) != runtime_parent
            or not stat.S_ISDIR(value.st_mode) or value.st_uid != os.getuid()
            or value.st_mode & 0o7022):
        raise RuntimeError("owned real CI temporary parent required")
    config = root / "scripts/pipewire-qualification/source-bootstrap.conf"
    source = root / "scripts/pipewire-qualification/run-diagnostic.py"
    for path in (config, source):
        if path.resolve(strict=True) != path or not path.is_file():
            raise RuntimeError("exact checked source input required")
    spec = importlib.util.spec_from_file_location("lanvox_c5_source_identity", source)
    shared = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(shared)
    os.umask(0o077)
    args.output.mkdir(mode=0o700)
    reports = []
    for name in CASES:
        reports.append(run_case(binary, args.output, config, name, args.sha256, shared, runtime_parent))
        print(f"source-bootstrap-case-complete:{name}", flush=True)
    result = {"passed": True, "production_approved": False, "cases": list(CASES),
              "executable_sha256": args.sha256, "config_sha256": sha(config),
              "identity_source_sha256": sha(source), "actual_waits": len(reports),
              "pixel_delivery_qualified": False}
    (args.output / "results.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print("source-bootstrap-runner-receipt:" + json.dumps(result, sort_keys=True), flush=True)


if __name__ == "__main__":
    main()
