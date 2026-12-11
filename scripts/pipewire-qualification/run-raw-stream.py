#!/usr/bin/env python3
"""C8f2 orchestration within the original owned portal runner; no public CLI.

The existing runner owns the actual test Popen/process-group and its final wait.
This coordinator exclusively owns the independent source Popen and its wait.
A bridge numeric PID never grants kill/wait authority for the Session helper.
"""
import importlib.util
import json
import os
from pathlib import Path
import socket
import selectors
import array
import stat
import struct
import subprocess
import tempfile
import time


def load_source(root):
    path = root / "scripts/pipewire-qualification/run-source-bootstrap.py"
    spec = importlib.util.spec_from_file_location("lanvox_source_control", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def bridge_record(shared, kind, payload=bytes(32)):
    return shared.RECORD.pack(b"LVSB", 1, kind, shared.OPERATION, shared.EPOCH, bytes(8), payload)


def expected(shared, channel, deadline, kind):
    actual, payload = shared.receive(channel, deadline, b"LVSB")
    if actual != kind:
        raise RuntimeError("out-of-phase test bridge record")
    return payload


def terminal_eof(channel):
    # The native source already actually exited. This separate bounded terminal
    # transport/Session cleanup assertion never restarts source's8s budget.
    with selectors.DefaultSelector() as selector:
        selector.register(channel, selectors.EVENT_READ)
        if not selector.select(2):
            raise TimeoutError("terminal test bridge EOF deadline")
    data, ancillary, flags, _ = channel.recvmsg(65, socket.CMSG_SPACE(4096), socket.MSG_CMSG_CLOEXEC)
    for level, kind, payload in ancillary:
        if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
            rights = array.array("i")
            rights.frombytes(payload[:len(payload)-len(payload)%rights.itemsize])
            for fd in rights:
                os.close(fd)
    if data or ancillary or flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC):
        raise RuntimeError("extra terminal test bridge record/ancillary")


def cleanup_runtime(runtime, parent):
    value = runtime.lstat()
    if (runtime.resolve(strict=True) != runtime or runtime.parent != parent
            or not stat.S_ISDIR(value.st_mode) or value.st_uid != os.getuid()
            or stat.S_IMODE(value.st_mode) != 0o700):
        raise RuntimeError("source runtime ownership changed")
    for leaf in runtime.iterdir():
        value = leaf.lstat()
        allowed = ((leaf.name == "lanvox-c8f-fixture" and stat.S_ISSOCK(value.st_mode)) or
                   (leaf.name == "lanvox-c8f-fixture.lock" and stat.S_ISREG(value.st_mode)))
        if (not allowed or value.st_uid != os.getuid() or value.st_nlink != 1
                or value.st_mode & 0o7022):
            raise RuntimeError("unexpected source runtime leaf; retained")
        leaf.unlink()
    runtime.rmdir()


