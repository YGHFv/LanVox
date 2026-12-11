#!/usr/bin/env python3
"""Opt-in owned-frame orchestration and strict post-wait receipt validation.

Imported only by the verified private portal runner. No public CLI, process
discovery, native loading, compilation or helper wait by numeric bridge PID.
The original raw coordinator owns the independent source; the original outer
runner owns the test Popen/group and its actual wait. Old raw reports are not
accepted as owned-frame success.
"""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import stat
import sys

sys.dont_write_bytecode = True
TEST = "linux_portal_request::tests::private_x11_parent_portal_owned_frames"
CASE = "owned-two-frames"
SUMMARY = b"test result: ok. 1 passed; 0 failed; 0 ignored;"


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def load_raw(root):
    # coordinate() has no case/test marker or helper-report schema decisions.
    # Its fixed source/bridge ordering is shared; its source receipt describes
    # only source wait/cleanup and deliberately keeps pixel qualification false.
    path = root / "scripts/pipewire-qualification/run-raw-stream.py"
    spec = importlib.util.spec_from_file_location("lanvox_owned_source_bridge", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def coordinate(root, command, env, log, spawn_test, source_binary, source_sha, output, shared_identity):
    require(command[1:] == [TEST, "--ignored", "--exact", "--test-threads=1", "--nocapture"],
            "owned-frame exact test invocation required")
    require(output.name == "source" and output.parent.name == "owned-frame-evidence",
            "owned-frame evidence leaf required")
    return load_raw(root).coordinate(root, command, env, log, spawn_test,
                                     source_binary, source_sha, output, shared_identity)


def integer(value, low=0, high=(1 << 64) - 1):
    return type(value) is int and low <= value <= high


def digest(value):
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value) is not None


def libraries(rows, source=False):
    require(isinstance(rows, list) and 1 <= len(rows) <= 64, "bounded loaded library list required")
    names, paths = set(), set()
    for row in rows:
        require(isinstance(row, dict) and set(row) == {
            "path", "sha256", "build_ids", "package_owner", "mapped_inode", "mapped_device"},
            "exact loaded identity fields required")
        path = row["path"]
        require(isinstance(path, str) and path.startswith("/") and len(path) <= 4096
                and "\x00" not in path and path not in paths and ".." not in Path(path).parts,
                "unique absolute mapped library path required")
        require(digest(row["sha256"]) and integer(row["mapped_inode"], 1)
                and isinstance(row["mapped_device"], str)
                and re.fullmatch(r"[0-9a-fA-F]+:[0-9a-fA-F]+", row["mapped_device"]),
                "mapped library identity required")
        require(isinstance(row["package_owner"], str) and 1 <= len(row["package_owner"]) <= 4096
                and isinstance(row["build_ids"], list) and 1 <= len(row["build_ids"]) <= 8
                and all(isinstance(x, str) and re.fullmatch(r"[0-9a-fA-F]{8,128}", x)
                        for x in row["build_ids"]), "package/build identity required")
        paths.add(path)
        names.add(Path(path).name)
    required = {"libpipewire-module-protocol-native.so", "libspa-support.so"}
    if source:
        required |= {"libpipewire-module-client-node.so", "libpipewire-module-link-factory.so",
                     "libpipewire-module-access.so"}
    require(required <= names and any(n.startswith("libpipewire-0.3.so") for n in names),
            "actual required native library/module set missing")


def rgba_digest(ordinal):
    # Qualification expectation only: no frame authority or ingress is minted.
    data = bytearray()
    for y in range(24):
        for x in range(32):
            data.extend(((x + y + 3 * ordinal) & 255, y ^ ordinal,
                         (x + ordinal) & 255, 255))
    return hashlib.sha256(data).hexdigest()


