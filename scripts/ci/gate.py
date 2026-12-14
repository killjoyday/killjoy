"""Accept only the skips explained by the path filters."""
import json
import os


def failures(jobs, full):
    outputs = jobs["changes"]["outputs"]
    bad = []
    for name, job in jobs.items():
        key = {"windows": "rust", "web-app": "web_app", "sdk-ts": "sdk_ts"}.get(name, name)
        if job["result"] == "success":
            continue
        if not full and job["result"] == "skipped" and outputs.get(key) == "false":
            continue
        bad.append(f"{name}: {job['result']}")
    return bad


if __name__ == "__main__":
    errors = failures(json.loads(os.environ["JOBS"]), os.environ["GITHUB_EVENT_NAME"] in ("workflow_dispatch", "schedule"))
    if errors:
        raise SystemExit("\n".join(errors))
