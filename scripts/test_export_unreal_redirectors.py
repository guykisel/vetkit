"""Asset Registry controls without loading any objects or requiring Unreal."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock

from export_unreal_redirectors import absent, destination, snapshot


def row(path: str, target: str | None = None) -> Mock:
    asset = Mock()
    asset.package_name = path.split(".")[0]
    asset.get_full_name.return_value = f"/Script/Game.Item {path}"
    asset.is_redirector.return_value = target is not None
    asset.get_tag_value.return_value = f"/Script/Game.Item'{target}'"
    return asset


class RedirectTests(unittest.TestCase):
    def test_preserve_objects_not_imports_or_package_names(self):
        ue = Mock()
        registry = ue.AssetRegistryHelpers.get_asset_registry.return_value
        registry.get_all_assets.return_value = [
            row("/Game/Old.B", "/Pack/New.B"),
            row("/Game/Old.A", "/Pack/New.A"),
            row("/Game/Old.C", "/Engine/External.C"),
            row("/Game/Import.Import"),
            row("/Gameplay/Old.D", "/Game/Extra.D"),
        ]
        registry.get_assets_by_package_name.return_value = [
            row("/Pack/New.A"),
            row("/Pack/New.Other"),
        ]
        data = snapshot(ue, {"mounts": ["Game", "Pack"]}, "a")
        self.assertEqual(
            [r["path"] for r in data["redirectors"]], ["/Game/Old.A", "/Game/Old.B", "/Game/Old.C"]
        )
        self.assertEqual(data["objects"], [{"path": "/Pack/New.A", "class": "/Script/Game.Item"}])
        self.assertEqual(data["missing_packages"], [])
        registry.get_assets_by_package_name.assert_called_once_with("/Pack/New", True)
        ue.PackageTools.package_name_to_filename.assert_not_called()

    def test_only_missing_loose_packages_on_resolved_mounts(self):
        ue = Mock()
        convert = ue.PackageTools.package_name_to_filename
        convert.return_value = ""
        self.assertFalse(absent(ue, "/Game/Folder/New"))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "Content"
            package = root / "Folder/New.uasset"
            convert.return_value = str(package)
            ue.Paths.convert_relative_path_to_full.side_effect = str
            self.assertFalse(absent(ue, "/Game/Folder/New"))
            root.mkdir()
            self.assertTrue(absent(ue, "/Game/Folder/New"))
            package.parent.mkdir()
            package.with_suffix(".umap").touch()
            self.assertFalse(absent(ue, "/Game/Folder/New"))
            self.assertFalse(absent(ue, "/Game/../Lost"))

    def test_null_is_not_missing_metadata(self):
        self.assertIsNone(destination("None"))
        for tag in (None, "", "item", "Class'path"):
            with self.assertRaises(ValueError):
                destination(tag)
