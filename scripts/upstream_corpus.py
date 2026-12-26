"""Scan cached Cargo dependencies as isolated Rust source samples, without resolving or building."""

import argparse
import gzip
import hashlib
import io
import json
import os
import re
import subprocess
import tarfile
import time
import tomllib
import zlib
from collections import defaultdict, deque
from dataclasses import dataclass
from pathlib import Path
from tempfile import TemporaryDirectory

import evaluate_corpus
from evaluate_corpus import digest, record_ids

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
RIPGREP = "669cb4c755db20b26c3af3d923c042ae224c7496"
TOOL_SHA = "21002cba547651acf2ffb2f1e90010ee9533df3ce8819b171378d55a4f5953fd"
MIB = 1024 * 1024
# Apply the same safe subset on every host, even when staging on Unix.
WINDOWS_DEVICES = {"CON", "AUX", "NUL", "PRN"} | {
    f"{prefix}{n}" for prefix in ("COM", "LPT") for n in range(10)
}


def bounded(path, limit):
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError("input limit")
    return data


def plan(packages, depth):
    """Follow only lockfile edges. Resolve Cargo's short, versioned and qualified IDs."""
    aliases = defaultdict(list)
    pending = deque()
    levels = {}
    parents = defaultdict(set)
    for i, package in enumerate(packages):
        name, version = package["name"], package["version"]
        if not (
            re.fullmatch(r"[A-Za-z0-9_-]{1,128}", name)
            and re.fullmatch(r"[0-9][A-Za-z0-9.+-]{0,127}", version)
        ):
            raise ValueError("invalid package")
        key = f"{name} {version}"
        aliases[name].append(i)
        aliases[key].append(i)
        if "source" in package:
            aliases[f"{key} ({package['source']})"].append(i)
        else:
            levels[i] = 0
            pending.append(i)
    if not pending:
        raise ValueError("no roots")
    while pending:
        i = pending.popleft()
        if levels[i] >= depth:
            continue
        for edge in packages[i].get("dependencies", []):
            (child,) = aliases[edge]
            parents[child].add(i)
            if child not in levels:
                levels[child] = levels[i] + 1
                pending.append(child)
    return [(i, level, sorted(parents[i])) for i, level in levels.items() if level]


@dataclass
class Budget:
    deadline: float
    files: int = 10000
    remaining: int = 256 * MIB

    def seconds(self):
        left = self.deadline - time.monotonic()
        if left <= 0:
            raise TimeoutError
        return left


def stage(archive, prefix, root, budget):
    # Bound decompression before parsing even metadata. Never extract links, modes or policy.
    with gzip.GzipFile(fileobj=io.BytesIO(archive)) as stream:
        data = stream.read(min(budget.remaining, 64 * MIB) + 1)
    budget.remaining -= len(data)
    if budget.remaining < 0:
        raise TimeoutError
    if len(data) > 64 * MIB:
        raise ValueError("archive limit")
    count = 0
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as tar:
        for member in tar:
            budget.seconds()
            budget.files -= 1
            if budget.files < 0:
                raise TimeoutError
            if not member.name.endswith(".rs"):
                continue
            first, *parts = member.name.split("/")
            if (
                first != prefix
                or not parts
                or member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE)
                or member.sparse is not None
                or not 0 <= member.size <= 8 * MIB
                or member.offset_data + member.size > len(data)
                or len(parts) > 64
                or any(
                    not re.fullmatch(r"[a-zA-Z0-9_.+-]+", p)
                    or p.endswith(".")
                    or p.split(".")[0].upper() in WINDOWS_DEVICES
                    for p in parts
                )
            ):
                raise ValueError("unsupported source")
            path = root.joinpath(*parts)
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("xb") as dest:
                dest.write(data[member.offset_data : member.offset_data + member.size])
            count += 1
    return count


