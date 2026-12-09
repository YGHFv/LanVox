#!/usr/bin/env python3
"""Read-only Linux process-tree CPU/RSS sampler; 100% CPU means one core.

No application is started or controlled. Root PID/starttime is checked every
sample; observed descendants remain attributed after reparenting until exit.
RSS sums double-count shared pages. CPU covers observed stable identities only;
new/exited/reused/unreadable processes make the interval partial, never zero.
No command lines, environments, executable paths, maps, or process names are read
into the report. This does not measure copies, IPC, encoding, queues, GPU, PSS,
machine-wide CPU, cgroup/quota usage, or device performance.
"""
from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
import math
import os
from pathlib import Path
import sys
import time
from typing import Callable

SCHEMA = "lanvox-linux-process-cost/v1"
MAX_STAT_BYTES = 65536
MAX_SCAN_PIDS = 65536
MAX_SAMPLES = 10000
MAX_OUTPUT_BYTES = 32 * 1024 * 1024


class MeasurementError(Exception):
    """Fixed error categories, without proc contents or filesystem paths."""


@dataclass(frozen=True)
class ProcStat:
    pid: int
    ppid: int
    start_ticks: int
    cpu_ticks: int
    rss_pages: int
    state: str

    @property
    def identity(self) -> tuple[int, int]:
        return self.pid, self.start_ticks


def parse_stat(raw: str, expected_pid: int) -> ProcStat:
    # Linux comm can contain spaces and parentheses. Its final ')' precedes
    # field 3 (state); splitting the whole line shifts all subsequent fields.
    opening, closing = raw.find("("), raw.rfind(")")
    try:
        if opening <= 0 or closing <= opening:
            raise ValueError
        pid = int(raw[:opening].strip())
        fields = raw[closing + 1 :].split()
        if pid != expected_pid or len(fields) < 22 or len(fields[0]) != 1:
            raise ValueError
        ppid, utime, stime, start, rss = (int(fields[i]) for i in (1, 11, 12, 19, 21))
        if pid <= 0 or min(ppid, utime, stime, start, rss) < 0:
            raise ValueError
        # cutime/cstime are deliberately excluded: descendants are sampled
        # individually and adding waited-for child time would double-count.
        return ProcStat(pid, ppid, start, utime + stime, rss, fields[0])
    except (ValueError, IndexError):
        raise MeasurementError("invalid_stat") from None


def read_stat(proc: Path, pid: int) -> ProcStat:
    try:
        with (proc / str(pid) / "stat").open("rb") as handle:
            raw = handle.read(MAX_STAT_BYTES + 1)
        if len(raw) > MAX_STAT_BYTES:
            raise MeasurementError("stat_too_large")
        return parse_stat(raw.decode("latin-1"), pid)
    except (OSError, UnicodeError):
        raise MeasurementError("stat_unavailable") from None


def read_observation(proc: Path, pid: int, clock: Callable[[], float]):
    stat = read_stat(proc, pid)
    return stat, clock()


def cpu_percent(previous: ProcStat, current: ProcStat, elapsed: float, ticks_hz: int):
    if (
        previous.identity != current.identity
        or elapsed <= 0
        or not math.isfinite(elapsed)
        or ticks_hz <= 0
        or current.cpu_ticks < previous.cpu_ticks
    ):
        return None
    return 100.0 * (current.cpu_ticks - previous.cpu_ticks) / ticks_hz / elapsed