def coordinate(root, command, env, log, spawn_test, source_binary, source_sha, output, shared_identity):
    """Return original still-unreaped test Popen; caller retains test ownership.

    All input paths/bytes/executables are checked by original portal runner
    before invocation. No shell, arbitrary process discovery, or retry queue.
    """
    shared = load_source(root)
    runtime_parent = Path(env["RUNNER_TEMP"])
    value = runtime_parent.lstat()
    if (runtime_parent.resolve(strict=True) != runtime_parent or not runtime_parent.is_absolute()
            or not stat.S_ISDIR(value.st_mode) or value.st_uid != os.getuid()
            or value.st_mode & 0o7022):
        raise RuntimeError("exact owned CI temporary parent required")
    runtime = Path(tempfile.mkdtemp(prefix="lvxs-", dir=runtime_parent))
    if len(os.fsencode(runtime / "lanvox-c8f-fixture")) >= 108:
        raise RuntimeError("source socket pathname too long")
    output.mkdir(mode=0o700) # exact new evidence path, no overwrite
    home = output / "home"
    home.mkdir(mode=0o700)
    config = root / "scripts/pipewire-qualification/source-bootstrap.conf"
    selected = output / "server.conf"
    with selected.open("xb") as stream:
        stream.write(config.read_bytes())
        os.fchmod(stream.fileno(), 0o400)
    if shared.sha(config) != shared.sha(selected):
        raise RuntimeError("source config copy differs")
    bridge, passed_bridge = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    control, passed_control = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    for endpoint in (bridge, passed_bridge, control, passed_control):
        endpoint.setblocking(False)
    marker = os.urandom(16).hex()
    test_env = dict(env, LANVOX_STREAM_BRIDGE_FD=str(passed_bridge.fileno()),
                    LANVOX_STREAM_SOURCE_RUNTIME=str(runtime), LANVOX_STREAM_MARKER=marker)
    source = None
    report = {"passed": False, "production_approved": False, "cleanup_required": True,
              "stage": "test-prewarm", "runtime": str(runtime), "pixel_ingress_qualified": False}
    test = None
    try:
        test = spawn_test(command, env=test_env, stdout=log, stderr=subprocess.STDOUT,
                          pass_fds=(passed_bridge.fileno(),))
        passed_bridge.close()
        payload = expected(shared, bridge, time.monotonic() + 8, 1)
        if payload != bytes(32):
            raise RuntimeError("TestPrepared reserved payload")
        report["test_prepared"] = True
        # Source's original8s begins here AFTER GTK/Tokio/factory checks.
        deadline = time.monotonic() + 8
        report["stage"] = "source-spawn"
        source_env = {"HOME": str(home), "XDG_CONFIG_HOME": str(home),
                      "XDG_RUNTIME_DIR": str(runtime), "PIPEWIRE_RUNTIME_DIR": str(runtime),
                      "PIPEWIRE_CONFIG_NAME": str(selected), "PIPEWIRE_DEBUG": "0",
                      "PATH": "/usr/bin:/bin", "CI": "true"}
        with (output / "stderr.log").open("xb") as stderr:
            source = subprocess.Popen(
                [str(source_binary), "serve", str(os.getpid()), str(shared.OPERATION),
                 str(shared.EPOCH), marker, str(passed_control.fileno()), str(selected), str(runtime)],
                pass_fds=(passed_control.fileno(),), env=source_env,
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=stderr, close_fds=True)
            passed_control.close()
            report["stage"] = "source-ready"
            kind, payload = shared.receive(control, min(deadline, time.monotonic() + 2))
            if kind != 1 or payload[8:] != bytes(24):
                raise RuntimeError("actual SourceReady required")
            node, port = struct.unpack("!II", payload[:8])
            if node in (0, 0xffffffff) or port in (0, 0xffffffff) or node == port:
                raise RuntimeError("source real IDs invalid")
            report.update(stage="source-identity", source_ready={"node":node,"port":port})
            before = shared.identity(source.pid)
            if shared.sha(Path(f"/proc/{source.pid}/exe")) != source_sha:
                raise RuntimeError("actual source executable differs")
            libraries = shared_identity.library_identity(source.pid, min(deadline, time.monotonic() + 2))
            for module in ("libpipewire-module-protocol-native.so", "libpipewire-module-client-node.so",
                           "libpipewire-module-link-factory.so", "libpipewire-module-access.so"):
                if not any(Path(item["path"]).name == module for item in libraries):
                    raise RuntimeError("source loaded module missing")
            if before != shared.identity(source.pid):
                raise RuntimeError("source identity changed")
            report.update(libraries=libraries, process_identity_stable=True, executable_sha256=source_sha)
            remaining_ms = int((deadline - time.monotonic()) * 1000)
            if not 1 <= remaining_ms <= 8000:
                raise TimeoutError("source identity total deadline")
            shared.send(bridge, bridge_record(shared, 2, struct.pack("!III20s", node, port, remaining_ms, bytes(20))))
            report["stage"] = "helper-announce"
            announced = expected(shared, bridge, min(deadline, time.monotonic() + 2), 3)
            helper, connector = struct.unpack("!II", announced[:8])
            if (announced[8:] != bytes(24) or not 1 < helper <= 0x7fffffff
                    or connector != test.pid or helper == connector):
                raise RuntimeError("actual Owner correlation/connector mismatch")
            # Numeric helper PID is only correlated. Never signal/wait it here.
            report.update(stage="source-bind", helper_pid=helper, connector_pid=connector)
            bind = shared.RECORD.pack(b"LVFS", 1, 16, shared.OPERATION, shared.EPOCH, bytes(8), announced)
            shared.send(control, bind)
            report["stage"] = "source-link-active"
            kind, payload = shared.receive(control, min(deadline, time.monotonic() + 2))
            if kind != 2 or payload[16:] != bytes(16):
                raise RuntimeError("actual LinkActive required")
            client, input_node, input_port, link = struct.unpack("!IIII", payload[:16])
            ids = (node, port, client, input_node, input_port, link)
            if len(set(ids)) != 6 or any(value in (0, 0xffffffff) for value in ids):
                raise RuntimeError("real source/input/link IDs invalid")
            report.update(stage="test-stop-source", link_active={"client":client,"node":input_node,"port":input_port,"link":link})
            shared.send(bridge, bridge_record(shared, 4, payload))
            stopped = expected(shared, bridge, min(deadline, time.monotonic() + 2), 5)
            if stopped != bytes(32):
                raise RuntimeError("StopSource reserved payload")
            report["stage"] = "source-stopped"
            shared.send(control, shared.record(17))
            kind, payload = shared.receive(control, min(deadline, time.monotonic() + 2))
            if kind != 3:
                raise RuntimeError("actual Stopped required")
            dequeued, queued, errors, filled = struct.unpack("!QQQQ", payload)
            if dequeued != queued or errors or not 2 <= filled < 256 or filled > dequeued:
                raise RuntimeError("source linked queue/copy counters invalid")
            report["stage"] = "source-wait"
            status = source.wait(timeout=max(0.001, deadline-time.monotonic()))
            if status != 0 or time.monotonic() >= deadline:
                raise RuntimeError("actual source wait0 within original deadline required")
            if control.recv(65) != b"":
                raise RuntimeError("extra source event after actual wait")
            # Only actual owned wait0 can produce SourceWait. It does not stand
            # in for the helper Owner wait or original Session async cleanup.
            shared.send(bridge, bridge_record(shared, 6, payload))
            bridge.shutdown(socket.SHUT_WR) # exactly no later source event
            if (output / "stderr.log").stat().st_size > 32768:
                raise RuntimeError("postchecked stderr bound exceeded")
            report.update(stage="runtime-cleanup", executable_sha256=source_sha,
                          source_ready={"node":node,"port":port},
                          link_active={"client":client,"node":input_node,"port":input_port,"link":link},
                          helper_pid=helper,connector_pid=connector,libraries=libraries,
                          process_identity_stable=True,actual_source_wait=True,source_exit_code=0,
                          source_control_eof=True,counters={"dequeued":dequeued,"queued":queued,
                                                           "queue_errors":errors,"filled":filled})
        cleanup_runtime(runtime, runtime_parent)
        report["stage"] = "test-terminal-eof"
        terminal_eof(bridge) # actual test has finished helper wait+original cleanup
        report.update(test_bridge_eof=True, passed=True, cleanup_required=False, runtime_removed_after_wait=True, stage="complete")
        return test
    except BaseException as error:
        # Fixed diagnostic class/stage only. Never log arbitrary payload or
        # provider exception text; failure never becomes a successful receipt.
        report["failure_type"] = type(error).__name__
        if source is not None:
            report["source_elapsed_ms_at_failure"] = max(0, int((time.monotonic() - (deadline - 8)) * 1000))
        raise
    finally:
        try:
            if source is not None:
                # poll/wait acts only on our exact owned Popen. A pre-cleanup
                # negative status distinguishes an already-observed signal exit
                # from a later rescue kill attempt; no numeric PID probe.
                report["source_status_before_cleanup"] = source.poll()
                report["source_cleanup_kill_attempted"] = False
                if source.returncode is None:
                    report["source_cleanup_kill_attempted"] = True
                    source.kill()
                    source.wait(timeout=2)
                report["source_status_after_cleanup"] = source.returncode
        finally:
            for endpoint in (bridge, passed_bridge, control, passed_control):
                endpoint.close()
            (output / "receipt.json").write_text(json.dumps(report,indent=2)+"\n",encoding="utf-8")
