import unittest
from gate import failures


class Gate(unittest.TestCase):
    def test_skips(self):
        jobs = {"changes": {"result": "success", "outputs": {"web_app": "false"}},
                "web-app": {"result": "skipped"}}
        self.assertEqual(failures(jobs, False), [])
        self.assertTrue(failures(jobs, True))
        for result in ("failure", "cancelled"):
            jobs["web-app"]["result"] = result
            self.assertTrue(failures(jobs, False))
        jobs["web-app"]["result"] = "skipped"
        for outputs in ({}, {"web_app": "true"}):
            jobs["changes"]["outputs"] = outputs
            self.assertTrue(failures(jobs, False))
