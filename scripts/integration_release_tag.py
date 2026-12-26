"""Integration test of Git signature verification with disposable SSH keys."""

import subprocess
import tempfile
import unittest
from pathlib import Path

from git_fixture import isolated_git
from verify_release_tag import verify_tag


class TagTests(unittest.TestCase):
    def test_release_policy(self):
        with isolated_git(), tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repository"
            subprocess.run(["git", "init", "--quiet", "--bare", repo], check=True)

            def git(*args):
                return subprocess.check_output(["git", *args], cwd=repo, text=True).strip()

            def key(name):
                path = root / name
                subprocess.run(
                    ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", path], check=True
                )
                return path.with_suffix(".pub").read_text(encoding="ascii")

            trusted = key("trusted")
            other = key("other")
            git("config", "user.name", "Release fixture")
            git("config", "user.email", "release@example.invalid")
            git("config", "gpg.format", "ssh")
            git("config", "user.signingkey", (root / "trusted").as_posix())
            git("fetch", "--quiet", "--no-tags", "--depth=1", str(Path.cwd()), "HEAD")
            commit = git("rev-parse", "FETCH_HEAD")
            tag = "v1.0.0-rc.1"
            git("tag", "-s", tag, "-m", "Test candidate", commit)
            oid = git("rev-parse", tag)
            self.assertEqual(verify_tag(tag, commit, trusted, repo), oid)
            with self.assertRaises(subprocess.CalledProcessError):
                verify_tag(tag, commit, other, repo)
            with self.assertRaises(ValueError):
                verify_tag(tag, commit, "", repo)
            with self.assertRaises(ValueError):
                verify_tag(tag, "0" * 40, trusted, repo)
            git("update-ref", "refs/tags/v1.0.0", oid)
            with self.assertRaises(ValueError):
                verify_tag("v1.0.0", commit, trusted, repo)
            git("tag", "--no-sign", "-a", "v1.0.1", "-m", "Unsigned", commit)
            with self.assertRaises(subprocess.CalledProcessError):
                verify_tag("v1.0.1", commit, trusted, repo)
            git("tag", "--no-sign", "v1.0.2", commit)
            with self.assertRaises(ValueError):
                verify_tag("v1.0.2", commit, trusted, repo)


if __name__ == "__main__":
    unittest.main()
