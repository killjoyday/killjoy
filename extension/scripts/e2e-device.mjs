#!/usr/bin/env node
// Real Chromium end-to-end test for Mast's browser extension running as a
// standalone Mast device (WebAssembly `mast-node` + sealed IndexedDB SQLite),
// with NO desktop native host installed, talking to local Cloudflare Workers
// (`relay` + `accounts`) and a real `mastd` on its scripted test platform.
//
// Everything lives under `<repo>/.e2e-device` and is deleted on exit.

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import https from "node:https";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";

const here = path.dirname(fileURLToPath(import.meta.url));
const extRoot = path.resolve(here, "..");
const repoRoot = path.resolve(extRoot, "..");
const relayDir = path.join(repoRoot, "relay");
const accountsDir = path.join(repoRoot, "accounts");
const distChromium = path.join(extRoot, "dist", "chromium");
const mastBin = path.join(repoRoot, "target", "debug", "mast");
const mastdBin = path.join(repoRoot, "target", "debug", "mastd");
const EXPECTED_EXT_ID = "fcpddjdedcmfnjfmnoobmnnpjonodbjp";

// Deterministic test-only 32-byte base64url keys for the local accounts Worker.
const TEST_BUNDLE_KEY = "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI";
const TEST_TICKET_KEY = "ERERERERERERERERERERERERERERERERERERERERERE";
const PKCS8_ED25519_PREFIX = Uint8Array.from([
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
]);

function fromBase64Url(s) {
  const padded = s.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (s.length % 4)) % 4);
  return new Uint8Array(Buffer.from(padded, "base64"));
}

async function ed25519PublicKeyFromSeed(seedB64) {
  const seed = fromBase64Url(seedB64);
  const pkcs8 = new Uint8Array(PKCS8_ED25519_PREFIX.length + seed.length);
  pkcs8.set(PKCS8_ED25519_PREFIX, 0);
  pkcs8.set(seed, PKCS8_ED25519_PREFIX.length);
  const priv = await globalThis.crypto.subtle.importKey("pkcs8", pkcs8, { name: "Ed25519" }, true, [
    "sign",
  ]);
  const jwk = await globalThis.crypto.subtle.exportKey("jwk", priv);
  if (!jwk.x) throw new Error("Failed to derive Ed25519 public key");
  return jwk.x;
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      server.close((err) => (err ? reject(err) : resolve(port)));
    });
    server.on("error", reject);
  });
}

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

function randomRuleId() {
  const alphabet = "abcdefghijklmnopqrstuvwxyz234567";
  let id = "r_";
  for (let i = 0; i < 26; i += 1) {
    id += alphabet[Math.floor(Math.random() * alphabet.length)];
  }
  return id;
}

function passesRule(id, domain) {
  const uses = { events: { type: "core/attestation", matching: { kind: "pass", subject: id } } };
  return {
    id,
    kind: "block",
    name: `${domain} block with passes`,
    target: { any: [{ domain }] },
    action: [{ do: "block" }],
    unless: {
      when: {
        all: [
          {
            aggregate: {
              source: uses,
              window: { rolling_ms: 60_000 },
              scope: "local",
              cmp: "at_least",
              value: 1,
            },
          },
          {
            aggregate: {
              source: uses,
              window: "day",
              scope: "local",
              cmp: "under",
              value: 3,
            },
          },
        ],
      },
      grants_ms: 600_000,
    },
    retire: { delay_ms: 0 },
  };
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
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      res.end(
        `<!doctype html><html><head><title>${host}</title></head><body><h1 id="page-heading">${host}</h1></body></html>`
      );
    });
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      resolve({ server, port: addr.port });
    });
  });
}

async function waitForHttp(url, proc, name, timeoutMs = 30_000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (proc.exitCode !== null) {
      throw new Error(`${name} exited early with code ${proc.exitCode}`);
    }
    try {
      const res = await fetch(url, { signal: AbortSignal.timeout(1_000) });
      if (res.ok) return;
    } catch {
      // Wait for listener.
    }
    await new Promise((r) => setTimeout(r, 200));
  }
  throw new Error(`Timed out waiting for ${name} at ${url}`);
}

