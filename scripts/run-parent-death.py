#!/usr/bin/env python3
"""Isolated root fixture only; exact owned subtree, no daemon or native API."""
import argparse
import array
import ctypes
import hashlib
import json
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import sys
import time


def wait_exact(pid, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result, status = os.waitpid(pid, os.WNOHANG)
        if result == pid:
            return os.waitstatus_to_exitcode(status)
        time.sleep(0.01)
    raise TimeoutError("exact adopted child wait deadline")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("fixture", type=Path)
    parser.add_argument("--fd-import", action="store_true")
    args = parser.parse_args()
    executable = args.fixture
    if sys.platform != "linux" or not executable.is_absolute() or executable.is_symlink() or not executable.is_file():
        raise SystemExit("explicit regular Linux fixture executable required")
    for name in ("pidfd_open",):
        if not hasattr(os, name):
            raise SystemExit("required existing pidfd support unavailable")
    if not hasattr(signal, "pidfd_send_signal"):
        raise SystemExit("required pidfd signal API unavailable")
    memory = {}
    for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines():
        key, value = line.split(":", 1)
        memory[key] = int(value.strip().split()[0]) * 1024
    disk = os.statvfs(Path.cwd())
    if memory.get("MemAvailable", 0) < 4 * 1024**3 or disk.f_bavail * disk.f_frsize < 20 * 1024**3:
        raise SystemExit("resource window unavailable: require RAM>=4GiB and disk>=20GiB")
    libc = ctypes.CDLL(None, use_errno=True)
    libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
    libc.prctl.restype = ctypes.c_int
    # This short-lived root alone adopts its known descendants.
    if libc.prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
        raise OSError(ctypes.get_errno(), "subreaper registration failed")
    parent, endpoint = socket.socketpair(
        socket.AF_UNIX, socket.SOCK_SEQPACKET if args.fd_import else socket.SOCK_STREAM)
    if args.fd_import:
        parent.setblocking(False)
        endpoint.setblocking(False)
    capability = None
    resource = None
    supervisor = None
    worker = None
    worker_pidfd = None
    supervisor_reaped = False
    worker_reaped = False
    cleanup_errors = []
    evidence = {
        "production_approved": False,
        "python": sys.version.split()[0],
        "kernel": os.uname().release,
        "source_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "executable_sha256": hashlib.sha256(executable.read_bytes()).hexdigest(),
        "stage": "spawn",
    }
    try:
        supervisor = subprocess.Popen(
            [str(executable), "supervise", str(os.getpid())]
            + (["1", "1"] if args.fd_import else []),
            stdin=endpoint, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            env={}, close_fds=True,
        )
        endpoint.close()  # Must not conceal socket EOF or retain endpoint refs.
        if not select.select([supervisor.stdout], [], [], 3)[0]:
            raise TimeoutError("owned worker identity deadline")
        announced = supervisor.stdout.readline(32)
        if not announced.endswith(b"\n") or not announced.strip().isdigit():
            raise ValueError("invalid private fixture identity")
        worker = int(announced)
        if worker <= 1:
            raise ValueError("invalid owned worker identity")
        worker_pidfd = os.pidfd_open(worker)
        parent.settimeout(3)
        if args.fd_import:
            marker, ancillary, flags, _ = parent.recvmsg(8, socket.CMSG_SPACE(8 * array.array("i").itemsize))
            # Any delivered rights must be closed before rejecting this control
            # message. The private fixture is the only possible writer.
            for level, kind, data in ancillary:
                if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                    rights = array.array("i")
                    rights.frombytes(data[:len(data) - len(data) % rights.itemsize])
                    for descriptor in rights:
                        os.close(descriptor)
            if marker != b"LVREADY1" or ancillary or flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC):
                raise ValueError("invalid FD import protection marker")
        else:
            marker = b""
            while len(marker) != 5:
                part = parent.recv(5 - len(marker))
                if not part:
                    raise RuntimeError("EOF before actual child protection registration")
                marker += part
            if marker != b"ARMED":
                raise ValueError("invalid child protection marker")
        if args.fd_import:
            capability, resource = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
            # Same C8a fixed record, one right, one send. No retry on error or
            # uncertain delivery. No native service or user resource is passed.
            record = b"LVFD" + (1).to_bytes(2, "big") * 2
            record += (1).to_bytes(8, "big") * 2 + bytes(8)
            rights = array.array("i", [resource.fileno()])
            sent = parent.sendmsg([record], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, rights)],
                                  socket.MSG_DONTWAIT | socket.MSG_NOSIGNAL)
            if sent != len(record):
                raise RuntimeError("incomplete single FD record")
            resource.close()
            resource = None
            capability.settimeout(3)
            token = b""
            while len(token) < 3:
                chunk = capability.recv(3 - len(token))
                if not chunk:
                    raise RuntimeError("EOF before received capability marker")
                token += chunk
            if token != b"CAP":
                raise ValueError("invalid capability marker")
            evidence["capability_received"] = True
        if supervisor.poll() is not None:
            raise RuntimeError("supervisor exited before death injection")
        evidence["stage"] = "registered-parent-death"
        # Popen owns this exact immediate child; no name lookup/global signals.
        supervisor.kill()
        evidence["supervisor_wait"] = supervisor.wait(timeout=3)
        supervisor_reaped = True
        if evidence["supervisor_wait"] != -signal.SIGKILL:
            raise AssertionError("supervisor death injection status mismatch")
        if not select.select([worker_pidfd], [], [], 3)[0]:
            raise TimeoutError("known child pidfd did not signal exit")
        # pidfd is only observation, actual wait of the adopted known child is
        # required. No fixture kill may precede this successful expected wait.
        evidence["worker_wait"] = wait_exact(worker, 3)
        worker_reaped = True
        if evidence["worker_wait"] != -signal.SIGKILL:
            raise AssertionError("worker did not terminate by parent-death SIGKILL")
        if parent.recv(1) != b"":
            raise AssertionError("control socket did not reach EOF")
        # Record control EOF only after the actual bounded recv observed it.
        # The lifecycle runner treats this receipt as a required cleanup fact;
        # failures above must leave the field absent rather than pre-claiming
        # successful resource release.
        evidence["socket_eof"] = True
        evidence["control_socket_eof"] = True
        if args.fd_import:
            if capability.recv(1) != b"":
                raise AssertionError("capability socket did not reach EOF")
            evidence["capability_eof"] = True
        evidence["stage"] = "complete"
        evidence["passed"] = True
    except BaseException as error:
        evidence["passed"] = False
        evidence["failure"] = type(error).__name__
    finally:
        try:
            if supervisor is not None and not supervisor_reaped:
                try:
                    supervisor.kill()
                    supervisor.wait(timeout=3)
                    supervisor_reaped = True
                except BaseException as error:
                    cleanup_errors.append("supervisor:" + type(error).__name__)
            if worker is not None and not worker_reaped:
                try:
                    if worker_pidfd is not None:
                        try:
                            signal.pidfd_send_signal(worker_pidfd, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                    # Adoption is only expected after successful supervisor wait;
                    # failure remains unconfirmed, never a claimed successful reap.
                    if not supervisor_reaped:
                        raise RuntimeError("supervisor reap unconfirmed")
                    wait_exact(worker, 3)
                    worker_reaped = True
                except BaseException as error:
                    cleanup_errors.append("worker:" + type(error).__name__)
        finally:
            endpoint.close()
            parent.close()
            if resource is not None:
                resource.close()
            if capability is not None:
                capability.close()
            if worker_pidfd is not None:
                os.close(worker_pidfd)
            if supervisor is not None and supervisor.stdout is not None:
                supervisor.stdout.close()
    evidence["supervisor_reaped"] = supervisor_reaped
    evidence["worker_reaped"] = worker_reaped
    evidence["cleanup_errors"] = cleanup_errors
    print(json.dumps(evidence, sort_keys=True))
    return 0 if evidence.get("passed") and not cleanup_errors else 1


if __name__ == "__main__":
    sys.exit(main())
