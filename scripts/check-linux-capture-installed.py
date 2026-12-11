#!/usr/bin/env python3
"""Post-install read-only check for a disposable CI runner; no install or launch."""
import hashlib
import json
from pathlib import Path
import os
import stat
import subprocess
import sys

CONFIG = Path("/usr/share/lanvox/pipewire/capture-client.conf")
CONFIG_SHA = "566de6632aa1ce6cf0d7ecad736b9052e4dcb4603c36ea801bb3b8d085626e73"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check(path, mode, expected_sha):
    for ancestor in reversed([path, *path.parents]):
        metadata = ancestor.lstat()
        require(metadata.st_uid == 0 and metadata.st_gid == 0, "nonroot path: " + str(ancestor))
        require(not stat.S_ISLNK(metadata.st_mode) and not metadata.st_mode & 0o022,
                "symlink/writable path: " + str(ancestor))
        if ancestor != path:
            require(stat.S_ISDIR(metadata.st_mode), "nondirectory ancestor")
    metadata = path.lstat()
    require(stat.S_ISREG(metadata.st_mode) and metadata.st_nlink == 1, "not single-link regular file")
    require(stat.S_IMODE(metadata.st_mode) == mode, "wrong mode: " + str(path))
    with path.open("rb") as stream:
        h = hashlib.sha256()
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(chunk)
    require(h.hexdigest() == expected_sha, "wrong installed bytes: " + str(path))


def digest(path):
    with path.open("rb") as stream:
        h = hashlib.sha256()
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def main():
    require(sys.platform == "linux" and len(sys.argv) == 2, "usage: check-linux-capture-installed.py QUALIFIED.json")
    require(os.geteuid() != 0, "run read-only verification as the nonroot desktop test user")
    report = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    require(report["schema"] == 1 and report["qualification"] == "payload-only-product-disabled", "unexpected report")
    require(digest(Path(report["deb"])) == report["deb_sha256"], "audited Debian artifact changed or missing")
    installed = subprocess.check_output(["dpkg-query", "-W", "-f=${Status}\n${Version}", "lan-vox"], text=True)
    require(installed == "install ok installed\n" + report["version"], "wrong installed package status/version")
    require(report["files"][str(CONFIG)[1:]]["sha256"] == CONFIG_SHA, "unexpected profile hash")
    for name, mode in [("usr/bin/lanvox-desktop", 0o755), ("usr/bin/lanvox-linux-capture-helper", 0o755),
                       (str(CONFIG)[1:], 0o644)]:
        check(Path("/") / name, mode, report["files"][name]["sha256"])
    require(CONFIG.stat().st_size == 430, "wrong profile length")
    for absent in [CONFIG.with_name("capture-client.conf.d"), CONFIG.with_name("client.conf")]:
        require(not os.path.lexists(absent), "forbidden override path exists: " + str(absent))
    print("Fixed installed package paths verified; no helper/native process was launched.")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, TypeError, subprocess.SubprocessError) as error:
        raise SystemExit("capture installed gate: " + str(error)) from error
