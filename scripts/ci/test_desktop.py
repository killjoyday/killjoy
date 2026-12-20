from contextlib import chdir
import base64
import hashlib
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import deploy
import release


class DesktopBeta(unittest.TestCase):
    def test_publish_and_serve_the_same_four_installers(self):
        names = ["Killjoy-Setup-x64.exe", "Killjoy-x64.AppImage", "killjoy-amd64.deb", "killjoy-x86_64.rpm"]
        version = json.loads(Path("desktop/package.json").read_text())["version"]
        tag = "desktop-v" + version
        published = {}

        def gh(*args):
            if args[:2] == ("release", "list"):
                return "[]"
            if args[:2] == ("run", "download"):
                self.assertEqual(args[2], "installers")
                for name in names[:1] if args[4] == "desktop-Windows" else names[1:]:
                    Path(args[6], name).write_bytes(name.encode())
                return
            if args[0] == "api":
                return "commit"
            self.fail(args)

        def draft(actual, sha, files, notes):
            self.assertEqual(actual, tag)
            published.update({p.name: p.read_bytes() for p in files})
            return {"isDraft": False}

        with TemporaryDirectory(dir=".") as tmp, patch.dict(os.environ, GITHUB_SHA="commit",
                GITHUB_RUN_ID="installers", CI_RUN="full", NOTES="beta"), patch.object(release, "gh", gh), \
                patch.object(release, "draft", draft), patch.object(release, "versions", return_value={}):
            public = Path(tmp).resolve()
            (public / "desktop").mkdir()
            (public / "desktop/package.json").write_text(json.dumps({"version": version}))
            with chdir(public):
                release.promote("desktop")
            assets = [{"name": n, "digest": "sha256:" + hashlib.sha256(b).hexdigest()} for n, b in published.items()]
            beta = dict(tag_name=tag, draft=False, assets=assets)
            with patch("deploy.subprocess.check_output", return_value=published["release.json"]):
                self.assertFalse(deploy.desktop_downloads([dict(beta, draft=True)], public))
                self.assertTrue(deploy.desktop_downloads([dict(beta, draft=True, tag_name="desktop-v99.0.0"), beta], public))
                assets.pop(0)
                with self.assertRaises(ValueError):
                    deploy.desktop_downloads([beta], public)
            redirects = (public / "_redirects").read_text().splitlines()
            self.assertEqual(len(redirects), 4)
            base = f"https://github.com/killjoyday/killjoy/releases/download/{tag}/"
            for target, name in zip(["windows", "linux", "deb", "rpm"], names):
                self.assertIn(f"/download/{target} {base}{name} 302", redirects)
                for path in ("README.md", "site/public/index.html", "docs/desktop.md"):
                    self.assertIn("/download/" + target, Path(path).read_text())
            for channel, group in [("latest", names[:1]), ("latest-linux", names[1:])]:
                feed = json.loads((public / "desktop" / (channel + ".yml")).read_text())
                self.assertEqual(feed["version"], version)
                self.assertEqual([f["url"] for f in feed["files"]], [base + n for n in group])
                for name, item in zip(group, feed["files"]):
                    self.assertEqual(base64.b64decode(item["sha512"]), hashlib.sha512(published[name]).digest())
