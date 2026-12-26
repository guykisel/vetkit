"""Offline sync tests using a temporary Git remote."""

import argparse
import os
import subprocess
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from git_fixture import isolated_git
from scan_repo import git, repository, sync


class ScanRepoTests(unittest.TestCase):
    def test_repository(self):
        url = "https://github.com/example/project.git"
        self.assertEqual(repository("example/project"), url)
        self.assertEqual(repository(url), url)
        for value in ("file:///local", "https://user@example.org/project", "--help", "../local"):
            with self.assertRaises(argparse.ArgumentTypeError):
                repository(value)

    def test_refresh_pin_and_protect(self):
        with TemporaryDirectory() as parent:
            index = Path(parent) / "caller.index"
            with patch.dict(os.environ, GIT_INDEX_FILE=str(index)):
                self.check_sync()
                self.assertEqual(os.environ["GIT_INDEX_FILE"], str(index))
            self.assertFalse(index.exists())

    def check_sync(self):
        with isolated_git(), TemporaryDirectory(prefix="repo sync ") as temp:
            remote = Path(temp) / "remote"
            cache = Path(temp) / "cache"
            git(Path(temp), "init", "--quiet", "remote")
            git(remote, "config", "user.name", "Fixture")
            git(remote, "config", "user.email", "fixture@example.org")
            url = remote.as_uri()

            def publish(content):
                (remote / "sample.txt").write_bytes(content)
                git(remote, "add", "sample.txt")
                git(remote, "commit", "--quiet", "--no-gpg-sign", "-m", "fixture")
                return git(remote, "rev-parse", "HEAD")

            first = publish(b"first\n")
            git(remote, "tag", "initial")
            root, revision = sync(cache, url, "HEAD")
            self.assertEqual(first, revision)
            second = publish(b"second\n")
            self.assertEqual(sync(cache, url, "HEAD"), (root, second))
            self.assertEqual((root / "sample.txt").read_bytes(), b"second\n")
            self.assertEqual(sync(cache, url, "initial"), (root, first))
            self.assertEqual(sync(cache, url, second), (root, second))
            with self.assertRaises(subprocess.CalledProcessError):
                sync(cache, url, "missing-branch")
            with self.assertRaises(ValueError):
                sync(cache, url, "main:other")
            (root / "sample.txt").write_bytes(b"local change\n")
            with self.assertRaisesRegex(ValueError, "modified sample"):
                sync(cache, url, "initial")
            self.assertEqual((root / "sample.txt").read_bytes(), b"local change\n")


if __name__ == "__main__":
    unittest.main()
