#!/usr/bin/env node
// Real Chromium browser end-to-end test:
// Loads the built MV3 Chromium extension in Playwright's Chromium with a
// temporary native messaging manifest pointing at `mast native-host` and a
// local demo server backed by `FakeBackend`. Everything lives inside `<repo>/.e2e`
// and is deleted before exiting; Callum's real browser profiles are untouched.

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";

const here = path.dirname(fileURLToPath(import.meta.url));
const extRoot = path.resolve(here, "..");
const repoRoot = path.resolve(extRoot, "..");
const distChromium = path.join(extRoot, "dist", "chromium");
const mastBin = path.join(repoRoot, "target", "debug", "mast");
const fakeServerBin = path.join(repoRoot, "target", "debug", "examples", "fake_server");
const EXPECTED_EXT_ID = "fcpddjdedcmfnjfmnoobmnnpjonodbjp";

function findChromiumExecutable() {
  const cacheDir = path.join(os.homedir(), ".cache", "ms-playwright");
  if (!fs.existsSync(cacheDir)) {
    throw new Error(`Playwright cache not found at ${cacheDir}`);
  }
  const dirs = fs
    .readdirSync(cacheDir)
    .filter((d) => d.startsWith("chromium-"))
    .sort()
    .reverse();
  for (const dir of dirs) {
    for (const rel of ["chrome-linux64/chrome", "chrome-linux/chrome"]) {
      const full = path.join(cacheDir, dir, rel);
      if (fs.existsSync(full)) return full;
    }
  }
  throw new Error(`No chromium binary found under ${cacheDir}`);
}

function startSiteServer(workDir) {
  const keyPath = path.join(workDir, "test.key");
  const certPath = path.join(workDir, "test.crt");
  execFileSync(
    "openssl",
    [
      "req",
      "-x509",
      "-newkey",
      "rsa:2048",
      "-nodes",
      "-keyout",
      keyPath,
      "-out",
      certPath,
      "-days",
      "1",
      "-subj",
      "/CN=example.com",
    ],
    { stdio: "pipe" }
  );
  const tlsOptions = {
    key: fs.readFileSync(keyPath),
    cert: fs.readFileSync(certPath),
  };

  return new Promise((resolve) => {
    const server = https.createServer(tlsOptions, (req, res) => {
      const host = (req.headers.host ?? "").split(":")[0].toLowerCase();
      const urlPath = (req.url ?? "/").split("?")[0];
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      if (host.endsWith("instagram.com")) {
        res.end(`<!doctype html><html><head><title>Instagram</title></head><body>
          <h1 id="page-heading">Instagram Home</h1>
          <a id="reels-link" href="/reels/">Reels</a>
          <div id="reels-shelf" data-mast-section="reels">Reels Shelf</div>
        </body></html>`);
      } else if (host.endsWith("youtube.com") && urlPath.startsWith("/shorts")) {
        res.end(`<!doctype html><html><head><title>YouTube Shorts</title></head><body>
          <h1 id="page-heading">YouTube Shorts Page</h1>
        </body></html>`);
      } else if (host.endsWith("youtube.com")) {
        res.end(`<!doctype html><html><head><title>YouTube Watch</title></head><body>
          <h1 id="page-heading">YouTube Watch Allowed</h1>
        </body></html>`);
      } else if (host.endsWith("reddit.com")) {
        res.end(`<!doctype html><html><head><title>Reddit</title></head><body>
          <h1 id="page-heading">Reddit Home</h1>
        </body></html>`);
      } else {
        res.end(`<!doctype html><html><head><title>Example</title></head><body>
          <h1 id="page-heading">Example Allowed Page</h1>
        </body></html>`);
      }
    });
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      resolve({ server, port: addr.port });
    });
  });
}

async function waitForFile(filePath, timeoutMs = 10_000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (fs.existsSync(filePath)) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`Timed out waiting for ${filePath}`);
}

