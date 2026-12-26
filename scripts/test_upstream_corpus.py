import hashlib
import io
import json
import subprocess
import sys
import tarfile
import time
import unittest
from argparse import Namespace
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import upstream_corpus as upstream


def package(name, *edges, version="1", source=upstream.REGISTRY):
    entry = dict(name=name, version=version, dependencies=list(edges))
    if source:
        entry["source"] = source
    return entry


def archive(*paths):
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w:gz") as tar:
        for path in paths:
            member = tarfile.TarInfo(path)
            member.size = 3
            tar.addfile(member, io.BytesIO(b"abc"))
    return stream.getvalue()


class UpstreamTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.budget = upstream.Budget(time.monotonic() + 30)

    def test_graph(self):
        packages = [
            package("root", "a", "b", source=None),
            package("a", "shared 1", "shared 2"),
            package("b", "shared 1"),
            package("shared", "a"),
            package("shared", version="2"),
            package("unreachable"),
        ]
        direct = [(1, 1, [0]), (2, 1, [0])]
        self.assertEqual(upstream.plan(packages, 1), direct)
        self.assertEqual(upstream.plan(packages, 2), direct + [(3, 2, [1, 2]), (4, 2, [1])])
        self.assertEqual(upstream.plan(packages, 10)[0], (1, 1, [0, 3]))
        packages[1]["dependencies"] = ["shared"]
        with self.assertRaises(ValueError):
            upstream.plan(packages, 2)

    def test_qualified(self):
        packages = [
            package("a", f"x 1 ({upstream.REGISTRY})", source=None),
            package("x", source="git+untrusted"),
            package("x"),
        ]
        self.assertEqual(upstream.plan(packages, 1), [(2, 1, [0])])

    def test_limits(self):
        data = archive("x/lib.rs")
        for budget in (
            upstream.Budget(0),
            upstream.Budget(self.budget.deadline, files=0),
            upstream.Budget(self.budget.deadline, remaining=1),
        ):
            with self.assertRaises(TimeoutError):
                upstream.stage(data, "x", self.root, budget)
        self.assertEqual(list(self.root.iterdir()), [])

    def test_invalid_paths(self):
        for path in ("x/../outside.rs", "x/C:bad.rs", "y/lib.rs", "x/aux.rs", "x/a\\b.rs"):
            with self.assertRaises(ValueError):
                upstream.stage(archive(path), "x", self.root, self.budget)
        self.assertEqual(list(self.root.iterdir()), [])

    def test_isolation(self):
        data = archive("x/src/lib.rs", "x/lintpile.toml", "x/Cargo.lock", "x/rules.yaml")

        def check(cmd, *, cwd, env, **kwargs):
            self.assertNotIn("LINTPILE_RULE_DIRS", env)
            self.assertEqual(cmd[cmd.index("--config") + 1], cwd / "lintpile.toml")
            self.assertEqual((cwd / "lintpile.toml").read_bytes(), b"")
            self.assertEqual(set(cwd.iterdir()), {cwd / "lintpile.toml", cwd / "src"})
            self.assertEqual((cwd / "src/lib.rs").read_bytes(), b"abc")
            metrics = dict(
                files_scanned=2, source_coverage=dict(binary=0, over_limit=0, invalid_utf8=0)
            )
            cmd[-1].write_text(json.dumps(dict(metrics=metrics, diagnostics=[])), encoding="utf-8")

        with (
            patch.dict("os.environ", {"LINTPILE_RULE_DIRS": "untrusted"}),
            patch.object(subprocess, "run", check),
        ):
            self.assertEqual(upstream.scan("exe", data, "x", self.budget)["status"], "scanned")
            self.assertEqual(
                upstream.scan("exe", archive("x/README"), "x", self.budget)["status"], "empty"
            )

    def test_wide_and_missing(self):
        args = Namespace(
            lock=self.root / "Cargo.lock",
            cache=self.root,
            exe=Path(sys.executable),
            depth=1,
            limit=3,
            seconds=20,
            ripgrep=None,
            reports=None,
            results=None,
            resume=None,
        )
        data = archive("x-1/lib.rs")
        sha = hashlib.sha256(data).hexdigest()
        (self.root / "x-1.crate").write_bytes(data)
        (self.root / "y-1.crate").write_bytes(b"stale")
        names = ["x", "y", "z"] + [f"x{i}" for i in range(100)]
        lock = (
            f'version=4\n[[package]]\nname="app"\nversion="1"\ndependencies={json.dumps(names)}\n'
        )
        for name in names:
            lock += f'[[package]]\nname="{name}"\nversion="1"\nsource="{upstream.REGISTRY}"\nchecksum="{sha}"\n'
        args.lock.write_text(lock, encoding="utf-8")
        with patch.object(upstream, "scan", return_value={"status": "scanned"}) as scan:
            result = upstream.run(args)
        scan.assert_called_once()
        self.assertEqual(result["omitted"], 100)
        self.assertEqual(
            [r["status"] for r in result["targets"]], ["scanned", "checksum", "missing"]
        )


class ContinuationTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.args = Namespace(
            lock=root / "Cargo.lock",
            cache=root,
            exe=root / "binary",
            depth=1,
            limit=1,
            seconds=30,
            ripgrep=None,
            reports=None,
            results=root / "summaries",
            resume=None,
        )
        self.args.exe.write_bytes(b"scanner")
        lock = 'version=4\n[[package]]\nname="app"\nversion="1"\ndependencies=["x","y"]\n'
        for name in ("x", "y"):
            data = archive(f"{name}-1/lib.rs")
            sha = hashlib.sha256(data).hexdigest()
            (root / f"{name}-1.crate").write_bytes(data)
            lock += f'[[package]]\nname="{name}"\nversion="1"\nsource="{upstream.REGISTRY}"\nchecksum="{sha}"\n'
        self.args.lock.write_text(lock, encoding="utf-8")
        self.result = dict(status="scanned", sources=1, findings=2, identity="a" * 64)

    def test_pages_and_reuse(self):
        args = self.args
        with patch.object(upstream, "scan", return_value=self.result) as scan:
            first = upstream.run(args)
            args.resume = first["next"]
            second = upstream.run(args)
            self.assertIsNone(second["next"])
            self.assertEqual(second["start"], 1)
            self.assertEqual(scan.call_count, 2)
            args.limit = 2
            args.resume = None
            args.lock.write_bytes(args.lock.read_bytes() + b"\n")
            warm = upstream.run(args)
            self.assertEqual(warm["cache_hits"], 2)
            self.assertEqual(scan.call_count, 2)
            self.assertEqual(first["targets"] + second["targets"], warm["targets"])
            entry = next(args.results.glob("*.json"))
            entry.write_bytes(entry.read_bytes().replace(b'"findings": 2', b'"findings": 0'))
            repaired = upstream.run(args)
            self.assertEqual(repaired["cache_hits"], 1)
            self.assertEqual(repaired["targets"], warm["targets"])
            args.exe.write_bytes(b"changed")
            self.assertEqual(upstream.run(args)["cache_hits"], 0)
            (args.cache / "x-1.crate").write_bytes(b"changed")
            self.assertEqual(upstream.run(args)["targets"][0]["status"], "checksum")

    def test_stale_resume(self):
        args = self.args
        with patch.object(upstream, "scan", return_value=self.result):
            args.resume = upstream.run(args)["next"]
        for changes in (dict(depth=2), dict(ripgrep=args.lock), dict(resume=args.resume + "0")):
            with self.assertRaises(ValueError):
                upstream.run(Namespace(**(vars(args) | changes)))
        with patch.object(upstream, "policy_id", return_value="new"), self.assertRaises(ValueError):
            upstream.run(args)
        for path in (args.lock, args.exe):
            original = path.read_bytes()
            path.write_bytes(original + b"\n")
            with self.assertRaises(ValueError):
                upstream.run(args)
            path.write_bytes(original)

    def test_interrupted_target_retried_not_cached(self):
        args = self.args
        args.limit = 2
        budget = upstream.Budget(time.monotonic() + 30, remaining=10240)
        with (
            patch.object(upstream, "Budget", return_value=budget),
            patch.object(subprocess, "run", side_effect=OSError),
        ):
            first = upstream.run(args)
        self.assertEqual([r["status"] for r in first["targets"]], ["failed", "budget"])
        args.resume = first["next"]
        with patch.object(upstream, "scan", side_effect=TimeoutError):
            stuck = upstream.run(args)
        self.assertIsNone(stuck["next"])
        self.assertEqual(list(args.results.iterdir()), [])
        with patch.object(upstream, "scan", return_value=self.result) as scan:
            retry = upstream.run(args)
        scan.assert_called_once()
        self.assertEqual(retry["failed"], 1)
        self.assertEqual(retry["targets"][0]["index"], 2)
        self.assertEqual(retry["targets"][0]["parents"], [0])
