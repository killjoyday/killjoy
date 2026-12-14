import json
from pathlib import Path
import subprocess
import shutil
from tempfile import TemporaryDirectory
import unittest

import release


class Alpha(unittest.TestCase):
    def test_retry_and_mismatched_bundle(self):
        script = Path("scripts/publish-play.mjs").resolve()
        with TemporaryDirectory(dir=".") as tmp:
            bundle = Path(tmp, "play.aab")
            bundle.write_bytes(b"test bundle")
            for digest, success in [(release.digest(bundle)[7:], True), ("wrong", False)]:
                mock = """
                  globalThis.fetch = async (url, options) => {
                    const path = new URL(url).pathname;
                    if (options.method === "POST" && path.endsWith("/edits")) return Response.json({id:1});
                    if (options.method === "DELETE") return new Response(null, {status:204});
                    if (options.method !== "GET") throw Error("Unexpected mutation");
                    if (path.endsWith("/tracks/alpha")) return Response.json({
                      track:"alpha", releases:[{status:"completed",versionCodes:["5"]}]
                    });
                    if (path.endsWith("/bundles")) return Response.json({
                      bundles:[{versionCode:5,sha256:"DIGEST"}]
                    });
                    throw Error("Unexpected request");
                  };
                """.replace("DIGEST", digest)
                init = Path(tmp, "mock.mjs")
                init.write_text(mock)
                result = subprocess.run([shutil.which("node"), "--import", init.resolve().as_uri(), script],
                                        env={"ASSET": "play.aab", "NOTES": "test", "VERSION_CODE": "5"},
                                        cwd=tmp, capture_output=True, text=True)
                if success:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn("Already on Alpha", result.stdout)
                    self.assertEqual(json.loads(Path(tmp, "play.json").read_text())["track"], "alpha")
                else:
                    self.assertIn("different bytes", result.stderr)
