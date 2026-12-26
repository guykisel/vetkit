"""Emit a build trial for a synthetic Cargo cooker. Never build a supplied project."""

import argparse
import hashlib
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

SCRIPT = r"""
use std::{env, fs, path::PathBuf, process::Command};
fn main() {
    let tool = env::var("TRIAL_TOOL").unwrap();
    println!("cargo::rerun-if-env-changed=TRIAL_TOOL");
    // WATCH
    let profile = env::var("TRIAL_PROFILE").unwrap();
    let result = Command::new(tool).arg(profile).output().unwrap();
    assert!(result.status.success());
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(dir.join("asset"), result.stdout).unwrap();
    // Count actual invocations, not replays of build-script-executed messages.
    let marker = PathBuf::from("../runs");
    let id = fs::read_to_string(&marker).unwrap_or_default() + "x";
    fs::write(&marker, &id).unwrap();
    fs::write(dir.join("producer"), id).unwrap();
}
"""


def trial(root: Path, factor: str, tracked: bool):
    game = root / "game"
    (game / "src").mkdir(parents=True)
    tool = root / ("cook.exe" if os.name == "nt" else "cook")
    env = dict(os.environ, CARGO_INCREMENTAL="0", TRIAL_TOOL=str(tool), TRIAL_PROFILE="A")
    watch = {"tool": "rerun-if-changed={tool}", "profile": "rerun-if-env-changed=TRIAL_PROFILE"}
    script = SCRIPT.replace("// WATCH", f'println!("cargo::{watch[factor]}");' if tracked else "")
    (game / "build.rs").write_text(script, encoding="utf-8")
    (game / "Cargo.toml").write_text(
        '[package]\nname="game"\nversion="0.1.0"\nedition="2021"\n[workspace]\n', encoding="utf-8"
    )
    (game / "src/lib.rs").write_text(
        'pub const ASSET: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/asset"));\n',
        encoding="utf-8",
    )

    def run(*args: str) -> bytes:
        return subprocess.check_output(args, cwd=game, env=env, timeout=90)

    def install(variant: str):
        source = root / "cook.rs"
        source.write_text(
            "fn main(){let arg = std::env::args().nth(1).unwrap();"
            'if arg == "--version" { print!("cook 1"); } else { print!("' + variant + '{arg}"); }}',
            encoding="utf-8",
        )
        run("rustc", str(source), "-o", str(tool))
        if run(str(tool), "--version") != b"cook 1":
            raise ValueError("unexpected cooker version")

    def build(target: str):
        messages = run(
            "cargo",
            "build",
            "--frozen",
            "--message-format=json",
            "--target-dir",
            str(root / target),
        )
        (out,) = (
            Path(row["out_dir"])
            for row in map(json.loads, messages.splitlines())
            if row["reason"] == "build-script-executed"
        )
        if not out.resolve().is_relative_to((root / target).resolve()):
            raise ValueError("expected an isolated build directory")
        return {
            "context": "fixture",
            "input": hashlib.sha256(tool.read_bytes()).hexdigest()
            if factor == "tool"
            else env["TRIAL_PROFILE"],
            "producer": (out / "producer").read_text(encoding="utf-8"),
            "output": hashlib.sha256((out / "asset").read_bytes()).hexdigest(),
        }

    run("cargo", "generate-lockfile", "--offline")
    install("A")
    seed = build("warm")
    if build("warm") != seed:
        raise ValueError("no-op build changed")
    if factor == "tool":
        time.sleep(1.1)  # Separate tool replacement from the seed on coarse clocks.
        install("B")
    else:
        env["TRIAL_PROFILE"] = "B"
    warm = build("warm")
    return {
        "version": 1,
        "complete": True,
        "factor": factor,
        "decision": {"kind": "skipped" if warm["producer"] == seed["producer"] else "executed"},
        "seed": seed,
        "warm": warm,
        "clean": build("clean"),
        "repeat": build("repeat"),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("factor", choices=["tool", "profile"])
    parser.add_argument("--tracked", action="store_true", help="declare the changed input to Cargo")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        print(json.dumps(trial(Path(temp), args.factor, args.tracked), indent=2))
