#!/usr/bin/env python3
"""Prepare fixed trust ancestors only on a disposable GitHub-hosted runner.

This does not qualify installed files. The unprivileged installed-file checker
must still verify every ancestor, exact file modes, hashes and override absence.
"""
import json
import os
import stat
import sys

PATHS = ("/", "/usr", "/usr/bin", "/usr/lib", "/usr/share")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def record(metadata):
    return {"device": metadata.st_dev, "inode": metadata.st_ino,
            "uid": metadata.st_uid, "gid": metadata.st_gid,
            "mode": oct(stat.S_IMODE(metadata.st_mode)),
            "type": stat.S_IFMT(metadata.st_mode)}


def checked(fd, path):
    metadata = os.fstat(fd)
    visible = os.lstat(path)
    require(record(metadata) == record(visible), "path/FD identity changed: " + path)
    require(stat.S_ISDIR(metadata.st_mode), "not a real directory: " + path)
    require(metadata.st_uid == 0 and metadata.st_gid == 0, "nonroot directory: " + path)
    return metadata


def prepare(evidence):
    """Retain all five directory FDs; validate all before the first mutation."""
    descriptors = {}
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    try:
        for path in PATHS:
            evidence.append({"path": path, "before": record(os.lstat(path))})
            if path == "/":
                fd = os.open(path, flags)
            else:
                parent, name = path.rsplit("/", 1)
                fd = os.open(name, flags, dir_fd=descriptors[parent or "/"])
            descriptors[path] = fd
            checked(fd, path)
        # Recheck every name after opening all children. No chmod follows links.
        for path, fd in descriptors.items():
            checked(fd, path)
        for row in evidence:
            path = row["path"]
            fd = descriptors[path]
            before = checked(fd, path)
            wanted = stat.S_IMODE(before.st_mode) & ~0o022
            if wanted != stat.S_IMODE(before.st_mode):
                os.fchmod(fd, wanted)
            after = checked(fd, path)
            row["after"] = record(after)
            require(stat.S_IMODE(after.st_mode) == wanted, "mode not applied: " + path)
            require((after.st_dev, after.st_ino) == (before.st_dev, before.st_ino),
                    "directory replaced: " + path)
        for path, fd in descriptors.items():
            require(not checked(fd, path).st_mode & 0o022, "writable ancestor: " + path)
    finally:
        for fd in reversed(list(descriptors.values())):
            os.close(fd)


def main():
    evidence = {"schema": 1, "purpose": "disposable-ci-ancestor-preparation",
                "directories": [], "complete": False}
    try:
        require(len(sys.argv) == 1 and sys.platform == "linux", "Linux; no arguments")
        require(os.geteuid() == 0, "root execution required on disposable runner")
        for name, value in (("CI", "true"), ("GITHUB_ACTIONS", "true"),
                            ("RUNNER_ENVIRONMENT", "github-hosted")):
            require(os.environ.get(name) == value, "unsupported runner: " + name)
        prepare(evidence["directories"])
        evidence["complete"] = True
    except (ValueError, OSError) as error:
        evidence["error"] = str(error)
        return 1
    finally:
        # The original nonroot workflow shell owns the redirected output file.
        print(json.dumps(evidence, indent=2), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
