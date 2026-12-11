#!/usr/bin/env python3
"""Read-only audit of a locally built opt-in capture .deb; never execute payloads."""
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
import tarfile
import tempfile

CONFIG = "usr/share/lanvox/pipewire/capture-client.conf"
GUI = "usr/bin/lanvox-desktop"
HELPER = "usr/bin/lanvox-linux-capture-helper"
CONFIG_SHA = "566de6632aa1ce6cf0d7ecad736b9052e4dcb4603c36ea801bb3b8d085626e73"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def field(deb, name):
    return subprocess.check_output(["dpkg-deb", "--field", str(deb), name], text=True).strip()


def members(deb, option, visit):
    process = subprocess.Popen(["dpkg-deb", option, str(deb)], stdout=subprocess.PIPE)
    try:
        with tarfile.open(fileobj=process.stdout, mode="r|") as archive:
            seen = set()
            for member in archive:
                raw = member.name
                while raw.startswith("./"):
                    raw = raw[2:]
                require(not raw.startswith("/") and ".." not in raw.split("/"), "unsafe tar path")
                name = str(PurePosixPath(raw))
                require(name not in seen, "duplicate tar path: " + name)
                seen.add(name)
                visit(archive, member, name)
        require(process.wait() == 0, "dpkg-deb archive failure")
    finally:
        if process.stdout:
            process.stdout.close()
        if process.poll() is None:
            process.kill()
            process.wait()


def main():
    require(len(sys.argv) == 4, "usage: check-linux-capture-package.py DEB EXPECTED_HELPER EVIDENCE")
    require(sys.platform == "linux", "requires native Linux")
    deb, original_helper, evidence = map(lambda value: Path(value).resolve(strict=True), sys.argv[1:])
    require(deb.is_file() and original_helper.is_file() and evidence.is_dir(), "expected files/directory")
    require(field(deb, "Package") == "lan-vox", "unexpected package")
    require(field(deb, "Architecture") == "amd64", "unexpected architecture")
    require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", field(deb, "Version")), "unexpected version")
    depends = field(deb, "Depends")
    for dependency in ["libasound2", "libgtk-3-0", "libwebkit2gtk-4.1-0", "libpipewire-0.3-0",
                       "libpipewire-0.3-modules", "libspa-0.2-modules"]:
        require(re.search(r"(?:^|,)\s*" + re.escape(dependency) + r"(?:\s*\([^)]*\))?\s*(?:,|$)", depends),
                "missing unconditional dependency " + dependency)
    require("libpipewire-0.3-0 (>= 0.3.48)" in depends, "missing PipeWire ABI minimum")

    def control(_archive, member, name):
        require(member.uid == 0 and member.gid == 0, "nonroot control owner")
        require(name in {".", "control", "md5sums"}, "unexpected control entry: " + name)
        require(member.isdir() if name == "." else member.isfile(), "unexpected control type")

    members(deb, "--ctrl-tarfile", control)
    files = {}
    critical = {"usr", "usr/bin", "usr/share", "usr/share/lanvox", "usr/share/lanvox/pipewire"}
    directories = set()
    with tempfile.TemporaryDirectory(prefix="elf-audit-", dir=evidence) as scratch:
        def data(archive, member, name):
            require(member.uid == 0 and member.gid == 0, "nonroot payload owner: " + name)
            require(not member.mode & 0o6022, "unsafe payload mode: " + name)
            require(member.isfile() or member.isdir(), "unsupported payload type")
            # Native/parent trust paths must never be symlinked in this payload.
            if name in critical:
                require(member.isdir() and member.mode == 0o755, "invalid critical directory: " + name)
                directories.add(name)
            if name.startswith("usr/bin/"):
                require(name in {GUI, HELPER}, "unexpected executable: " + name)
            if name.startswith("usr/share/lanvox/pipewire/"):
                require(name == CONFIG, "unexpected private config entry: " + name)
            if name not in {GUI, HELPER, CONFIG}:
                return
            require(member.isfile() and not member.islnk(), "required payload is not regular")
            require(member.mode == (0o644 if name == CONFIG else 0o755), "wrong required file mode")
            require(0 < member.size <= (430 if name == CONFIG else 512 * 1024 * 1024), "invalid file size")
            destination = Path(scratch) / Path(name).name
            source = archive.extractfile(member)
            require(source is not None, "missing regular bytes")
            count = 0
            with destination.open("xb") as output:
                for chunk in iter(lambda: source.read(1024 * 1024), b""):
                    count += len(chunk)
                    output.write(chunk)
            require(count == member.size, "truncated payload")
            files[name] = {"sha256": digest(destination), "size": count, "mode": member.mode}

        members(deb, "--fsys-tarfile", data)
        require(directories == critical, "missing explicit trusted ancestor directory")
        require(set(files) == {GUI, HELPER, CONFIG}, "missing required payload")
        require(files[CONFIG]["size"] == 430 and files[CONFIG]["sha256"] == CONFIG_SHA, "nonexact config bytes")
        require(files[HELPER]["sha256"] == digest(original_helper), "helper changed in packaging")
        for name in [GUI, HELPER]:
            executable = Path(scratch) / Path(name).name
            header = subprocess.check_output(["readelf", "-h", str(executable)], text=True)
            dynamic = subprocess.check_output(["readelf", "-d", str(executable)], text=True)
            require("ELF64" in header and "Advanced Micro Devices X86-64" in header, "wrong ELF architecture")
            needed = re.findall(r"\(NEEDED\).*\[([^\]]+)\]", dynamic)
            require(("libpipewire-0.3.so.0" in needed) == (name == HELPER), "PipeWire linkage isolation failure")
            if name == GUI:
                require(not any("pipewire" in value or value.startswith("libspa-") for value in needed),
                        "GUI must not directly depend on PipeWire/SPA")
            require(not re.search(r"\((?:RPATH|RUNPATH)\)", dynamic), "unexpected runtime loader search override")
            files[name]["needed"] = needed
            (evidence / (Path(name).name + ".readelf.txt")).write_text(header + dynamic, encoding="utf-8")
    report = {"schema": 1, "qualification": "payload-only-product-disabled", "deb": str(deb),
              "deb_sha256": digest(deb), "version": field(deb, "Version"), "depends": depends, "files": files}
    (evidence / "QUALIFIED.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print("Debian payload qualified; native/provider/desktop runtime remains unqualified.")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.SubprocessError, tarfile.TarError) as error:
        raise SystemExit("capture package gate: " + str(error)) from error
