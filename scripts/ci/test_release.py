import json
from pathlib import Path
import tarfile
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from zipfile import ZipFile

import release


class Release(unittest.TestCase):
    def test_bump_both(self):
        with TemporaryDirectory(dir=".") as tmp:
            gradle, package = Path(tmp, "gradle"), Path(tmp, "package.json")
            gradle.write_text('versionCode = 8\nversionName = "0.2.9"')
            package.write_text('{"version":"1.2.19"}')
            with patch.multiple(release, GRADLE=gradle, PACKAGE=package):
                release.bump(["android", "extension"])
                self.assertEqual(release.versions(), {"code": 9, "android": "0.2.10", "extension": "1.2.20"})

    def test_reject_mislabelled_store_package(self):
        with TemporaryDirectory(dir=".") as tmp, patch.object(release, "gh"):
            path = Path(tmp)
            for name in ["chromium-1", "chromium-1-unpacked", "firefox-1"]:
                with ZipFile(path / f"killjoy-{name}.zip", "w") as archive:
                    data = {"version": "1"}
                    if "unpacked" in name:
                        data["key"] = "pinned"
                    archive.writestr("manifest.json", json.dumps(data))
            native = path / "killjoy-native-linux-x86_64-1.tar.gz"
            binary = path / "binary"
            binary.write_bytes(b"executable")
            binary.chmod(0o755)
            with tarfile.open(native, "w:gz") as archive:
                archive.add(binary, arcname="killjoy")
            with self.assertRaises(ValueError):
                release.extension(path, "run", "1")
            with tarfile.open(native, "w:gz") as archive:
                for name in ("killjoy", "killjoyd"):
                    archive.add(binary, arcname=name)
            assets = release.extension(path, "run", "1")
            self.assertEqual(len(assets), 4)
            self.assertIn(native, assets)
            with ZipFile(path / "killjoy-chromium-1.zip", "w") as archive:
                archive.writestr("manifest.json", '{"version":"1","key":"pinned"}')
            with self.assertRaises(ValueError):
                release.extension(path, "run", "1")

    def test_draft_is_immutable(self):
        with TemporaryDirectory(dir=".") as tmp:
            path = Path(tmp, "app.apk")
            path.write_bytes(b"verified")
            existing = {"isDraft": True, "targetCommitish": "sha", "isPrerelease": True,
                        "assets": [{"name": path.name, "digest": release.digest(path)}]}
            listed = '[{"tagName":"android-v1"}]'
            with patch.object(release, "gh", side_effect=[listed, json.dumps(existing), json.dumps(existing)]):
                self.assertEqual(release.draft("android-v1", "sha", [path], "notes"), existing)
            path.write_bytes(b"changed")
            with patch.object(release, "gh", side_effect=[listed, json.dumps(existing)]):
                with self.assertRaises(ValueError):
                    release.draft("android-v1", "sha", [path], "notes")
