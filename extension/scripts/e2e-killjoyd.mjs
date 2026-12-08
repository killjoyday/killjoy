#!/usr/bin/env node
// Live desktop end-to-end test:
// Runs real `killjoyd` (with the real Linux desktop platform) on an isolated
// data directory and Unix socket, launches headed Playwright Chromium with the
// built MV3 extension and a native messaging manifest written by `killjoy browser
// install --manifest-dir`, and verifies:
//   1. `killjoy usage --by service` attributes time to the visited site.
//   2. A rule blocking a domain shows the extension's block page and leaves
//      the browser window open (desktop enforcer does not close the browser).
//   3. A section rule (YouTube Shorts) blocks only /shorts while allowing /watch.
//   4. Retiring the rule with zero delay pushes a recheck and restores the page.
//   5. A page playing sound is recorded as audible (`media` in `killjoy usage
//      detail`), which is what makes idle time in front of it count.
//
// Everything lives under `<repo>/.e2e-killjoyd` and is removed on exit.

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
const killjoyBin = path.join(repoRoot, "target", "debug", "killjoy");
const killjoydBin = path.join(repoRoot, "target", "debug", "killjoyd");
const EXPECTED_EXT_ID = "fcogpoomfjeebnebnmddbbhcmgcnokhi";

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
      if (host.endsWith("youtube.com") && urlPath.startsWith("/shorts")) {
        res.end(`<!doctype html><html><head><title>YouTube Shorts</title></head><body>
          <h1 id="page-heading">YouTube Shorts Page</h1>
        </body></html>`);
      } else if (host.endsWith("youtube.com") && (req.url ?? "").includes("v=audio")) {
        // A faint, high tone in a tab the test mutes first, so nothing is
        // heard. (--mute-audio would stop Chromium reporting the tab audible.)
        res.end(`<!doctype html><html><head><title>YouTube Audio</title></head><body>
          <h1 id="page-heading">YouTube Audio Playing</h1>
          <script>
            const ctx = new AudioContext();
            const osc = ctx.createOscillator();
            const gain = ctx.createGain();
            gain.gain.value = 0.001;
            osc.frequency.value = 19000;
            osc.connect(gain).connect(ctx.destination);
            osc.start();
          </script>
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

async function waitForCondition(fn, description, timeoutMs = 15_000) {
  const start = Date.now();
  let lastErr;
  while (Date.now() - start < timeoutMs) {
    try {
      const val = await fn();
      if (val) return val;
    } catch (err) {
      lastErr = err;
    }
    await new Promise((r) => setTimeout(r, 200));
  }
  throw new Error(
    `Timed out waiting for ${description}${lastErr ? `: ${lastErr}` : ""}`
  );
}

function killjoy(sockPath, args, input = undefined) {
  return execFileSync(killjoyBin, ["--socket", sockPath, ...args], {
    encoding: "utf8",
    input,
    stdio: ["pipe", "pipe", "pipe"],
  });
}

function killjoyJson(sockPath, args, input = undefined) {
  return JSON.parse(killjoy(sockPath, ["--json", ...args], input));
}

async function main() {
  assert.ok(
    fs.existsSync(distChromium),
    `Build extension first: missing ${distChromium}`
  );
  assert.ok(fs.existsSync(killjoyBin), `Pull killjoy binary first: missing ${killjoyBin}`);
  assert.ok(
    fs.existsSync(killjoydBin),
    `Pull killjoyd binary first: missing ${killjoydBin}`
  );

  const chromiumPath = findChromiumExecutable();
  console.log(`Using Chromium: ${chromiumPath}`);

  const workDir = path.join(repoRoot, ".e2e-killjoyd");
  fs.rmSync(workDir, { recursive: true, force: true });
  const fakeHome = path.join(workDir, "home");
  const fakeConfig = path.join(workDir, "config");
  const fakeData = path.join(workDir, "data");
  const killjoydData = path.join(workDir, "killjoyd-data");
  const profileDir = path.join(workDir, "profile");
  const sockPath = path.join(workDir, "m.sock");
  fs.mkdirSync(fakeHome, { recursive: true });
  fs.mkdirSync(fakeConfig, { recursive: true });
  fs.mkdirSync(fakeData, { recursive: true });
  fs.mkdirSync(killjoydData, { recursive: true });
  fs.mkdirSync(profileDir, { recursive: true });

  const { server: siteServer, port: sitePort } = await startSiteServer(workDir);

  const killjoydProc = spawn(
    killjoydBin,
    [
      "--data-dir",
      killjoydData,
      "--socket",
      sockPath,
      "--device-name",
      "e2e-desktop",
      "--zone",
      "Etc/UTC",
      "-vv",
    ],
    {
      stdio: ["ignore", "pipe", "pipe"],
    }
  );
  let killjoydLogs = "";
  killjoydProc.stderr.on("data", (d) => {
    killjoydLogs += d.toString();
  });
  killjoydProc.stdout.on("data", (d) => {
    killjoydLogs += d.toString();
  });

  let context = null;
  try {
    // A first start writes keys and the account with fsyncs; on a busy disk
    // that has taken over a minute.
    await waitForFile(sockPath, 120_000);
    const status = killjoyJson(sockPath, ["status"]);
    console.log(
      `killjoyd listening on ${sockPath} (platform=${status.capabilities.platform}, enforces=${status.capabilities.enforce.join(",")})`
    );

    const installEnv = {
      ...process.env,
      HOME: fakeHome,
      XDG_CONFIG_HOME: fakeConfig,
      XDG_DATA_HOME: fakeData,
      ...(process.env.XAUTHORITY
        ? { XAUTHORITY: process.env.XAUTHORITY }
        : fs.existsSync(path.join(os.homedir(), ".Xauthority"))
          ? { XAUTHORITY: path.join(os.homedir(), ".Xauthority") }
          : {}),
    };

    // Write native messaging manifests strictly inside the worktree profile & isolated config dirs.
    execFileSync(
      killjoyBin,
      [
        "--socket",
        sockPath,
        "browser",
        "install",
        "--chromium",
        "--chrome",
        "--host-binary",
        killjoyBin,
      ],
      { env: installEnv, stdio: "inherit" }
    );
    execFileSync(
      killjoyBin,
      [
        "--socket",
        sockPath,
        "browser",
        "install",
        "--chromium",
        "--host-binary",
        killjoyBin,
        "--manifest-dir",
        path.join(profileDir, "NativeMessagingHosts"),
      ],
      { env: installEnv, stdio: "inherit" }
    );

    // Launch HEADED Chromium so the real compositor (Hyprland/X11) sees and focuses the window.
    const launchArgs = [
      ...(process.env.WAYLAND_DISPLAY ? ["--ozone-platform=wayland"] : []),
      "--no-sandbox",
      "--ignore-certificate-errors",
      "--autoplay-policy=no-user-gesture-required",
      `--disable-extensions-except=${distChromium}`,
      `--load-extension=${distChromium}`,
      "--host-resolver-rules=MAP example.com 127.0.0.1, MAP reddit.com 127.0.0.1, MAP youtube.com 127.0.0.1, MAP www.youtube.com 127.0.0.1",
    ];
    context = await chromium.launchPersistentContext(profileDir, {
      executablePath: chromiumPath,
      headless: false,
      ignoreHTTPSErrors: true,
      env: installEnv,
      args: launchArgs,
    });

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

    const page = context.pages()[0] ?? (await context.newPage());
    await page.bringToFront();

    // 1. Visit YouTube /watch for a few seconds, then navigate to example.com so
    //    the tracker closes the YouTube interval and `killjoy usage --by service` shows youtube.
    await page.goto(`https://www.youtube.com:${sitePort}/watch?v=e2e123`, {
      waitUntil: "domcontentloaded",
    });
    assert.equal(await page.textContent("#page-heading"), "YouTube Watch Allowed");
    await new Promise((r) => setTimeout(r, 3_000));

    await page.goto(`https://example.com:${sitePort}/`, {
      waitUntil: "domcontentloaded",
    });
    assert.equal(await page.textContent("#page-heading"), "Example Allowed Page");

    const usageSummary = await waitForCondition(() => {
      const summary = killjoyJson(sockPath, ["usage", "--from", "-10m", "--by", "service"]);
      const yt = summary.groups.find((g) => g.key === "youtube");
      return yt && yt.seconds >= 1 ? summary : null;
    }, "youtube usage to appear in `killjoy usage --by service`", 8_000);
    const ytGroup = usageSummary.groups.find((g) => g.key === "youtube");
    console.log(
      `PASS: \`killjoy usage --by service\` attributed ${ytGroup.seconds}s to youtube`
    );

    // 2. Add a rule blocking reddit.com -> extension shows block page and browser window stays open!
    const redditRule = killjoyJson(
      sockPath,
      ["rule", "add", "-"],
      JSON.stringify({
        kind: "block",
        name: "Block Reddit E2E",
        target: { any: [{ domain: "reddit.com" }] },
        action: [{ do: "block", close: false }],
        retire: { delay_ms: 0 },
      })
    );
    console.log(`Added Reddit domain block: ${redditRule.rule.id}`);

    async function gotoAndWaitForBlocked(url) {
      try {
        await page.goto(url, { waitUntil: "domcontentloaded" });
      } catch (err) {
        // The extension may redirect to blocked.html before domcontentloaded completes.
        if (!String(err).includes("ERR_ABORTED")) throw err;
      }
      await waitForCondition(
        async () =>
          page.url().startsWith(`chrome-extension://${EXPECTED_EXT_ID}/blocked.html`) &&
          (await page.textContent("#rule-name").catch(() => ""))?.trim().length > 0,
        `extension block page for ${url}`,
        10_000
      );
    }

    await gotoAndWaitForBlocked(`https://reddit.com:${sitePort}/r/rust`);
    assert.equal(await page.textContent("#rule-name"), "Block Reddit E2E");
    assert.ok((await page.textContent("#blocked-target"))?.includes("reddit.com"));

    // Confirm killjoyd did NOT close the browser window.
    await new Promise((r) => setTimeout(r, 1_500));
    assert.ok(!page.isClosed(), "Browser page must remain open when extension enforces domain block");
    assert.equal(await page.textContent("#rule-name"), "Block Reddit E2E");
    console.log(
      "PASS: Domain block (reddit.com) showed extension block page and kept browser window open"
    );

    // 3. Add a section rule blocking YouTube Shorts (zero retirement delay).
    const shortsRule = killjoyJson(
      sockPath,
      ["rule", "add", "-"],
      JSON.stringify({
        kind: "block",
        name: "No Shorts E2E",
        target: { any: [{ section: { service: "youtube", section: "shorts" } }] },
        action: [{ do: "block", close: false }],
        retire: { delay_ms: 0 },
      })
    );
    console.log(`Added YouTube Shorts section block: ${shortsRule.rule.id}`);

    // YouTube /watch must stay allowed.
    await page.goto(`https://www.youtube.com:${sitePort}/watch?v=still-allowed`, {
      waitUntil: "domcontentloaded",
    });
    await new Promise((r) => setTimeout(r, 1_000));
    assert.ok(
      page.url().startsWith(`https://www.youtube.com:${sitePort}/watch`),
      `Expected /watch to remain allowed, got ${page.url()}`
    );
    assert.equal(await page.textContent("#page-heading"), "YouTube Watch Allowed");

    // YouTube /shorts must be blocked by the extension.
    const shortsUrl = `https://www.youtube.com:${sitePort}/shorts/xyz123`;
    await gotoAndWaitForBlocked(shortsUrl);
    assert.equal(await page.textContent("#rule-name"), "No Shorts E2E");
    assert.ok(
      (await page.textContent("#blocked-target"))?.includes("youtube.com (shorts)")
    );
    assert.ok((await page.textContent("#original-url"))?.includes("/shorts/xyz123"));
    console.log(
      "PASS: Section rule blocked youtube.com/shorts while allowing youtube.com/watch"
    );

    // 4. Retire the zero-delay Shorts rule -> watch pushes recheck -> blocked page restores automatically!
    killjoy(sockPath, ["rule", "retire", shortsRule.rule.id]);
    await waitForCondition(
      async () =>
        page.url() === shortsUrl &&
        (await page.textContent("#page-heading").catch(() => "")) === "YouTube Shorts Page",
      "restored YouTube Shorts page after zero-delay rule retirement",
      10_000
    );
    console.log("PASS: Retiring zero-delay rule automatically restored the blocked page");

    // 5. A page playing sound: the extension reports `audible`, and the
    //    foreground interval for it says so. A muted tab still counts as
    //    audible, so mute it first.
    await sw.evaluate(async () => {
      const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
      await chrome.tabs.update(tab.id, { muted: true });
    });
    await page.goto(`https://www.youtube.com:${sitePort}/watch?v=audio`, {
      waitUntil: "domcontentloaded",
    });
    assert.equal(await page.textContent("#page-heading"), "YouTube Audio Playing");
    const audibleInterval = await waitForCondition(() => {
      const detail = killjoyJson(sockPath, ["usage", "detail", "--from", "-10m"]);
      return detail.intervals.find((i) => i.service === "youtube" && i.media === true);
    }, "an audible youtube interval in `killjoy usage detail`", 15_000);
    console.log(
      `PASS: The audio page was recorded as audible (basis ${audibleInterval.basis}, ${Math.round((audibleInterval.end - audibleInterval.start) / 1000)}s so far)`
    );

    // Clean up Reddit block before closing.
    killjoy(sockPath, ["rule", "retire", redditRule.rule.id]);

    console.log("ALL LIVE KILLJOYD + CHROMIUM E2E ASSERTIONS PASSED!");
  } catch (err) {
    try {
      console.error("--- killjoy usage detail ---\n" + killjoy(sockPath, ["usage", "detail", "--from", "-10m"]));
      console.error("--- killjoy events ---\n" + killjoy(sockPath, ["events", "--from", "-10m"]));
    } catch {}
    if (killjoydLogs.trim()) {
      console.error("--- killjoyd logs ---\n" + killjoydLogs);
    }
    throw err;
  } finally {
    if (context) {
      await context.close().catch(() => {});
    }
    killjoydProc.kill("SIGINT");
    await new Promise((resolve) => {
      const t = setTimeout(() => {
        if (!killjoydProc.killed) killjoydProc.kill("SIGKILL");
        resolve();
      }, 3_000);
      killjoydProc.once("exit", () => {
        clearTimeout(t);
        resolve();
      });
    });
    siteServer.close();
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error("LIVE E2E FAILED:", err);
  process.exit(1);
});
