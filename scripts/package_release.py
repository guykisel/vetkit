"""Package and exercise a native Lintpile release with no third-party Python modules."""

import argparse
import json
import re
import shutil
import stat
import subprocess
import tarfile
import tempfile
import time
import tomllib
import zipfile
from contextlib import ExitStack
from pathlib import Path


def output(*args, cwd=None):
    return subprocess.check_output(args, cwd=cwd, encoding="utf-8").strip()


def release_tag(version, tag):
    base = f"v{version}"
    if not re.fullmatch(r"v\d+\.\d+\.\d+", base):
        raise ValueError(f"Expected a stable Cargo version, got {version}")
    if tag and not re.fullmatch(re.escape(base) + r"(-rc\.[1-9]\d*)?", tag):
        raise ValueError(f"Expected {base} or {base}-rc.N, got {tag}")
    return tag or base


def license_texts(package, supplements):
    directory = Path(package["manifest_path"]).parent
    files = sorted(
        p
        for p in directory.iterdir()
        if p.is_file()
        and p.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "UNLICENSE", "NOTICE"))
    )
    texts = [p.name + "\n" + p.read_text(encoding="utf-8").strip() for p in files]
    if any(not path.name.upper().startswith("NOTICE") for path in files):
        return "\n\n".join(texts)
    name = package["name"]
    # The three ast-grep crates share one upstream license and revision.
    key = "ast-grep-core" if name in ("ast-grep-config", "ast-grep-language") else name
    entry = supplements.get((key, package["version"]))
    if not entry:
        raise ValueError(f"Review missing license for {name} {package['version']}")
    revision = json.loads((directory / ".cargo_vcs_info.json").read_bytes())["git"]["sha1"]
    if f"/{revision}/" not in entry["url"]:
        raise ValueError(f"Review changed source revision for {name}")
    texts.append(entry["url"] + "\n" + entry["text"])
    return "\n\n".join(texts)


def inventory(target, compiler):
    """Use Cargo's active normal dependency graph, excluding test and build tooling."""
    metadata = json.loads(
        output(
            "cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target
        )
    )
    packages = {(p["name"], p["version"]): p for p in metadata["packages"]}
    supplements = {
        (p["name"], p["version"]): p
        for p in json.loads(Path("scripts/release-licenses.json").read_bytes())
    }
    tree = output(
        "cargo",
        "tree",
        "--locked",
        "-p",
        "lintpile-cli",
        "--target",
        target,
        "--prefix",
        "depth",
        "--edges",
        "normal,no-proc-macro",
        "--format",
        "|{p}",
    )
    components, edges, texts = {}, {}, {}
    stack = []
    for line in tree.splitlines():
        depth, item = line.split("|", 1)
        name, version = item.split()[:2]
        version = version.removeprefix("v")
        package = packages[name, version]
        ref = f"pkg:cargo/{name}@{version}"
        stack[int(depth) :] = [ref]
        if len(stack) > 1:
            edges[stack[-2]].add(ref)
        if ref in components:
            continue
        edges[ref] = set()
        components[ref] = {
            "type": "application" if name == "lintpile-cli" else "library",
            "bom-ref": ref,
            "purl": ref,
            "name": name,
            "version": version,
            "licenses": [{"expression": package["license"].replace("/", " OR ")}],
        }
        if package["source"]:
            text = license_texts(package, supplements)
            texts.setdefault(text, []).append(f"{name} {version} ({package['license']})")
    root = components.pop(next(iter(components)))
    bom = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "component": root,
            "properties": [
                {"name": "lintpile:target", "value": target},
                {"name": "lintpile:compiler", "value": compiler},
            ],
        },
        "components": list(components.values()),
        "dependencies": [{"ref": ref, "dependsOn": sorted(deps)} for ref, deps in edges.items()],
    }
    notices = "\n\n".join("\n".join(names) + "\n\n" + text for text, names in texts.items())
    return bom, notices


def publish(archive, sidecars, dist):
    # Keep the archive at its previous name until the last replace. Roll back
    # metadata on ordinary errors; this isn't a multi-file crash transaction.
    with ExitStack() as rollback:
        for source in sidecars:
            dest = dist / source.name
            if dest.is_symlink():
                raise ValueError(f"Refusing to replace release metadata symlink: {dest}")
            if dest.exists():
                backup = source.with_suffix(".bak")
                shutil.copy2(dest, backup)
                source.replace(dest)
                rollback.callback(backup.replace, dest)
            else:
                source.replace(dest)
                rollback.callback(dest.unlink)
        archive.replace(dist / archive.name)
        rollback.pop_all()


