#!/usr/bin/env python3
"""Real Linux file identities with controlled maps and package-tool responses."""
from collections import Counter
import contextlib
import hashlib
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

module = runpy.run_path(str(Path(__file__).with_name("run-diagnostic.py")))
identity = module["library_identity"]
real_read_text = Path.read_text


@unittest.skipUnless(sys.platform == "linux", "Linux mapped-file device identities")
class LibraryIdentityTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.paths = [Path(temporary.name) / name for name in (
            "libpipewire-0.3.so.0", "libpipewire-module-protocol-native.so",
            "libspa-support.so", "libspa-extra.so")]
        for index, path in enumerate(self.paths):
            path.write_bytes(f"library bytes {index}\n".encode())
        self.three = self.maps(self.paths[:3])
        self.four = self.maps(self.paths)
        self.reads = 0
        self.calls = []
        self.package_failure = False
        self.mutation = None

    def maps(self, paths):
        lines = []
        for index, path in enumerate(paths):
            metadata = path.stat()
            device = f"{os.major(metadata.st_dev):02x}:{os.minor(metadata.st_dev):02x}"
            lines.append(f"{index + 1:08x}-{index + 2:08x} r--p 00000000 "
                         f"{device} {metadata.st_ino} {path}")
        return "\n".join(lines) + "\n"

    def command(self, arguments, **kwargs):
        self.calls.append(tuple(arguments))
        self.assertGreater(kwargs["timeout"], 0)
        self.assertLessEqual(kwargs["timeout"], 2)
        if self.mutation is not None:
            mutation, self.mutation = self.mutation, None
            mutation()
        if arguments[0] == "dpkg-query":
            return subprocess.CompletedProcess(arguments, int(self.package_failure),
                                               "test-package: " + arguments[-1], "")
        self.assertEqual(arguments[:2], ["readelf", "-n"])
        return subprocess.CompletedProcess(arguments, 0, "Build ID: abc123\n", "")

    @contextlib.contextmanager
    def environment(self, snapshots):
        def read(path, *args, **kwargs):
            if str(path) != "/proc/987654321/maps":
                return real_read_text(path, *args, **kwargs)
            self.reads += 1
            if self.reads > len(snapshots):
                self.fail("unexpected extra snapshot read")
            return snapshots[self.reads - 1]
        with patch.object(Path, "read_text", read), \
                patch.object(subprocess, "run", self.command):
            yield

    def run_identity(self, snapshots, deadline=None):
        with self.environment(snapshots):
            return identity(987654321, deadline if deadline is not None else time.monotonic() + 10)

    def test_stable_snapshot_hashes_actual_files(self):
        result = self.run_identity([self.three, self.three])
        self.assertEqual(len(result), 3)
        self.assertEqual(self.reads, 2)
        for record, path in zip(result, self.paths):
            self.assertEqual(record["sha256"], hashlib.sha256(path.read_bytes()).hexdigest())
            self.assertEqual(record["mapped_inode"], path.stat().st_ino)
            self.assertEqual(record["build_ids"], ["abc123"])

    def test_changed_mapping_reaudits_every_file_in_final_set(self):
        result = self.run_identity([self.three, self.four, self.four, self.four])
        self.assertEqual({record["path"] for record in result}, set(map(str, self.paths)))
        counts = Counter(call[-1] for call in self.calls if call[0] == "dpkg-query")
        self.assertEqual(counts, Counter({str(path): 2 if index < 3 else 1
                                         for index, path in enumerate(self.paths)}))
        self.assertEqual(len(self.calls), 14)

    def test_perpetual_mapping_changes_fail_after_three_full_attempts(self):
        with self.assertRaisesRegex(RuntimeError, "mappings changed"):
            self.run_identity([self.three, self.four] * 3)
        self.assertEqual(self.reads, 6)
        self.assertEqual(len(self.calls), 18)

    def test_inode_mismatch_fails_without_retry(self):
        metadata = self.paths[0].stat()
        wrong = self.three.replace(f" {metadata.st_ino} ", f" {metadata.st_ino + 1} ", 1)
        with self.assertRaisesRegex(RuntimeError, "identity mismatch"):
            self.run_identity([wrong])
        self.assertEqual(self.reads, 1)
        self.assertEqual(self.calls, [])

    def test_deleted_mapping_fails_without_retry(self):
        deleted = self.three.replace(str(self.paths[0]), str(self.paths[0]) + " (deleted)")
        with self.assertRaisesRegex(RuntimeError, "mapping was deleted"):
            self.run_identity([deleted])
        self.assertEqual(self.reads, 1)

    def test_file_mutation_during_commands_fails_without_retry(self):
        self.mutation = lambda: self.paths[0].write_bytes(b"changed library bytes\n")
        with self.assertRaisesRegex(RuntimeError, "changed during identity commands"):
            self.run_identity([self.three])
        self.assertEqual(self.reads, 1)

    def test_mutation_during_hash_fails_without_retry(self):
        original = module["hash_stream"]
        def mutate(stream):
            result = original(stream)
            self.paths[0].write_bytes(b"changed during hash\n")
            return result
        with patch.dict(identity.__globals__, hash_stream=mutate), \
                self.assertRaisesRegex(RuntimeError, "changed during hash"):
            self.run_identity([self.three])
        self.assertEqual(self.reads, 1)
        self.assertEqual(self.calls, [])

    def test_missing_required_library_fails_without_retry(self):
        incomplete = self.maps(self.paths[:2])
        with self.assertRaisesRegex(RuntimeError, "required loaded native library absent"):
            self.run_identity([incomplete, incomplete])
        self.assertEqual(self.reads, 2)

    def test_package_failure_fails_without_retry(self):
        self.package_failure = True
        with self.assertRaisesRegex(RuntimeError, "no distribution package identity"):
            self.run_identity([self.three])
        self.assertEqual(self.reads, 1)
        self.assertEqual(len(self.calls), 1)

    def test_readelf_failure_fails_without_retry(self):
        with self.environment([self.three]):
            original = self.command
            def failed(arguments, **kwargs):
                if arguments[0] == "readelf":
                    raise subprocess.CalledProcessError(1, arguments)
                return original(arguments, **kwargs)
            with patch.object(subprocess, "run", failed), \
                    self.assertRaises(subprocess.CalledProcessError):
                identity(987654321, time.monotonic() + 10)
        self.assertEqual(self.reads, 1)

    def test_mapping_removal_requires_full_final_set_revalidation(self):
        result = self.run_identity([self.four, self.three, self.three, self.three])
        self.assertEqual({record["path"] for record in result}, set(map(str, self.paths[:3])))
        self.assertEqual(len(self.calls), 14)

    def test_stable_snapshot_cannot_complete_after_deadline(self):
        with patch.object(time, "monotonic", side_effect=[0] * 7 + [11]), \
                self.assertRaisesRegex(RuntimeError, "deadline exceeded"):
            self.run_identity([self.three, self.three], 10)
        self.assertEqual(self.reads, 2)

    def test_expired_deadline_does_not_start_snapshot(self):
        with self.assertRaisesRegex(RuntimeError, "deadline exceeded"):
            self.run_identity([], time.monotonic() - 1)
        self.assertEqual(self.reads, 0)

    def test_retry_keeps_original_deadline(self):
        # wrapper, dpkg/readelf checks for all three files, then retry boundary.
        with patch.object(time, "monotonic", side_effect=[0] * 7 + [11]), \
                self.assertRaisesRegex(RuntimeError, "deadline exceeded"):
            self.run_identity([self.three, self.four], 10)
        self.assertEqual(self.reads, 2)
        self.assertEqual(len(self.calls), 6)


if __name__ == "__main__":
    unittest.main(verbosity=2)