def scan(exe, archive, prefix, budget, output_path=None):
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        count = stage(archive, prefix, root, budget)
        if not count:
            return {"status": "empty"}
        cfg = root / "lintpile.toml"
        cfg.write_bytes(b"")
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith("LINTPILE_")}
        cmd = [
            exe,
            "--config",
            cfg,
            "check",
            "--vcs",
            "none",
            "--shadow",
            "--no-cache",
            "--format",
            "json",
            ".",
        ]
        with TemporaryDirectory() as output:
            report = Path(output) / "report.json"
            subprocess.run(
                [*cmd, "--output", report],
                cwd=root,
                env=env,
                timeout=budget.seconds(),
                check=True,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            raw = bounded(report, 16 * MIB)
            data = json.loads(raw)
            if output_path:
                with output_path.open("xb") as dest:
                    dest.write(raw)
        metrics = data["metrics"]
        coverage = metrics["source_coverage"]
        complete = metrics["files_scanned"] == count + 1 and not any(
            coverage[k] for k in ("binary", "over_limit", "invalid_utf8")
        )
        return {
            "status": "scanned" if complete else "partial",
            "sources": count,
            "findings": len(data["diagnostics"]),
            "identity": digest(sorted(record_ids(data["diagnostics"]))),
        }


def policy_id(binary):
    # A change to staging, scanner flags or diagnostic normalization invalidates reuse.
    sources = [Path(__file__), Path(evaluate_corpus.__file__)]
    return digest([binary, *(hashlib.sha256(path.read_bytes()).hexdigest() for path in sources)])


def cursor(selection, offset, failures):
    return f"{offset}:{failures}:{digest([selection, offset, failures])}"


def resume(token, selection, total):
    if token is None:
        return 0, 0
    offset, failures, _ = token.split(":")
    start, failed = int(offset), int(failures)
    if not (0 <= failed <= start < total and token == cursor(selection, start, failed)):
        raise ValueError("stale continuation")
    return start, failed


def cached(directory, key):
    try:
        record = json.loads(bounded(directory / f"{key}.json", 4096))
        value = record["result"]
        if (
            record["digest"] == digest([key, value])
            and value["status"] == "scanned"
            and set(value) == {"status", "sources", "findings", "identity"}
            and type(value["sources"]) is int
            and value["sources"] > 0
            and type(value["findings"]) is int
            and value["findings"] >= 0
            and re.fullmatch("[0-9a-f]{64}", value["identity"])
        ):
            return value
    except (OSError, ValueError, KeyError, TypeError, RecursionError):
        return None  # Invalid or unreadable entries are misses, never clean scans.
    return None


def store(directory, key, result):
    # Publish a complete entry atomically, including for concurrent readers.
    with TemporaryDirectory(dir=directory) as temp:
        path = Path(temp) / "entry"
        path.write_text(
            json.dumps({"result": result, "digest": digest([key, result])}), encoding="utf-8"
        )
        path.replace(directory / f"{key}.json")


def analyze(args, exe, policy, path, prefix, checksum, budget, index):
    try:
        budget.seconds()
        archive = bounded(path, 8 * MIB)
        if hashlib.sha256(archive).hexdigest() != checksum:
            return {"status": "checksum"}, False
        output_path = args.reports / f"{index}.json" if args.reports else None
        key = digest([policy, prefix, checksum])
        if args.results:
            hit = cached(args.results, key)
            if hit is not None:
                return hit, True
        result = scan(exe, archive, prefix, budget, output_path)
    except FileNotFoundError:
        return {"status": "missing"}, False
    except (TimeoutError, subprocess.TimeoutExpired):
        return {"status": "budget"}, False
    except (
        OSError,
        ValueError,
        EOFError,
        zlib.error,
        RecursionError,
        OverflowError,
        tarfile.TarError,
        subprocess.CalledProcessError,
        KeyError,
    ):
        return {"status": "failed"}, False
    if args.results and result["status"] == "scanned":
        store(args.results, key, result)
    return result, False


def run(args):
    budget = Budget(time.monotonic() + args.seconds)
    raw = bounded(args.lock, 4 * MIB)
    lock = tomllib.loads(raw.decode("utf-8"))
    if lock.get("version") not in (3, 4):
        raise ValueError("unsupported lock format")
    packages = lock["package"]
    targets = plan(packages, args.depth)
    results = []
    exe = args.exe.resolve(strict=True)
    with exe.open("rb") as stream:
        binary = hashlib.file_digest(stream, "sha256").hexdigest()
    if args.ripgrep:
        version = tomllib.loads((ROOT / "mise.toml").read_text(encoding="utf-8"))["tools"][
            "ripgrep"
        ]
        if version != "16.0.0":
            raise ValueError("refresh tool pin")
        targets.insert(0, (-1, 0, []))
    lock_id = hashlib.sha256(raw).hexdigest()
    policy = policy_id(binary)
    selection = digest([lock_id, policy, args.depth, bool(args.ripgrep)])
    start, failures = resume(args.resume, selection, len(targets))
    hits = 0
    if args.results:
        args.results.mkdir(parents=True, exist_ok=True)
    if args.reports:
        args.reports.mkdir()
    for i, level, parents in targets[start : start + args.limit]:
        row = {"index": i, "depth": level, "parents": parents}
        results.append(row)
        if i == -1:
            path, prefix, checksum = args.ripgrep, f"ripgrep-{RIPGREP}", TOOL_SHA
            row.update(tool="ripgrep", revision=RIPGREP)
        else:
            pkg = packages[i]
            if pkg["source"] != REGISTRY:
                row.update(status="unsupported")
                continue
            prefix = f"{pkg['name']}-{pkg['version']}"
            path = args.cache / f"{prefix}.crate"
            checksum = pkg.get("checksum")
        result, hit = analyze(args, exe, policy, path, prefix, checksum, budget, i)
        row.update(result)
        hits += int(hit)
        if result["status"] == "budget":
            break
    end = start + len(results)
    interrupted = bool(results and results[-1]["status"] == "budget")
    # A partial target must be retried. Never emit a cursor that loops in place.
    stop = end - int(interrupted)
    failures += sum(row["status"] not in ("scanned", "budget") for row in results)
    return {
        "lock": lock_id,
        "start": start,
        "failed": failures,
        "cache_hits": hits,
        "next": cursor(selection, stop, failures) if start < stop < len(targets) else None,
        "binary": binary,
        "targets": results,
        "omitted": len(targets) - end,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock", type=Path, default=ROOT / "Cargo.lock")
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    parser.add_argument(
        "--cache", type=Path, default=cargo / "registry/cache/index.crates.io-1949cf8c6b5b557f"
    )
    parser.add_argument(
        "--exe",
        type=Path,
        default=ROOT / "target/debug" / ("lintpile.exe" if os.name == "nt" else "lintpile"),
    )
    parser.add_argument("--resume", help="Continue with the previous JSON next token")
    output = parser.add_mutually_exclusive_group()
    output.add_argument(
        "--results", type=Path, help="Trusted local directory for reusable summaries"
    )
    output.add_argument("--reports", type=Path, help="New directory for private raw JSON reports")
    parser.add_argument("--depth", type=int, default=1)
    parser.add_argument("--limit", type=int, default=64)
    parser.add_argument("--seconds", type=int, default=120)
    parser.add_argument(
        "--ripgrep", type=Path, help="Also check the pinned local ripgrep source archive"
    )
    args = parser.parse_args()
    if min(args.depth, args.limit, args.seconds) < 1:
        parser.error("expected positive limits")
    try:
        result = run(args)
    except (OSError, ValueError, KeyError, TypeError, RecursionError, OverflowError):
        parser.exit(2, "Invalid upstream inputs, continuation, scanner or tool pin.\n")
    print(json.dumps(result, sort_keys=True))
    if (
        not result["targets"]
        or result["failed"]
        or result["omitted"]
        or any(row["status"] != "scanned" for row in result["targets"])
    ):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