def validate_records(helper, source, snapshot, test_pid, source_sha, identity_sha):
    require(integer(test_pid, 2, 0x7fffffff) and digest(source_sha) and digest(identity_sha),
            "trusted outer owner identity required")
    require(isinstance(helper, dict) and set(helper) == {
        "schema", "case", "passed", "production_approved", "source_node", "source_port",
        "input_node", "helper_pid", "connector_pid", "captures", "dequeued", "queued",
        "queue_errors", "copied", "source_filled", "actual_helper_wait", "helper_exit_code",
        "helper_cause", "helper_spawned", "helper_reaped", "helper_kill_attempted",
        "helper_kill_succeeded", "helper_wait_error", "terminal_confirmed",
        "held_close_order", "original_session_cleanup", "parent_registry_released",
        "session_admission", "pixel_ingress_qualified", "actual_ingress_accepted", "actual_rgba_verified"},
        "exact owned-frame receipt fields required")
    require(type(helper["schema"]) is int and helper["schema"] == 1 and helper["case"] == CASE,
            "owned-frame schema/case mismatch")
    for name in ("passed", "actual_helper_wait", "held_close_order", "original_session_cleanup",
                 "parent_registry_released", "pixel_ingress_qualified", "actual_rgba_verified",
                 "terminal_confirmed", "helper_spawned", "helper_reaped"):
        require(helper[name] is True, "owned-frame actual success/cleanup evidence missing")
    require(helper["production_approved"] is False and helper["helper_kill_attempted"] is False
            and helper["helper_kill_succeeded"] is False
            and helper["helper_wait_error"] is None and helper["helper_cause"] == "exited",
            "normal actual child wait and terminal confirmation required")
    for name, expected in (("helper_exit_code", 0), ("session_admission", 0), ("queue_errors", 0),
                           ("dequeued", 2), ("queued", 2), ("copied", 2), ("actual_ingress_accepted", 2)):
        require(type(helper[name]) is int and helper[name] == expected, "exact owned-frame counter required")
    require(isinstance(source, dict) and source.get("stage") == "complete", "complete source receipt required")
    for name in ("passed", "process_identity_stable", "actual_source_wait", "source_control_eof",
                 "runtime_removed_after_wait", "test_bridge_eof"):
        require(source.get(name) is True, "actual source wait/identity/terminal cleanup required")
    require(source.get("production_approved") is False and source.get("cleanup_required") is False
            and source.get("pixel_ingress_qualified") is False
            and source.get("source_cleanup_kill_attempted") is False,
            "source-only receipt may not claim pixel qualification or rescue success")
    for name in ("source_exit_code", "source_status_before_cleanup", "source_status_after_cleanup"):
        require(type(source.get(name)) is int and source[name] == 0, "actual owned source wait0 required")
    require(source.get("executable_sha256") == source_sha, "source executable identity mismatch")
    require(integer(helper["helper_pid"], 2, 0x7fffffff) and helper["helper_pid"] != test_pid
            and helper["connector_pid"] == test_pid and type(helper["connector_pid"]) is int
            and type(source.get("helper_pid")) is int and source["helper_pid"] == helper["helper_pid"]
            and type(source.get("connector_pid")) is int and source["connector_pid"] == test_pid,
            "actual test connector/helper correlation mismatch")
    ready, link, counters = source.get("source_ready"), source.get("link_active"), source.get("counters")
    require(isinstance(ready, dict) and set(ready) == {"node", "port"}
            and isinstance(link, dict) and set(link) == {"client", "node", "port", "link"}
            and isinstance(counters, dict) and set(counters) == {"dequeued", "queued", "queue_errors", "filled"},
            "exact source topology/counter fields required")
    ids = [*ready.values(), *link.values()]
    require(all(integer(x, 1, 0xfffffffe) for x in ids) and len(set(ids)) == 6,
            "six distinct actual graph IDs required")
    require(all(integer(helper[n], 1, 0xfffffffe) for n in ("source_node", "source_port", "input_node"))
            and helper["source_node"] == ready["node"] and helper["source_port"] == ready["port"]
            and helper["input_node"] == link["node"], "original portal/source/input node mismatch")
    require(all(integer(x) for x in counters.values()) and counters["dequeued"] == counters["queued"]
            and counters["queue_errors"] == 0 and 2 <= counters["filled"] < 256
            and counters["filled"] <= counters["dequeued"]
            and type(helper["source_filled"]) is int and helper["source_filled"] == counters["filled"],
            "strict source queue accounting required")
    captures = helper["captures"]
    require(isinstance(captures, list) and len(captures) == 2, "exactly two actual captures required")
    prior, prior_us = 0, None
    for capture in captures:
        require(isinstance(capture, dict) and set(capture) == {"ordinal", "rgba_sha256", "timestamp_us"},
                "exact actual capture fields required")
        ordinal, timestamp = capture["ordinal"], capture["timestamp_us"]
        require(integer(ordinal, prior + 1, counters["filled"]) and integer(timestamp)
                and digest(capture["rgba_sha256"]) and capture["rgba_sha256"] == rgba_digest(ordinal),
                "actual fixed RGBA pattern digest/ordinal mismatch")
        require(prior_us is None or timestamp - prior_us >= 33333, "original 30fps reserve spacing required")
        prior, prior_us = ordinal, timestamp
    require(isinstance(snapshot, dict) and set(snapshot) == {
        "source_sha256", "libraries", "process_identity_stable", "production_approved"}
        and snapshot["source_sha256"] == identity_sha and snapshot["process_identity_stable"] is True
        and snapshot["production_approved"] is False, "actual helper barrier library identity required")
    libraries(source.get("libraries"), source=True)
    libraries(snapshot["libraries"])


