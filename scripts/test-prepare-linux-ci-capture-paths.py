#!/usr/bin/env python3
"""Exercise real temporary-directory FDs; never change host trust ancestors."""
import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import stat
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

module = runpy.run_path(str(Path(__file__).with_name("prepare-linux-ci-capture-paths.py")))
prepare = module["prepare"]
main = module["main"]
PATHS = module["PATHS"]
real_open, real_lstat, real_fstat, real_fchmod = os.open, os.lstat, os.fstat, os.fchmod


@unittest.skipUnless(sys.platform == "linux", "Linux directory FD semantics")
class PreparationTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        for path in PATHS[1:]:
            (self.root / path[1:]).mkdir(exist_ok=True)
            (self.root / path[1:]).chmod(0o755)
        self.foreign = None
        self.mutations = []

    def metadata(self, value):
        # Temporary files belong to the test user. Inject only ownership so all
        # traversal, inode identities, nofollow and chmod use actual Linux FDs.
        result = {name: getattr(value, name) for name in
                  ("st_dev", "st_ino", "st_uid", "st_gid", "st_mode")}
        result.update(st_uid=0, st_gid=0)
        if value.st_ino == self.foreign:
            result["st_uid"] = 1001
        return types.SimpleNamespace(**result)

    def opened(self, path, flags, **kwargs):
        return real_open(str(self.root) if path == "/" else path, flags, **kwargs)

    def lstat(self, path):
        return self.metadata(real_lstat(self.root / str(path).lstrip("/")))

    def chmod(self, fd, mode):
        self.mutations.append((real_fstat(fd).st_ino, mode))
        real_fchmod(fd, mode)

    @contextlib.contextmanager
    def filesystem(self):
        with patch.object(os, "open", self.opened), \
                patch.object(os, "lstat", self.lstat), \
                patch.object(os, "fstat", lambda fd: self.metadata(real_fstat(fd))), \
                patch.object(os, "fchmod", self.chmod):
            yield

    def run_prepare(self):
        evidence = []
        with self.filesystem():
            prepare(evidence)
        return evidence

    def test_actual_fds_remove_only_writable_bits_and_preserve_special_bits(self):
        target = self.root / "usr/share"
        target.chmod(0o3777)
        evidence = self.run_prepare()
        self.assertEqual(stat.S_IMODE(target.stat().st_mode), 0o3755)
        self.assertEqual(len(evidence), 5)
        self.assertEqual(evidence[-1]["before"]["mode"], "0o3777")
        self.assertEqual(evidence[-1]["after"]["mode"], "0o3755")
        self.assertEqual(evidence[-1]["before"]["inode"], evidence[-1]["after"]["inode"])
        self.assertEqual(len(self.mutations), 1)

    def test_already_safe_paths_are_unchanged(self):
        self.run_prepare()
        self.assertEqual(self.mutations, [])

    def test_late_foreign_owner_prevents_all_mutations(self):
        (self.root / "usr").chmod(0o777)
        self.foreign = (self.root / "usr/share").stat().st_ino
        with self.assertRaisesRegex(ValueError, "nonroot directory"):
            self.run_prepare()
        self.assertEqual(self.mutations, [])
        self.assertEqual(stat.S_IMODE((self.root / "usr").stat().st_mode), 0o777)

    def test_symlink_is_rejected_without_follow_or_mutation(self):
        target = self.root / "usr/share"
        target.rmdir()
        target.symlink_to(self.root / "usr/bin", target_is_directory=True)
        evidence = []
        with self.filesystem(), self.assertRaises(OSError):
            prepare(evidence)
        self.assertEqual(self.mutations, [])
        self.assertEqual(evidence[-1]["before"]["type"], stat.S_IFLNK)

    def test_nondirectory_is_rejected_before_mutation(self):
        target = self.root / "usr/share"
        target.rmdir()
        target.write_text("file", encoding="utf-8")
        with self.assertRaises(OSError):
            self.run_prepare()
        self.assertEqual(self.mutations, [])

    def test_path_fd_identity_mismatch_prevents_mutation(self):
        original = self.lstat
        def changed(path):
            result = original(path)
            if path == "/usr/share":
                result.st_ino += 1
            return result
        with self.filesystem(), patch.object(os, "lstat", changed), \
                self.assertRaisesRegex(ValueError, "identity changed"):
            prepare([])
        self.assertEqual(self.mutations, [])

    def test_failed_chmod_retains_partial_evidence_and_closes_fds(self):
        (self.root / "usr/share").chmod(0o777)
        evidence, closed = [], []
        actual_close = os.close
        def close(fd):
            closed.append(fd)
            actual_close(fd)
        with self.filesystem(), patch.object(os, "fchmod", side_effect=OSError("denied")), \
                patch.object(os, "close", close), self.assertRaisesRegex(OSError, "denied"):
            prepare(evidence)
        self.assertEqual(len(closed), 5)
        self.assertEqual(len(evidence), 5)
        self.assertNotIn("after", evidence[-1])
        self.assertIn("after", evidence[0])

    def invoke(self, env, uid=0, argv=None, platform="linux"):
        output = io.StringIO()
        with patch.dict(os.environ, env, clear=True), patch.object(os, "geteuid", return_value=uid), \
                patch.object(sys, "argv", argv or ["prepare"]), patch.object(sys, "platform", platform), \
                patch.dict(main.__globals__, prepare=lambda evidence: None), contextlib.redirect_stdout(output):
            code = main()
        return code, json.loads(output.getvalue())

    def test_main_guards_and_json_failure_evidence(self):
        valid = {"CI": "true", "GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted"}
        code, report = self.invoke(valid)
        self.assertEqual(code, 0)
        self.assertTrue(report["complete"])
        for key in valid:
            for value in ("", "false", "self-hosted"):
                with self.subTest(key=key, value=value):
                    code, report = self.invoke({**valid, key: value})
                    self.assertEqual(code, 1)
                    self.assertFalse(report["complete"])
                    self.assertIn("error", report)
        for kwargs in ({"uid": 1000}, {"argv": ["prepare", "/tmp"]}, {"platform": "win32"}):
            code, report = self.invoke(valid, **kwargs)
            self.assertEqual(code, 1)
            self.assertFalse(report["complete"])


if __name__ == "__main__":
    unittest.main()
