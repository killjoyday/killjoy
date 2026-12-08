// Shared helpers for real-Chromium extension end-to-end suites
// (`e2e-device.mjs` and `e2e-integrated.mjs`).

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import https from "node:https";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";

const here = path.dirname(fileURLToPath(import.meta.url));
export const extRoot = path.resolve(here, "..");
export const repoRoot = path.resolve(extRoot, "..");
export const relayDir = path.join(repoRoot, "relay");
export const accountsDir = path.join(repoRoot, "accounts");
export const distChromium = path.join(extRoot, "dist", "chromium");
export const killjoyBin = path.join(repoRoot, "target", "debug", "killjoy");
export const killjoydBin = path.join(repoRoot, "target", "debug", "killjoyd");
export const relayProxyBin = path.join(repoRoot, "target", "debug", "examples", "relay-proxy");
export const shotsDir = path.join(repoRoot, "design", "extension", "integrated");
export const SAVE_SCREENSHOTS = process.env.SCREENSHOTS === "1";
export const EXPECTED_EXT_ID = "fcogpoomfjeebnebnmddbbhcmgcnokhi";

// Deterministic test-only 32-byte base64url keys for the local accounts Worker.
export const TEST_BUNDLE_KEY = "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI";
export const TEST_TICKET_KEY = "ERERERERERERERERERERERERERERERERERERERERERE";
const PKCS8_ED25519_PREFIX = Uint8Array.from([
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
]);

function fromBase64Url(s) {
  const padded = s.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (s.length % 4)) % 4);
  return new Uint8Array(Buffer.from(padded, "base64"));
}

