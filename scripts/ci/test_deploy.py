import json
from pathlib import Path
import unittest
from unittest.mock import patch

import deploy


class StaticDeployment(unittest.TestCase):
    def upload(self, command, *, check, env):
        self.assertEqual(command[5:7], ["versions", "upload"])
        self.assertTrue(check)
        Path(env["WRANGLER_OUTPUT_FILE_PATH"]).write_text(
            json.dumps({"type": "wrangler-session"}) + "\n" + json.dumps(self.record)
        )

    def setUp(self):
        self.record = {"type": "version-upload", "worker_name": "killjoy-web-app",
                       "version_id": "9385854c-3f23-4dcd-8176-66f3665fae03"}

    def test_promote_only_uploaded_version(self):
        with patch("deploy.subprocess.run") as run:
            run.side_effect = lambda *args, **kw: self.upload(*args, **kw) if "env" in kw else None
            version = deploy.publish_assets("web-app", "web/wrangler.app.jsonc", "sha")
            self.assertEqual(version, self.record["version_id"])
            run.assert_called_with(["pnpm", "--dir", "relay", "exec", "wrangler", "versions",
                                    "deploy", version + "@100%", "--yes", "--config",
                                    "../web/wrangler.app.jsonc", "--message", "sha"], check=True)

    def test_wrong_worker_or_missing_version_stops_before_promotion(self):
        for worker, version in [("site", self.record["version_id"]), ("web-app", None)]:
            self.record["version_id"] = version
            with patch("deploy.subprocess.run", side_effect=self.upload) as run:
                with self.assertRaises(ValueError):
                    deploy.publish_assets(worker, "web/wrangler.app.jsonc", "sha")
                self.assertEqual(run.call_count, 1)