async function waitForFile(filePath, timeoutMs = 15_000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (fs.existsSync(filePath)) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`Timed out waiting for ${filePath}`);
}

async function waitForCondition(fn, description, timeoutMs = 25_000, intervalMs = 250) {
  const start = Date.now();
  let lastErr;
  while (Date.now() - start < timeoutMs) {
    try {
      const val = await fn();
      if (val) return val;
    } catch (err) {
      lastErr = err;
    }
    await new Promise((r) => setTimeout(r, intervalMs));
  }
  throw new Error(`Timed out waiting for ${description}${lastErr ? `: ${lastErr}` : ""}`);
}

function mast(sockPath, args, input = undefined) {
  return execFileSync(mastBin, ["--socket", sockPath, ...args], {
    encoding: "utf8",
    input,
    stdio: ["pipe", "pipe", "pipe"],
  });
}

function mastJson(sockPath, args, input = undefined) {
  return JSON.parse(mast(sockPath, ["--json", ...args], input));
}

function appendObservation(platformDir, kind) {
  fs.appendFileSync(path.join(platformDir, "observations.jsonl"), `${JSON.stringify(kind)}\n`);
}

async function launchBrowser({
  chromiumExe,
  profileDir,
  isolatedHome,
  isolatedConfig,
  isolatedData,
  sitePort,
}) {
  const context = await chromium.launchPersistentContext(profileDir, {
    executablePath: chromiumExe,
    headless: false,
    ignoreHTTPSErrors: true,
    env: {
      ...process.env,
      HOME: isolatedHome,
      XDG_CONFIG_HOME: isolatedConfig,
      XDG_DATA_HOME: isolatedData,
    },
    args: [
      "--headless=new",
      "--no-sandbox",
      "--no-first-run",
      "--no-default-browser-check",
      `--disable-extensions-except=${distChromium}`,
      `--load-extension=${distChromium}`,
      "--host-resolver-rules=" +
        "MAP *.example.com 127.0.0.1, MAP example.com 127.0.0.1, " +
        "MAP *.youtube.com 127.0.0.1, MAP youtube.com 127.0.0.1, " +
        "MAP *.reddit.com 127.0.0.1, MAP reddit.com 127.0.0.1, " +
        "MAP *.vimeo.com 127.0.0.1, MAP vimeo.com 127.0.0.1",
      "--ignore-certificate-errors",
    ],
  });

  let sw = context.serviceWorkers()[0];
  if (!sw) {
    sw = await context.waitForEvent("serviceworker", { timeout: 15_000 });
  }
  const extId = new URL(sw.url()).host;
  assert.equal(extId, EXPECTED_EXT_ID, "extension ID should match pinned manifest key");

  // Keep a small extension control page open so every call goes through real
  // `chrome.runtime.sendMessage` / `chrome.runtime.connect` from an extension origin.
  const controlPage = await context.newPage();
  await controlPage.goto(`chrome-extension://${extId}/popup.html`, {
    waitUntil: "domcontentloaded",
  });

  const sendMsg = (msg) =>
    controlPage.evaluate(
      (payload) =>
        new Promise((resolve, reject) => {
          chrome.runtime.sendMessage(payload, (resp) => {
            if (chrome.runtime.lastError) {
              reject(new Error(chrome.runtime.lastError.message));
            } else {
              resolve(resp);
            }
          });
        }),
      msg
    );

  const api = (method, apiPath, body = undefined) =>
    sendMsg({ type: "mast/api", method, path: apiPath, ...(body !== undefined ? { body } : {}) });

  const mode = () => sendMsg({ type: "mast/mode" });

  // Open a real `mast/watch` port and record incoming messages on window.__watchEvents.
  await controlPage.evaluate(() => {
    window.__watchEvents = [];
    const p = chrome.runtime.connect({ name: "mast/watch" });
    p.onMessage.addListener((m) => {
      window.__watchEvents.push(m);
    });
    window.__watchPort = p;
  });

  const getWatchEvents = () => controlPage.evaluate(() => window.__watchEvents.slice());

  const browsePage = context.pages().find((p) => p !== controlPage) ?? (await context.newPage());
  await browsePage.bringToFront();

  return {
    context,
    extId,
    sw,
    controlPage,
    browsePage,
    sendMsg,
    api,
    mode,
    getWatchEvents,
    siteUrl: (host, p = "/") => `https://${host}:${sitePort}${p}`,
  };
}

