#!/usr/bin/env python3
"""C8e candidate: barrier-time snapshot of one caller-owned helper, no signals.

Intended tracked location: scripts/pipewire-qualification/snapshot-native.py.
No build, library load, child wait, process discovery or package installation.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import time


def process_identity(pid):
    proc = Path(f"/proc/{pid}")
    if proc.stat().st_uid != os.getuid():
        raise RuntimeError("helper UID differs from snapshot caller")
    record = (proc / "stat").read_text(encoding="utf-8")
    # comm may contain spaces or parentheses. Everything after its final ')'
    # starts with state (field3), ppid(field4), ... starttime(field22).
    fields = record[record.rindex(")") + 2:].split()
    if len(fields) < 20 or int(fields[1]) != os.getppid():
        raise RuntimeError("helper is not the requesting test's actual child")
    return (int(fields[1]), int(fields[19]))


def main():
    # Parent enforces a 1.5s total subprocess budget below its 2s native barrier.
    # This soft deadline also bounds nested tools; file reads/hash remain
    # interruptible only through that outer owned-process timeout and wait.
    deadline = time.monotonic() + 1.3
    parser = argparse.ArgumentParser()
    parser.add_argument("--linux-ci-tools-ready", action="store_true", required=True)
    parser.add_argument("--pid", type=int, required=True)
    parser.add_argument("--source-sha256", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if sys.platform != "linux" or os.environ.get("CI") != "true" or args.pid <= 1:
        raise RuntimeError("explicit Linux CI child snapshot required")
    root = Path(__file__).resolve().parents[2]
    if not (root / "Cargo.toml").is_file() or not (root / ".git").exists():
        raise RuntimeError("LanVox checkout required")
    packaging = root / ".packaging"
    if packaging.is_symlink() or not stat.S_ISDIR(packaging.lstat().st_mode):
        raise RuntimeError("real checkout packaging directory required")
    output = args.output
    if not output.is_absolute():
        raise RuntimeError("absolute new evidence path required")
    # A checked parent directory is prepared by the isolated runner. Never
    # create arbitrary ancestors here or follow a redirected evidence tree.
    resolved = output.resolve(strict=False)
    if resolved != output or not resolved.is_relative_to(packaging.resolve()):
        raise RuntimeError("evidence path outside checked packaging directory")
    if not output.parent.is_dir() or output.exists() or output.is_symlink():
        raise RuntimeError("new evidence file in existing owned directory required")
    subprocess.run(["git", "check-ignore", "--quiet", "--", str(output)],
                   cwd=root, check=True, stdout=subprocess.DEVNULL,
                   stderr=subprocess.DEVNULL, timeout=min(0.3, max(0.001, deadline - time.monotonic())))
    source = root / "scripts/pipewire-qualification/run-diagnostic.py"
    digest = hashlib.sha256(source.read_bytes()).hexdigest()
    if digest != args.source_sha256:
        raise RuntimeError("shared C5 identity source mismatch")
    before = process_identity(args.pid)
    spec = importlib.util.spec_from_file_location("lanvox_c5_identity", source)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    if time.monotonic() >= deadline:
        raise RuntimeError("native snapshot startup deadline exceeded")
    libraries = module.library_identity(args.pid, deadline)
    if process_identity(args.pid) != before:
        raise RuntimeError("helper identity changed during snapshot")
    if time.monotonic() >= deadline:
        raise RuntimeError("native snapshot identity deadline exceeded")
    # Current test holds a live protocol barrier and its OS owner holds the
    # child wait. PID values select evidence only, never signal/wait authority.
    record = {"source_sha256": digest, "libraries": libraries,
              "process_identity_stable": True, "production_approved": False}
    encoded = json.dumps(record, sort_keys=True, indent=2) + "\n"
    if len(encoded.encode("utf-8")) > 128 * 1024:
        raise RuntimeError("native snapshot evidence exceeds fixed bound")
    with output.open("x", encoding="utf-8", newline="\n") as stream:
        stream.write(encoded)
    print("native-identity-snapshot-complete", flush=True)


if __name__ == "__main__":
    try:
        main()
    except (Exception, KeyboardInterrupt):
        # Native paths/library details stay in the evidence artifact, never
        # copied into normal diagnostic output or an unbounded exception body.
        print("native identity snapshot failed", file=sys.stderr)
        sys.exit(1)
