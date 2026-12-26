"""Project on-disk UE Asset Registry redirectors without loading or fixing assets."""

import importlib
import json
import os
from pathlib import Path
from typing import Any


def destination(value: str | None) -> dict | None:
    # UObjectRedirector emits the literal None for a null destination. A
    # missing registry tag is different and must not become a dangling edge.
    if value == "None":
        return None
    if not value or value.count("'") != 2 or not value.endswith("'"):
        raise ValueError("Missing or unsupported DestinationObject tag")
    kind, path = value[:-1].split("'")
    return {"path": path, "class": kind}


def absent(ue: Any, package: str) -> bool:
    # Only test loose packages in an engine-resolved mount. Do not mistake
    # an unindexed object (e.g. a class default object) for a missing package.
    if (
        not package.startswith("/")
        or any(x in ("", ".", "..") for x in package[1:].split("/"))
        or len(package.split("/")) < 3
        or "\\" in package
    ):
        return False
    filename = ue.PackageTools.package_name_to_filename(package, ".uasset")
    if not filename:
        return False
    path = Path(ue.Paths.convert_relative_path_to_full(filename))
    # A resolvable mount name with unavailable content is not a verified miss.
    if not path.parents[package.count("/") - 2].is_dir():
        return False
    for suffix in (".uasset", ".umap", ".utxt", ".utxtmap"):
        try:
            path.with_suffix(suffix).stat()
        except FileNotFoundError:
            continue
        return False
    return True


def mounted(path: str, mounts: set[str]) -> bool:
    return path.startswith("/") and path.split("/", 2)[1].lower() in mounts


def snapshot(ue: Any, plan: dict, revision: str) -> dict:
    registry = ue.AssetRegistryHelpers.get_asset_registry()
    registry.search_all_assets(True)
    registry.wait_for_completion()
    mounts = {name.lower() for name in plan["mounts"]}
    redirects: list[dict[str, Any]] = []
    targets = set()
    packages = {}
    for asset in registry.get_all_assets(True):
        if not asset.is_redirector() or not mounted(str(asset.package_name), mounts):
            continue
        _, path = asset.get_full_name().split(" ", 1)
        target = destination(asset.get_tag_value("DestinationObject"))
        redirects.append({"path": path, "destination": target})
        if target and mounted(target["path"], mounts):
            targets.add(target["path"].lower())
            package = target["path"].split(".", 1)[0]
            packages[package.lower()] = package
    objects = []
    missing = []
    for package in sorted(packages.values()):
        rows = registry.get_assets_by_package_name(package, True)
        if not rows and absent(ue, package):
            missing.append(package)
        for row in rows:
            kind, path = row.get_full_name().split(" ", 1)
            if not row.is_redirector() and path.lower() in targets:
                objects.append({"path": path, "class": kind})
    return {
        "version": 1,
        "engine": ue.SystemLibrary.get_engine_version(),
        "revision": revision,
        "plan": plan,
        "redirectors": sorted(redirects, key=lambda r: r["path"]),
        "objects": sorted(objects, key=lambda r: r["path"]),
        "missing_packages": missing,
    }


def main() -> None:
    plan = json.loads(Path(os.environ["LINTPILE_REDIRECT_PLAN"]).read_text(encoding="utf-8"))
    dest = Path(os.environ["LINTPILE_REDIRECT_OUTPUT"])
    if not dest.name.endswith(".unreal-redirectors.json"):
        raise ValueError("Use a new *.unreal-redirectors.json file")
    result = snapshot(
        importlib.import_module("unreal"), plan, os.environ["LINTPILE_REDIRECT_REVISION"]
    )
    with dest.open("x", encoding="utf-8", newline="\n") as stream:
        json.dump(result, stream, indent=2, ensure_ascii=False)
        stream.write("\n")


if __name__ == "__main__":
    main()