export async function ed25519PublicKeyFromSeed(seedB64) {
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

export function getFreePort() {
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

export function findChromiumExecutable() {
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

export function randomRuleId() {
  const alphabet = "abcdefghijklmnopqrstuvwxyz234567";
  let id = "r_";
  for (let i = 0; i < 26; i += 1) {
    id += alphabet[Math.floor(Math.random() * alphabet.length)];
  }
  return id;
}

export function passesRule(id, domain) {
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

export function startSiteServer(workDir, { extId = EXPECTED_EXT_ID } = {}) {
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
      if (urlPath === "/frame-test") {
        res.end(
          `<!doctype html><html><head><title>Frame Test</title></head><body>` +
            `<h1 id="page-heading">Frame Test</h1>` +
            `<iframe id="frame-app" src="chrome-extension://${extId}/app.html"></iframe>` +
            `<iframe id="frame-blocked" src="chrome-extension://${extId}/blocked.html?rule=r_test&name=Test&domain=reddit.com&url=https://reddit.com/"></iframe>` +
            `</body></html>`
        );
        return;
      }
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

export async function waitForHttp(url, proc, name, timeoutMs = 30_000) {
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

export async function waitForFile(filePath, timeoutMs = 15_000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (fs.existsSync(filePath)) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`Timed out waiting for ${filePath}`);
}

export async function waitForCondition(fn, description, timeoutMs = 25_000, intervalMs = 250) {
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

export function killjoy(sockPath, args, input = undefined) {
  return execFileSync(killjoyBin, ["--socket", sockPath, ...args], {
    encoding: "utf8",
    input,
    stdio: ["pipe", "pipe", "pipe"],
  });
}

export function killjoyJson(sockPath, args, input = undefined) {
  return JSON.parse(killjoy(sockPath, ["--json", ...args], input));
}

export function killjoydApi(sockPath, method, apiPath, body = undefined) {
  return new Promise((resolve, reject) => {
    const payload = body === undefined ? null : JSON.stringify(body);
    const req = http.request(
      {
        socketPath: sockPath,
        path: apiPath,
        method,
        headers: payload
          ? {
              "content-type": "application/json",
              "content-length": Buffer.byteLength(payload),
            }
          : {},
      },
      (res) => {
        let out = "";
        res.setEncoding("utf8");
        res.on("data", (c) => {
          out += c;
        });
        res.on("end", () => {
          let parsed = out;
          try {
            parsed = out ? JSON.parse(out) : null;
          } catch {}
          resolve({ status: res.statusCode ?? 0, body: parsed });
        });
      }
    );
    req.on("error", reject);
    if (payload) req.write(payload);
    req.end();
  });
}

export function appendObservation(platformDir, kind) {
  fs.appendFileSync(path.join(platformDir, "observations.jsonl"), `${JSON.stringify(kind)}\n`);
}

export async function holdButton(page, locator, ms = 1250) {
  await locator.waitFor({ state: "visible", timeout: 8_000 });
  const box = await locator.boundingBox();
  assert.ok(box, "HoldButton has no bounding box");
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.waitForTimeout(ms);
  await page.mouse.up();
}

export async function settlePage(page) {
  await page.evaluate(() => document.fonts?.ready).catch(() => {});
  await page.waitForTimeout(180);
}

export async function capturePage(
  page,
  name,
  { sizes = [390, 1280], themes = ["light", "dark"] } = {}
) {
  if (!SAVE_SCREENSHOTS) return;
  fs.mkdirSync(shotsDir, { recursive: true });
  const prevViewport = page.viewportSize();
  for (const width of sizes) {
    const height = width <= 420 ? 844 : 800;
    await page.setViewportSize({ width, height });
    for (const theme of themes) {
      await page.emulateMedia({ colorScheme: theme });
      await settlePage(page);
      const suffix =
        themes.length === 1
          ? `${name}-${width}.png`
          : `${name}-${width}-${theme}.png`;
      await page.screenshot({
        path: path.join(shotsDir, suffix),
        fullPage: false,
      });
    }
  }
  await page.emulateMedia({ colorScheme: "light" });
  if (prevViewport) {
    await page.setViewportSize(prevViewport);
  }
}

export async function capturePopup(page, name) {
  if (!SAVE_SCREENSHOTS) return;
  fs.mkdirSync(shotsDir, { recursive: true });
  const prevViewport = page.viewportSize();
  await page.setViewportSize({ width: 360, height: 580 });
  for (const theme of ["light", "dark"]) {
    await page.emulateMedia({ colorScheme: theme });
    await settlePage(page);
    await page.screenshot({
      path: path.join(shotsDir, `${name}-${theme}.png`),
      fullPage: true,
    });
  }
  await page.emulateMedia({ colorScheme: "light" });
  if (prevViewport) {
    await page.setViewportSize(prevViewport);
  }
}

export async function addDomainInMatcherAdder(page, domain) {
  await page.getByRole("combobox", { name: "Kind", exact: true }).first().selectOption("domain");
  await page.getByRole("combobox", { name: "Domain", exact: true }).first().fill(domain);
  await page.getByRole("button", { name: "Add", exact: true }).first().click();
}

export async function authenticateEmailAccount(context, accountsUrl, email) {
  const authPage = await context.newPage();
  await authPage.goto(`${accountsUrl}/`, { waitUntil: "domcontentloaded" });
  await authPage.fill("#signin-email", email);
  await authPage.click('#email-start-form button[type="submit"]');
  const emailCode = await waitForCondition(async () => {
    const res = await fetch(`${accountsUrl}/__dev/outbox`);
    if (!res.ok) return null;
    const { messages } = await res.json();
    const matches = messages.filter((m) => m.to_email === email);
    const msg = matches[matches.length - 1];
    const match = msg?.text_body?.match(/\b(\d{6})\b/);
    return match ? match[1] : null;
  }, `email verification code for ${email} in /__dev/outbox`);
  await authPage.fill("#verify-code", emailCode);
  await authPage.click('#email-verify-form button[type="submit"]');
  await authPage.waitForURL("**/account", { timeout: 15_000 });
  return authPage;
}

export async function startRelayProxy(upstreamUrl) {
  if (!fs.existsSync(relayProxyBin)) {
    throw new Error(`Missing ${relayProxyBin}; build and pull relay-proxy first.`);
  }
  const controlPort = await getFreePort();
  const proc = spawn(relayProxyBin, [upstreamUrl, String(controlPort)], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  let out = "";
  const logs = [];
  proc.stdout.on("data", (d) => {
    const s = d.toString();
    out += s;
    logs.push(s);
  });
  proc.stderr.on("data", (d) => logs.push(d.toString()));

  const proxyUrl = await waitForCondition(() => {
    if (proc.exitCode !== null) {
      throw new Error(`relay-proxy exited early (${proc.exitCode}): ${logs.join("")}`);
    }
    const m = out.match(/relay through the proxy:\s*(http:\/\/127\.0\.0\.1:\d+)/);
    return m ? m[1] : null;
  }, "relay-proxy startup", 15_000, 100);

  const controlUrl = `http://127.0.0.1:${controlPort}`;
  await waitForHttp(`${controlUrl}/withheld`, proc, "relay-proxy control");

  async function command(cmdPath) {
    const res = await fetch(`${controlUrl}${cmdPath}`);
    const text = await res.text();
    if (!res.ok) {
      throw new Error(`relay-proxy ${cmdPath} failed (${res.status}): ${text}`);
    }
    return text;
  }

  async function stop() {
    if (proc.exitCode === null) {
      proc.kill("SIGTERM");
      await new Promise((r) => setTimeout(r, 250));
      if (proc.exitCode === null) proc.kill("SIGKILL");
    }
  }

  return {
    proc,
    proxyUrl,
    controlUrl,
    logs,
    holdEvents: (streamId, senderId) =>
      command(`/hold-events?stream=${encodeURIComponent(streamId)}&sender=${encodeURIComponent(senderId)}`),
    release: () => command("/release"),
    withheld: () => command("/withheld"),
    stop,
  };
}

export async function startLocalServices(workDir, { enableDashboard = false } = {}) {
  const relayPort = await getFreePort();
  const accountsPort = await getFreePort();
  const relayUrl = `http://127.0.0.1:${relayPort}`;
  const accountsUrl = `http://127.0.0.1:${accountsPort}`;
  const ticketPubB64 = await ed25519PublicKeyFromSeed(TEST_TICKET_KEY);

  const relayPersistDir = path.join(workDir, "wrangler-relay");
  const accountsPersistDir = path.join(workDir, "wrangler-accounts");
  const children = [];
  const relayLogs = [];
  const accountsLogs = [];
  const killjoydLogs = [];

  // Apply accounts D1 migrations and start local relay + accounts Workers.
  execFileSync(
    "pnpm",
    [
      "exec",
      "wrangler",
      "d1",
      "migrations",
      "apply",
      "killjoy-accounts",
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

  const localZone = Intl.DateTimeFormat().resolvedOptions().timeZone || "Etc/UTC";

  let killjoydIndex = 0;

  async function startKilljoydInstance(name, { dashboard = false } = {}) {
    // Keep Unix socket paths short enough for Linux SUN_LEN (108 bytes) even inside deep worktree paths.
    const instDir = path.join(workDir, `m${killjoydIndex++}`);
    const dataDir = path.join(instDir, "d");
    const platformDir = path.join(instDir, "p");
    const sockPath = path.join(instDir, "s");
    fs.mkdirSync(dataDir, { recursive: true });
    fs.mkdirSync(platformDir, { recursive: true });
    const args = [
      "--data-dir",
      dataDir,
      "--socket",
      sockPath,
      "--test-platform",
      platformDir,
      "--zone",
      localZone,
      "--device-name",
      name,
    ];
    if (dashboard) {
      args.push("--dashboard-port", "0");
    } else {
      args.push("--no-dashboard");
    }
    const startProc = async () => {
      const proc = spawn(killjoydBin, args, { stdio: ["ignore", "pipe", "pipe"] });
      children.push(proc);
      proc.stderr.on("data", (d) => killjoydLogs.push(`[${name}] ${d.toString()}`));
      await waitForFile(sockPath);
      return proc;
    };
    let proc = await startProc();
    const stop = async () => {
      if (proc.exitCode === null) {
        proc.kill("SIGTERM");
        await waitForCondition(() => proc.exitCode !== null, `${name} killjoyd to stop`, 10_000, 100);
      }
      fs.rmSync(sockPath, { force: true });
    };
    const restart = async () => {
      await stop();
      proc = await startProc();
    };
    return {
      get proc() {
        return proc;
      },
      sockPath,
      dataDir,
      platformDir,
      stop,
      restart,
    };
  }

  const desktop = await startKilljoydInstance("Desktop", { dashboard: enableDashboard });
  killjoy(desktop.sockPath, [
    "account",
    "create",
    "--relay",
    relayUrl,
    "--signup-token",
    "test",
    "--device-name",
    "Desktop",
  ]);

  async function stopAll() {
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
  }

  return {
    relayUrl,
    accountsUrl,
    killjoydSock: desktop.sockPath,
    killjoydPlatformDir: desktop.platformDir,
    killjoydDataDir: desktop.dataDir,
    startKilljoydInstance,
    relayLogs,
    accountsLogs,
    killjoydLogs,
    stopAll,
  };
}

export function installNativeHostManifest({
  sockPath,
  profileDir,
  isolatedHome,
  isolatedConfig,
  isolatedData,
}) {
  const hostManifestDir = path.join(profileDir, "NativeMessagingHosts");
  fs.mkdirSync(hostManifestDir, { recursive: true });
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
  return hostManifestDir;
}

export async function launchBrowser({
  chromiumExe,
  profileDir,
  isolatedHome,
  isolatedConfig,
  isolatedData,
  sitePort,
  controlPagePath = "popup.html",
  allowedOrigins = [],
  onError = null,
  onForeignRequest = null,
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
        "MAP *.vimeo.com 127.0.0.1, MAP vimeo.com 127.0.0.1, " +
        "MAP *.twitch.tv 127.0.0.1, MAP twitch.tv 127.0.0.1",
      "--ignore-certificate-errors",
    ],
  });

  let sw = context.serviceWorkers()[0];
  if (!sw) {
    sw = await context.waitForEvent("serviceworker", { timeout: 15_000 });
  }
  const extId = new URL(sw.url()).host;
  assert.equal(extId, EXPECTED_EXT_ID, "extension ID should match pinned manifest key");

  const allowedSet = new Set([
    `chrome-extension://${extId}`,
    ...allowedOrigins,
  ]);
  const allowedTestHosts = new Set([
    "example.com",
    "reddit.com",
    "www.reddit.com",
    "youtube.com",
    "www.youtube.com",
    "vimeo.com",
    "www.vimeo.com",
    "twitch.tv",
    "www.twitch.tv",
  ]);

  const checkRequestUrl = (req, sourceLabel) => {
    if (!onForeignRequest) return;
    const u = req.url();
    if (u.startsWith("data:") || u.startsWith("blob:") || u.startsWith("about:")) return;
    let parsed;
    try {
      parsed = new URL(u);
    } catch {
      return;
    }
    if (parsed.protocol === "chrome-extension:" && parsed.host === extId) return;
    if (allowedSet.has(parsed.origin)) return;
    if (
      parsed.protocol === "https:" &&
      parsed.port === String(sitePort) &&
      allowedTestHosts.has(parsed.hostname.toLowerCase())
    ) {
      return;
    }
    onForeignRequest(`${req.method()} ${u} (${sourceLabel})`);
  };

  if (onForeignRequest) {
    context.on("request", (req) => checkRequestUrl(req, "context"));
  }

  const attachGuards = (page) => {
    if (onError) {
      page.on("console", (msg) => {
        if (msg.type() === "error") {
          onError(`console.error (${page.url()}): ${msg.text()}`);
        }
      });
      page.on("pageerror", (err) => {
        onError(`pageerror (${page.url()}): ${err.message}`);
      });
    }
    if (onForeignRequest) {
      page.on("request", (req) => checkRequestUrl(req, `from ${page.url()}`));
    }
  };

  for (const p of context.pages()) attachGuards(p);
  context.on("page", attachGuards);

  const controlPage = await context.newPage();
  await controlPage.goto(`chrome-extension://${extId}/${controlPagePath}`, {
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
    sendMsg({ type: "killjoy/api", method, path: apiPath, ...(body !== undefined ? { body } : {}) });

  const mode = () => sendMsg({ type: "killjoy/mode" });

  await controlPage.evaluate(() => {
    window.__watchEvents = [];
    const p = chrome.runtime.connect({ name: "killjoy/watch" });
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
    extUrl: (rel) => `chrome-extension://${extId}/${rel}`,
    siteUrl: (host, p = "/") => `https://${host}:${sitePort}${p}`,
  };
}
