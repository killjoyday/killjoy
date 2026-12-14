"""Collect live store, hosting and release evidence without deploying anything."""
import json
import os
from pathlib import Path
from urllib.error import HTTPError
import re

from deploy import targets, probe_url
from release import gh


def latest(product):
    result = next(r for r in releases if r["tagName"].startswith(product + "-v") and not r["isDraft"])
    tag = result["tagName"]
    result["commit"] = gh("api", "repos/{owner}/{repo}/commits/" + tag, "--jq", ".sha")
    return result


def probe(target, host):
    try:
        try:
            body = probe_url("https://" + host)
        except HTTPError as error:
            if target != "site" or error.code != 404:
                raise
            body = b""
        if target in ("site", "dashboard"):
            match = re.match(rb"commit: ([a-f0-9]{40})\n", body)
            if match:
                return match[1].decode()
            if target == "site":
                tags = re.findall(rb"releases/tag/((?:android|extension)-v[0-9.]+)", probe_url("https://killjoy.day/"))
                if tags:
                    return "Links to " + ", ".join(tag.decode() for tag in tags)
            return "no build manifest"
        return "responding" if json.loads(body) else "empty response"
    except (OSError, ValueError) as error:
        return str(error)


releases = json.loads(gh("release", "list", "--limit", "100", "--json", "tagName,isDraft,publishedAt"))
report = {key: latest(key) for key in ("android", "extension")}
for store in ("play", "chrome"):
    path = Path("reports", store + ".json")
    report[store] = {"job": os.environ[store.upper()], "state": json.loads(path.read_text()) if path.exists() else None}

for target, (_, host) in targets.items():
    state = {"live": probe(target, host)}
    artifact = "deployment-" + target
    records = json.loads(gh("api", "repos/{owner}/{repo}/actions/artifacts?name=" + artifact))["artifacts"]
    for entry in records:
        if not entry["expired"] and entry["workflow_run"]["head_branch"] == "main":
            run = str(entry["workflow_run"]["id"])
            gh("run", "download", run, "-n", artifact, "-D", "reports")
            state["lastDeployment"] = json.loads(Path("reports", target + ".json").read_text())
            break
    report[target] = state

for workflow in ("release", "deploy"):
    runs = json.loads(gh("run", "list", "-w", workflow + ".yml", "-b", "main", "-L", "50",
                         "--json", "status,conclusion,url,headSha,createdAt"))
    report[workflow + "Runs"] = [r for r in runs if r["conclusion"] != "skipped"][:3]

text = json.dumps(report, indent=2)
Path("status.json").write_text(text)
with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
    print("## Killjoy release status", file=summary)
    for key in ("android", "extension"):
        print(f"* {report[key]['tagName']} (`{report[key]['commit'][:10]}`)", file=summary)
    for key in targets:
        print(f"* {key} — {report[key]['live']}", file=summary)
    play = report["play"]["state"] or {}
    for release in play.get("releases", []):
        print(f"* Play Alpha — {release['status']} {release['versionCodes']}", file=summary)
    chrome = report["chrome"]["state"] or {}
    for field in ("publishedItemRevisionStatus", "submittedItemRevisionStatus"):
        if field in chrome:
            revision = chrome[field]
            versions = [c.get("crxVersion") for c in revision.get("distributionChannels", [])]
            print(f"* Chrome — {revision['state']} {versions}", file=summary)
    for key in ("play", "chrome"):
        if report[key]["job"] != "success":
            print(f"* {key} status unavailable", file=summary)
    print("~~~json", text, "~~~", sep="\n", file=summary)