async function main() {
  for (const bin of [mastBin, mastdBin]) {
    if (!fs.existsSync(bin)) {
      throw new Error(`Missing ${bin}; build and pull mastd and mast first.`);
    }
  }
  if (!fs.existsSync(path.join(distChromium, "mast_extension_bg.wasm"))) {
    throw new Error(`Missing built extension in ${distChromium}; run \`pnpm run build\` first.`);
  }

  const chromiumExe = findChromiumExecutable();
  console.log(`Using Chromium: ${chromiumExe}`);

  const workDir = path.join(repoRoot, ".e2e-device");
  fs.rmSync(workDir, { recursive: true, force: true });
  fs.mkdirSync(workDir, { recursive: true });

  const isolatedHome = path.join(workDir, "home");
  const isolatedConfig = path.join(workDir, "config");
  const isolatedData = path.join(workDir, "data");
  fs.mkdirSync(isolatedHome, { recursive: true });
  fs.mkdirSync(isolatedConfig, { recursive: true });
  fs.mkdirSync(isolatedData, { recursive: true });

  const relayPort = await getFreePort();
  const accountsPort = await getFreePort();
  const relayUrl = `http://127.0.0.1:${relayPort}`;
  const accountsUrl = `http://127.0.0.1:${accountsPort}`;
  const ticketPubB64 = await ed25519PublicKeyFromSeed(TEST_TICKET_KEY);

  const relayPersistDir = path.join(workDir, "wrangler-relay");
  const accountsPersistDir = path.join(workDir, "wrangler-accounts");
  const mastdDataDir = path.join(workDir, "mastd-data");
  const mastdPlatformDir = path.join(workDir, "mastd-platform");
  const mastdSock = path.join(workDir, "mastd.sock");
  fs.mkdirSync(mastdDataDir, { recursive: true });
  fs.mkdirSync(mastdPlatformDir, { recursive: true });

  const { server: siteServer, port: sitePort } = await startSiteServer(workDir);
  const children = [];
  let activeContext = null;

  const relayLogs = [];
  const accountsLogs = [];
  const mastdLogs = [];

  try {
    // 1. Apply accounts D1 migrations and start local relay + accounts Workers.
    execFileSync(
      "pnpm",
      [
        "exec",
        "wrangler",
        "d1",
        "migrations",
        "apply",
        "mast-accounts",
        "--local",
        "--env",
        "test",
        "--persist-to",
        accountsPersistDir,
      ],
      { cwd: accountsDir, stdio: "pipe" }
    );

    const relayProc = spawn(
      "pnpm",
      [
        "exec",
        "wrangler",
        "dev",
        "--env",
        "test",
        "--ip",
        "127.0.0.1",
        "--port",
        String(relayPort),
        "--persist-to",
        relayPersistDir,
        "--var",
        "SIGNUP_TOKEN:test",
        "--var",
        `SIGNUP_TICKET_KEYS:${ticketPubB64}`,
        "--show-interactive-dev-session=false",
      ],
      { cwd: relayDir, stdio: ["ignore", "pipe", "pipe"] }
    );
    children.push(relayProc);
    relayProc.stderr.on("data", (d) => relayLogs.push(d.toString()));
    relayProc.stdout.on("data", (d) => relayLogs.push(d.toString()));
    await waitForHttp(`${relayUrl}/v1/time`, relayProc, "local relay");
    console.log(`Local relay ready at ${relayUrl}`);

    const accountsProc = spawn(
      "pnpm",
      [
        "exec",
        "wrangler",
        "dev",
        "--env",
        "test",
        "--ip",
        "127.0.0.1",
        "--port",
        String(accountsPort),
        "--persist-to",
        accountsPersistDir,
        "--var",
        `BUNDLE_KEY:${TEST_BUNDLE_KEY}`,
        "--var",
        `TICKET_SIGNING_KEY:${TEST_TICKET_KEY}`,
        "--var",
        `RELAY_URL:${relayUrl}`,
        "--var",
        "DEV_EMAIL_OUTBOX:1",
        "--show-interactive-dev-session=false",
      ],
      { cwd: accountsDir, stdio: ["ignore", "pipe", "pipe"] }
    );
    children.push(accountsProc);
    accountsProc.stderr.on("data", (d) => accountsLogs.push(d.toString()));
    accountsProc.stdout.on("data", (d) => accountsLogs.push(d.toString()));
    await waitForHttp(`${accountsUrl}/`, accountsProc, "local accounts");
    console.log(`Local accounts ready at ${accountsUrl}`);

    // 2. Start real `mastd` on scripted platform and create an account.
    // Match Chromium's local IANA time zone so `zone: "device"` daily shared
    // limits share the same day window across both devices.
    const localZone = Intl.DateTimeFormat().resolvedOptions().timeZone || "Etc/UTC";
    const mastdProc = spawn(
      mastdBin,
      [
        "--data-dir",
        mastdDataDir,
        "--socket",
        mastdSock,
        "--test-platform",
        mastdPlatformDir,
        "--no-dashboard",
        "--zone",
        localZone,
        "--device-name",
        "Desktop",
      ],
      { stdio: ["ignore", "pipe", "pipe"] }
    );
    children.push(mastdProc);
    mastdProc.stderr.on("data", (d) => mastdLogs.push(d.toString()));
    await waitForFile(mastdSock);

    mast(mastdSock, [
      "account",
      "create",
      "--relay",
      relayUrl,
      "--signup-token",
      "test",
      "--device-name",
      "Desktop",
    ]);
    console.log("Created account on real mastd (Desktop)");

    // =========================================================================
    // Test 1 & 2: Fresh install -> mode "none", then standalone mode + local block
    // =========================================================================
    {
      const standaloneProfile = path.join(workDir, "profile-standalone");
      const b = await launchBrowser({
        chromiumExe,
        profileDir: standaloneProfile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
      });
      activeContext = b.context;

      const initialMode = await b.mode();
      assert.deepEqual(initialMode, { mode: "none" }, "fresh install without native host is 'none'");
      console.log("PASS 1: Fresh install with no native host starts in mode 'none'");

      const standResp = await b.sendMsg({ type: "mast/standalone" });
      assert.equal(standResp.ok, true);
      assert.equal(standResp.mode, "device");
      assert.equal((await b.mode()).mode, "device");

      const addRes = await b.api("POST", "/rules", {
        kind: "block",
        name: "Standalone Reddit block",
        target: { any: [{ domain: "reddit.com" }] },
        action: [{ do: "block" }],
        retire: { delay_ms: 0 },
      });
      assert.equal(addRes.status, 200, `standalone rule add failed: ${JSON.stringify(addRes)}`);

      await b.browsePage.bringToFront();
      await b.browsePage.goto(b.siteUrl("reddit.com", "/"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        () => b.browsePage.url().startsWith(`chrome-extension://${b.extId}/blocked.html`),
        "standalone block redirect"
      );
      console.log("PASS 2: Standalone ('Use on this browser only') enforces local rules");

      await b.context.close();
      activeContext = null;
    }

    // =========================================================================
    // Test 3–8: Paired browser device with real mastd over local relay
    // =========================================================================
    const pairedProfile = path.join(workDir, "profile-paired");
    let b = await launchBrowser({
      chromiumExe,
      profileDir: pairedProfile,
      isolatedHome,
      isolatedConfig,
      isolatedData,
      sitePort,
    });
    activeContext = b.context;

    assert.equal((await b.mode()).mode, "none");

    // Test 3: Pair with real mastd
    const pairStart = await b.api("POST", "/pairing/start", {
      relay: relayUrl,
      device_name: "Chromium",
    });
    assert.equal(pairStart.status, 200, `POST /pairing/start failed: ${JSON.stringify(pairStart)}`);
    const pairingCode = pairStart.body.code;
    assert.ok(typeof pairingCode === "string" && pairingCode.length > 0, "expected pairing code");

    mast(mastdSock, ["pair", "accept", "--yes", pairingCode]);

    await waitForCondition(async () => {
      const m = await b.mode();
      return m.mode === "device";
    }, "extension to enter 'device' mode after pairing");

    const extStatus = await b.api("GET", "/status");
    assert.equal(extStatus.status, 200);
    assert.ok(extStatus.body.account, "extension status should include joined account");
    assert.equal(extStatus.body.capabilities.platform, "browser");
    const extDeviceId = extStatus.body.device;
    const extAccountId = extStatus.body.account.account;
    assert.ok(extDeviceId && extAccountId);

    const devicesOnMastd = await waitForCondition(() => {
      const list = mastJson(mastdSock, ["devices"]);
      return list.devices?.some((d) => d.id === extDeviceId) ? list : null;
    }, "mastd devices list to include browser device");
    assert.ok(devicesOnMastd);
    console.log(`PASS 3: Paired browser device (${extDeviceId}) with real mastd`);

    // Test 4: Usage sync in both directions
    await b.browsePage.bringToFront();
    await b.browsePage.goto(b.siteUrl("www.youtube.com", "/watch?v=e2e"), {
      waitUntil: "domcontentloaded",
    });
    await new Promise((r) => setTimeout(r, 3_200));
    await b.browsePage.goto(b.siteUrl("example.com", "/away"), {
      waitUntil: "domcontentloaded",
    });

    const mastdUsage = await waitForCondition(() => {
      const u = mastJson(mastdSock, ["usage", "--by", "service"]);
      const yt = u.groups?.find((g) => g.key === "youtube");
      return yt && yt.seconds >= 1 ? yt : null;
    }, "YouTube usage from browser extension to sync to mastd");
    console.log(`PASS 4a: Browser usage synced to mastd (youtube=${mastdUsage.seconds}s)`);

    // Now record usage on mastd's scripted platform and see it in the extension
    appendObservation(mastdPlatformDir, "active");
    appendObservation(mastdPlatformDir, {
      foreground: { app: "chromium", domain: "reddit.com" },
    });
    await new Promise((r) => setTimeout(r, 3_000));
    appendObservation(mastdPlatformDir, { foreground: null });

    const dayStart = new Date(Date.now() - 12 * 3_600_000);
    const extUsage = await waitForCondition(async () => {
      const res = await b.api(
        "GET",
        `/usage/summary?from=${dayStart.getTime()}&to=${Date.now() + 60_000}&group_by=domain`
      );
      if (res.status !== 200) return null;
      const group = res.body.groups?.find((g) => g.key === "reddit.com");
      return group && group.seconds >= 1 ? group : null;
    }, "mastd usage to sync to browser extension");
    console.log(`PASS 4b: mastd usage synced to browser extension (reddit.com=${extUsage.seconds}s)`);

    // Test 5: Remote block + ways through (pass) from block page + live mast/watch
    const watchBefore = (await b.getWatchEvents()).length;
    const passRuleId = randomRuleId();
    mast(mastdSock, ["rule", "add", "-"], JSON.stringify(passesRule(passRuleId, "reddit.com")));

    await waitForCondition(async () => {
      const events = await b.getWatchEvents();
      return events.slice(watchBefore).some((e) => e.kind === "rules" || e.kind === "decision");
    }, "mast/watch port to receive rules/decision event");

    await b.browsePage.bringToFront();
    await b.browsePage.goto(b.siteUrl("reddit.com", "/r/rust"), {
      waitUntil: "domcontentloaded",
    });
    await waitForCondition(
      () => b.browsePage.url().startsWith(`chrome-extension://${b.extId}/blocked.html`),
      "remote reddit.com block to redirect to blocked.html"
    );
    await b.browsePage.waitForLoadState("domcontentloaded");

    // Use a pass directly from blocked.html via chrome.runtime.sendMessage mast/api!
    const wayResp = await b.browsePage.evaluate(
      (ruleId) =>
        new Promise((resolve, reject) => {
          chrome.runtime.sendMessage(
            {
              type: "mast/api",
              method: "POST",
              path: `/rules/${ruleId}/way`,
              body: { use: "pass" },
            },
            (resp) => {
              if (chrome.runtime.lastError) reject(new Error(chrome.runtime.lastError.message));
              else resolve(resp);
            }
          );
        }),
      passRuleId
    );
    assert.equal(wayResp.status, 200, `using pass from blocked.html failed: ${JSON.stringify(wayResp)}`);

    await waitForCondition(
      () => b.browsePage.url().startsWith(b.siteUrl("reddit.com", "/r/rust")),
      "blocked tab to restore automatically after using a pass"
    );
    console.log("PASS 5: Remote block enforced, mast/watch notified, and pass from block page restored tab");

    // Test 6: Shared daily limit (10s on vimeo.com) used partly on mastd + partly on Chromium trips on BOTH
    const sharedRuleAdded = mastJson(
      mastdSock,
      ["rule", "add", "-"],
      JSON.stringify({
        kind: "block",
        name: "Vimeo 10s shared limit",
        target: { any: [{ domain: "vimeo.com" }] },
        when: {
          aggregate: {
            source: "target_seconds",
            window: "day",
            scope: "shared",
            cmp: "at_least",
            value: 10,
          },
        },
        action: [{ do: "block" }],
        retire: { delay_ms: 0 },
      })
    );
    const sharedRuleId = sharedRuleAdded.rule.id;

    // Spend ~6s on mastd first.
    appendObservation(mastdPlatformDir, "active");
    appendObservation(mastdPlatformDir, {
      foreground: { app: "chromium", domain: "vimeo.com" },
    });
    await new Promise((r) => setTimeout(r, 6_000));
    appendObservation(mastdPlatformDir, { foreground: null });

    // Now spend the remaining ~5s in Chromium; it should trip and redirect to blocked.html!
    await b.browsePage.bringToFront();
    await b.browsePage.goto(b.siteUrl("vimeo.com", "/123"), { waitUntil: "domcontentloaded" });
    await waitForCondition(
      () => b.browsePage.url().startsWith(`chrome-extension://${b.extId}/blocked.html`),
      "shared 10s vimeo.com limit to trip in Chromium",
      25_000
    );

    // And verify mastd ALSO sees the shared limit tripped!
    try {
      await waitForCondition(() => {
        const rules = mastJson(mastdSock, ["rules"]).rules ?? [];
        const r = rules.find((entry) => entry.rule.id === sharedRuleId);
        return r && r.in_force === true ? r : null;
      }, "shared 10s vimeo.com limit to trip on mastd", 20_000);
    } catch (err) {
      console.error("mastd rule state:", JSON.stringify(mastJson(mastdSock, ["rules"]).rules?.find((e) => e.rule.id === sharedRuleId)));
      console.error("ext rule state:", JSON.stringify((await b.api("GET", `/rules/${sharedRuleId}/explain`)).body));
      console.error("ext rules:", JSON.stringify((await b.api("GET", "/rules")).body.rules?.find((e) => e.rule.id === sharedRuleId)));
      throw err;
    }
    console.log("PASS 6: Shared daily limit used partly on each device tripped on both");

    // Test 7: Full browser/worker restart preserves account, device id, rules, and closed intervals
    await b.browsePage.goto(b.siteUrl("example.com", "/persist-check"), {
      waitUntil: "domcontentloaded",
    });
    await new Promise((r) => setTimeout(r, 2_500));
    await b.browsePage.goto(b.siteUrl("www.youtube.com", "/watch?v=close-example"), {
      waitUntil: "domcontentloaded",
    });
    // Allow snapshot persistence timer (1s) to write the sealed SQLite image to IndexedDB.
    await new Promise((r) => setTimeout(r, 2_200));

    const beforeRestartSummary = await b.api(
      "GET",
      `/usage/summary?from=${dayStart.getTime()}&to=${Date.now() + 60_000}&group_by=domain`
    );
    const exampleBeforeSec =
      beforeRestartSummary.body.groups?.find((g) => g.key === "example.com")?.seconds ?? 0;
    assert.ok(exampleBeforeSec >= 1, `expected >=1s example.com usage, got ${exampleBeforeSec}`);

    // Close Chromium completely and relaunch on the exact same profile!
    await b.context.close();
    activeContext = null;

    b = await launchBrowser({
      chromiumExe,
      profileDir: pairedProfile,
      isolatedHome,
      isolatedConfig,
      isolatedData,
      sitePort,
    });
    activeContext = b.context;

    assert.equal((await b.mode()).mode, "device", "mode should resume as 'device' after restart");
    const afterStatus = await b.api("GET", "/status");
    assert.equal(afterStatus.body.device, extDeviceId, "device id should persist across restart");
    assert.equal(afterStatus.body.account?.account, extAccountId, "account id should persist");

    const afterRules = await b.api("GET", "/rules");
    assert.ok(
      afterRules.body.rules.some((r) => r.rule.id === sharedRuleId),
      "rules should persist across restart"
    );
    const afterSummary = await b.api(
      "GET",
      `/usage/summary?from=${dayStart.getTime()}&to=${Date.now() + 60_000}&group_by=domain`
    );
    const exampleAfterSec =
      afterSummary.body.groups?.find((g) => g.key === "example.com")?.seconds ?? 0;
    assert.ok(
      exampleAfterSec >= exampleBeforeSec,
      `closed interval lost across restart: before=${exampleBeforeSec}s after=${exampleAfterSec}s`
    );
    console.log(
      `PASS 7: Restart kept account, device id, rules, and closed intervals (example.com=${exampleAfterSec}s)`
    );

    // Test 8: Revocation from mastd is detected promptly
    mast(mastdSock, ["device", "revoke", extDeviceId]);
    await waitForCondition(async () => {
      const s = await b.api("GET", "/status");
      return s.status === 200 && s.body.account?.revoked === true ? s.body : null;
    }, "extension to detect revocation", 20_000);
    console.log("PASS 8: Revocation from mastd detected promptly by browser device");

    await b.context.close();
    activeContext = null;

    // =========================================================================
    // Test 9 & 10: Sign-in through local accounts Worker + later desktop install takeover
    // =========================================================================
    {
      const signinProfile = path.join(workDir, "profile-signin");
      const s = await launchBrowser({
        chromiumExe,
        profileDir: signinProfile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
      });
      activeContext = s.context;

      assert.equal((await s.mode()).mode, "none");

      // Point the extension node at the local accounts Worker.
      await s.controlPage.evaluate(
        (url) =>
          new Promise((resolve) => {
            chrome.storage.local.set({ mast_accounts_url_override: url }, () => resolve());
          }),
        accountsUrl
      );

      const linkStart = await s.api("POST", "/account/link/start", { purpose: "join" });
      assert.equal(
        linkStart.status,
        200,
        `POST /account/link/start failed: ${JSON.stringify(linkStart)}`
      );
      const { url: linkUrl, check_code: checkCode } = linkStart.body;
      assert.ok(typeof linkUrl === "string" && linkUrl.startsWith(`${accountsUrl}/link/`));
      assert.ok(typeof checkCode === "string" && checkCode.length > 0);

      // Complete email sign-in and approve the link in a Chromium tab.
      const email = "extension-e2e@example.com";
      const authPage = await s.context.newPage();
      await authPage.goto(`${accountsUrl}/`, { waitUntil: "domcontentloaded" });
      await authPage.fill("#signin-email", email);
      await authPage.click('#email-start-form button[type="submit"]');

      const emailCode = await waitForCondition(async () => {
        const res = await fetch(`${accountsUrl}/__dev/outbox`);
        if (!res.ok) return null;
        const { messages } = await res.json();
        const msg = messages.find((m) => m.to_email === email);
        const match = msg?.text_body?.match(/\b(\d{6})\b/);
        return match ? match[1] : null;
      }, "email verification code in /__dev/outbox");

      await authPage.fill("#verify-code", emailCode);
      await authPage.click('#email-verify-form button[type="submit"]');
      await authPage.waitForURL("**/account", { timeout: 15_000 });

      await authPage.goto(linkUrl, { waitUntil: "domcontentloaded" });
      const shownCode = (await authPage.locator("#link-check-code").textContent())?.trim();
      assert.equal(shownCode, checkCode, "link page check code should match extension's code");
      await authPage.click("#link-approve-btn");

      await waitForCondition(async () => {
        const m = await s.mode();
        return m.mode === "device";
      }, "extension to create/join account via sign-in link", 25_000);

      const signedInStatus = await s.api("GET", "/status");
      assert.equal(signedInStatus.status, 200);
      assert.ok(signedInStatus.body.account?.account, "sign-in should create and join an account");
      const signedInDeviceId = signedInStatus.body.device;
      console.log(
        `PASS 9: Sign-in via local accounts Worker created account (${signedInStatus.body.account.account})`
      );

      // Test 10: Desktop service installed later takes over cleanly with replaced_device notice
      const hostManifestDir = path.join(signinProfile, "NativeMessagingHosts");
      fs.mkdirSync(hostManifestDir, { recursive: true });
      execFileSync(
        mastBin,
        [
          "--socket",
          mastdSock,
          "browser",
          "install",
          "--chromium",
          "--host-binary",
          mastBin,
          "--manifest-dir",
          hostManifestDir,
        ],
        {
          stdio: "pipe",
          env: {
            ...process.env,
            HOME: isolatedHome,
            XDG_CONFIG_HOME: isolatedConfig,
            XDG_DATA_HOME: isolatedData,
          },
        }
      );

      const takeover = await s.sendMsg({ type: "mast/probe_service" });
      assert.equal(takeover.mode, "service", `expected transition to service mode: ${JSON.stringify(takeover)}`);
      assert.equal(takeover.replaced_device?.device, signedInDeviceId);
      assert.ok(
        takeover.replaced_device?.message?.includes("Devices"),
        "replaced_device notice should tell user to remove browser from Devices screen"
      );
      const apiAfterTakeover = await s.api("GET", "/status");
      assert.equal(apiAfterTakeover.status, 503, "device API must stop serving once desktop service takes over");
      console.log("PASS 10: Later desktop service install stopped browser device with replaced_device notice");

      await s.context.close();
      activeContext = null;
    }

    console.log("ALL EXTENSION DEVICE-MODE E2E ASSERTIONS PASSED!");
  } catch (err) {
    console.error("E2E FAILURE:", err);
    if (mastdLogs.length) console.error("mastd stderr:\n", mastdLogs.join("").slice(-3000));
    if (relayLogs.length) console.error("relay logs:\n", relayLogs.join("").slice(-2000));
    if (accountsLogs.length) console.error("accounts logs:\n", accountsLogs.join("").slice(-2000));
    throw err;
  } finally {
    if (activeContext) {
      await activeContext.close().catch(() => {});
    }
    siteServer.close();
    for (const child of children) {
      if (child.exitCode === null) {
        child.kill("SIGTERM");
      }
    }
    await new Promise((r) => setTimeout(r, 400));
    for (const child of children) {
      if (child.exitCode === null) {
        child.kill("SIGKILL");
      }
    }
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
