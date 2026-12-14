#!/usr/bin/env node
// Playwright Chromium E2E test for the extension's UI (`app.html`, `popup.html`,
// `blocked.html`, and first run). Uses the built Chromium extension with the
// test-only stand-in background (`standin-background.mjs`) in `<repo>/.e2e-ui`.
// Fails on any console error, uncaught page error, or request to another origin.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";

const here = path.dirname(fileURLToPath(import.meta.url));
const extRoot = path.resolve(here, "..");
const repoRoot = path.resolve(extRoot, "..");
const distChromium = path.join(extRoot, "dist", "chromium");
const standinBg = path.join(here, "standin-background.mjs");
const EXPECTED_EXT_ID = "fcogpoomfjeebnebnmddbbhcmgcnokhi";
const SAVE_SHOTS = process.env.SCREENSHOTS === "1" || process.env.E2E_SHOTS === "1";
const SHOTS_DIR = path.join(extRoot, ".e2e-ui-shots");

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

function copyDir(src, dst) {
  fs.mkdirSync(dst, { recursive: true });
  for (const entry of fs.readdirSync(src, { withFileTypes: true })) {
    const s = path.join(src, entry.name);
    const d = path.join(dst, entry.name);
    if (entry.isDirectory()) copyDir(s, d);
    else fs.copyFileSync(s, d);
  }
}

async function sendControl(sw, msg) {
  const res = await sw.evaluate((payload) => globalThis.__killjoyTestControl(payload), msg);
  assert.ok(res && res.ok, `test_control ${msg.action} failed: ${JSON.stringify(res)}`);
  return res;
}

async function holdButton(page, locator, ms = 1250) {
  await locator.waitFor({ state: "visible", timeout: 5000 });
  const box = await locator.boundingBox();
  assert.ok(box, "HoldButton has no bounding box");
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.waitForTimeout(ms);
  await page.mouse.up();
}

