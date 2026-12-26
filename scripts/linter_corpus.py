"""Compare pinned analyzer checkouts and reviewed debugger call sites (see docs/linter-corpus.md)."""

import argparse
import ast
import hashlib
import json
import os
import subprocess
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory

from evaluate_corpus import evaluate, git, inventory, write
from scan_repo import checkout_path, repository, sync
from setup_corpus import CACHE

# The adapter is intentionally limited to these exact inputs, not arbitrary Markdown.
PYLINT = "tests/functional/f/forgotten_debug_statement.py"
RUFF = "crates/ruff_linter/resources/mdtest/flake8-debugger/debugger.md"
SAMPLES = {
    "pylint": (
        "pylint-dev/pylint",
        "efec6cf5d6ee23019d941037dbb4badfe042cb96",
        PYLINT,
        ">=3.11 (project minimum)",
    ),
    "ruff": (
        "astral-sh/ruff",
        "c43b2afd786a3169a2dae50238f41932bfa81474",
        RUFF,
        "py315 (fixture target)",
    ),
}


def groups(path, data):
    lines = data.decode("utf8").splitlines(keepends=True)
    if path == PYLINT:
        if (
            hashlib.sha256(data).hexdigest()
            != "d2aa9e72ed49c6687780e98140a3427763c0cae27308b8dc645c481a72548671"
        ):
            raise ValueError("Review Pylint fixture before changing pins")
        return {"module": dict(enumerate(lines, 1))}
    if (
        path != RUFF
        or hashlib.sha256(data).hexdigest()
        != "774ceffe3b768efa7e5d5c8b95c332f080ddf8f7b5a92bbd18f13b8d2e35ed1d"
    ):
        raise ValueError("Review Ruff mdtest grouping and labels before changing pins")
    return ruff_sections(lines)


def ruff_sections(lines):
    # Ruff concatenates code for the same file inside one section, including final LFs.
    # Only these reviewed Python fences; never TOML, prose or diagnostic snapshots.
    sections = {
        "calls": [(12, 14), (27, 31), (50, 56), (86, 93), (98, 102), (106, 109), (119, 123)],
        "hooks": [(130, 137), (155, 163)],
    }
    return {
        name: {n: lines[n - 1] for start, end in fences for n in range(start + 1, end)}
        for name, fences in sections.items()
    }


def sites(lines):
    """Map each standalone call in a reviewed group back to its source line and byte span."""
    numbers = list(lines)
    code = "".join(lines.values())
    offsets = [0]
    for line in lines.values():
        offsets.append(offsets[-1] + len(line.encode()))
    results: list[dict] = []
    for node in ast.walk(ast.parse(code)):
        if not isinstance(node, ast.Call):
            continue
        if node.end_lineno != node.lineno or node.end_col_offset is None:
            raise ValueError("Expected one-line call")
        index = node.lineno - 1
        line = numbers[index]
        label = lines[line].partition("#")[2].strip()
        if (
            label != "ok"
            and label not in ("[forgotten-debug-statement]", "snapshot: debugger")
            and "[debugger]" not in label
        ):
            raise ValueError(f"Unreviewed call label at {line}")
        results.append(
            {
                "line": line,
                "column": node.col_offset + 1,
                "end_column_exclusive": node.end_col_offset + 1,
                "callee": ast.unparse(node.func),
                "expected": label != "ok",
                "probe_span": {
                    "start": offsets[index] + node.col_offset,
                    "end": offsets[index] + node.end_col_offset,
                },
            }
        )
    return sorted(results, key=lambda site: site["line"])


def probe(binary, code, extension):
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        if any((d / "lintpile.toml").exists() for d in root.parents):
            raise ValueError("Temporary directory inherits workspace config")
        file = root / f"probe.{extension}"
        file.write_bytes(code.encode())
        env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "LINTPILE_"))}
        data = json.loads(
            subprocess.check_output(
                [binary, "check", "--shadow", "--no-cache", "--format", "json"],
                cwd=root,
                timeout=30,
                env=env,
            )
        )
        m = data["metrics"]
        if (
            m["files_scanned"] != 1
            or any(m["source_coverage"][k] for k in ("over_limit", "binary", "invalid_utf8"))
            or file.read_bytes() != code.encode()
        ):
            raise ValueError("Incomplete or modified probe")
        return data["diagnostics"]