async function waitForCondition(fn, description, timeoutMs = 10_000) {
  const start = Date.now();
  let lastErr;
  while (Date.now() - start < timeoutMs) {
    try {
      const val = await fn();
      if (val) return val;
    } catch (err) {
      lastErr = err;
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Timed out waiting for ${description}${lastErr ? `: ${lastErr}` : ""}`);
}

async function main() {
  assert.ok(fs.existsSync(distChromium), `Build extension first: missing ${distChromium}`);
  assert.ok(fs.existsSync(mastBin), `Pull mast binary first: missing ${mastBin}`);
  assert.ok(fs.existsSync(fakeServerBin), `Pull fake_server binary first: missing ${fakeServerBin}`);

  const chromiumPath = findChromiumExecutable();
  console.log(`Using Chromium: ${chromiumPath}`);

  const workDir = path.join(repoRoot, ".e2e");
  fs.rmSync(workDir, { recursive: true, force: true });
  const fakeHome = path.join(workDir, "home");
  const fakeConfig = path.join(workDir, "config");
  const fakeData = path.join(workDir, "data");
  const profileDir = path.join(workDir, "profile");
  const sockPath = path.join(workDir, "m.sock");
  const dumpPath = path.join(workDir, "dump.json");
  fs.mkdirSync(fakeHome, { recursive: true });
  fs.mkdirSync(fakeConfig, { recursive: true });
  fs.mkdirSync(fakeData, { recursive: true });
  fs.mkdirSync(profileDir, { recursive: true });

  const { server: siteServer, port: sitePort } = await startSiteServer(workDir);
  const fakeServerProc = spawn(fakeServerBin, [sockPath, dumpPath], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  let serverStderr = "";
  fakeServerProc.stderr.on("data", (d) => {
    serverStderr += d.toString();
  });

  let context = null;
  try {
    await waitForFile(sockPath, 10_000);
    console.log(`FakeBackend server listening on ${sockPath}`);

    const installEnv = {
      ...process.env,
      HOME: fakeHome,
      XDG_CONFIG_HOME: fakeConfig,
      XDG_DATA_HOME: fakeData,
    };

    // Install native messaging manifest into the isolated config dirs AND into
    // `<profileDir>/NativeMessagingHosts` (Chromium checks user-data-dir on Linux).
    execFileSync(
      mastBin,
      [
        "--socket",
        sockPath,
        "browser",
        "install",
        "--chromium",
        "--chrome",
        "--host-binary",
        mastBin,
      ],
      { env: installEnv, stdio: "inherit" }
    );
    execFileSync(
      mastBin,
      [
        "--socket",
        sockPath,
        "browser",
        "install",
        "--chromium",
        "--host-binary",
        mastBin,
        "--manifest-dir",
        path.join(profileDir, "NativeMessagingHosts"),
      ],
      { env: installEnv, stdio: "inherit" }
    );

    context = await chromium.launchPersistentContext(profileDir, {
      executablePath: chromiumPath,
      headless: false,
      ignoreHTTPSErrors: true,
      env: installEnv,
      args: [
        "--headless=new",
        "--no-sandbox",
        "--ignore-certificate-errors",
        `--disable-extensions-except=${distChromium}`,
        `--load-extension=${distChromium}`,
        "--host-resolver-rules=MAP example.com 127.0.0.1, MAP reddit.com 127.0.0.1, MAP youtube.com 127.0.0.1, MAP www.youtube.com 127.0.0.1, MAP instagram.com 127.0.0.1, MAP www.instagram.com 127.0.0.1",
      ],
    });

    // Wait for the extension service worker and confirm pinned extension ID.
    let [sw] = context.serviceWorkers();
    if (!sw) {
      sw = await context.waitForEvent("serviceworker", { timeout: 15_000 });
    }
    const swUrl = sw.url();
    console.log(`Extension service worker loaded: ${swUrl}`);
    assert.ok(
      swUrl.startsWith(`chrome-extension://${EXPECTED_EXT_ID}/`),
      `Unexpected extension ID in ${swUrl}`
    );

    // Wait for initial heartbeat to reach FakeBackend (proves real native messaging works!).
    await waitForCondition(
      () => {
        if (!fs.existsSync(dumpPath)) return false;
        const dump = JSON.parse(fs.readFileSync(dumpPath, "utf8"));
        return dump.heartbeats && dump.heartbeats.length >= 1;
      },
      "initial native-messaging heartbeat on FakeBackend",
      10_000
    );
    console.log("PASS: Real native messaging connected and heartbeat reached FakeBackend");

    const page = context.pages()[0] ?? (await context.newPage());

    // 1. Allowed domain: example.com
    await page.goto(`https://example.com:${sitePort}/`, { waitUntil: "domcontentloaded" });
    await waitForCondition(
      () => {
        const dump = JSON.parse(fs.readFileSync(dumpPath, "utf8"));
        return dump.observations.some((o) => o.domain === "example.com");
      },
      "example.com observation on FakeBackend"
    );
    assert.equal(await page.textContent("#page-heading"), "Example Allowed Page");
    assert.ok(page.url().startsWith(`https://example.com:${sitePort}/`));
    console.log("PASS: Allowed domain (example.com) loaded and observed");

    // 2. Blocked domain: reddit.com
    await page.goto(`https://reddit.com:${sitePort}/r/rust`, { waitUntil: "domcontentloaded" });
    await page.waitForURL(
      (u) => u.href.startsWith(`chrome-extension://${EXPECTED_EXT_ID}/blocked.html`),
      { timeout: 10_000 }
    );
    assert.equal(await page.textContent("#rule-name"), "No Reddit");
    assert.ok((await page.textContent("#blocked-target"))?.includes("reddit.com"));
    assert.ok((await page.textContent("#original-url"))?.includes(`https://reddit.com:${sitePort}/r/rust`));
    assert.ok((await page.textContent("#ends-at"))?.includes("Ends at"));
    assert.equal(await page.locator("button, a").count(), 0, "Block page must have no click-through");
    console.log("PASS: Blocked domain (reddit.com) redirected to block page with rule name, end time, and no click-through");

    // 3. Allowed section on YouTube: /watch
    await page.goto(`https://www.youtube.com:${sitePort}/watch?v=dQw4w9WgXcQ`, {
      waitUntil: "domcontentloaded",
    });
    await waitForCondition(
      () => {
        const dump = JSON.parse(fs.readFileSync(dumpPath, "utf8"));
        return dump.observations.some(
          (o) => o.domain === "youtube.com" && o.section === "watch"
        );
      },
      "youtube.com watch observation"
    );
    assert.equal(await page.textContent("#page-heading"), "YouTube Watch Allowed");
    console.log("PASS: Allowed YouTube /watch page loaded and reported section='watch'");

    // 4. Blocked section on YouTube: /shorts/abc123
    await page.goto(`https://www.youtube.com:${sitePort}/shorts/abc123`, {
      waitUntil: "domcontentloaded",
    });
    await page.waitForURL(
      (u) => u.href.startsWith(`chrome-extension://${EXPECTED_EXT_ID}/blocked.html`),
      { timeout: 10_000 }
    );
    assert.equal(await page.textContent("#rule-name"), "Block YouTube Shorts");
    assert.ok((await page.textContent("#blocked-target"))?.includes("youtube.com (shorts)"));
    assert.ok((await page.textContent("#original-url"))?.includes("/shorts/abc123"));
    console.log("PASS: Blocked section (youtube.com/shorts/abc123) redirected to section block page");

    // 5. hide_section on Instagram: / (Reels entry points hidden via CSS)
    await page.goto(`https://www.instagram.com:${sitePort}/`, {
      waitUntil: "domcontentloaded",
    });
    await waitForCondition(
      async () => {
        const display = await page.evaluate(() => {
          const el = document.getElementById("reels-link");
          return el ? getComputedStyle(el).display : null;
        });
        return display === "none";
      },
      "hide_section CSS hiding Instagram Reels entry point"
    );
    assert.equal(await page.textContent("#page-heading"), "Instagram Home");
    const shelfDisplay = await page.evaluate(() =>
      getComputedStyle(document.getElementById("reels-shelf")).display
    );
    assert.equal(shelfDisplay, "none");
    console.log("PASS: hide_section hid Instagram Reels entry points while keeping Instagram Home usable");

    // 6. Live rule push via /watch -> recheck blocks an already-open tab!
    await page.goto(`https://example.com:${sitePort}/focus-check`, {
      waitUntil: "domcontentloaded",
    });
    assert.equal(await page.textContent("#page-heading"), "Example Allowed Page");
    execFileSync(
      mastBin,
      [
        "--socket",
        sockPath,
        "limit",
        "--target",
        "domain:example.com",
        "--per-day",
        "1m",
        "--action",
        "block",
      ],
      { stdio: "pipe" }
    );
    await page.waitForURL(
      (u) => u.href.startsWith(`chrome-extension://${EXPECTED_EXT_ID}/blocked.html`),
      { timeout: 10_000 }
    );
    assert.ok((await page.textContent("#original-url"))?.includes("/focus-check"));
    console.log("PASS: Live rule added via CLI pushed /watch -> recheck -> blocked already-open tab");

    // 7. Verify popup UI connects and renders Connected state
    const popupPage = await context.newPage();
    await popupPage.goto(`chrome-extension://${EXPECTED_EXT_ID}/popup.html`, {
      waitUntil: "domcontentloaded",
    });
    await waitForCondition(
      async () => (await popupPage.textContent("#status-label")) === "Connected",
      "popup status-label to show Connected"
    );
    console.log("PASS: Popup UI rendered Connected status from native host");
    await popupPage.close();

    // 7. Inspect observations & heartbeats recorded on FakeBackend
    const finalDump = JSON.parse(fs.readFileSync(dumpPath, "utf8"));
    console.log(
      `FakeBackend summary: ${finalDump.heartbeats.length} heartbeat(s), ${finalDump.observations.length} observation(s)`
    );
    assert.ok(finalDump.heartbeats.length >= 1, "expected at least one heartbeat");
    assert.ok(
      finalDump.observations.some((o) => o.domain === "example.com"),
      "expected example.com observation"
    );
    assert.ok(
      finalDump.observations.some((o) => o.domain === "reddit.com"),
      "expected reddit.com observation"
    );
    assert.ok(
      finalDump.observations.some((o) => o.domain === "youtube.com" && o.section === "watch"),
      "expected youtube.com/watch observation"
    );
    assert.ok(
      finalDump.observations.some((o) => o.domain === "youtube.com" && o.section === "shorts"),
      "expected youtube.com/shorts observation"
    );
    assert.ok(
      finalDump.observations.some((o) => o.domain === "instagram.com" && o.section === "feed"),
      "expected instagram.com/feed observation"
    );
    console.log("ALL REAL CHROMIUM E2E ASSERTIONS PASSED!");
  } finally {
    if (context) {
      await context.close().catch(() => {});
    }
    fakeServerProc.kill("SIGINT");
    await new Promise((r) => setTimeout(r, 200));
    if (!fakeServerProc.killed) fakeServerProc.kill("SIGKILL");
    siteServer.close();
    fs.rmSync(workDir, { recursive: true, force: true });
    if (serverStderr.trim()) {
      console.error("fake_server stderr:", serverStderr);
    }
  }
}

main().catch((err) => {
  console.error("E2E FAILED:", err);
  process.exit(1);
});