class Sampler:
    def __init__(
        self,
        root_pid: int,
        ticks_hz: int,
        page_size: int,
        max_processes: int = 256,
        proc: Path = Path("/proc"),
        clock: Callable[[], float] = time.monotonic,
    ):
        if root_pid <= 0 or ticks_hz <= 0 or page_size <= 0 or not 1 <= max_processes <= 4096:
            raise MeasurementError("invalid_configuration")
        self.proc, self.clock = proc, clock
        self.ticks_hz, self.page_size, self.max_processes = ticks_hz, page_size, max_processes
        self.root = read_stat(proc, root_pid)
        if self.root.state in ("Z", "X", "x"):
            raise MeasurementError("root_unavailable")
        self.started = clock()
        self.tracked = {self.root.identity}
        self.previous: dict[tuple[int, int], tuple[ProcStat, float]] = {}
        self.previous_at: float | None = None
        self.ended: str | None = None

    def _unavailable(self, reason: str, now: float):
        self.ended = reason
        return {
            "elapsed_seconds": now - self.started,
            "coverage": "unavailable",
            "reason": reason,
            "processes": [],
            "departed": [],
            "cpu_percent_observed": None,
            "rss_sum_bytes": None,
        }

    def sample(self):
        now = self.clock()
        try:
            root_before = read_stat(self.proc, self.root.pid)
        except MeasurementError:
            return self._unavailable("root_unavailable", now)
        if root_before.identity != self.root.identity:
            return self._unavailable("root_pid_reused", now)
        if root_before.state in ("Z", "X", "x"):
            return self._unavailable("root_exited", now)

        # Place timestamps after each procfs read so CPU uses the actual counter
        # windows per identity, rather than a scan-wide start/end approximation.
        table = {self.root.pid: (root_before, self.clock())}
        scan_errors, scan_limited = 0, False
        try:
            pids = []
            with os.scandir(self.proc) as entries:
                for entry in entries:
                    if entry.name.isascii() and entry.name.isdigit():
                        if len(pids) >= MAX_SCAN_PIDS:
                            scan_limited = True
                            break
                        pids.append(int(entry.name))
            for pid in sorted(pids):
                if pid == self.root.pid:
                    continue
                try:
                    table[pid] = read_observation(self.proc, pid, self.clock)
                except MeasurementError:
                    scan_errors += 1
        except OSError:
            return self._unavailable("proc_scan_unavailable", now)

        # Keep exact identities already observed, even if their parent exited.
        # A previously unseen reparented outsider is never adopted by name.
        selected = {self.root.pid}
        selected.update(pid for pid, (stat, _) in table.items() if stat.identity in self.tracked)
        children: dict[int, list[int]] = {}
        for pid, (stat, _) in table.items():
            children.setdefault(stat.ppid, []).append(pid)
        pending = list(selected)
        while pending:
            for pid in children.get(pending.pop(), ()):
                if pid not in selected:
                    selected.add(pid)
                    pending.append(pid)
        limited = len(selected) > self.max_processes
        selected = {self.root.pid, *sorted(selected - {self.root.pid})[: self.max_processes - 1]}

        current: dict[tuple[int, int], ProcStat] = {}
        current_times: dict[tuple[int, int], float] = {}
        verify_errors = 0
        for pid in sorted(selected):
            first, _ = table[pid]
            try:
                final, observed_at = read_observation(self.proc, pid, self.clock)
            except MeasurementError:
                verify_errors += 1
                continue
            known_identity = first.identity in self.tracked
            if final.identity != first.identity or (not known_identity and final.ppid != first.ppid):
                verify_errors += 1
                continue
            if final.state in ("Z", "X", "x") and pid != self.root.pid:
                verify_errors += 1
                continue
            current[final.identity] = final
            current_times[final.identity] = observed_at
        try:
            root_after = read_stat(self.proc, self.root.pid)
        except MeasurementError:
            return self._unavailable("root_unavailable", now)
        if root_after.identity != self.root.identity:
            return self._unavailable("root_pid_reused", now)
        if root_after.state in ("Z", "X", "x"):
            return self._unavailable("root_exited", now)
        if self.root.identity not in current:
            return self._unavailable("root_changed_during_sample", now)

        # Discovery uses numeric PPIDs, which can be reused during the scan.
        # Admit a new identity only through a complete, verified ancestry chain.
        # Previously observed exact identities may legitimately be reparented.
        by_pid = {stat.pid: stat for stat in current.values()}
        proven = {self.root.pid}
        candidates = sorted(current.values(), key=lambda stat: (stat.start_ticks, stat.pid))
        pending = {stat.pid: stat for stat in candidates if stat.pid not in proven}
        changed = True
        while changed:
            changed = False
            for pid, child in list(pending.items()):
                parent = by_pid.get(child.ppid)
                if parent is not None and parent.pid in proven and parent.start_ticks <= child.start_ticks:
                    proven.add(pid)
                    del pending[pid]
                    changed = True
        unproven = {
            pid for pid, stat in pending.items() if stat.identity not in self.tracked
        }
        verify_errors += len(unproven)
        current = {identity: stat for identity, stat in current.items() if stat.pid not in unproven}

        elapsed = None if self.previous_at is None else now - self.previous_at
        records = []
        known_cpu = []
        for identity, stat in sorted(current.items()):
            previous = self.previous.get(identity)
            cpu = None
            cpu_interval = None
            if previous is not None:
                previous_stat, previous_at = previous
                cpu_interval = current_times[identity] - previous_at
                cpu = cpu_percent(previous_stat, stat, cpu_interval, self.ticks_hz)
            if cpu is not None:
                known_cpu.append(cpu)
            records.append({
                "pid": stat.pid,
                "ppid": stat.ppid,
                "start_ticks": stat.start_ticks,
                "cpu_ticks": stat.cpu_ticks,
                "cpu_percent": cpu,
                "observed_seconds": current_times[identity] - self.started,
                "cpu_interval_seconds": cpu_interval,
                "rss_bytes": stat.rss_pages * self.page_size,
            })
        departed = [
            {"pid": identity[0], "start_ticks": identity[1], "status": "unavailable"}
            for identity in sorted(self.previous.keys() - current.keys())
        ]
        initial = self.previous_at is None
        scan_finished = self.clock()
        scan_span = scan_finished - now
        aggregate_cpu = sum(known_cpu) if known_cpu and scan_span < (elapsed or float("inf")) else None
        aggregate_cpu_quality = (
            "no_baseline" if initial else
            ("unavailable_scan_span_exceeds_interval" if scan_span >= (elapsed or 0) else
             ("unavailable_no_valid_process_deltas" if not known_cpu else
              "sum_of_per_process_windows_approximate"))
        )
        partial = (
            scan_errors > 0 or scan_limited or limited or verify_errors > 0 or bool(departed)
            or (not initial and len(known_cpu) != len(current))
            or (not initial and aggregate_cpu is None)
        )
        result = {
            "elapsed_seconds": now - self.started,
            "interval_seconds": elapsed,
            "scan_started_seconds": now - self.started,
            "scan_finished_seconds": scan_finished - self.started,
            "scan_span_seconds": scan_span,
            "scanned_pid_count": len(pids),
            "coverage": "partial" if partial else "observed",
            "cpu_coverage": "no_baseline" if initial else ("partial" if partial else "observed"),
            "cpu_aggregate_quality": aggregate_cpu_quality,
            "scan_unavailable_count": scan_errors,
            "scan_limit_reached": scan_limited,
            "process_limit_reached": limited,
            "verification_unavailable_count": verify_errors,
            "processes": records,
            "departed": departed,
            "cpu_percent_observed": aggregate_cpu,
            "rss_sum_bytes": sum(stat.rss_pages * self.page_size for stat in current.values()),
        }
        self.previous = {identity: (stat, current_times[identity]) for identity, stat in current.items()}
        self.previous_at = now
        # A failed stat read does not prove exit. Keep its old identity through
        # a transient read gap, while a vanished PID or observed new starttime
        # retires it. Cap retained attribution state as well as each snapshot.
        scanned_pids = set(pids)
        retained = {
            identity for identity in self.tracked
            if (
                identity[0] not in table and (identity[0] in scanned_pids or scan_limited)
            ) or (
                identity[0] in table and table[identity[0]][0].identity == identity
            )
        } - set(current)
        capacity = max(0, self.max_processes - len(current))
        if len(retained) > capacity:
            result["process_limit_reached"] = True
            result["coverage"] = "partial"
            if not initial:
                result["cpu_coverage"] = "partial"
        self.tracked = set(current) | set(sorted(retained)[:capacity])
        return result


