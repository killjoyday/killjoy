#!/usr/bin/env node
// Real Chromium end-to-end test for Killjoy's browser extension running as a
// standalone Killjoy device (WebAssembly `killjoy-node` + sealed IndexedDB SQLite),
// with NO desktop native host installed, talking to local Cloudflare Workers
// (`relay` + `accounts`) and a real `killjoyd` on its scripted test platform.
//
// Everything lives under `<repo>/.e2e-device` and is deleted on exit.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {
  appendObservation,
  distChromium,
  findChromiumExecutable,
  installNativeHostManifest,
  launchBrowser,
  killjoy,
  killjoyBin,
  killjoydBin,
  killjoyJson,
  passesRule,
  randomRuleId,
  repoRoot,
  startLocalServices,
  startSiteServer,
  waitForCondition,
} from "./e2e-helpers.mjs";

async function main() {
  for (const bin of [killjoyBin, killjoydBin]) {
    if (!fs.existsSync(bin)) {
      throw new Error(`Missing ${bin}; build and pull killjoyd and killjoy first.`);
    }
  }
  if (!fs.existsSync(path.join(distChromium, "killjoy_extension_bg.wasm"))) {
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

  const { server: siteServer, port: sitePort } = await startSiteServer(workDir);
  let activeContext = null;
  let services = null;

  try {
    services = await startLocalServices(workDir);
    const { relayUrl, accountsUrl, killjoydSock, killjoydPlatformDir } = services;
    console.log(`Local relay ready at ${relayUrl}`);
    console.log(`Local accounts ready at ${accountsUrl}`);
    console.log("Created account on real killjoyd (Desktop)");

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

      const standResp = await b.sendMsg({ type: "killjoy/standalone" });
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
    // Test 3–8: Paired browser device with real killjoyd over local relay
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

    // Test 3: Pair with real killjoyd
    const pairStart = await b.api("POST", "/pairing/start", {
      relay: relayUrl,
      device_name: "Chromium",
    });
    assert.equal(pairStart.status, 200, `POST /pairing/start failed: ${JSON.stringify(pairStart)}`);
    const pairingCode = pairStart.body.code;
    assert.ok(typeof pairingCode === "string" && pairingCode.length > 0, "expected pairing code");

    killjoy(killjoydSock, ["pair", "accept", "--yes", pairingCode]);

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

    const devicesOnKilljoyd = await waitForCondition(() => {
      const list = killjoyJson(killjoydSock, ["devices"]);
      return list.devices?.some((d) => d.id === extDeviceId) ? list : null;
    }, "killjoyd devices list to include browser device");
    assert.ok(devicesOnKilljoyd);
    console.log(`PASS 3: Paired browser device (${extDeviceId}) with real killjoyd`);

    // Test 4: Usage sync in both directions
    await b.browsePage.bringToFront();
    await b.browsePage.goto(b.siteUrl("www.youtube.com", "/watch?v=e2e"), {
      waitUntil: "domcontentloaded",
    });
    await new Promise((r) => setTimeout(r, 3_200));
    await b.browsePage.goto(b.siteUrl("example.com", "/away"), {
      waitUntil: "domcontentloaded",
    });

    const killjoydUsage = await waitForCondition(() => {
      const u = killjoyJson(killjoydSock, ["usage", "--by", "service"]);
      const yt = u.groups?.find((g) => g.key === "youtube");
      return yt && yt.seconds >= 1 ? yt : null;
    }, "YouTube usage from browser extension to sync to killjoyd");
    console.log(`PASS 4a: Browser usage synced to killjoyd (youtube=${killjoydUsage.seconds}s)`);

    // Now record usage on killjoyd's scripted platform and see it in the extension
    appendObservation(killjoydPlatformDir, "active");
    appendObservation(killjoydPlatformDir, {
      foreground: { app: "chromium", domain: "reddit.com" },
    });
    await new Promise((r) => setTimeout(r, 3_000));
    appendObservation(killjoydPlatformDir, { foreground: null });

    const dayStart = new Date(Date.now() - 12 * 3_600_000);
    const extUsage = await waitForCondition(async () => {
      const res = await b.api(
        "GET",
        `/usage/summary?from=${dayStart.getTime()}&to=${Date.now() + 60_000}&group_by=domain`
      );
      if (res.status !== 200) return null;
      const group = res.body.groups?.find((g) => g.key === "reddit.com");
      return group && group.seconds >= 1 ? group : null;
    }, "killjoyd usage to sync to browser extension");
    console.log(`PASS 4b: killjoyd usage synced to browser extension (reddit.com=${extUsage.seconds}s)`);

    // Test 5: Remote block + ways through (pass) from block page + live killjoy/watch
    const watchBefore = (await b.getWatchEvents()).length;
    const passRuleId = randomRuleId();
    killjoy(killjoydSock, ["rule", "add", "-"], JSON.stringify(passesRule(passRuleId, "reddit.com")));

    await waitForCondition(async () => {
      const events = await b.getWatchEvents();
      return events.slice(watchBefore).some((e) => e.kind === "rules" || e.kind === "decision");
    }, "killjoy/watch port to receive rules/decision event");

    await b.browsePage.bringToFront();
    await b.browsePage.goto(b.siteUrl("reddit.com", "/r/rust"), {
      waitUntil: "domcontentloaded",
    });
    await waitForCondition(
      () => b.browsePage.url().startsWith(`chrome-extension://${b.extId}/blocked.html`),
      "remote reddit.com block to redirect to blocked.html"
    );
    await b.browsePage.waitForLoadState("domcontentloaded");

    // Use a pass directly from blocked.html via chrome.runtime.sendMessage killjoy/api!
    const wayResp = await b.browsePage.evaluate(
      (ruleId) =>
        new Promise((resolve, reject) => {
          chrome.runtime.sendMessage(
            {
              type: "killjoy/api",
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
    console.log("PASS 5: Remote block enforced, killjoy/watch notified, and pass from block page restored tab");

    // Test 6: Shared daily limit (10s on vimeo.com) used partly on killjoyd + partly on Chromium trips on BOTH
    const sharedRuleAdded = killjoyJson(
      killjoydSock,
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

    // Spend ~6s on killjoyd first.
    appendObservation(killjoydPlatformDir, "active");
    appendObservation(killjoydPlatformDir, {
      foreground: { app: "chromium", domain: "vimeo.com" },
    });
    await new Promise((r) => setTimeout(r, 6_000));
    appendObservation(killjoydPlatformDir, { foreground: null });

    // Now spend the remaining ~5s in Chromium; it should trip and redirect to blocked.html!
    await b.browsePage.bringToFront();
    await b.browsePage.goto(b.siteUrl("vimeo.com", "/123"), { waitUntil: "domcontentloaded" });
    await waitForCondition(
      () => b.browsePage.url().startsWith(`chrome-extension://${b.extId}/blocked.html`),
      "shared 10s vimeo.com limit to trip in Chromium",
      25_000
    );

    // And verify killjoyd ALSO sees the shared limit tripped!
    try {
      await waitForCondition(() => {
        const rules = killjoyJson(killjoydSock, ["rules"]).rules ?? [];
        const r = rules.find((entry) => entry.rule.id === sharedRuleId);
        return r && r.in_force === true ? r : null;
      }, "shared 10s vimeo.com limit to trip on killjoyd", 20_000);
    } catch (err) {
      console.error("killjoyd rule state:", JSON.stringify(killjoyJson(killjoydSock, ["rules"]).rules?.find((e) => e.rule.id === sharedRuleId)));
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

    // Test 8: Revocation from killjoyd is detected promptly
    killjoy(killjoydSock, ["device", "revoke", extDeviceId]);
    await waitForCondition(async () => {
      const s = await b.api("GET", "/status");
      return s.status === 200 && s.body.account?.revoked === true ? s.body : null;
    }, "extension to detect revocation", 20_000);
    console.log("PASS 8: Revocation from killjoyd detected promptly by browser device");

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
            chrome.storage.local.set({ killjoy_accounts_url_override: url }, () => resolve());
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
      installNativeHostManifest({
        sockPath: killjoydSock,
        profileDir: signinProfile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
      });

      const takeover = await s.sendMsg({ type: "killjoy/probe_service" });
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
    if (services?.killjoydLogs.length) console.error("killjoyd stderr:\n", services.killjoydLogs.join("").slice(-3000));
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
