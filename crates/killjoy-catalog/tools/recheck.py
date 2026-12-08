#!/usr/bin/env python3
"""Fetch every source in data/sources.json again and report what changed.

    python3 -I crates/killjoy-catalog/tools/recheck.py [--only android,linux,windows,domains] [--service ID]

Each entry in sources.json has a `how` saying what kind of source it is and
what it showed (`says`) when it was last checked. This looks again:

- `play`: the Play Store listing still exists, and its title;
- `flathub`: the Flathub app still exists, and its name;
- `snap`: the Snap Store still has the snap, and its title;
- `arch`: the Arch package still ships the desktop file;
- `scoop`: the Scoop manifest still names the executable;
- `store`: the Microsoft Store listing still has the package family;
- `domain`: the site still answers, and where it redirects;
- `manual`, `repo` and `carried`: printed for a person to look at.

It changes nothing; it prints one line per source whose answer differs and
exits non-zero if any are gone. It needs `curl` and network access.
"""

import argparse
import html
import json
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import urlparse

UA = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0"
DATA = Path(__file__).resolve().parent.parent / "data"


def curl(url, headers=()):
    cmd = ["curl", "-sL", "--max-time", "25", "-A", UA, "-w", "\n%{http_code} %{url_effective}"]
    for h in headers:
        cmd += ["-H", h]
    out = subprocess.run(cmd + [url], capture_output=True).stdout.decode("utf-8", "replace")
    body, _, tail = out.rpartition("\n")
    code, _, final = tail.partition(" ")
    return (int(code) if code.isdigit() else 0), final, body


def play(id, _):
    code, _, body = curl(f"https://play.google.com/store/apps/details?id={id}&hl=en&gl=US")
    if code != 200:
        return None
    m = re.search(r"<title[^>]*>(.*?)</title>", body, re.S)
    return html.unescape(m.group(1)).replace(" - Apps on Google Play", "").strip() if m else ""


def flathub(id, entry):
    app = entry["source"].rsplit("/", 1)[1]
    code, _, body = curl(f"https://flathub.org/api/v2/appstream/{app}")
    return json.loads(body).get("name") if code == 200 else None


def snap(id, entry):
    name = entry["source"].rsplit("/", 1)[1]
    code, _, body = curl(f"https://api.snapcraft.io/v2/snaps/info/{name}?fields=title", ["Snap-Device-Series: 16"])
    return json.loads(body)["snap"].get("title") if code == 200 else None


def arch(id, entry):
    code, _, body = curl(entry["source"] + "json/")
    files = json.loads(body).get("files", []) if code == 200 else []
    return entry["says"] if any(f.endswith(f"/{id}.desktop") for f in files) else None


def scoop(id, entry):
    raw = entry["source"].replace("github.com", "raw.githubusercontent.com").replace("/blob/", "/")
    code, _, body = curl(raw)
    return entry["says"] if code == 200 and re.search(rf"(^|[\\/\"]){re.escape(id)}\.exe\"", body, re.I | re.M) else None


def store(id, entry):
    pid = entry["source"].rsplit("/", 1)[1]
    code, _, body = curl(
        f"https://storeedgefd.dsx.mp.microsoft.com/v9.0/products/{pid}?market=US&locale=en-us&deviceFamily=Windows.Desktop"
    )
    return entry["says"] if code == 200 and id in body else None


def domain(id, entry):
    code, final, _ = curl(f"https://{id}/")
    if code == 0:
        return None
    return f"HTTP {code} -> {urlparse(final).hostname}"


CHECKS = dict(play=play, flathub=flathub, snap=snap, arch=arch, scoop=scoop, store=store, domain=domain)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", default="android,linux,windows,domains")
    ap.add_argument("--service")
    args = ap.parse_args()
    kinds = set(args.only.split(","))
    sources = json.loads((DATA / "sources.json").read_text())
    jobs = []
    for service, by_kind in sources["services"].items():
        if args.service and service != args.service:
            continue
        for kind, ids in by_kind.items():
            if kind in kinds:
                jobs.extend((service, kind, id, entry) for id, entry in ids.items())

    def run(job):
        service, kind, id, entry = job
        check = CHECKS.get(entry["how"])
        if check is None:
            return job, "look", None
        try:
            now = check(id, entry)
        except Exception as e:  # a source that answers oddly is reported, not fatal
            now = f"error: {e}"
        return job, ("gone" if now is None else "same" if entry["how"] in ("arch", "scoop", "store") or now == entry.get("says") else "changed"), now

    gone = 0
    with ThreadPoolExecutor(8) as ex:
        for (service, kind, id, entry), state, now in ex.map(run, jobs):
            if state == "same":
                continue
            if state == "gone":
                gone += 1
            if state == "look":
                print(f"look    {service} {kind} {id}: {entry['how']} {entry['source']}")
            else:
                print(f"{state:<7} {service} {kind} {id}: was {entry.get('says')!r}, now {now!r} ({entry['source']})")
    print(f"{len(jobs)} sources checked, {gone} gone", file=sys.stderr)
    sys.exit(1 if gone else 0)


if __name__ == "__main__":
    main()
