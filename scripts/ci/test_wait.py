import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest


class Dispatch(unittest.TestCase):
    def test_visibility_race_and_main_moving(self):
        script = Path("scripts/ci/wait-run.sh").resolve()
        with TemporaryDirectory(dir=".") as tmp:
            fake = Path(tmp, "gh")
            fake.write_text("""#!/bin/sh
echo "$*" >> calls
case "$1 $2 $3" in
  'run view 42')
    if ! test -e ready; then touch ready; exit 1; fi
    case "$*" in
      *conclusion*) echo "$RESULT" ;;
      *) echo expected ;;
    esac ;;
  'run watch 42')
    if ! test -e watching; then touch watching; exit 1; fi
    exit 0 ;;
  *) exit 2 ;;
esac
""")
            fake.chmod(0o755)
            env = {"PATH": str(fake.parent.resolve()) + ":" + os.environ["PATH"], "GITHUB_SHA": "expected"}
            subprocess.run(["bash", script, "42"], cwd=tmp, env=env, check=True)
            env["GITHUB_SHA"] = "different"
            changed = subprocess.run(["bash", script, "42"], cwd=tmp, env=env, capture_output=True, text=True)
            self.assertNotEqual(changed.returncode, 0)
            self.assertIn("main moved", changed.stderr)
            calls = Path(tmp, "calls").read_text()
            self.assertEqual(calls.count("run view 42 --json headSha"), 4)
            self.assertEqual(calls.count("run watch 42"), 2)

            # A real terminal result must stop the retry loop immediately.
            env.update(GITHUB_SHA="expected", RESULT="failure")
            Path(tmp, "watching").unlink()
            failed = subprocess.run(["bash", script, "42"], cwd=tmp, env=env, capture_output=True, text=True)
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("ended with failure", failed.stderr)
