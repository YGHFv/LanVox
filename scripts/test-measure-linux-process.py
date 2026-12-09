#!/usr/bin/env python3
"""Synthetic proc fixtures only: no real process sampling or application control."""
import importlib.util
from pathlib import Path
import sys
sys.dont_write_bytecode = True
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "measure_linux_process", Path(__file__).with_name("measure-linux-process.py")
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def stat(pid=40, ppid=1, start=700, user=10, system=3, rss=20, state="S"):
    fields = [state] + ["0"] * 21
    for index, value in ((1, ppid), (11, user), (12, system), (13, 9999),
                         (14, 9999), (19, start), (21, rss)):
        fields[index] = str(value)
    return f"{pid} (private (name) with spaces)) " + " ".join(fields) + "\n"


class ParserTests(unittest.TestCase):
    def test_spaces_parentheses_fields_and_excludes_waited_child_cpu(self):
        value = MODULE.parse_stat(stat(), 40)
        self.assertEqual(value.identity, (40, 700))
        self.assertEqual(value.ppid, 1)
        self.assertEqual(value.cpu_ticks, 13)
        self.assertEqual(value.rss_pages, 20)

    def test_invalid_pid_truncation_negative_and_bad_numbers(self):
        for value, pid in ((stat(), 41), ("40 (a) S 1", 40),
                           (stat(rss=-1), 40), (stat(user="bad"), 40),
                           ("40 no parentheses", 40)):
            with self.subTest(value=value):
                with self.assertRaises(MODULE.MeasurementError):
                    MODULE.parse_stat(value, pid)

    def test_cpu_core_percent_allows_over_100_and_rejects_identity_reset(self):
        previous = MODULE.parse_stat(stat(user=10), 40)
        current = MODULE.parse_stat(stat(user=260), 40)
        self.assertEqual(MODULE.cpu_percent(previous, current, 1, 100), 250)
        for other, elapsed in ((MODULE.parse_stat(stat(start=701), 40), 1),
                               (MODULE.parse_stat(stat(user=1), 40), 1),
                               (current, 0), (current, float("nan"))):
            self.assertIsNone(MODULE.cpu_percent(previous, other, elapsed, 100))


class ProcFixtureTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.proc = Path(self.temp.name)
        self.now = 100.0
        self.put(40)

    def put(self, pid, **kwargs):
        directory = self.proc / str(pid)
        directory.mkdir(exist_ok=True)
        (directory / "stat").write_text(stat(pid=pid, **kwargs), encoding="latin-1")

    def sampler(self, maximum=256):
        return MODULE.Sampler(40, 100, 4096, maximum, self.proc, lambda: self.now)

    def test_tree_includes_grandchildren_initial_cpu_unknown_then_stable_delta(self):
        self.put(41, ppid=40, start=701)
        self.put(42, ppid=41, start=702)
        self.put(99, ppid=1, start=799)
        sampler = self.sampler()
        first = sampler.sample()
        self.assertEqual([row["pid"] for row in first["processes"]], [40, 41, 42])
        self.assertIsNone(first["cpu_percent_observed"])
        self.assertEqual(first["rss_sum_bytes"], 3 * 20 * 4096)
        self.assertEqual(first["cpu_coverage"], "no_baseline")
        self.now += 2
        for pid, parent, start in ((40, 1, 700), (41, 40, 701), (42, 41, 702)):
            self.put(pid, ppid=parent, start=start, user=110)
        second = sampler.sample()
        self.assertEqual(second["cpu_percent_observed"], 150)
        self.assertEqual(second["cpu_coverage"], "observed")
        self.assertNotIn("private", str(second))

    def test_new_exit_pidreuse_and_reparented_descendant_are_partial(self):
        self.put(41, ppid=40, start=701)
        self.put(42, ppid=41, start=702)
        sampler = self.sampler()
        sampler.sample()
        self.now += 1
        self.put(42, ppid=1, start=702, user=20)
        self.put(41, ppid=1, start=999, user=999)
        self.put(43, ppid=40, start=703)
        sample = sampler.sample()
        self.assertEqual([row["pid"] for row in sample["processes"]], [40, 42, 43])
        self.assertIsNone(sample["processes"][2]["cpu_percent"])
        self.assertEqual(sample["departed"], [{"pid": 41, "start_ticks": 701, "status": "unavailable"}])
        self.assertEqual(sample["cpu_coverage"], "partial")

    def test_root_reuse_and_exit_are_unavailable_not_zero(self):
        sampler = self.sampler()
        sampler.sample()
        self.now += 1
        self.put(40, start=900)
        reused = sampler.sample()
        self.assertEqual(reused["reason"], "root_pid_reused")
        self.assertIsNone(reused["rss_sum_bytes"])
        self.assertIsNone(reused["cpu_percent_observed"])
        self.put(40)
        sampler = self.sampler()
        (self.proc / "40" / "stat").unlink()
        self.assertEqual(sampler.sample()["reason"], "root_unavailable")

    def test_identity_change_during_sample_rejects_child_and_marks_gap(self):
        self.put(41, ppid=40, start=701)
        sampler = self.sampler()
        original = MODULE.read_stat
        child_reads = 0

        def changing(proc, pid):
            nonlocal child_reads
            if pid == 41:
                child_reads += 1
                if child_reads == 2:
                    self.put(41, ppid=40, start=999)
            return original(proc, pid)

        with patch.object(MODULE, "read_stat", side_effect=changing):
            sample = sampler.sample()
        self.assertEqual([row["pid"] for row in sample["processes"]], [40])
        self.assertEqual(sample["verification_unavailable_count"], 1)
        self.assertEqual(sample["coverage"], "partial")

    def test_parent_reuse_during_verification_rejects_new_descendant_chain(self):
        self.put(41, ppid=40, start=701)
        self.put(42, ppid=41, start=702)
        self.put(43, ppid=42, start=703)
        sampler = self.sampler()
        original = MODULE.read_stat
        parent_reads = 0

        def changing(proc, pid):
            nonlocal parent_reads
            if pid == 41:
                parent_reads += 1
                if parent_reads == 2:
                    self.put(41, ppid=1, start=999)
            return original(proc, pid)

        with patch.object(MODULE, "read_stat", side_effect=changing):
            sample = sampler.sample()
        self.assertEqual([row["pid"] for row in sample["processes"]], [40])
        self.assertEqual(sample["verification_unavailable_count"], 3)
        self.assertNotIn((42, 702), sampler.tracked)

    def test_child_older_than_numeric_parent_is_not_attributed(self):
        self.put(41, ppid=40, start=710)
        self.put(42, ppid=41, start=705)
        self.put(43, ppid=42, start=706)
        sampler = self.sampler()
        sample = sampler.sample()
        self.assertEqual([row["pid"] for row in sample["processes"]], [40, 41])
        self.assertEqual(sample["verification_unavailable_count"], 2)

    def test_unreadable_new_parent_rejects_descendant_chain(self):
        self.put(41, ppid=40, start=701)
        self.put(42, ppid=41, start=702)
        sampler = self.sampler()
        original = MODULE.read_stat
        reads = 0

        def gap(proc, pid):
            nonlocal reads
            if pid == 41:
                reads += 1
                if reads == 2:
                    raise MODULE.MeasurementError("stat_unavailable")
            return original(proc, pid)

        with patch.object(MODULE, "read_stat", side_effect=gap):
            sample = sampler.sample()
        self.assertEqual([row["pid"] for row in sample["processes"]], [40])
        self.assertEqual(sample["verification_unavailable_count"], 2)

    def test_process_and_scan_limits_explicitly_mark_partial(self):
        self.put(41, ppid=40, start=701)
        self.put(42, ppid=40, start=702)
        sample = self.sampler(maximum=2).sample()
        self.assertTrue(sample["process_limit_reached"])
        self.assertEqual(len(sample["processes"]), 2)
        with patch.object(MODULE, "MAX_SCAN_PIDS", 1):
            sample = self.sampler().sample()
        self.assertTrue(sample["scan_limit_reached"])
        self.assertEqual(sample["coverage"], "partial")

    def test_unreadable_reparented_child_recovers_without_false_zero_delta(self):
        self.put(41, ppid=40, start=701)
        sampler = self.sampler()
        sampler.sample()
        self.now += 1
        original = MODULE.read_stat

        def unreadable(proc, pid):
            if pid == 41:
                raise MODULE.MeasurementError("stat_unavailable")
            return original(proc, pid)

        with patch.object(MODULE, "read_stat", side_effect=unreadable):
            gap = sampler.sample()
        self.assertEqual(gap["coverage"], "partial")
        self.assertEqual(gap["departed"][0]["pid"], 41)
        self.now += 1
        self.put(41, ppid=1, start=701, user=30)
        recovered = sampler.sample()
        child = next(row for row in recovered["processes"] if row["pid"] == 41)
        self.assertIsNone(child["cpu_percent"])
        self.assertEqual(recovered["cpu_coverage"], "partial")

    def test_full_capacity_stable_snapshot_is_not_falsely_limited(self):
        self.put(41, ppid=40, start=701)
        sampler = self.sampler(maximum=2)
        sampler.sample()
        self.now += 1
        sample = sampler.sample()
        self.assertFalse(sample["process_limit_reached"])
        self.assertEqual(sample["coverage"], "observed")

    def test_final_read_gap_preserves_missing_identity_at_capacity(self):
        self.put(41, ppid=40, start=701)
        sampler = self.sampler(maximum=2)
        sampler.sample()
        self.now += 1
        original = MODULE.read_stat
        reads = 0

        def gap(proc, pid):
            nonlocal reads
            if pid == 41:
                reads += 1
                if reads == 2:
                    raise MODULE.MeasurementError("stat_unavailable")
            return original(proc, pid)

        with patch.object(MODULE, "read_stat", side_effect=gap):
            sampler.sample()
        self.assertIn((41, 701), sampler.tracked)
        self.now += 1
        self.put(41, ppid=1, start=701)
        recovered = sampler.sample()
        child = next(row for row in recovered["processes"] if row["pid"] == 41)
        self.assertIsNone(child["cpu_percent"])

    def test_known_reparent_during_read_retained_but_new_child_not_adopted(self):
        self.put(41, ppid=40, start=701)
        sampler = self.sampler()
        sampler.sample()
        self.now += 1
        self.put(42, ppid=41, start=702)
        original = MODULE.read_stat
        reads = 0

        def reparent(proc, pid):
            nonlocal reads
            if pid == 41:
                reads += 1
                if reads == 2:
                    self.put(41, ppid=1, start=701)
            return original(proc, pid)

        with patch.object(MODULE, "read_stat", side_effect=reparent):
            sample = sampler.sample()
        self.assertEqual([row["pid"] for row in sample["processes"]], [40, 41])
        self.assertEqual(sample["verification_unavailable_count"], 1)
        self.now += 1
        self.assertEqual([row["pid"] for row in sampler.sample()["processes"]], [40, 41])

    def test_cpu_uses_per_process_read_time_and_expensive_scan_hides_aggregate(self):
        sampler = self.sampler()
        original = MODULE.read_stat

        def advancing(proc, pid):
            self.now += read_cost[0]
            return original(proc, pid)

        read_cost = [0.1]
        with patch.object(MODULE, "read_stat", side_effect=advancing):
            first = sampler.sample()
            self.now += 1
            self.put(40, user=110)
            read_cost[0] = 0.2
            second = sampler.sample()
            row = second["processes"][0]
            expected = 100 / (row["observed_seconds"] - first["processes"][0]["observed_seconds"])
            self.assertAlmostEqual(row["cpu_percent"], expected)
            self.assertNotAlmostEqual(row["cpu_interval_seconds"], second["interval_seconds"])
            self.put(40, user=210)
            read_cost[0] = 2
            third = sampler.sample()
        self.assertIsNotNone(third["processes"][0]["cpu_percent"])
        self.assertIsNone(third["cpu_percent_observed"])
        self.assertEqual(third["cpu_aggregate_quality"], "unavailable_scan_span_exceeds_interval")
        self.assertEqual(third["cpu_coverage"], "partial")