def no_duplicate_keys(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate JSON field")
        result[key] = value
    return result


def read_json(path):
    value = path.lstat()
    require(stat.S_ISREG(value.st_mode) and value.st_uid == os.getuid() and value.st_nlink == 1
            and value.st_mode & 0o7022 == 0 and 0 < value.st_size <= 128 * 1024,
            "bounded private regular evidence file required")
    with path.open("r", encoding="utf-8") as stream:
        return json.load(stream, object_pairs_hook=no_duplicate_keys,
                         parse_constant=lambda _: (_ for _ in ()).throw(RuntimeError("nonfinite JSON")))


def validate_output(output):
    summaries = re.findall(rb"^test result:[^\r\n]*", output, re.M)
    require(len(summaries) == 1 and summaries[0].startswith(SUMMARY),
            "exact1 passed0 ignored summary required")
    require(re.findall(rb"^owned-frame-case-complete:([^\r\n]*)$", output, re.M) == [CASE.encode("ascii")],
            "exact ordered owned-frame marker required")


def validate_artifacts(evidence, output, test_pid, source_sha, identity_sha):
    require(evidence.name == "owned-frame-evidence" and evidence.resolve(strict=True) == evidence,
            "exact real owned-frame evidence directory required")
    validate_output(output)
    helper = read_json(evidence / (CASE + ".json"))
    source = read_json(evidence / "source/receipt.json")
    snapshot = read_json(evidence / (CASE + "-before.json"))
    validate_records(helper, source, snapshot, test_pid, source_sha, identity_sha)
    for relative in (CASE + "-stderr.log", CASE + "-before-snapshot-stderr.log", "source/stderr.log"):
        value = (evidence / relative).lstat()
        require(stat.S_ISREG(value.st_mode) and value.st_uid == os.getuid() and value.st_nlink == 1
                and value.st_mode & 0o7022 == 0 and value.st_size <= 32768,
                "bounded private stderr evidence required")
    # This file is only a qualified RECORD pending outer actual test reap and
    # fixture cleanup. The outer final runner receipt is the success authority.
    return {"schema": 1, "case": CASE, "captures": 2, "production_approved": False}


if __name__ == "__main__":
    raise SystemExit("Imported only by the checked owned portal runner; no standalone CLI")