def verify_payload(members, base, binary):
    # This contract must not be derived from the staging directory. Keep duplicates visible.
    files = (
        binary,
        "LICENSE-MIT",
        "LICENSE-APACHE",
        "README.md",
        "lintpile.config.schema.json",
        "lintpile.example.toml",
        "THIRD-PARTY-NOTICES.txt",
    )
    expected = [(base, stat.S_IFDIR)] + [(f"{base}/{name}", stat.S_IFREG) for name in files]
    if sorted(members) != sorted(expected):
        raise ValueError("Release payload does not match the approved files and directory")


def zip_members(archive):
    for entry in archive.infolist():
        kind = stat.S_IFMT(entry.external_attr >> 16)
        if entry.is_dir() != (kind == stat.S_IFDIR) or entry.orig_filename != entry.filename:
            raise ValueError("Invalid ZIP payload entry")
        yield entry.filename.removesuffix("/"), kind


def package(tag, dist):
    version = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"][
        "version"
    ]
    tag = release_tag(version, tag)
    compiler = output("rustc", "-vV")
    target = next(line.split()[1] for line in compiler.splitlines() if line.startswith("host: "))
    base = f"lintpile-{tag}-{target}"
    binary = "lintpile.exe" if "windows" in target else "lintpile"
    bom, notices = inventory(target, compiler)
    dist.mkdir(parents=True, exist_ok=True)
    # Keep the smoke workspace independent of the checkout, but prepare the
    # deliverables on the destination filesystem for same-volume replacement.
    with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory(dir=dist) as pending:
        out = Path(pending)
        stage = Path(tmp) / base
        stage.mkdir()
        shutil.copy2(Path("target/release") / binary, stage)
        for path in [
            "LICENSE-MIT",
            "LICENSE-APACHE",
            "schemas/lintpile.config.schema.json",
            "docs/release/README.md",
        ]:
            shutil.copy2(path, stage)
        example = Path("docs/release/lintpile.example.toml").read_text(encoding="utf-8")
        (stage / "lintpile.example.toml").write_text(
            example.replace("../../schemas/", "./"), encoding="utf-8", newline="\n"
        )
        (stage / "THIRD-PARTY-NOTICES.txt").write_text(
            notices + "\n", encoding="utf-8", newline="\n"
        )
        windows = "windows" in target
        if windows:
            # ZIP stores local calendar fields, not the UTC year of the mtime.
            for member in (stage, *stage.iterdir()):
                try:
                    year = time.localtime(member.stat().st_mtime).tm_year
                except (ValueError, OverflowError, OSError) as exc:
                    raise ValueError(f"{member.name}: cannot determine ZIP timestamp") from exc
                if not 1980 <= year <= 2107:
                    raise ValueError(
                        f"{member.name}: local year {year} outside ZIP range 1980-2107"
                    )
        archive = shutil.make_archive(
            str(out / base), "zip" if windows else "gztar", root_dir=tmp, base_dir=base
        )
        test = Path(tmp) / "smoke"
        if archive.endswith(".zip"):
            with zipfile.ZipFile(archive) as z:
                verify_payload(zip_members(z), base, binary)
                z.extractall(test)
        else:
            with tarfile.open(archive) as tar:
                members = (
                    (m.name, stat.S_IFDIR if m.isdir() else stat.S_IFREG if m.isfile() else 0)
                    for m in tar
                )
                verify_payload(members, base, binary)
                tar.extractall(test, filter="data")
        work = test / base
        exe = work / binary
        shutil.copy2(work / "lintpile.example.toml", work / "lintpile.toml")
        rules = json.loads(output(exe, "rules", "--format", "json", cwd=work))
        if not any(r["id"] == "smells/python-empty-except" for r in rules):
            raise ValueError("Missing embedded Python rule")
        fixture = work / "example.txt"
        fixture.write_bytes(b"hello")
        output(exe, "fix", "--dry-run", "example.txt", cwd=work)
        if fixture.read_bytes() != b"hello":
            raise ValueError("Dry run modified the fixture")
        fixture.write_bytes(b"hello\n")
        output(exe, "check", "--no-cache", "example.txt", cwd=work)
        inventory_path = out / f"{base}.cdx.json"
        write_json(inventory_path, bom)
        sidecars = [inventory_path]
        if target == "x86_64-unknown-linux-gnu":
            catalog = out / f"lintpile-{tag}-rules.json"
            write_json(catalog, rules)
            sidecars.append(catalog)
        publish(Path(archive), sidecars, dist)
        print(
            f"{dist / Path(archive).name}: {len(rules)} rules, {len(bom['components'])} dependencies"
        )


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8", newline="\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag")
    parser.add_argument("--dist", type=Path, default=Path("target/dist"))
    args = parser.parse_args()
    package(args.tag, args.dist)
