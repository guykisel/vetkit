"""Run against an empty, disposable loopback P4 server with standalone binaries."""

import json
import os
import socket
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/p4-lab/bin"
EXT = ".exe" if os.name == "nt" else ""
LINTPILE = ROOT / "target/debug" / ("lintpile" + EXT)


def exercise(tmp):
    work = tmp / "work"
    server = tmp / "server"
    work.mkdir()
    server.mkdir()
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = f"127.0.0.1:{sock.getsockname()[1]}"
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("P4")}
    env.pop("PWD", None)
    env.update(
        PATH=str(BIN) + os.pathsep + env["PATH"],
        P4PORT=port,
        P4USER="lintpile",
        P4CLIENT="fixture",
        P4CONFIG=".fixture-p4",
        P4ENVIRO=str(tmp / "env"),
        P4TICKETS=str(tmp / "tickets"),
        P4TRUST=str(tmp / "trust"),
    )

    def p4(*args, data=None):
        result = subprocess.run(
            [BIN / ("p4" + EXT), "-p", port, *args],
            env=env,
            cwd=work,
            input=data,
            capture_output=True,
            text=True,
            timeout=15,
        )
        if result.returncode:
            raise RuntimeError((args, result.stdout, result.stderr))
        return result.stdout

    proc = subprocess.Popen(
        [BIN / ("p4d" + EXT), "-r", server, "-p", port, "-L", "log"],
        cwd=server,
        env=env,
        stdout=subprocess.DEVNULL,
    )
    try:
        for _ in range(100):
            if proc.poll() is not None:
                raise RuntimeError((server / "log").read_text()[-500:])
            try:
                info = p4("-ztag", "info")
                break
            except RuntimeError:
                time.sleep(0.05)
        else:
            raise RuntimeError("Local p4d did not start")
        if f"... serverRoot {server}" not in info or proc.poll() is not None:
            raise RuntimeError("Could not verify disposable server root")
        p4(
            "client",
            "-i",
            data=f"Client: fixture\nRoot: {work}\nView:\n\t//depot/... //fixture/...\n",
        )
        (work / "lintpile.toml").write_text(
            '[workspace]\nvcs="perforce"\ncache_dir=".cache"\nexclude=["excluded.py"]\n[policy]\nfail_on_categories=[]\n',
            newline="\n",
        )
        (work / "base.py").write_text("breakpoint()\n", newline="\n")
        p4("add", "base.py")
        p4("submit", "-d", "base")
        name = "new asset.py"
        (work / name).write_text("breakpoint()\n", newline="\n")
        p4("add", name)

        def check(expected, *args):
            result = subprocess.run(
                [LINTPILE, "check", "--no-cache", "--format", "json", *args],
                cwd=work,
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            if result.returncode != int(bool(expected)):
                raise RuntimeError((args, result.returncode, result.stdout, result.stderr))
            report = json.loads(result.stdout)
            actual = [(d["location"]["path"], d["rule_id"]) for d in report["diagnostics"]]
            if actual != [(path, "smells/python-breakpoint") for path in expected]:
                raise RuntimeError((args, expected, actual))
            if expected:
                direct = subprocess.run(
                    [LINTPILE, "check", "--vcs", "none", "--format", "json", *reversed(expected)],
                    cwd=work,
                    env={**env, "RAYON_NUM_THREADS": "1"},
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                other = json.loads(direct.stdout)
                if (
                    direct.returncode != result.returncode
                    or other["diagnostics"] != report["diagnostics"]
                ):
                    raise RuntimeError(("different results for equivalent filesystem inputs", args))
                for field in ("source_coverage", "enforcement"):
                    if other["metrics"][field] != report["metrics"][field]:
                        raise RuntimeError((field, args))
            print("PASS", *args, actual)

        check([name], "--changed")
        check([name], "--staged")
        p4("submit", "-d", "add asset")
        check([], "--changed")
        check([name], "--since", "1")
        check([], "--since", "2")
        p4("edit", "base.py")
        (work / "base.py").write_text("# edited\nbreakpoint()\n", newline="\n")
        check(["base.py"], "--changed")
        p4("submit", "-d", "edit base")
        check(["base.py", name], "--since", "@1")
        check(["base.py"], "--since", "2")
        p4("edit", "base.py")
        p4("change", "-i", data="Change: new\nDescription:\n\tprobe\nFiles:\n\t//depot/base.py\n")
        p4("edit", name)
        check([name], "--changelist", "default")
        check(["base.py"], "--changelist", "4")
        p4("shelve", "-c", "4")
        (work / "base.py").write_text("pass\n", newline="\n")
        check([], "--changelist", "4")
        (work / "base.py").write_text("breakpoint()\n", newline="\n")
        p4("move", "-c", "4", "base.py", "moved asset.py")
        check(["moved asset.py"], "--changelist", "4")
        p4("revert", "-c", "4", "...")
        check([], "--changelist", "4")
        p4("delete", "-c", "4", "base.py")
        check([], "--changelist", "4")
        (work / "added.py").write_text("breakpoint()\n", newline="\n")
        p4("add", "-c", "4", "added.py")
        (work / "excluded.py").write_text("breakpoint()\n", newline="\n")
        p4("add", "-c", "4", "excluded.py")
        check(["added.py"], "--changelist", "4")
        p4("client", "-i", data=f"Client: other\nRoot: {work}\nView:\n\t//depot/... //other/...\n")
        p4("-c", "other", "change", "-i", data="Change: new\nDescription:\n\tforeign\n")
        (work / "added.py").unlink()
        for cl, reason in [
            ("4", "missing mapped"),
            ("3", "expected pending"),
            ("5", "expected pending"),
            ("99", "expected pending"),
        ]:
            failed = subprocess.run(
                [LINTPILE, "check", "--changelist", cl],
                cwd=work,
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            if failed.returncode != 2 or reason not in failed.stderr:
                raise RuntimeError((cl, failed.returncode, failed.stderr))
        p4("admin", "stop")
        proc.wait(timeout=10)
    finally:
        if proc.poll() is None:
            proc.terminate()
        proc.wait(timeout=10)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        exercise(Path(directory))
