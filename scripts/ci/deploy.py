"""Record the active Worker version before promotion and verify it afterwards."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
from urllib.request import Request, urlopen
from uuid import UUID

targets = {
    "site": ("site", "killjoy.day/build.txt"),
    "dashboard": ("web-app", "app.killjoy.day/build.txt"),
    "accounts": ("accounts", "accounts.killjoy.day/.well-known/assetlinks.json"),
    "relay": ("relay", "relay.killjoy.day/v1/time"),
    "connector": ("connector", "mcp.killjoy.day/.well-known/oauth-protected-resource/mcp"),
}


def probe_url(url):
    request = Request(url, headers={"User-Agent": "Killjoy-CI/1.0 (+https://github.com/killjoyday/killjoy)"})
    with urlopen(request, timeout=15) as response:
        return response.read()


def active(worker):
    account = os.environ["CLOUDFLARE_ACCOUNT_ID"]
    token = os.environ["CLOUDFLARE_API_TOKEN"]
    req = Request(f"https://api.cloudflare.com/client/v4/accounts/{account}/workers/scripts/killjoy-{worker}/deployments",
                  headers={"Authorization": "Bearer " + token, "User-Agent": "Killjoy-CI/1.0"})
    with urlopen(req, timeout=30) as response:
        deployment = max(json.load(response)["result"]["deployments"], key=lambda x: x["created_on"])
    version, = deployment["versions"]
    if version["percentage"] != 100:
        raise ValueError("Refusing to replace a partial rollout")
    return dict(deployment=deployment["id"], version=version["version_id"])


def desktop_downloads(releases, public):
    """Use the highest published desktop version for both downloads and in-app updates."""
    packages = {"windows": "Killjoy-Setup-x64.exe", "linux": "Killjoy-x64.AppImage",
                "deb": "killjoy-amd64.deb", "rpm": "killjoy-x86_64.rpm"}
    versions = {tuple(map(int, r["tag_name"][9:].split("."))): r for r in releases
                if not r["draft"] and re.fullmatch(r"desktop-v\d+\.\d+\.\d+", r["tag_name"])}
    if not versions:
        return False
    release = versions[max(versions)]
    tag = release["tag_name"]
    assets = {a["name"]: a["digest"] for a in release["assets"]}
    record = json.loads(subprocess.check_output(["gh", "release", "download", tag, "-p", "release.json", "-O", "-"]))
    if record["tag"] != tag or set(record["assets"]) != set(packages.values()) or not record["assets"].items() <= assets.items():
        raise ValueError("Desktop release differs from its manifest")
    base = f"https://github.com/killjoyday/killjoy/releases/download/{tag}/"
    redirects = []
    feeds = {"latest": [], "latest-linux": []}
    for target, name in packages.items():
        checksum = record["sha512"][name]
        if not re.fullmatch(r"[A-Za-z0-9+/]{86}==", checksum):
            raise ValueError("Missing desktop update checksum")
        redirects.append(f"/download/{target} {base}{name} 302\n")
        feeds["latest" if target == "windows" else "latest-linux"].append(dict(url=base + name, sha512=checksum))
    (public / "_redirects").write_text("".join(redirects))
    (public / "desktop").mkdir(exist_ok=True)
    for channel, files in feeds.items():
        # JSON is valid YAML and electron-updater reads these channel filenames.
        (public / "desktop" / (channel + ".yml")).write_text(json.dumps(dict(version=tag[9:], files=files)))
    return True


def prepare_site(sha):
    index = Path("site/public/index.html")
    page = index.read_text()
    releases = json.loads(subprocess.check_output(["gh", "api", "repos/{owner}/{repo}/releases?per_page=100"]))
    for product in ("android", "extension"):
        prefix = product + "-v"
        tag = next(r["tag_name"] for r in releases if not r["draft"] and r["assets"]
                   and re.fullmatch(prefix + r"\d+\.\d+\.\d+", r["tag_name"]))
        page, count = re.subn("releases/tag/" + prefix + r"\d+\.\d+\.\d+", "releases/tag/" + tag, page)
        if not count:
            raise ValueError("Missing download link for " + product)
    if not desktop_downloads(releases, index.parent):
        # The first main deployment precedes publication of the first beta.
        page = re.sub(r"<!-- desktop downloads -->.*?<!-- end desktop downloads -->",
                      "<li><h3>Windows and Linux</h3><p>Desktop beta coming soon.</p></li>", page, flags=re.S)
        (index.parent / "_redirects").write_text("/download/* /#get 302\n")
    index.write_text(page)
    Path("site/public/build.txt").write_text(f"commit: {sha}\nindex: {hashlib.sha256(index.read_bytes()).hexdigest()}\n")


def publish_assets(worker, config, sha):
    """Promote the uploaded version without asking Wrangler to rebind custom domains."""
    wrangler = ["pnpm", "--dir", "relay", "exec", "wrangler", "versions"]
    options = ["--config", "../" + config, "--message", sha]
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as directory:
        output = Path(directory, "wrangler.jsonl")
        subprocess.run([*wrangler, "upload", *options], check=True,
                       env={**os.environ, "WRANGLER_OUTPUT_FILE_PATH": str(output)})
        records = map(json.loads, output.read_text().splitlines())
        upload, = [r for r in records if r["type"] == "version-upload"]
        if upload["worker_name"] != "killjoy-" + worker or not upload["version_id"]:
            raise ValueError("Wrangler did not upload the expected Worker")
        version = str(UUID(upload["version_id"]))
    subprocess.run([*wrangler, "deploy", version + "@100%", "--yes", *options], check=True)
    return version


def deploy(target, sha):
    worker, host = targets[target]
    config = "web/wrangler.app.jsonc" if target == "dashboard" else target + "/wrangler.jsonc"
    info = dict(target=target, commit=sha, previous=active(worker), verified=False)
    report = Path(target + ".json")

    def save():
        report.write_text(json.dumps(info, indent=2))
    save()
    try:
        rollback = os.getenv("ROLLBACK")
        if rollback and not re.fullmatch(r"[a-f0-9-]{36}", rollback):
            raise ValueError("Expected a Worker version UUID")
        args = ["rollback", rollback, "--yes"] if rollback else ["deploy", "--message", sha]
        cwd = "relay" if target in ("site", "dashboard") else target
        expected = rollback
        if not rollback and target in ("site", "dashboard"):
            expected = publish_assets(worker, config, sha)
        else:
            subprocess.run(["pnpm", "--dir", cwd, "exec", "wrangler", *args, "--config", "../" + config], check=True)
        for attempt in range(12):
            try:
                info["current"] = active(worker)
                current = info["current"]["version"]
                if current == info["previous"]["version"] or (expected and current != expected):
                    raise ValueError("Worker version did not change as expected")
                body = probe_url(f"https://{host}?probe={time.time_ns()}")
                if target in ("site", "dashboard"):
                    local = Path("site/public" if target == "site" else "web/build-app")
                    if not rollback and body != (local / "build.txt").read_bytes():
                        raise ValueError("Build manifest mismatch")
                    info["live"] = body.decode().splitlines()[0]
                    html = probe_url("https://" + host.split("/")[0] + "/")
                    if not rollback and html != (local / "index.html").read_bytes():
                        raise ValueError("Live HTML differs from package")
                elif not json.loads(body):
                    raise ValueError("Empty health response")
                info["verified"] = True
                return
            except (OSError, ValueError):
                if attempt == 11:
                    raise
                time.sleep(5)
    finally:
        save()
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as f:
            print("~~~json", report.read_text(), "~~~", sep="\n", file=f)


if __name__ == "__main__":
    deploy(os.environ["TARGET"], os.environ["GITHUB_SHA"])
