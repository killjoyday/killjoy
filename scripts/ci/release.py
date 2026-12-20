"""Prepare patch commits locally, then promote immutable packages on GitHub."""
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
from zipfile import ZipFile

GRADLE = Path("android/app/build.gradle.kts")
PACKAGE = Path("extension/package.json")
CERT = "3963bce4e90d579bcb8df8e99c3584295155d260eb6f58c59eb4f33670c30a01"


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def gh(*args):
    return run("gh", *args)


def versions():
    gradle = GRADLE.read_text()
    return {"android": re.search(r'versionName = "([\d.]+)"', gradle)[1],
            "code": int(re.search(r"versionCode = (\d+)", gradle)[1]),
            "extension": json.loads(PACKAGE.read_text())["version"]}


def patch(version):
    major, minor, build = map(int, version.split("."))
    return f"{major}.{minor}.{build + 1}"


def bump(products):
    v = versions()
    if not products or set(products) - {"android", "extension"}:
        raise SystemExit("Choose android, extension or both")
    for product in set(products):
        path = GRADLE if product == "android" else PACKAGE
        text = path.read_text()
        old = v[product]
        if product == "android":
            code = v["code"]
            text = text.replace(f"versionCode = {code}", f"versionCode = {code + 1}")
        path.write_text(text.replace(f'"{old}"', f'"{patch(old)}"', 1))
    print(versions())


def digest(path):
    with path.open("rb") as f:
        return "sha256:" + hashlib.file_digest(f, "sha256").hexdigest()


def draft(tag, sha, files, notes):
    releases = json.loads(gh("release", "list", "--limit", "100", "--json", "tagName,isDraft"))
    if not any(r["tagName"] == tag for r in releases):
        gh("release", "create", tag, "--target", sha, "--draft", "--prerelease",
           "--title", tag.replace("-v", " ").capitalize(), "--notes", notes)
    def read():
        return json.loads(gh("release", "view", tag, "--json", "isDraft,targetCommitish,assets,isPrerelease"))
    release = read()
    if release["targetCommitish"] != sha or not release["isPrerelease"]:
        raise ValueError(f"{tag} already targets another build")
    expected = {p.name: digest(p) for p in files}
    actual = {a["name"]: a["digest"] for a in release["assets"]}
    if not actual.items() <= expected.items():
        raise ValueError("Unexpected release content, refusing to overwrite")
    for path in files:
        if path.name not in actual:
            if not release["isDraft"]:
                raise ValueError("Incomplete public release")
            gh("release", "upload", tag, str(path))
    release = read()
    if {a["name"]: a["digest"] for a in release["assets"]} != expected:
        raise ValueError("Release checksum mismatch")
    return release


def stage():
    sha = run("git", "rev-parse", "HEAD")
    if run("git", "status", "--porcelain") or sha != gh("api", "repos/{owner}/{repo}/commits/main", "--jq", ".sha"):
        raise ValueError("Build from a clean checkout at main")
    subprocess.run(["bash", "scripts/android-build-app.sh", ":app:assembleFullRelease",
                    ":app:bundlePlayRelease"], check=True)
    out = Path("android/app/build/outputs")
    draft("signed-" + sha, sha, [out / "apk/full/release/app-full-release.apk",
                                  out / "bundle/playRelease/app-play-release.aab"], "Private signing handoff")


def android(directory, sha, v):
    tag = "signed-" + sha
    info = json.loads(gh("release", "view", tag, "--json", "isDraft,targetCommitish,assets"))
    if not info["isDraft"] or info["targetCommitish"] != sha:
        raise ValueError("Missing matching signing draft")
    gh("release", "download", tag, "--dir", str(directory))
    apk = directory / "app-full-release.apk"
    bundle = directory / "app-play-release.aab"
    tools = max((Path(os.environ["ANDROID_HOME"]) / "build-tools").glob("[0-9]*"), key=lambda p: p.name)
    signer = run(tools / "apksigner", "verify", "--print-certs", apk)
    package = run(tools / "aapt", "dump", "badging", apk).splitlines()[0]
    if CERT not in signer or not package.startswith(
            f"package: name='day.killjoy' versionCode='{v['code']}' versionName='{v['android']}'"):
        raise ValueError("Unexpected APK signer or version")
    verified = run("jarsigner", "-verify", bundle)
    cert = run("keytool", "-printcert", "-jarfile", bundle).replace(":", "").lower()
    if "jar verified." not in verified or "unsigned entries" in verified or CERT not in cert:
        raise ValueError("Unexpected bundle signature")
    if {a["name"]: a["digest"] for a in info["assets"]} != {p.name: digest(p) for p in (apk, bundle)}:
        raise ValueError("Signing draft digests differ")
    return [apk.rename(directory / f"killjoy-{v['android']}.apk")], digest(bundle)


