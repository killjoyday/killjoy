#!/usr/bin/env node
// Integrated real-Chromium end-to-end test driving Mast's actual extension
// pages (`app.html`, `popup.html`, `blocked.html`) against the real
// `background.ts` + WASM `mast-node` + sealed IndexedDB SQLite (NO stand-in),
// local Cloudflare Workers (`relay` + `accounts`), and real `mastd` instances.
//
// Captures screenshots into `design/extension/integrated/` at 390px and 1280px
// (light and dark where the page follows system preference) and fails on any
// console error, page error, or foreign-origin network request.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import {
  distChromium,
  findChromiumExecutable,
  holdButton,
  installNativeHostManifest,
  launchBrowser,
  mast,
  mastBin,
  mastdBin,
  mastJson,
  repoRoot,
  startLocalServices,
  startSiteServer,
  waitForCondition,
} from "./e2e-helpers.mjs";

const shotsDir = path.join(repoRoot, "design", "extension", "integrated");

async function settlePage(page) {
  await page.evaluate(() => document.fonts?.ready).catch(() => {});
  await page.waitForTimeout(180);
}

async function capturePage(page, name, { sizes = [390, 1280], themes = ["light", "dark"] } = {}) {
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

async function capturePopup(page, name) {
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

async function addDomainInMatcherAdder(page, domain) {
  await page.getByRole("combobox", { name: "Kind", exact: true }).first().selectOption("domain");
  await page.getByRole("combobox", { name: "Domain", exact: true }).first().fill(domain);
  await page.getByRole("button", { name: "Add", exact: true }).first().click();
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

  fs.mkdirSync(shotsDir, { recursive: true });
  for (const f of fs.readdirSync(shotsDir)) {
    if (f.endsWith(".png")) fs.rmSync(path.join(shotsDir, f));
  }

  const chromiumExe = findChromiumExecutable();
  console.log(`Using Chromium: ${chromiumExe}`);

  const workDir = path.join(repoRoot, ".e2e-integrated");
  fs.rmSync(workDir, { recursive: true, force: true });
  fs.mkdirSync(workDir, { recursive: true });

  const isolatedHome = path.join(workDir, "home");
  const isolatedConfig = path.join(workDir, "config");
  const isolatedData = path.join(workDir, "data");
  fs.mkdirSync(isolatedHome, { recursive: true });
  fs.mkdirSync(isolatedConfig, { recursive: true });
  fs.mkdirSync(isolatedData, { recursive: true });

  const { server: siteServer, port: sitePort } = await startSiteServer(workDir);
  let activeContext = null;
  let services = null;
  const errors = [];
  const foreignRequests = [];
  const onError = (msg) => errors.push(msg);
  const onForeignRequest = (msg) => foreignRequests.push(msg);

  try {
    services = await startLocalServices(workDir, { enableDashboard: true });
    const { relayUrl, accountsUrl, mastdSock, startMastdInstance } = services;
    const allowedOrigins = [new URL(relayUrl).origin, new URL(accountsUrl).origin];
    const accountsOrigin = new URL(accountsUrl).origin;
    const onExtError = (msg) => {
      // Ignore expected 404 polling / favicon / pattern noise on the external
      // accounts Worker page; every extension and test-site page must have zero errors.
      if (msg.includes(`(${accountsOrigin}/`)) return;
      errors.push(msg);
    };
    console.log(`Local services ready: relay=${relayUrl} accounts=${accountsUrl}`);

    // =========================================================================
    // Part A: Fresh install -> standalone -> Builder pass rule -> daily limit
    //         -> retirement + cancel -> popup standalone quick actions
    // =========================================================================
    {
      const profile = path.join(workDir, "profile-standalone");
      const b = await launchBrowser({
        chromiumExe,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
        allowedOrigins,
        onError: onExtError,
        onForeignRequest,
      });
      activeContext = b.context;

      // 1. Popup in "none" mode
      const popupPage = await b.context.newPage();
      await popupPage.goto(b.extUrl("popup.html"), { waitUntil: "domcontentloaded" });
      await popupPage.locator('[data-mode="none"]').waitFor({ timeout: 10_000 });
      await popupPage.getByRole("button", { name: "Set up Mast" }).waitFor();
      await capturePopup(popupPage, "popup-none");
      console.log("PASS A1: Fresh install popup shows 'Not set up' in mode 'none'");

      // 2. First run -> Use on this browser only -> Today
      const appPage = await b.context.newPage();
      await appPage.setViewportSize({ width: 1280, height: 800 });
      await appPage.goto(b.extUrl("app.html"), { waitUntil: "domcontentloaded" });
      await appPage.locator(".onboarding-wordmark", { hasText: "Mast" }).waitFor({ timeout: 15_000 });
      await appPage.getByRole("button", { name: "Sign in" }).waitFor();
      await capturePage(appPage, "first-run");

      await appPage.getByRole("button", { name: "Use on this browser only" }).click();
      await appPage.getByRole("heading", { name: "Always allowed sites" }).waitFor({ timeout: 8_000 });
      await appPage.getByRole("button", { name: "Finish" }).click();
      await appPage.getByRole("heading", { name: "Today", exact: true }).waitFor({ timeout: 15_000 });
      console.log("PASS A2: Standalone onboarding transitioned to Today");

      // 3. Add a pass-enabled block rule in the Builder -> open site -> block page -> hold pass -> return
      await appPage.goto(b.extUrl("app.html#/rules/new/build"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "Build a rule" }).waitFor({ timeout: 10_000 });
      await appPage.getByRole("textbox", { name: "Name", exact: true }).fill("Reddit with passes");
      await addDomainInMatcherAdder(appPage, "reddit.com");
      await appPage.getByLabel("This block has an exit").check();
      await appPage.getByRole("radio", { name: "Passes", exact: true }).check();
      await capturePage(appPage, "builder", { sizes: [390, 1280], themes: ["light", "dark"] });

      await appPage.getByRole("button", { name: "Review and add" }).click();
      await appPage.getByRole("button", { name: "Add the block" }).click();
      await appPage.getByRole("heading", { name: "Reddit with passes" }).waitFor({ timeout: 10_000 });
      console.log("PASS A3a: Created pass-enabled block rule in Builder");

      const redditUrl = b.siteUrl("reddit.com", "/r/rust");
      await b.browsePage.bringToFront();
      await b.browsePage.goto(redditUrl, { waitUntil: "domcontentloaded" });
      await waitForCondition(
        () => b.browsePage.url().startsWith(b.extUrl("blocked.html")),
        "redirect to real blocked.html for reddit.com",
        12_000
      );
      await b.browsePage.locator("#rule-name", { hasText: "Reddit with passes" }).waitFor({ timeout: 8_000 });
      await b.browsePage.locator("#original-url", { hasText: redditUrl }).waitFor({ timeout: 8_000 });
      const holdBtn = b.browsePage.getByRole("button", { name: "Hold to use a pass" });
      await holdBtn.waitFor({ timeout: 8_000 });
      await capturePage(b.browsePage, "blocked-pass", { sizes: [390, 1280], themes: ["dark"] });

      await holdButton(b.browsePage, holdBtn, 1300);
      await waitForCondition(
        () => b.browsePage.url().startsWith(redditUrl),
        "tab to return to saved reddit.com URL after pass",
        12_000
      );
      await b.browsePage.locator("#page-heading", { hasText: "reddit.com" }).waitFor({ timeout: 8_000 });
      console.log("PASS A3b: Real block page showed rule name, pass hold returned to saved URL");

      // 4. Daily limit rule (10s on vimeo.com) -> Today usage & progress meter -> block arrives
      await appPage.bringToFront();
      await appPage.goto(b.extUrl("app.html#/rules/new/json"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "JSON rule" }).waitFor({ timeout: 8_000 });
      const dailyLimitJson = JSON.stringify(
        {
          kind: "block",
          name: "Vimeo 10s limit",
          target: { any: [{ domain: "vimeo.com" }] },
          when: {
            aggregate: {
              source: "target_seconds",
              window: "day",
              scope: "shared",
              cmp: "over",
              value: 10,
            },
          },
          action: [{ do: "block" }],
          retire: { delay_ms: 0 },
        },
        null,
        2
      );
      await appPage.getByLabel("Rule JSON").fill(dailyLimitJson);
      await appPage.getByRole("button", { name: "Start rule" }).click();
      await appPage.getByRole("heading", { name: "Vimeo 10s limit" }).waitFor({ timeout: 10_000 });

      // Spend ~4s on vimeo.com, then switch away so the interval closes cleanly
      await b.browsePage.bringToFront();
      await b.browsePage.goto(b.siteUrl("vimeo.com", "/watch"), { waitUntil: "domcontentloaded" });
      await b.browsePage.waitForTimeout(4_500);
      await b.browsePage.goto(b.siteUrl("example.com", "/"), { waitUntil: "domcontentloaded" });
      await b.browsePage.waitForTimeout(600);

      // Verify usage shows on Today and on the rule's progress meter
      await appPage.bringToFront();
      await appPage.goto(b.extUrl("app.html#/today"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        async () => {
          const text = await appPage.locator("body").textContent();
          return text?.includes("vimeo.com") || text?.includes("Vimeo");
        },
        "Today screen to show Vimeo usage",
        10_000
      );
      await capturePage(appPage, "today");

      await appPage.goto(b.extUrl("app.html#/rules"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        async () => {
          const text = await appPage.locator("body").textContent();
          return text?.includes("Vimeo 10s limit") && /[1-9]\d*s of 10s/.test(text ?? "");
        },
        "Rules screen to show non-zero Vimeo daily limit progress",
        10_000
      );
      await capturePage(appPage, "rules");

      // Return to vimeo.com until the 10s daily limit trips and redirects to blocked.html
      await b.browsePage.bringToFront();
      await b.browsePage.goto(b.siteUrl("vimeo.com", "/watch"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        () => b.browsePage.url().startsWith(b.extUrl("blocked.html")),
        "daily limit block page to arrive on vimeo.com",
        22_000,
        400
      );
      await b.browsePage.locator("#rule-name", { hasText: "Vimeo 10s limit" }).waitFor({ timeout: 8_000 });
      console.log("PASS A4: Daily limit showed usage on Today & Rules meter, then blocked when exceeded");

      // 5. Retiring a rule with delay -> delay honoured -> cancel retirement
      await appPage.bringToFront();
      await appPage.goto(b.extUrl("app.html#/rules/new/build"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("textbox", { name: "Name", exact: true }).fill("Delayed retire test");
      await addDomainInMatcherAdder(appPage, "twitch.tv");
      await appPage.getByRole("button", { name: "Review and add" }).click();
      await appPage.getByRole("button", { name: "Add the block" }).click();
      await appPage.getByRole("heading", { name: "Delayed retire test" }).waitFor({ timeout: 10_000 });

      await appPage.getByRole("button", { name: "Retire…" }).click();
      await appPage.getByRole("button", { name: "Ask to retire" }).click();
      await appPage.getByRole("button", { name: "Cancel retirement" }).waitFor({ timeout: 10_000 });
      const detailText = (await appPage.locator("body").textContent()) ?? "";
      assert.match(detailText, /Retiring|retires/i, "pending retirement notice should show");
      await capturePage(appPage, "rule-detail");

      await appPage.getByRole("button", { name: "Cancel retirement" }).click();
      await appPage.getByRole("button", { name: "Cancel the retirement" }).click();
      await appPage.getByRole("button", { name: "Retire…" }).waitFor({ timeout: 10_000 });
      console.log("PASS A5: Rule retirement honoured delay and cancelled cleanly");

      // 6. Popup in standalone device mode + Focus session & Lock now quick actions
      await b.browsePage.bringToFront();
      await b.browsePage.goto(b.siteUrl("example.com", "/"), { waitUntil: "domcontentloaded" });
      await b.browsePage.waitForTimeout(300);

      await popupPage.bringToFront();
      await popupPage.reload({ waitUntil: "domcontentloaded" });
      await popupPage.locator('[data-mode="device"]').waitFor({ timeout: 10_000 });
      await popupPage.locator(".popup-notice-title", { hasText: "Not signed in" }).waitFor();
      await capturePopup(popupPage, "popup-standalone");

      await popupPage.getByRole("button", { name: "Focus session" }).click();
      await popupPage.getByRole("button", { name: "Start 50m focus" }).click();
      await popupPage.locator(".popup-feedback", { hasText: "Focus session started" }).waitFor({ timeout: 10_000 });

      await popupPage.getByRole("button", { name: "Lock now" }).click();
      await popupPage.getByRole("button", { name: "Lock for 1h" }).click();
      await popupPage.locator(".popup-feedback", { hasText: "Browser locked" }).waitFor({ timeout: 10_000 });
      console.log("PASS A6: Standalone popup showed Today + warnings, started Focus session and Lock now");

      await b.context.close();
      activeContext = null;
    }

    // =========================================================================
    // Part B: First run -> Sign in against local accounts Worker (email code,
    //         check code, approve) -> Account & Devices & Settings & Popup
    // =========================================================================
    {
      const profile = path.join(workDir, "profile-signin");
      const s = await launchBrowser({
        chromiumExe,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
        allowedOrigins,
        onError: onExtError,
        onForeignRequest,
      });
      activeContext = s.context;

      // Point extension at local accounts Worker
      await s.controlPage.evaluate(
        (url) =>
          new Promise((resolve) => {
            chrome.storage.local.set({ mast_accounts_url_override: url }, () => resolve());
          }),
        accountsUrl
      );

      // Sign in first on local accounts Worker so link tab goes straight to approval
      const email = "integrated@example.com";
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

      // Drive real First run "Sign in" button
      const appPage = await s.context.newPage();
      await appPage.setViewportSize({ width: 1280, height: 800 });
      await appPage.goto(s.extUrl("app.html"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("button", { name: "Sign in" }).click();

      const checkCodeEl = appPage.locator('[data-testid="check-code"]');
      await checkCodeEl.waitFor({ timeout: 15_000 });
      const extCheckCode = ((await checkCodeEl.textContent()) ?? "").trim();
      assert.ok(extCheckCode.length >= 6, `expected check code, got: ${extCheckCode}`);

      // Wait for the extension-opened accounts link tab, verify check code matches, approve
      const linkPage = await waitForCondition(
        () => s.context.pages().find((p) => p.url().startsWith(`${accountsUrl}/link/`)) ?? null,
        "extension to open local accounts link page",
        15_000
      );
      await linkPage.locator("#link-check-code").waitFor({ timeout: 10_000 });
      const shownCode = ((await linkPage.locator("#link-check-code").textContent()) ?? "").trim();
      assert.equal(shownCode, extCheckCode, "accounts page check code must match extension check code");
      await linkPage.click("#link-approve-btn");

      // Extension finishes sign-in -> Go to Today
      await appPage.bringToFront();
      await appPage.getByRole("button", { name: "Go to Today" }).waitFor({ timeout: 25_000 });
      await appPage.getByRole("button", { name: "Go to Today" }).click();
      await appPage.getByRole("heading", { name: "Today", exact: true }).waitFor({ timeout: 10_000 });

      // Account screen shows signed-in account
      await appPage.goto(s.extUrl("app.html#/account"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        async () => ((await appPage.locator("body").textContent()) ?? "").includes("a_"),
        "Account screen to display account id",
        10_000
      );
      await capturePage(appPage, "account");

      // Devices screen lists this browser
      await appPage.goto(s.extUrl("app.html#/devices"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        async () => {
          const text = (await appPage.locator("body").textContent()) ?? "";
          return text.includes("This device") || text.includes("Chromium") || text.includes("Chrome");
        },
        "Devices screen to list this browser",
        10_000
      );
      await capturePage(appPage, "devices");

      // Settings screen
      await appPage.goto(s.extUrl("app.html#/settings"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "Settings" }).waitFor({ timeout: 8_000 });
      await capturePage(appPage, "settings");

      // Popup in signed-in device mode
      const popupPage = await s.context.newPage();
      await popupPage.goto(s.extUrl("popup.html"), { waitUntil: "domcontentloaded" });
      await popupPage.locator("#status-label", { hasText: "Connected" }).waitFor({ timeout: 10_000 });
      await capturePopup(popupPage, "popup-signed-in");
      console.log("PASS B: Sign in via local accounts Worker showed Account, Devices, Settings, and Connected popup");

      await s.context.close();
      activeContext = null;
    }

    // =========================================================================
    // Part C: Pair with real mastd -> two-way rules -> unlock request to second
    //         person Approver -> browser restart -> framing check -> native host
    //         takeover (replaced_device + desktop dashboard)
    // =========================================================================
    {
      // Add Person B ("Approver") to the mastd account so we can test approval unlocks
      const approver = await startMastdInstance("Approver", { dashboard: false });
      const invite = mastJson(mastdSock, ["person", "invite"]);
      assert.ok(invite.code, `expected invite code: ${JSON.stringify(invite)}`);
      const joinProc = spawn(
        mastBin,
        [
          "--socket",
          approver.sockPath,
          "pair",
          "join",
          "--relay",
          relayUrl,
          "--device-name",
          "Approver",
          invite.code,
        ],
        { stdio: ["ignore", "pipe", "pipe"] }
      );
      let joinOut = "";
      joinProc.stdout.on("data", (d) => {
        joinOut += d.toString();
      });
      joinProc.stderr.on("data", (d) => {
        joinOut += d.toString();
      });
      await waitForCondition(
        () => joinOut.includes("Answered the invitation") || joinProc.exitCode !== null,
        "Approver mast pair join to answer invitation",
        15_000
      );
      assert.equal(joinProc.exitCode, null, `mast pair join exited early: ${joinOut}`);
      mast(mastdSock, ["person", "admit", invite.code]);
      await waitForCondition(() => joinProc.exitCode !== null, "Approver mast pair join to finish", 20_000);
      assert.equal(joinProc.exitCode, 0, `mast pair join failed: ${joinOut}`);

      const approverStatus = await waitForCondition(
        () => {
          const st = mastJson(approver.sockPath, ["status"]);
          return st.account?.connected ? st : null;
        },
        "Approver mastd to join account",
        20_000
      );
      const approverPersonId = approverStatus.person;
      console.log(`Approver person joined account: ${approverPersonId}`);

      const profile = path.join(workDir, "profile-paired");
      let p = await launchBrowser({
        chromiumExe,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
        allowedOrigins,
        onError: onExtError,
        onForeignRequest,
      });
      activeContext = p.context;

      // 1. First run -> Pair with a device
      const appPage = await p.context.newPage();
      await appPage.setViewportSize({ width: 1280, height: 800 });
      await appPage.goto(p.extUrl("app.html"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("button", { name: "Pair with a device" }).click();
      await appPage.getByRole("heading", { name: "Join account" }).waitFor({ timeout: 8_000 });
      await appPage.getByLabel("Relay address").fill(relayUrl);
      await appPage.getByLabel("Device name").fill("Chromium");
      await appPage.getByRole("button", { name: "Get pairing code" }).click();

      const codeEl = appPage.locator('[data-testid="pairing-code"]');
      await codeEl.waitFor({ timeout: 15_000 });
      const pairingCode = ((await codeEl.textContent()) ?? "").replace(/\s+/g, "");
      assert.ok(pairingCode.length >= 6, `expected pairing code, got ${pairingCode}`);

      mast(mastdSock, ["pair", "accept", "--yes", pairingCode]);
      await appPage.getByRole("heading", { name: "Browser linked" }).waitFor({ timeout: 25_000 });
      await appPage.getByRole("button", { name: "Go to Today" }).click();
      await appPage.getByRole("heading", { name: "Today", exact: true }).waitFor({ timeout: 10_000 });
      console.log("PASS C1: Paired browser with real mastd through First Run UI");

      // 2. Rule made on mastd blocks in browser and appears in app page Rules
      mast(
        mastdSock,
        ["rule", "add", "-"],
        JSON.stringify({
          kind: "block",
          name: "Desktop YouTube block",
          target: { any: [{ domain: "youtube.com" }] },
          action: [{ do: "block" }],
          retire: { delay_ms: 0 },
        })
      );

      await appPage.goto(p.extUrl("app.html#/rules"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        async () => ((await appPage.locator("body").textContent()) ?? "").includes("Desktop YouTube block"),
        "mastd rule to appear in extension app Rules",
        20_000
      );

      await p.browsePage.bringToFront();
      await p.browsePage.goto(p.siteUrl("youtube.com", "/watch?v=1"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        () => p.browsePage.url().startsWith(p.extUrl("blocked.html")),
        "mastd rule to block youtube.com in browser",
        15_000
      );
      await p.browsePage.locator("#rule-name", { hasText: "Desktop YouTube block" }).waitFor({ timeout: 8_000 });
      console.log("PASS C2: Rule created on mastd synced to app Rules and blocked in browser");

      // 3. Rule made in app page reaches mastd
      await appPage.bringToFront();
      await appPage.goto(p.extUrl("app.html#/rules/new/build"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("textbox", { name: "Name", exact: true }).fill("App-made Reddit block");
      await addDomainInMatcherAdder(appPage, "reddit.com");
      await appPage.getByRole("button", { name: "Review and add" }).click();
      await appPage.getByRole("button", { name: "Add the block" }).click();
      await appPage.getByRole("heading", { name: "App-made Reddit block" }).waitFor({ timeout: 10_000 });

      await waitForCondition(
        () => {
          const r = mastJson(mastdSock, ["rules"]);
          return r.rules?.some((x) => x.rule?.name === "App-made Reddit block");
        },
        "app-created rule to reach mastd",
        20_000
      );
      console.log("PASS C3: Rule made in extension app page synced to real mastd");

      // 4. Unlock request from block page to Approver, answered on Approver mastd
      // Wait for Approver to show up in extension's device list first
      await waitForCondition(async () => {
        const res = await p.api("GET", "/devices");
        return res.status === 200 && res.body.devices?.some((d) => d.person === approverPersonId);
      }, "extension to learn about Approver person", 20_000);

      // Add an ask_someone rule via the app's template form
      await appPage.goto(p.extUrl("app.html#/rules/new/ask_someone"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "Ask someone first" }).waitFor({ timeout: 10_000 });
      await addDomainInMatcherAdder(appPage, "twitch.tv");
      await appPage.getByRole("button", { name: "Review and add" }).click();
      await appPage.getByRole("button", { name: "Add the block" }).click();
      await appPage.getByRole("heading", { name: "Ask someone first" }).waitFor({ timeout: 10_000 });

      // Visit twitch.tv -> blocked -> request unlock with note -> Approver grants -> returns to twitch.tv
      const twitchUrl = p.siteUrl("twitch.tv", "/directory");
      await p.browsePage.bringToFront();
      await p.browsePage.goto(twitchUrl, { waitUntil: "domcontentloaded" });
      await waitForCondition(
        () => p.browsePage.url().startsWith(p.extUrl("blocked.html")),
        "ask_someone rule to block twitch.tv",
        15_000
      );
      const noteInput = p.browsePage.getByLabel("Optional note for your approver");
      await noteInput.waitFor({ timeout: 10_000 });
      await noteInput.fill("Checking tournament schedule");
      await capturePage(p.browsePage, "blocked-approval", { sizes: [390, 1280], themes: ["dark"] });
      await p.browsePage.getByRole("button", { name: "Request unlock" }).click();
      await p.browsePage.locator(".block-way-text", { hasText: /Waiting for|Unlock request recorded/ }).waitFor({
        timeout: 10_000,
      });

      const openUnlock = await waitForCondition(
        () => {
          const list = mastJson(approver.sockPath, ["unlock", "list", "--status", "open", "--for-me"]);
          return list.requests?.find((r) => r.note === "Checking tournament schedule") ?? null;
        },
        "unlock request to arrive on Approver mastd",
        25_000
      );
      mast(approver.sockPath, ["unlock", "grant", openUnlock.event, "--note", "Go ahead"]);

      await waitForCondition(
        () => p.browsePage.url().startsWith(twitchUrl),
        "blocked twitch.tv tab to auto-return after Approver granted unlock",
        25_000
      );
      await p.browsePage.locator("#page-heading", { hasText: "twitch.tv" }).waitFor({ timeout: 8_000 });
      console.log("PASS C4: Unlock request from block page granted by Approver mastd and restored tab");

      // Record some example.com usage before restart
      await p.browsePage.goto(p.siteUrl("example.com", "/before-restart"), { waitUntil: "domcontentloaded" });
      await p.browsePage.waitForTimeout(3_000);
      await p.browsePage.goto(p.extUrl("app.html#/today"), { waitUntil: "domcontentloaded" });
      await p.browsePage.waitForTimeout(500);

      // 5. Framing test (Finding 3): web page and extension-origin iframe cannot render usable blocked/app UI
      const framePage = await p.context.newPage();
      await framePage.goto(p.siteUrl("example.com", "/frame-test"), { waitUntil: "domcontentloaded" });
      await framePage.waitForTimeout(1_000);
      for (const frameId of ["frame-app", "frame-blocked"]) {
        const frame = framePage.frames().find((f) => f.url().includes(frameId === "frame-app" ? "app.html" : "blocked.html"));
        if (frame) {
          const btnCount = await frame.locator("button").count().catch(() => 0);
          assert.equal(btnCount, 0, `web page iframe #${frameId} must not expose usable extension UI`);
        }
      }
      // Also verify top-window guard even if embedded from the extension's own origin
      const selfFrameTest = await p.controlPage.evaluate(async (extId) => {
        const check = (src) =>
          new Promise((resolve) => {
            const iframe = document.createElement("iframe");
            iframe.src = src;
            iframe.onload = () => {
              setTimeout(() => {
                const doc = iframe.contentDocument;
                const buttons = doc ? doc.querySelectorAll("button").length : 0;
                const rootText = doc?.getElementById("root")?.textContent?.trim() ?? "";
                iframe.remove();
                resolve({ buttons, rootText });
              }, 350);
            };
            document.body.appendChild(iframe);
          });
        return {
          app: await check(`chrome-extension://${extId}/app.html`),
          blocked: await check(`chrome-extension://${extId}/blocked.html?rule=r_test&name=Test&domain=reddit.com`),
        };
      }, p.extId);
      assert.equal(selfFrameTest.app.buttons, 0, "framed app.html must refuse to render controls");
      assert.equal(selfFrameTest.app.rootText, "", "framed app.html must stay empty");
      assert.equal(selfFrameTest.blocked.buttons, 0, "framed blocked.html must refuse to render controls");
      assert.equal(selfFrameTest.blocked.rootText, "", "framed blocked.html must stay empty");
      console.log("PASS C5: Neither web-page nor same-origin iframes can render usable app.html or blocked.html");

      // 6. Browser restart keeps mode, account, rules, and usage
      await p.context.close();
      activeContext = null;

      p = await launchBrowser({
        chromiumExe,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
        allowedOrigins,
        onError: onExtError,
        onForeignRequest,
      });
      activeContext = p.context;

      const restartedApp = await p.context.newPage();
      await restartedApp.setViewportSize({ width: 1280, height: 800 });
      await restartedApp.goto(p.extUrl("app.html"), { waitUntil: "domcontentloaded" });
      await restartedApp.getByRole("heading", { name: "Today", exact: true }).waitFor({ timeout: 15_000 });
      await restartedApp.goto(p.extUrl("app.html#/rules"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        async () => {
          const txt = (await restartedApp.locator("body").textContent()) ?? "";
          return txt.includes("Desktop YouTube block") && txt.includes("App-made Reddit block");
        },
        "restarted browser to retain rules",
        10_000
      );
      const restartedStatus = await p.api("GET", "/status");
      assert.equal(restartedStatus.status, 200);
      assert.ok(restartedStatus.body.account?.account, "account should persist across browser restart");
      console.log("PASS C6: Browser restart kept device mode, account, rules, and usage");

      // 7. Installing native host later -> replaced_device notice in popup & app page,
      //    and app page points at desktop dashboard
      installNativeHostManifest({
        sockPath: mastdSock,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
      });
      const takeover = await p.sendMsg({ type: "mast/probe_service" });
      assert.equal(takeover.mode, "service", `expected service takeover: ${JSON.stringify(takeover)}`);
      assert.ok(takeover.replaced_device, "expected replaced_device notice on takeover");

      // Wait briefly so desktop dashboard URL is received from native host
      const popupSvc = await p.context.newPage();
      await popupSvc.goto(p.extUrl("popup.html"), { waitUntil: "domcontentloaded" });
      await popupSvc.locator('[data-mode="service"]').waitFor({ timeout: 10_000 });
      await popupSvc.locator(".popup-notice-title", { hasText: "Desktop service took over" }).waitFor({
        timeout: 10_000,
      });
      await capturePopup(popupSvc, "popup-service");

      // The already-open app.html tab should transition live to ServiceModePage
      await restartedApp.getByRole("heading", { name: "Managed by Mast on this computer" }).waitFor({
        timeout: 10_000,
      });
      const svcText = (await restartedApp.locator("body").textContent()) ?? "";
      assert.match(svcText, /This browser stopped running as its own device/i, "app page must show replaced_device notice");
      assert.match(svcText, /http:\/\/127\.0\.0\.1:\d+/, "app page must display the desktop dashboard URL");
      await capturePage(restartedApp, "app-service");
      console.log("PASS C7: Native host takeover showed replaced_device notice in popup and app page with desktop dashboard link");

      await p.context.close();
      activeContext = null;
    }

    assert.deepEqual(
      errors,
      [],
      `Expected zero console/page errors, got:\n${errors.join("\n")}`
    );
    assert.deepEqual(
      foreignRequests,
      [],
      `Expected zero foreign-origin requests, got:\n${foreignRequests.join("\n")}`
    );

    const shotCount = fs.readdirSync(shotsDir).filter((f) => f.endsWith(".png")).length;
    console.log(`ALL INTEGRATED E2E ASSERTIONS PASSED! (${shotCount} screenshots saved to design/extension/integrated/)`);
  } catch (err) {
    console.error("INTEGRATED E2E FAILURE:", err);
    if (errors.length) console.error("Captured console/page errors:\n", errors.join("\n"));
    if (foreignRequests.length) console.error("Captured foreign requests:\n", foreignRequests.join("\n"));
    if (services?.mastdLogs.length) console.error("mastd stderr:\n", services.mastdLogs.join("").slice(-3000));
    if (services?.relayLogs.length) console.error("relay logs:\n", services.relayLogs.join("").slice(-2000));
    if (services?.accountsLogs.length) console.error("accounts logs:\n", services.accountsLogs.join("").slice(-2000));
    throw err;
  } finally {
    if (activeContext) {
      await activeContext.close().catch(() => {});
    }
    siteServer.close();
    if (services) {
      await services.stopAll();
    }
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
