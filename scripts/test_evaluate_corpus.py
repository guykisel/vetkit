"""Offline regression controls for the pinned corpus evaluator."""

import json
import subprocess
import unittest
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import evaluate_corpus as ev
from git_fixture import isolated_git


def finding(path):
    return {
        "rule_id": "test/rule",
        "message": "example",
        "location": {"path": path},
        "fingerprint": "same",
    }


class CorpusEvaluation(unittest.TestCase):
    def test_duplicate_loss_and_equal_total_substitution(self):
        a, b = finding("one"), finding("two")
        before = Counter(ev.record_ids([a, a, b]))
        changed = {**a, "message": "different"}
        diff = ev.delta(before, Counter(ev.record_ids([changed, b, a])))
        self.assertEqual(
            diff, {"added": {ev.digest(changed): 1}, "removed": {ev.digest(a): 1}, "retained": 2}
        )
        self.assertEqual(ev.delta(before, Counter(ev.record_ids([b, a, a])))["removed"], {})

    def test_review_spreads_sites_and_is_order_independent(self):
        items = [finding("one")] * 10 + [finding("two"), finding("three")]

        def sample(ds):
            rows = ev.review(ds, ev.record_ids(ds), 2)["test/rule"]
            self.assertEqual(len({row["location"]["path"] for row in rows}), 2)
            for row in rows:
                self.assertEqual(ev.digest(ds[row["index"]]), row["id"])
                self.assertIsNone(row["label"])
            return [row["id"] for row in rows]

        self.assertEqual(sample(items), sample(items[::-1]))

    def test_inventory_substitution_and_unknown_schema(self):
        cache = {
            "version": 2,
            "entries": {"a": {"text_state": "Binary"}, "b": {"text_state": "InvalidUtf8"}},
        }
        paths = ev.selection(cache, {"a", "c"})
        self.assertEqual(paths["extra"], ["b"])
        self.assertEqual(paths["unselected"], ["c"])
        with self.assertRaises(ValueError):
            ev.selection({**cache, "version": 3}, {"a", "b"})


class SampleTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name) / "sample"
        self.output = Path(temp.name) / "out"
        self.root.mkdir()
        self.enterContext(isolated_git())
        ev.git(self.root, "init", "--quiet")
        (self.root / "a").write_bytes(b"hello\n")
        (self.root / ".gitignore").write_bytes(b"a\n")
        ev.git(self.root, "add", "-f", ".gitignore", "a")
        ev.git(
            self.root,
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "--quiet",
            "--no-gpg-sign",
            "-m",
            "sample",
        )
        self.rev = ev.git(self.root, "rev-parse", "HEAD").decode().strip()

    def test_refusal_before_writing(self):
        self.assertEqual(ev.inventory(self.root, self.rev), {"a", ".gitignore"})
        with self.assertRaises(ValueError):
            ev.inventory(self.root, "wrong")
        with self.assertRaises(ValueError):
            ev.evaluate(self.root, self.rev, self.root / "out", {}, 10, 1)
        self.assertFalse((self.root / "out").exists())
        (self.root / "a").write_bytes(b"changed")
        with self.assertRaises(ValueError):
            ev.inventory(self.root, self.rev)
        self.assertEqual((self.root / "a").read_bytes(), b"changed")

    def test_warm_drift_produces_failure_and_reviewable_evidence(self):
        real_run = subprocess.run

        def fake(cmd, **kwargs):
            if cmd[0] != binary:
                return real_run(cmd, **kwargs)
            if cmd[1] == "context":
                return subprocess.CompletedProcess(cmd, 0, stdout=b"{}")
            report = cmd[cmd.index("--output") + 1]
            if report.stem == "fill":
                folder = Path(kwargs["env"]["USERPROFILE"]) / ".lintpile-cache"
                folder.mkdir()
                ev.write(
                    folder / "cache.json",
                    {"version": 2, "entries": {".gitignore": {"text_state": "Available"}}},
                )
            metrics = {
                "files_scanned": 1,
                "cache_hits": int(report.stem == "warm"),
                "source_coverage": {"binary": 0, "invalid_utf8": 0, "over_limit": 0},
                "total_duration_ms": 1,
                "diagnostics_suppressed": 0,
                "enforcement": "allow",
            }
            ev.write(
                report,
                {
                    "metrics": metrics,
                    "diagnostics": [finding("a" if report.stem == "warm" else ".gitignore")],
                },
            )
            return subprocess.CompletedProcess(cmd, 0)

        binary = Path(__file__)
        with patch.object(subprocess, "run", fake):
            self.assertEqual(
                ev.evaluate(self.root, self.rev, self.output, {"candidate": binary}, 10, 1), 1
            )
        self.assertIn("warm: differs", (self.output / "evaluation.md").read_text())
        self.assertEqual(
            json.loads((self.output / "candidate/inventory.json").read_bytes())["git_ignored"],
            ["a"],
        )
        with self.assertRaises(FileExistsError):
            ev.evaluate(self.root, self.rev, self.output, {}, 10, 1)