async function main() {
  assert.ok(fs.existsSync(distChromium), `Build extension first: missing ${distChromium}`);
  assert.ok(fs.existsSync(standinBg), `Missing stand-in background: ${standinBg}`);

  const chromiumPath = findChromiumExecutable();
  const workDir = path.join(repoRoot, ".e2e-ui");
  fs.rmSync(workDir, { recursive: true, force: true });
  const extDir = path.join(workDir, "ext");
  const profileDir = path.join(workDir, "profile");
  copyDir(distChromium, extDir);
  fs.copyFileSync(standinBg, path.join(extDir, "background.js"));
  fs.mkdirSync(profileDir, { recursive: true });

  if (SAVE_SHOTS) {
    fs.rmSync(SHOTS_DIR, { recursive: true, force: true });
    fs.mkdirSync(SHOTS_DIR, { recursive: true });
  }

  const errors = [];
  const foreignRequests = [];
  let allowReturnOrigin = false;

  let context = null;
  try {
    context = await chromium.launchPersistentContext(profileDir, {
      executablePath: chromiumPath,
      headless: false,
      args: [
        "--headless=new",
        "--no-sandbox",
        `--disable-extensions-except=${extDir}`,
        `--load-extension=${extDir}`,
      ],
    });

    let [sw] = context.serviceWorkers();
    if (!sw) sw = await context.waitForEvent("serviceworker", { timeout: 15_000 });
    const extId = new URL(sw.url()).host;
    assert.equal(extId, EXPECTED_EXT_ID, "Pinned extension ID mismatch");
    const extOrigin = `chrome-extension://${extId}`;
    const extUrl = (rel) => `${extOrigin}/${rel}`;

    // Fulfill mocked block-return navigations locally so nothing ever hits the network.
    await context.route("http://killjoy-e2e.test/**", (route) => {
      if (!allowReturnOrigin) {
        foreignRequests.push(`unexpected killjoy-e2e.test request: ${route.request().url()}`);
      }
      route.fulfill({
        status: 200,
        contentType: "text/html; charset=utf-8",
        body: `<!doctype html><html><body><h1 id="returned-ok">Returned: ${route.request().url()}</h1></body></html>`,
      });
    });

    const attachGuards = (page) => {
      page.on("console", (msg) => {
        if (msg.type() === "error") {
          errors.push(`console.error (${page.url()}): ${msg.text()}`);
        }
      });
      page.on("pageerror", (err) => {
        errors.push(`pageerror (${page.url()}): ${err.message}`);
      });
      page.on("request", (req) => {
        const u = req.url();
        if (u.startsWith("data:") || u.startsWith("blob:") || u.startsWith("about:")) return;
        let parsed;
        try {
          parsed = new URL(u);
        } catch {
          return;
        }
        if (parsed.protocol === "chrome-extension:" && parsed.host === extId) return;
        if (allowReturnOrigin && parsed.origin === "http://killjoy-e2e.test") return;
        foreignRequests.push(`${req.method()} ${u} (from ${page.url()})`);
      });
    };

    for (const p of context.pages()) attachGuards(p);
    context.on("page", attachGuards);

    const page = context.pages()[0] || (await context.newPage());
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.emulateMedia({ colorScheme: "light" });

    // Open app page once to have chrome.runtime available.
    await page.goto(extUrl("app.html"), { waitUntil: "domcontentloaded" });

    // ------------------------------------------------------------------
    // 1. FIRST RUN (mode: "none")
    // ------------------------------------------------------------------
    await sendControl(sw, { action: "reset", preset: "none" });
    await page.goto(extUrl("app.html"), { waitUntil: "networkidle" });
    await page.getByRole("button", { name: /^Get started$/i }).waitFor({ state: "visible" });
    await page.getByRole("button", { name: /Pair with another device/i }).waitFor({ state: "visible" });
    await page.getByRole("button", { name: /Use on this browser only/i }).waitFor({ state: "visible" });
    if (SAVE_SHOTS) await page.screenshot({ path: path.join(SHOTS_DIR, "first-run-light.png") });
    console.log("PASS: First run landing shows all three Android choices");

    // 1a. Same-device sign-in (no check code), fallback to other device, and auto-entry to Today
    const newTabPromise = context.waitForEvent("page");
    await page.getByRole("button", { name: /^Get started$/i }).click();
    await page.getByText(/Finish signing in in the tab that opened/i).waitFor({ state: "visible" });
    const signInTab = await newTabPromise;
    await signInTab.close();
    await sendControl(sw, { action: "complete_link" });
    await page.getByRole("heading", { name: "Today" }).waitFor({ state: "visible", timeout: 8000 });
    console.log("PASS: First run Sign in opens tab with no check code and enters Today on completion");

    // 1b. Pair with a device flow
    await sendControl(sw, { action: "reset", preset: "none" });
    await page.goto(extUrl("app.html"), { waitUntil: "networkidle" });
    await page.getByRole("button", { name: /Pair with another device/i }).click();
    await page.getByRole("button", { name: /Get pairing code/i }).click();
    await page.getByText(/KILL\s*729K/).waitFor({ state: "visible" });
    await page.getByRole("button", { name: /Cancel/i }).click();
    await page.getByRole("button", { name: /Get pairing code/i }).waitFor({ state: "visible" });
    await page.getByRole("button", { name: /Get pairing code/i }).click();
    await page.getByText(/KILL\s*729K/).waitFor({ state: "visible" });
    await sendControl(sw, { action: "complete_pairing" });
    await page.getByRole("button", { name: /^Go to Today$/i }).waitFor({ state: "visible", timeout: 8000 });
    await page.getByRole("button", { name: /^Go to Today$/i }).click();
    await page.getByRole("heading", { name: "Today" }).waitFor({ state: "visible", timeout: 8000 });
    console.log("PASS: First run Pair with a device shows code, cancels, and enters Today on completion");

    // 1c. Use on this browser only (standalone)
    await sendControl(sw, { action: "reset", preset: "none" });
    await page.goto(extUrl("app.html"), { waitUntil: "networkidle" });
    await page.getByRole("button", { name: /Use on this browser only/i }).click();
    await page.getByRole("button", { name: /^Finish$/i }).waitFor({ state: "visible" });
    await page.getByRole("button", { name: /^Finish$/i }).click();
    await page.getByRole("heading", { name: "Today" }).waitFor({ state: "visible", timeout: 8000 });
    console.log("PASS: First run Use on this browser only transitions cleanly to Today");

    // ------------------------------------------------------------------
    // 2. POPUP IN EVERY MODE
    // ------------------------------------------------------------------
    await page.setViewportSize({ width: 360, height: 600 });

    // 2a. mode: "none"
    await sendControl(sw, { action: "reset", preset: "none" });
    await page.goto(extUrl("popup.html"), { waitUntil: "networkidle" });
    await page.getByRole("button", { name: /Set up Killjoy/i }).waitFor({ state: "visible" });
    if (SAVE_SHOTS) await page.screenshot({ path: path.join(SHOTS_DIR, "popup-none-light.png") });
    console.log("PASS: Popup in mode 'none' shows one line and Set up Killjoy button");

    // 2b. mode: "device" (connected)
    await sendControl(sw, { action: "reset", preset: "device" });
    await page.goto(extUrl("popup.html"), { waitUntil: "networkidle" });
    await page.getByText("Social daily limit").waitFor({ state: "visible" });
    await page.getByText("Video cap").waitFor({ state: "visible" });
    await page.getByRole("button", { name: /Open Killjoy/i }).waitFor({ state: "visible" });
    if (SAVE_SHOTS) await page.screenshot({ path: path.join(SHOTS_DIR, "popup-device-light.png") });
    await page.emulateMedia({ colorScheme: "dark" });
    if (SAVE_SHOTS) await page.screenshot({ path: path.join(SHOTS_DIR, "popup-device-dark.png") });
    await page.emulateMedia({ colorScheme: "light" });
    // Quick action: Focus session
    await page.getByRole("button", { name: /Focus session/i }).click();
    await page.getByRole("button", { name: /Start 50m focus/i }).waitFor({ state: "visible" });
    await page.getByRole("button", { name: /Start 50m focus/i }).click();
    await page.getByText(/Focus session started/i).waitFor({ state: "visible" });
    console.log("PASS: Popup in mode 'device' shows today's time, nearest limits, quick focus, and Open Killjoy");

    // A successful status request doesn't guarantee the counts and decision loaded.
    await sendControl(sw, { action: "reset", preset: "device", partial: true });
    const partial = await context.newPage();
    await partial.addInitScript(() => {
      chrome.tabs.query = (_, callback) => callback([{ url: "https://example.org/" }]);
    });
    await partial.goto(extUrl("popup.html"), { waitUntil: "networkidle" });
    await partial.getByText("Screen time unavailable").waitFor();
    await partial.getByText("Couldn’t check this site.").waitFor();
    assert.equal(await partial.getByText("Not restricted.").count(), 0);
    await sendControl(sw, { action: "reset", preset: "device" });
    await partial.getByRole("button", { name: "Try again" }).click();
    await partial.getByText("Not restricted.").waitFor();
    await partial.getByText("Social daily limit").waitFor();
    await partial.close();
    console.log("PASS: Partial reads stay unknown until the popup retries");

    // 2c. mode: "device" standalone (signed out)
    await sendControl(sw, { action: "reset", preset: "standalone" });
    await page.goto(extUrl("popup.html"), { waitUntil: "networkidle" });
    await page.getByText(/Not signed in/i).waitFor({ state: "visible" });
    console.log("PASS: Popup in standalone mode surfaces honest not-signed-in notice");

    // 2d. mode: "device" revoked
    await sendControl(sw, { action: "reset", preset: "revoked" });
    await page.goto(extUrl("popup.html"), { waitUntil: "networkidle" });
    await page.getByText(/Removed from account/i).waitFor({ state: "visible" });
    console.log("PASS: Popup in revoked state surfaces honest removal warning");

    // 2e. mode: "device" sync error
    await sendControl(sw, { action: "reset", preset: "sync_error" });
    await page.goto(extUrl("popup.html"), { waitUntil: "networkidle" });
    await page.getByText(/sync|relay/i).first().waitFor({ state: "visible" });
    console.log("PASS: Popup with relay error surfaces honest sync warning");

    // 2f. mode: "service" connected
    await sendControl(sw, { action: "reset", preset: "service" });
    await page.goto(extUrl("popup.html"), { waitUntil: "networkidle" });
    await page.getByRole("button", { name: /Open Killjoy/i }).waitFor({ state: "visible" });
    console.log("PASS: Popup in mode 'service' renders live data and Open Killjoy");

    // 2g. mode: "service" offline
    await sendControl(sw, { action: "reset", preset: "service_offline" });
    await page.goto(extUrl("popup.html"), { waitUntil: "networkidle" });
    await page.getByText(/not running|isn’t running|isn't answering/i).first().waitFor({ state: "visible" });
    console.log("PASS: Popup in offline service mode surfaces honest service-not-running warning");

    // ------------------------------------------------------------------
    // 3. APP PAGE MAIN SCREENS AT 390px AND 1280px IN LIGHT AND DARK
    // ------------------------------------------------------------------
    await sendControl(sw, { action: "reset", preset: "device" });
    const appScreens = [
      { slug: "today", hash: "#/today", expectText: "Social daily limit" },
      { slug: "rules", hash: "#/rules", expectText: "Video cap" },
      { slug: "rule-detail", hash: "#/rules/r_social_limit", expectText: "Social daily limit" },
      { slug: "new-rule", hash: "#/rules/new", expectText: "New rule" },
      { slug: "builder", hash: "#/rules/new/build", expectText: "Build a rule" },
      { slug: "json-rule", hash: "#/rules/new/json", expectText: "JSON rule" },
      { slug: "proposals", hash: "#/proposals", expectText: "Movie night tonight" },
      { slug: "places", hash: "#/places", expectText: "Studio-5G" },
      { slug: "devices", hash: "#/devices", expectText: "Pixel 9" },
      { slug: "account", hash: "#/account", expectText: "Account" },
      { slug: "settings", hash: "#/settings", expectText: "2 (at Office)" },
      { slug: "history", hash: "#/history", expectText: "History" },
      { slug: "categories", hash: "#/categories", expectText: "Categories" },
    ];

    const viewports = [
      { label: "narrow", width: 390, height: 844 },
      { label: "wide", width: 1280, height: 800 },
    ];
    const schemes = ["light", "dark"];

    for (const scheme of schemes) {
      await page.emulateMedia({ colorScheme: scheme });
      for (const vp of viewports) {
        await page.setViewportSize({ width: vp.width, height: vp.height });
        for (const scr of appScreens) {
          await page.goto(extUrl(`app.html${scr.hash}`), { waitUntil: "networkidle" });
          await page.locator("main").getByText(scr.expectText).first().waitFor({ state: "visible", timeout: 5000 });

          // Check responsive navigation shell
          const navCheck = await page.evaluate(() => {
            const bottom = document.querySelector("nav.bottom-tabs");
            const sidebar = document.querySelector("nav.nav");
            const bottomVisible = bottom ? getComputedStyle(bottom).display !== "none" : false;
            const sidebarVisible = sidebar ? getComputedStyle(sidebar).display !== "none" : false;
            const overflow = document.documentElement.scrollWidth - window.innerWidth;
            return { bottomVisible, sidebarVisible, overflow };
          });
          if (vp.width <= 400) {
            assert.equal(navCheck.bottomVisible, true, `${scr.slug} 390px ${scheme}: bottom tabs should be visible`);
          } else {
            assert.equal(navCheck.sidebarVisible, true, `${scr.slug} 1280px ${scheme}: sidebar should be visible`);
            assert.equal(navCheck.bottomVisible, false, `${scr.slug} 1280px ${scheme}: bottom tabs should be hidden`);
          }
          assert.ok(
            navCheck.overflow <= 2,
            `${scr.slug} ${vp.label} ${scheme}: horizontal overflow ${navCheck.overflow}px`,
          );

          if (
            SAVE_SHOTS &&
            ["today", "rules", "rule-detail", "builder", "proposals", "places", "settings", "account"].includes(scr.slug)
          ) {
            await page.screenshot({
              path: path.join(SHOTS_DIR, `app-${scr.slug}-${vp.label}-${scheme}.png`),
            });
          }
        }
      }
    }
    console.log("PASS: All 13 app screens render cleanly at 390px and 1280px in light and dark with zero overflow");

    // ------------------------------------------------------------------
    // 4. BLOCK PAGE WITH EVERY WAY THROUGH
    // ------------------------------------------------------------------
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.emulateMedia({ colorScheme: "light" }); // Verify block page stays dark even in light mode!

    // 4a. Pass (HoldButton) -> lifts & returns
    await sendControl(sw, { action: "reset", preset: "device" });
    const passUrl = extUrl(
      `blocked.html?rule=r_social_limit&name=${encodeURIComponent("Social daily limit")}&domain=reddit.com&reason=${encodeURIComponent("Over 45m daily limit")}&url=${encodeURIComponent("http://killjoy-e2e.test/r/programming")}`,
    );
    await page.goto(passUrl, { waitUntil: "networkidle" });
    await page.getByText("Social daily limit").waitFor({ state: "visible" });
    const bgColor = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    assert.equal(bgColor, "rgb(23, 16, 43)", `Block page must stay night theme (#17102b), got ${bgColor}`);
    if (SAVE_SHOTS) await page.screenshot({ path: path.join(SHOTS_DIR, "blocked-pass.png") });

    allowReturnOrigin = true;
    const passHold = page.getByRole("button", { name: /Hold to open for 10m|Hold to use a pass/i });
    await holdButton(page, passHold);
    await page.waitForURL("http://killjoy-e2e.test/r/programming", { timeout: 6000 });
    await page.locator("#returned-ok").waitFor({ state: "visible" });
    allowReturnOrigin = false;
    console.log("PASS: Block page (pass) stays night-themed, holds to open, and returns to saved URL");

    // 4b. Delayed ask -> waits, lifts when ask finishes -> returns
    await sendControl(sw, { action: "reset", preset: "device" });
    const askUrl = extUrl(
      `blocked.html?rule=r_news_ask&name=${encodeURIComponent("News during work")}&domain=news.ycombinator.com&reason=${encodeURIComponent("Scheduled block until 17:00")}&url=${encodeURIComponent("http://killjoy-e2e.test/news")}`,
    );
    await page.goto(askUrl, { waitUntil: "networkidle" });
    await page.getByText("News during work").waitFor({ state: "visible" });
    await page.getByRole("button", { name: /Request access/i }).click();
    await page.getByText(/Requested\. Opens at/i).waitFor({ state: "visible" });
    if (SAVE_SHOTS) await page.screenshot({ path: path.join(SHOTS_DIR, "blocked-ask-waiting.png") });
    allowReturnOrigin = true;
    await sendControl(sw, { action: "advance_ask", rule: "r_news_ask" });
    await page.waitForURL("http://killjoy-e2e.test/news", { timeout: 6000 });
    allowReturnOrigin = false;
    console.log("PASS: Block page (delayed ask) starts countdown and returns when rule lifts");

    // 4c. Approver -> sends request, waits, approver grants -> returns
    await sendControl(sw, { action: "reset", preset: "device" });
    const approvalUrl = extUrl(
      `blocked.html?rule=r_gaming_approval&name=${encodeURIComponent("Gaming lock")}&domain=twitch.tv&reason=${encodeURIComponent("Blocked")}&url=${encodeURIComponent("http://killjoy-e2e.test/twitch")}`,
    );
    await page.goto(approvalUrl, { waitUntil: "networkidle" });
    await page.getByText(/After dinner and dishes are done/i).waitFor({ state: "visible" });
    await page.locator("input[type='text'], textarea").first().fill("Dishes are done");
    await page.getByRole("button", { name: /Request unlock/i }).click();
    await page.getByText(/Waiting for/i).waitFor({ state: "visible" });
    if (SAVE_SHOTS) await page.screenshot({ path: path.join(SHOTS_DIR, "blocked-approval-waiting.png") });
    allowReturnOrigin = true;
    await sendControl(sw, { action: "grant_unlock", rule: "r_gaming_approval", note: "Go ahead" });
    await page.waitForURL("http://killjoy-e2e.test/twitch", { timeout: 6000 });
    allowReturnOrigin = false;
    console.log("PASS: Block page (approver) requests unlock, waits, and returns when granted");

    // 4d. Earned time -> shows progress, then ready HoldButton -> returns
    await sendControl(sw, { action: "reset", preset: "device" });
    const earnUrl = extUrl(
      `blocked.html?rule=r_earn_block&name=${encodeURIComponent("YouTube after reading")}&domain=youtube.com&reason=${encodeURIComponent("Earn 20m of reading first")}&url=${encodeURIComponent("http://killjoy-e2e.test/youtube")}`,
    );
    await page.goto(earnUrl, { waitUntil: "networkidle" });
    await page.getByText(/14m earned today/i).first().waitFor({ state: "visible" });
    if (SAVE_SHOTS) await page.screenshot({ path: path.join(SHOTS_DIR, "blocked-earn-progress.png") });
    await sendControl(sw, { action: "set_earned", rule: "r_earn_block", seconds: 1200 });
    allowReturnOrigin = true;
    const claimHold = page.getByRole("button", { name: /Hold to use earned time/i });
    await holdButton(page, claimHold);
    await page.waitForURL("http://killjoy-e2e.test/youtube", { timeout: 6000 });
    allowReturnOrigin = false;
    console.log("PASS: Block page (earned time) shows progress meter, unlocks claim when earned, and returns");

    // 4e. Wait friction -> counts down -> enables Open button -> returns
    await sendControl(sw, { action: "reset", preset: "device" });
    const waitUrl = extUrl(
      `blocked.html?rule=r_wait_friction&name=${encodeURIComponent("Pause before Reddit")}&domain=old.reddit.com&action=wait&seconds=2&url=${encodeURIComponent("http://killjoy-e2e.test/wait")}`,
    );
    await page.goto(waitUrl, { waitUntil: "networkidle" });
    await page.getByText(/old\.reddit\.com opens in/i).waitFor({ state: "visible" });
    const openWaitBtn = page.getByRole("button", { name: /Open old\.reddit\.com/i });
    await page.waitForFunction(
      () => {
        const b = Array.from(document.querySelectorAll("button")).find((x) => /Open old\.reddit\.com/i.test(x.textContent || ""));
        return Boolean(b && !b.disabled);
      },
      null,
      { timeout: 5000 },
    );
    allowReturnOrigin = true;
    await openWaitBtn.click();
    await page.waitForURL("http://killjoy-e2e.test/wait", { timeout: 6000 });
    allowReturnOrigin = false;
    console.log("PASS: Block page (wait friction) counts down and returns to saved URL");

    // 4f. Intent friction -> submits reason -> returns
    await sendControl(sw, { action: "reset", preset: "device" });
    const intentUrl = extUrl(
      `blocked.html?rule=r_intent_friction&name=${encodeURIComponent("State why you are here")}&domain=x.com&action=intent&url=${encodeURIComponent("http://killjoy-e2e.test/intent")}`,
    );
    await page.goto(intentUrl, { waitUntil: "networkidle" });
    await page.getByText(/Why are you opening x\.com/i).waitFor({ state: "visible" });
    await page.locator("input[type='text'], textarea").first().fill("Checking release notes");
    allowReturnOrigin = true;
    await page.getByRole("button", { name: /Open x\.com/i }).click();
    await page.waitForURL("http://killjoy-e2e.test/intent", { timeout: 6000 });
    allowReturnOrigin = false;
    console.log("PASS: Block page (intent friction) submits reason and returns to saved URL");

    assert.deepEqual(errors, [], `Console/page errors detected:\n${errors.join("\n")}`);
    assert.deepEqual(
      foreignRequests,
      [],
      `Requests to another origin detected:\n${foreignRequests.join("\n")}`,
    );
    console.log("ALL EXTENSION UI E2E ASSERTIONS PASSED!");
  } finally {
    if (context) await context.close();
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