def output_path(repo: Path, requested: Path) -> Path:
    repo = repo.resolve(strict=True)
    allowed = repo / ".packaging" / "measurements"
    resolved = requested.resolve()
    if resolved.suffix != ".json" or not resolved.is_relative_to(allowed):
        raise MeasurementError("output_outside_measurements")
    # Both existing ancestors and the future output must resolve under the fixed
    # workspace path. A symlink to another workspace is not a valid output.
    if allowed.resolve() != allowed or requested.is_symlink():
        raise MeasurementError("output_symlink")
    if resolved.exists():
        raise MeasurementError("output_exists")
    return resolved


def run(args, repo: Path):
    if sys.platform != "linux":
        raise MeasurementError("linux_required")
    if (
        not math.isfinite(args.duration) or not math.isfinite(args.interval)
        or not 0.1 <= args.duration <= 3600 or not 0.1 <= args.interval <= 60
        or args.interval > args.duration
        or math.ceil(args.duration / args.interval) + 1 > MAX_SAMPLES
    ):
        raise MeasurementError("invalid_timing")
    destination = output_path(repo, args.output)
    sampler = Sampler(args.pid, os.sysconf("SC_CLK_TCK"), os.sysconf("SC_PAGE_SIZE"), args.max_processes)
    report = {
        "schema": SCHEMA,
        "root": {"pid": sampler.root.pid, "start_ticks": sampler.root.start_ticks},
        "config": {"duration_seconds": args.duration, "interval_seconds": args.interval,
                   "max_processes": args.max_processes},
        "units": {"cpu_percent": "100 percent = one logical CPU core",
                  "ticks_per_second": sampler.ticks_hz, "page_bytes": sampler.page_size,
                  "logical_cpu_count": os.cpu_count()},
        "limitations": ["RSS sum double-counts shared pages", "PSS not collected",
                        "CPU deltas cover stable observed identities only",
                        "observed descendants remain attributed after reparenting",
                        "new descendants need a currently verified chain to the root",
                        "aggregate CPU sums approximate per-process observation windows",
                        "proc scan is not an atomic process-tree snapshot",
                        "no cgroup/quota normalization; no copy/IPC/codec/queue costs"],
        "samples": [],
        "completion": "duration_elapsed",
    }
    deadline = sampler.started + args.duration
    next_sample = sampler.started
    sample_bytes = 0
    while True:
        remaining = next_sample - time.monotonic()
        if remaining > 0:
            time.sleep(remaining)
        sample = sampler.sample()
        sample_bytes += len(json.dumps(sample, allow_nan=False, indent=2).encode("utf-8"))
        if sample_bytes > MAX_OUTPUT_BYTES - 8192:
            report["completion"] = "output_size_limit"
            break
        report["samples"].append(sample)
        if sampler.ended:
            report["completion"] = sampler.ended
            break
        if time.monotonic() >= deadline:
            break
        if len(report["samples"]) >= MAX_SAMPLES:
            report["completion"] = "sample_limit"
            break
        # Absolute deadlines avoid drift; skip elapsed slots instead of bursts
        # of back-to-back samples trying to catch up after an expensive scan.
        slots = math.floor((time.monotonic() - sampler.started) / args.interval) + 1
        next_sample = min(deadline, sampler.started + slots * args.interval)
    encoded = json.dumps(report, ensure_ascii=True, allow_nan=False, indent=2) + "\n"
    if len(encoded.encode("utf-8")) > MAX_OUTPUT_BYTES:
        raise MeasurementError("output_size_limit")
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination = output_path(repo, destination)
    with destination.open("x", encoding="utf-8", newline="\n") as handle:
        handle.write(encoded)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int, help="PID of an already running application root")
    parser.add_argument("--output", type=Path, required=True,
                        help="new .json below this checkout's .packaging/measurements")
    parser.add_argument("--duration", type=float, default=30)
    parser.add_argument("--interval", type=float, default=1)
    parser.add_argument("--max-processes", type=int, default=256)
    args = parser.parse_args()
    try:
        run(args, Path(__file__).resolve().parents[1])
    except MeasurementError as error:
        print(f"Linux process measurement: {error}", file=sys.stderr)
        return 1
    except OSError:
        print("Linux process measurement: filesystem_unavailable", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