def compare(rows, findings):
    # Consume one occurrence per annotated site. Keep shifted and duplicate hits visible.
    debugger_rules = {"smells/python-breakpoint", "smells/python-debugger-call"}
    remaining = [d for d in findings if d["rule_id"] in debugger_rules]
    for site in rows:
        hit = next((d for d in remaining if d["location"].get("span") == site["probe_span"]), None)
        site["observed"] = hit
        if hit is not None:
            remaining.remove(hit)
    return {"sites": rows, "unmatched": remaining}


def controls(binary):
    for language in ("js", "ts", "py"):
        if language == "py":
            code = "breakpoint()\ndef f(breakpoint):\n    breakpoint()\n"
            expected = [("smells/python-breakpoint", 1)]
        else:
            code = "debugger;\nconsole.log(1);\nfunction f(console) { console.log(1); }\n"
            expected = [(f"smells/{language}-debugger", 1), (f"smells/{language}-console-log", 2)]
        hits = probe(binary, code, language)
        actual = sorted((d["rule_id"], d["location"]["line_col"]["line"]) for d in hits)
        if actual != sorted(expected):
            raise ValueError(f"{language} control failed: {actual}")


def role(name, path):
    parts = Path(path.replace("\\", "/")).parts
    if not parts:
        return "workspace"
    if {"tests", "test", "fixtures", "snapshots", "mdtest"}.intersection(parts):
        return "test-like"
    if (name == "pylint" and parts[0] == "pylint") or (
        name == "ruff" and parts[0] == "crates" and "src" in parts
    ):
        return "implementation-like"
    return "other"


def run_sample(name, root, binary, dest):
    repo, revision, path, version = SAMPLES[name]
    status = evaluate(root, revision, dest, {"candidate": binary}, 600, 3)
    report = json.loads((dest / "candidate/uncached.json").read_bytes())
    counts = Counter(role(name, d["location"]["path"]) for d in report["diagnostics"])
    data = git(root, "cat-file", "blob", f"{revision}:{path}")
    if (root / path).read_bytes() != data:
        raise ValueError(f"Fixture differs from Git blob: {path}")
    results = {}
    for group, lines in groups(path, data).items():
        rows = sites(lines)
        results[group] = compare(rows, probe(binary, "".join(lines.values()), "py"))
    write(
        dest / "debugger.json",
        {
            "repo": repo,
            "revision": revision,
            "path": path,
            "python": version,
            "record_roles": dict(counts),
            "groups": results,
        },
    )
    rows = [r for item in results.values() for r in item["sites"]]
    print(
        name,
        dict(counts),
        "annotated calls:",
        dict(
            Counter(
                ("positive" if r["expected"] else "quiet")
                + ("/hit" if r["observed"] else "/silent")
                for r in rows
            )
        ),
        "unmatched:",
        sum(len(item["unmatched"]) for item in results.values()),
    )
    return status


def checkout(name, fetch):
    repo, revision, _, _ = SAMPLES[name]
    url = repository(repo)
    cache = CACHE.parent / "linters-v1" / revision
    root = checkout_path(cache, url)
    if root.is_symlink():
        raise ValueError(f"Refusing linked sample: {name}")
    if not root.exists() and fetch:
        root, _ = sync(cache, url, revision)
    if (
        not root.is_dir()
        or git(root, "config", "--get", "remote.origin.url").decode().strip() != url
    ):
        raise ValueError(
            f"Missing or unexpected checkout for {repo}; use --fetch for missing samples"
        )
    inventory(root, revision)
    return root.resolve()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument(
        "--fetch", action="store_true", help="Download missing pinned GitHub samples"
    )
    args = parser.parse_args()
    try:
        if any(k in os.environ for k in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE")):
            raise ValueError("Unset Git path overrides")
        binary = args.binary.resolve(strict=True)
        out = args.output.resolve()
        roots = {name: checkout(name, args.fetch) for name in SAMPLES}
        if any(out.is_relative_to(root) for root in roots.values()):
            raise ValueError("Output must be outside samples")
        out.mkdir(parents=True)
        controls(binary)
        return max(run_sample(name, root, binary, out / name) for name, root in roots.items())
    except (ValueError, OSError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    raise SystemExit(main())