class OutputPathTests(unittest.TestCase):
    def test_reject_outside_nonjson_and_existing_preserving_file(self):
        with tempfile.TemporaryDirectory() as temporary:
            repo = Path(temporary)
            valid = repo / ".packaging" / "measurements" / "run.json"
            self.assertEqual(MODULE.output_path(repo, valid), valid.resolve())
            for path in (repo / "run.json", valid.with_suffix(".txt"),
                         valid.parent / ".." / "escape.json"):
                with self.assertRaises(MODULE.MeasurementError):
                    MODULE.output_path(repo, path)
            valid.parent.mkdir(parents=True)
            valid.write_text("sentinel")
            with self.assertRaises(MODULE.MeasurementError):
                MODULE.output_path(repo, valid)
            self.assertEqual(valid.read_text(), "sentinel")

    def test_reject_symlinked_measurements_outside_workspace(self):
        with tempfile.TemporaryDirectory() as temporary:
            repo = Path(temporary) / "repo"
            outside = Path(temporary) / "outside"
            (repo / ".packaging").mkdir(parents=True)
            outside.mkdir()
            try:
                (repo / ".packaging" / "measurements").symlink_to(outside, target_is_directory=True)
            except OSError:
                self.skipTest("Host does not support unprivileged directory symlinks")
            with self.assertRaises(MODULE.MeasurementError):
                MODULE.output_path(repo, repo / ".packaging" / "measurements" / "run.json")


if __name__ == "__main__":
    unittest.main()