def extension(directory, run_id, version):
    gh("run", "download", run_id, "-n", "extension", "-D", str(directory))
    files = [directory / f"killjoy-{browser}-{version}{suffix}.zip"
             for browser, suffix in (("chromium", ""), ("chromium", "-unpacked"), ("firefox", ""))]
    for path in files:
        with ZipFile(path) as archive:
            manifest = json.loads(archive.read("manifest.json"))
            if archive.testzip() or manifest["version"] != version or ("key" in manifest) != ("unpacked" in path.name):
                raise ValueError("Unexpected extension archive")
    native = directory / f"killjoy-native-linux-x86_64-{version}.tar.gz"
    with tarfile.open(native, "r:gz") as archive:
        if sorted(archive.getnames()) != ["killjoy", "killjoyd"] or not all(
                item.isfile() and item.mode & 0o111 and item.size for item in archive):
            raise ValueError("Unexpected native host archive")
    return [*files, native]


def desktop(directory, run_id):
    for platform in ("Windows", "Linux"):
        gh("run", "download", run_id, "-n", "desktop-" + platform, "-D", str(directory))
    files = [directory / name for name in (
        "Killjoy-Setup-x64.exe", "Killjoy-x64.AppImage", "killjoy-amd64.deb", "killjoy-x86_64.rpm")]
    if set(directory.iterdir()) != set(files) or not all(p.is_file() and p.stat().st_size for p in files):
        raise ValueError("Expected all four desktop installers")
    return files


def promote(product):
    sha, ci = os.environ["GITHUB_SHA"], os.environ["CI_RUN"]
    v = versions()
    version = json.loads(Path("desktop/package.json").read_text())["version"] if product == "desktop" else v[product]
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Expected a numeric release version")
    tag = f"{product}-v{version}"
    # A retry can follow a fresh full CI run. Keep the original manifest and
    # packages once published. Never replace them with a rebuild.
    releases = json.loads(gh("release", "list", "--limit", "100", "--json", "tagName,isDraft"))
    if any(r["tagName"] == tag and not r["isDraft"] for r in releases):
        if gh("api", "repos/{owner}/{repo}/commits/" + tag, "--jq", ".sha") != sha:
            raise ValueError("This version has already shipped from a different commit")
        record = json.loads(gh("release", "download", tag, "-p", "release.json", "-O", "-"))
        assets = json.loads(gh("release", "view", tag, "--json", "assets"))["assets"]
        available = {a["name"]: a["digest"] for a in assets}
        if (record["commit"] != sha or record["tag"] != tag or not record["assets"]
                or not record["assets"].items() <= available.items()):
            raise ValueError("Published release no longer matches its manifest")
        Path(product + ".json").write_text(json.dumps(record, indent=2))
        return
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        directory = Path(tmp)
        record = dict(commit=sha, ci=ci, tag=tag)
        if product == "android":
            files, record["bundle"] = android(directory, sha, v)
            record["versionCode"] = v["code"]
            record["certificate"] = CERT
        elif product == "desktop":
            record["installersRun"] = os.environ["GITHUB_RUN_ID"]
            files = desktop(directory, record["installersRun"])
            record["sha512"] = {}
            for path in files:
                with path.open("rb") as stream:
                    checksum = hashlib.file_digest(stream, "sha512").digest()
                record["sha512"][path.name] = base64.b64encode(checksum).decode()
        else:
            files = extension(directory, ci, version)
        record["assets"] = {p.name: digest(p) for p in files}
        checks = directory / "SHA256SUMS"
        checks.write_text("".join(f"{digest(p)[7:]}  {p.name}\n" for p in files))
        manifest = directory / "release.json"
        manifest.write_text(json.dumps(record, indent=2) + "\n")
        release = draft(tag, sha, files + [checks, manifest], os.environ["NOTES"])
        if release["isDraft"]:
            gh("release", "edit", tag, "--draft=false", "--prerelease")
        if gh("api", "repos/{owner}/{repo}/commits/" + tag, "--jq", ".sha") != sha:
            raise ValueError("Unexpected tag commit")
        Path(product + ".json").write_bytes(manifest.read_bytes())


if __name__ == "__main__":
    command, *args = sys.argv[1:]
    {"bump": lambda: bump(args), "stage": stage, "promote": lambda: promote(*args)}[command]()
