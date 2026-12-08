#!/usr/bin/env node
// Integrated real-Chromium parity suite exercising every remaining Android
// parity scenario against the REAL `background.ts` + WASM `killjoy-node` +
// sealed IndexedDB SQLite, local Cloudflare Workers (`relay` + `accounts`),
// real `killjoyd` instances, the withholding `relay-proxy`, and the TypeScript SDK.
//
// Captures screenshots into `design/extension/integrated/` at 390px and 1280px
// (light and dark where the page follows system preference) and fails on any
// console error, page error, or foreign-origin network request.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { KilljoyClient, MemoryStorage } from "../../sdk/ts/dist/index.js";
import {
  addDomainInMatcherAdder,
  authenticateEmailAccount,
  capturePage,
  distChromium,
  findChromiumExecutable,
  holdButton,
  launchBrowser,
  killjoy,
  killjoyBin,
  killjoydApi,
  killjoydBin,
  killjoyJson,
  randomRuleId,
  relayProxyBin,
  repoRoot,
  SAVE_SCREENSHOTS,
  shotsDir,
  startLocalServices,
  startRelayProxy,
  startSiteServer,
  waitForCondition,
} from "./e2e-helpers.mjs";

function earnedRule(id, domain, earnCategory, earnMinutes, opensMinutes) {
  const detail = JSON.stringify({
    minutes: earnMinutes,
    apps: [],
    categories: [earnCategory],
  });
  const source = {
    events: {
      type: "core/attestation",
      matching: {
        detail,
        kind: "earned",
        subject: id,
      },
    },
  };
  return {
    id,
    kind: "block",
    name: `Earn ${domain} access`,
    target: { any: [{ domain }] },
    action: [{ do: "block" }],
    unless: {
      when: {
        all: [
          {
            aggregate: {
              source,
              window: { rolling_ms: 60_000 },
              scope: "local",
              cmp: "at_least",
              value: 1,
            },
          },
          {
            aggregate: {
              source,
              window: "day",
              scope: "local",
              cmp: "under",
              value: 2,
            },
          },
        ],
      },
      grants_ms: opensMinutes * 60_000,
    },
    retire: { delay_ms: 0 },
  };
}

async function main() {
  for (const bin of [killjoyBin, killjoydBin, relayProxyBin]) {
    if (!fs.existsSync(bin)) {
      throw new Error(`Missing ${bin}; build and pull killjoyd, killjoy, and relay-proxy first.`);
    }
  }
  if (!fs.existsSync(path.join(distChromium, "killjoy_extension_bg.wasm"))) {
    throw new Error(`Missing built extension in ${distChromium}; run \`pnpm run build\` first.`);
  }

  if (SAVE_SCREENSHOTS) {
    fs.mkdirSync(shotsDir, { recursive: true });
  }
  const onlyPart = process.env.PARITY_PART || null;
  const runPart = (name) => !onlyPart || onlyPart === name;
  const chromiumExe = findChromiumExecutable();
  console.log(`Using Chromium: ${chromiumExe}`);

  const workDir = path.join(repoRoot, ".e2e-parity");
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
  let proxy = null;
  const errors = [];
  const foreignRequests = [];
  const onForeignRequest = (msg) => foreignRequests.push(msg);

  try {
    services = await startLocalServices(workDir, { enableDashboard: false });
    const { relayUrl, accountsUrl, killjoydSock, startKilljoydInstance } = services;
    const accountsOrigin = new URL(accountsUrl).origin;
    const baseAllowedOrigins = [new URL(relayUrl).origin, accountsOrigin];
    const onExtError = (msg) => {
      if (msg.includes(`(${accountsOrigin}/`)) return;
      errors.push(msg);
    };
    console.log(`Local services ready: relay=${relayUrl} accounts=${accountsUrl}`);

    // =========================================================================
    // Part P1: Custom relay first-run -> Account attach & detach -> Devices
    //          (admit killjoyd device, invite & admit new person, admit SDK agent,
    //          revoke client) -> Inbox (accept & decline agent proposals) ->
    //          History, Categories, Activity with real node data
    // =========================================================================
    if (runPart("p1")) {
      const profile = path.join(workDir, "profile-p1");
      const b = await launchBrowser({
        chromiumExe,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
        allowedOrigins: baseAllowedOrigins,
        onError: onExtError,
        onForeignRequest,
      });
      activeContext = b.context;

      // Point extension at local accounts Worker for attach/detach
      await b.controlPage.evaluate(
        (url) =>
          new Promise((resolve) => {
            chrome.storage.local.set({ killjoy_accounts_url_override: url }, () => resolve());
          }),
        accountsUrl
      );

      // P1.1: Create account on a custom relay from first-run screens
      const appPage = await b.context.newPage();
      await appPage.setViewportSize({ width: 1280, height: 800 });
      await appPage.goto(b.extUrl("app.html"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("button", { name: "Create account on a custom relay" }).click();
      await appPage.getByRole("heading", { name: "Create account" }).waitFor({ timeout: 8_000 });
      await capturePage(appPage, "first-run-create");

      await appPage.getByLabel("Device name").fill("Browser Root");
      await appPage.getByLabel("Relay address").fill(relayUrl);
      await appPage.getByLabel("Signup token").fill("test");
      await appPage.getByRole("button", { name: "Create account" }).click();

      await appPage.getByRole("heading", { name: "Account created" }).waitFor({ timeout: 20_000 });
      await appPage.getByRole("button", { name: "Go to Today" }).click();
      await appPage.getByRole("heading", { name: "Today", exact: true }).waitFor({ timeout: 10_000 });

      const rootStatus = await b.api("GET", "/status");
      assert.equal(rootStatus.status, 200);
      assert.equal(rootStatus.body.device_name, "Browser Root");
      assert.equal(rootStatus.body.account?.relay, relayUrl);
      const rootAccountId = rootStatus.body.account?.account;
      const rootPersonId = rootStatus.body.person;
      assert.ok(rootAccountId && rootPersonId);
      // Verify single-device Today wording (matches Android; never "across devices")
      await appPage.getByText(/^(No screen time yet today|Screen time today)\.$/).waitFor({ timeout: 8_000 });
      const todayBody = (await appPage.locator("body").textContent()) ?? "";
      assert.ok(!todayBody.includes("Screen time across devices"), "single device must not say 'across devices'");
      assert.ok(!todayBody.includes("Notifications"), "browser-only device must not show Notifications figure");
      console.log(`PASS P1.1: Created account ${rootAccountId} on custom relay from first-run screens`);

      // P1.2: Account screen — attach sign-in to existing account, then detach
      await authenticateEmailAccount(b.context, accountsUrl, "parity-attach@example.com");
      await appPage.bringToFront();
      await appPage.goto(b.extUrl("app.html#/account"), { waitUntil: "domcontentloaded" });
      await appPage.getByText("Not signed in (account uses pairing only)").waitFor({ timeout: 10_000 });
      await appPage.getByRole("button", { name: "Attach sign-in" }).click();

      const checkCodeEl = appPage.locator(".pairing-code");
      await checkCodeEl.waitFor({ timeout: 15_000 });
      const checkCode = ((await checkCodeEl.textContent()) ?? "").trim();
      assert.ok(checkCode.length >= 6, `expected check code, got: ${checkCode}`);

      let linkPage = b.context.pages().find((p) => p.url().startsWith(`${accountsUrl}/link/`)) ?? null;
      if (!linkPage) {
        // Fallback if window.open was blocked: click Open sign-in page
        await appPage.getByRole("link", { name: "Open sign-in page" }).click();
        linkPage = await waitForCondition(
          () => b.context.pages().find((p) => p.url().startsWith(`${accountsUrl}/link/`)) ?? null,
          "accounts attach link tab",
          15_000
        );
      }
      await linkPage.locator("#link-check-code").waitFor({ timeout: 10_000 });
      assert.equal(((await linkPage.locator("#link-check-code").textContent()) ?? "").trim(), checkCode);
      await linkPage.click("#link-approve-btn");

      await appPage.bringToFront();
      await appPage.getByText("Signed in", { exact: true }).waitFor({ timeout: 25_000 });
      await waitForCondition(async () => {
        const res = await b.api("GET", "/account/status");
        return res.status === 200 && res.body.signed_in === true && Boolean(res.body.keeper);
      }, "sign-in to attach with keeper");
      await capturePage(appPage, "account-attached");

      // Now detach sign-in
      await appPage.getByRole("button", { name: "Detach sign-in…" }).click();
      const detachDialog = appPage.getByRole("dialog", { name: "Detach sign-in?" });
      await detachDialog.waitFor({ timeout: 8_000 });
      await detachDialog.getByRole("button", { name: "Detach sign-in" }).click();
      await appPage.getByText("Not signed in (account uses pairing only)").waitFor({ timeout: 20_000 });
      const afterDetach = await b.api("GET", "/account/status");
      assert.equal(afterDetach.status, 200);
      assert.equal(afterDetach.body.signed_in, false);
      await capturePage(appPage, "account-detached");
      console.log("PASS P1.2: Attached and detached sign-in on existing account via Account screen");

      // P1.3: Devices — admit a new killjoyd device by pairing code from extension
      const peerDesktop = await startKilljoydInstance("PeerDesktop", { dashboard: false });
      const peerPairProc = spawn(
        killjoyBin,
        [
          "--socket",
          peerDesktop.sockPath,
          "pair",
          "start",
          "--relay",
          relayUrl,
          "--device-name",
          "Peer Desktop",
        ],
        { stdio: ["ignore", "pipe", "pipe"] }
      );
      let peerPairOut = "";
      peerPairProc.stdout.on("data", (d) => {
        peerPairOut += d.toString();
      });
      peerPairProc.stderr.on("data", (d) => {
        peerPairOut += d.toString();
      });
      const peerCode = await waitForCondition(() => {
        if (peerPairProc.exitCode !== null) {
          throw new Error(`PeerDesktop killjoy pair start exited early: ${peerPairOut}`);
        }
        const m = peerPairOut.match(/Pairing code:\s*(\S+)/);
        return m ? m[1] : null;
      }, "PeerDesktop pairing code", 15_000);

      await appPage.goto(b.extUrl("app.html#/devices"), { waitUntil: "domcontentloaded" });
      await appPage.getByLabel("Pairing code").fill(peerCode);
      await appPage.getByRole("button", { name: "Check code" }).click();
      await appPage.getByRole("heading", { name: "Peer Desktop", exact: true }).waitFor({ timeout: 15_000 });
      await appPage.getByRole("button", { name: "Admit device" }).click();
      await appPage.getByText(/Admitted Peer Desktop \(device\)/).waitFor({ timeout: 20_000 });

      await waitForCondition(() => peerPairProc.exitCode !== null, "PeerDesktop pairing to complete", 25_000);
      assert.equal(peerPairProc.exitCode, 0, `PeerDesktop pairing failed: ${peerPairOut}`);
      const peerStatus = await waitForCondition(() => {
        const st = killjoyJson(peerDesktop.sockPath, ["status"]);
        return st.account?.connected ? st : null;
      }, "PeerDesktop to connect to account", 20_000);
      assert.equal(peerStatus.account.account, rootAccountId);
      assert.equal(peerStatus.person, rootPersonId);
      await capturePage(appPage, "devices-admitted");
      console.log("PASS P1.3: Admitted Peer Desktop killjoyd device from extension Devices screen");

      // P1.4: Devices — invite a new person in extension, join from killjoyd, admit in extension
      await appPage.getByRole("button", { name: "Get invitation code" }).click();
      const inviteCodeEl = appPage.locator('section[aria-labelledby="add-person"] .pairing-code');
      await inviteCodeEl.waitFor({ timeout: 15_000 });
      const extInviteCode = ((await inviteCodeEl.textContent()) ?? "").trim();
      assert.ok(extInviteCode.length >= 8, `expected invite code, got: ${extInviteCode}`);
      await appPage.getByRole("heading", { name: "Add a person" }).scrollIntoViewIfNeeded();
      await capturePage(appPage, "devices-invite-person");

      const invitedKilljoyd = await startKilljoydInstance("InvitedDesktop", { dashboard: false });
      const invitedJoinProc = spawn(
        killjoyBin,
        [
          "--socket",
          invitedKilljoyd.sockPath,
          "pair",
          "join",
          "--relay",
          relayUrl,
          "--device-name",
          "Invited Desktop",
          extInviteCode,
        ],
        { stdio: ["ignore", "pipe", "pipe"] }
      );
      let invitedOut = "";
      invitedJoinProc.stdout.on("data", (d) => {
        invitedOut += d.toString();
      });
      invitedJoinProc.stderr.on("data", (d) => {
        invitedOut += d.toString();
      });
      await waitForCondition(
        () => invitedOut.includes("Answered the invitation") || invitedJoinProc.exitCode !== null,
        "InvitedDesktop to answer invitation",
        15_000
      );
      assert.equal(invitedJoinProc.exitCode, null, `InvitedDesktop join exited early: ${invitedOut}`);

      await appPage.getByRole("button", { name: "Admit person" }).click();
      await appPage
        .getByText(/Invited Desktop is now on your account as a new person’s device/)
        .waitFor({ timeout: 20_000 });

      await waitForCondition(() => invitedJoinProc.exitCode !== null, "InvitedDesktop join to finish", 25_000);
      assert.equal(invitedJoinProc.exitCode, 0, `InvitedDesktop join failed: ${invitedOut}`);
      const invitedStatus = await waitForCondition(() => {
        const st = killjoyJson(invitedKilljoyd.sockPath, ["status"]);
        return st.account?.connected ? st : null;
      }, "InvitedDesktop to connect", 20_000);
      assert.equal(invitedStatus.account.account, rootAccountId);
      assert.notEqual(invitedStatus.person, rootPersonId, "invited device must belong to a new person");
      console.log("PASS P1.4: Invited and admitted a new person from extension Devices screen");

      // P1.5: Admit SDK agent from Devices, file two proposals, accept one & decline one in Inbox
      const agent = await KilljoyClient.open({ storage: new MemoryStorage() });
      const agentPair = await agent.startPairing({
        relay: relayUrl,
        kind: "agent",
        name: "Coach Agent",
      });

      await appPage.getByLabel("Pairing code").fill(agentPair.code);
      await appPage.getByRole("button", { name: "Check code" }).click();
      await appPage.getByRole("heading", { name: "Coach Agent", exact: true }).waitFor({ timeout: 15_000 });
      await appPage.getByRole("button", { name: "Admit agent" }).click();
      await appPage.getByText(/Admitted Coach Agent \(agent\)/).waitFor({ timeout: 20_000 });
      await agent.waitForAdmission({ pollMs: 100 });

      const propAccept = await agent.propose({
        add: {
          kind: "block",
          name: "Agent Focus Block",
          target: { any: [{ domain: "twitch.tv" }] },
          action: [{ do: "block" }],
          retire: { delay_ms: 0 },
        },
        reason: "Keep mornings clear of streams",
      });
      const propDecline = await agent.propose({
        add: {
          kind: "block",
          name: "Agent Optional Block",
          target: { any: [{ domain: "vimeo.com" }] },
          action: [{ do: "block" }],
          retire: { delay_ms: 0 },
        },
        reason: "Optional suggestion to decline",
      });
      assert.ok(propAccept.id && propDecline.id);

      await appPage.goto(b.extUrl("app.html#/proposals"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        async () => {
          const text = (await appPage.locator("body").textContent()) ?? "";
          return text.includes("Agent Focus Block") && text.includes("Agent Optional Block");
        },
        "both SDK agent proposals to appear in extension Inbox",
        25_000
      );
      await capturePage(appPage, "inbox-proposals");

      // Accept the first proposal
      const acceptRow = appPage.locator(".proposal", { hasText: "Agent Focus Block" });
      await acceptRow.getByRole("button", { name: "Accept…" }).click();
      const acceptDialog = appPage.getByRole("dialog", { name: "Accept this proposal?" });
      await acceptDialog.getByRole("button", { name: "Accept proposal" }).click();
      await appPage.getByText("Accepted proposal from Coach Agent").waitFor({ timeout: 15_000 });

      // Decline the second proposal with a reason
      const declineRow = appPage.locator(".proposal", { hasText: "Agent Optional Block" });
      await declineRow.getByRole("button", { name: "Decline…" }).click();
      const declineDialog = appPage.getByRole("dialog", { name: "Decline this proposal?" });
      await declineDialog.getByLabel("Reason (optional)").fill("Keep Vimeo open for now");
      await declineDialog.getByRole("button", { name: "Decline proposal" }).click();
      await appPage.getByText("Declined proposal from Coach Agent").waitFor({ timeout: 15_000 });
      await appPage.getByRole("heading", { name: "No open proposals" }).waitFor({ timeout: 10_000 });

      // Verify effect on PeerDesktop killjoyd
      await waitForCondition(() => {
        const rs = killjoyJson(peerDesktop.sockPath, ["rules"]).rules ?? [];
        const props = killjoyJson(peerDesktop.sockPath, ["proposals"]).proposals ?? [];
        const hasAccepted = rs.some((r) => r.rule?.name === "Agent Focus Block");
        const hasDeclined = rs.some((r) => r.rule?.name === "Agent Optional Block");
        return hasAccepted && !hasDeclined && props.length === 0;
      }, "accepted proposal rule and empty proposals to sync to PeerDesktop killjoyd", 25_000);
      console.log("PASS P1.5: Admitted SDK agent, accepted and declined proposals in Inbox, verified on PeerDesktop");

      // P1.6: Devices — revoke Coach Agent from extension Devices screen
      await appPage.goto(b.extUrl("app.html#/devices"), { waitUntil: "domcontentloaded" });
      const removeAgentBtn = appPage.getByRole("button", { name: "Remove Coach Agent" });
      await removeAgentBtn.waitFor({ timeout: 10_000 });
      await removeAgentBtn.click();
      const removeDialog = appPage.getByRole("dialog", { name: "Remove Coach Agent?" });
      await removeDialog.getByRole("button", { name: "Remove agent" }).click();
      await waitForCondition(async () => {
        const row = appPage.locator(".client-row", { hasText: "Coach Agent" });
        const txt = (await row.textContent()) ?? "";
        return txt.includes("Removed");
      }, "Coach Agent to show Removed on extension Devices screen", 20_000);
      await capturePage(appPage, "devices-revoked");

      // Verify Coach Agent is immediately cut off on the relay
      await assert.rejects(
        () =>
          agent.propose({
            add: {
              kind: "block",
              name: "Should fail after revoke",
              target: { any: [{ domain: "example.com" }] },
              action: [{ do: "block" }],
              retire: { delay_ms: 0 },
            },
            reason: "Revoked agent attempt",
          }),
        "revoked Coach Agent must be rejected by the relay immediately"
      );
      console.log("PASS P1.6: Revoked Coach Agent from extension Devices screen; relay immediately rejected agent");

      // P1.7: History, Categories, and Activity screens with real data from node
      await b.browsePage.bringToFront();
      await b.browsePage.goto(b.siteUrl("youtube.com", "/watch?v=parity"), { waitUntil: "domcontentloaded" });
      await b.browsePage.waitForTimeout(3_500);
      await b.browsePage.goto(b.siteUrl("example.com", "/done"), { waitUntil: "domcontentloaded" });
      await b.browsePage.waitForTimeout(600);

      // History
      await appPage.bringToFront();
      await appPage.goto(b.extUrl("app.html#/history"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "History", exact: true }).waitFor({ timeout: 10_000 });
      await appPage.getByRole("radio", { name: "Service" }).check();
      await waitForCondition(
        async () => ((await appPage.locator("body").textContent()) ?? "").includes("YouTube"),
        "History to list YouTube from real browser usage",
        15_000
      );
      await appPage.getByRole("button", { name: "YouTube" }).first().click();
      await appPage.getByRole("heading", { name: "YouTube: every interval" }).waitFor({ timeout: 10_000 });
      await waitForCondition(
        async () => ((await appPage.locator("body").textContent()) ?? "").includes("youtube.com"),
        "History interval table to show youtube.com",
        10_000
      );
      await capturePage(appPage, "history");
      console.log("PASS P1.7a: History screen showed real usage and YouTube intervals");

      // Categories
      await appPage.goto(b.extUrl("app.html#/categories"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "Video", level: 2 }).waitFor({ timeout: 10_000 });
      await appPage.getByRole("searchbox", { name: "Website" }).fill("youtube.com");
      await appPage.getByRole("button", { name: "Look up" }).click();
      await appPage.getByText(/youtube\.com is YouTube, in Video/).waitFor({ timeout: 10_000 });

      await appPage.getByRole("combobox", { name: "Domain", exact: true }).fill("customvideo.example");
      await appPage.getByRole("button", { name: "Add", exact: true }).click();
      await appPage.getByText("customvideo.example now counts as Video.").waitFor({ timeout: 10_000 });
      await capturePage(appPage, "categories");

      await waitForCondition(() => {
        const res = killjoyJson(peerDesktop.sockPath, ["events", "--class", "rules"]);
        return (res.events ?? []).some(
          (ev) =>
            ev.type === "core/mapping" &&
            ev.data?.member?.domain === "customvideo.example" &&
            ev.data?.label?.category === "video" &&
            ev.data?.op === "add"
        );
      }, "category mapping to sync to PeerDesktop killjoyd", 25_000);

      // Having received a rules event on the rotated epoch, PeerDesktop also refreshed grants and sees Coach Agent revoked.
      await waitForCondition(() => {
        const ds = killjoyJson(peerDesktop.sockPath, ["devices"]).devices ?? [];
        const found = ds.find((d) => d.id === agent.clientId);
        return found && found.valid === false;
      }, "PeerDesktop killjoyd to see Coach Agent revoked after rotated rules event", 20_000);

      await appPage.getByRole("button", { name: "Remove customvideo.example from Video" }).click();
      await appPage.getByRole("dialog").getByRole("button", { name: "Remove it" }).click();
      await appPage.getByText("Removed from Video (1)").waitFor({ timeout: 10_000 });
      console.log("PASS P1.7b: Categories screen resolved lookup, added/removed mapping, synced to PeerDesktop");

      // Activity
      await appPage.goto(b.extUrl("app.html#/activity"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "Activity", exact: true }).waitFor({ timeout: 10_000 });
      await waitForCondition(
        async () => (await appPage.locator(".log li").count()) > 0,
        "Activity screen to render real events",
        15_000
      );
      await appPage.getByLabel("Stream").selectOption("rules");
      await waitForCondition(
        async () => {
          const text = (await appPage.locator(".log").textContent()) ?? "";
          return text.includes("Agent Focus Block") && text.includes("customvideo.example");
        },
        "Activity rules filter to show real rule and mapping events",
        15_000
      );
      await capturePage(appPage, "activity");
      console.log("PASS P1.7c: Activity screen displayed and filtered real node events");

      await b.context.close();
      activeContext = null;
    }

    // =========================================================================
    // Part P2: Join as a new person from browser -> Inbox (rule awaiting
    //          acceptance + unlock request from killjoyd answered in extension) ->
    //          Removed-from-account banner when revoked by killjoyd
    // =========================================================================
    if (runPart("p2")) {
      const invite = killjoyJson(killjoydSock, ["person", "invite"]);
      assert.ok(invite.code, `expected invite code from killjoyd: ${JSON.stringify(invite)}`);
      const desktopStatus = killjoyJson(killjoydSock, ["status"]);

      const profile = path.join(workDir, "profile-p2");
      const p2 = await launchBrowser({
        chromiumExe,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
        allowedOrigins: baseAllowedOrigins,
        onError: onExtError,
        onForeignRequest,
      });
      activeContext = p2.context;

      // P2.1: Join as a new person from first-run screens
      const appPage = await p2.context.newPage();
      await appPage.setViewportSize({ width: 1280, height: 800 });
      await appPage.goto(p2.extUrl("app.html"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("button", { name: "Pair with a device" }).click();
      await appPage.getByRole("button", { name: "Join as a new person" }).click();
      await appPage.getByRole("heading", { name: "Join as a new person" }).waitFor({ timeout: 8_000 });
      await capturePage(appPage, "first-run-join-person");

      await appPage.getByLabel("Invitation code").fill(invite.code);
      await appPage.getByLabel("Device name").fill("Partner Browser");
      await appPage.getByLabel("Relay address").fill(relayUrl);
      await appPage.getByRole("button", { name: "Join", exact: true }).click();
      await appPage.getByRole("heading", { name: "Waiting for admission" }).waitFor({ timeout: 15_000 });

      killjoy(killjoydSock, ["person", "admit", invite.code]);
      await appPage.getByRole("heading", { name: "Browser linked" }).waitFor({ timeout: 25_000 });
      await appPage.getByRole("button", { name: "Go to Today" }).click();
      await appPage.getByRole("heading", { name: "Today", exact: true }).waitFor({ timeout: 10_000 });

      const partnerStatus = await p2.api("GET", "/status");
      assert.equal(partnerStatus.status, 200);
      const partnerPersonId = partnerStatus.body.person;
      const partnerDeviceId = partnerStatus.body.device;
      assert.notEqual(partnerPersonId, desktopStatus.person, "joined browser must be a separate person");
      await waitForCondition(() => {
        const ds = killjoyJson(killjoydSock, ["devices"]).devices ?? [];
        return ds.some((d) => d.id === partnerDeviceId && d.person === partnerPersonId);
      }, "killjoyd to list Partner Browser under new person", 20_000);
      console.log("PASS P2.1: Joined as a new person from first-run screens and verified on killjoyd");

      // P2.2: Inbox — unlock request from killjoyd + rule about Partner awaiting acceptance
      // 1) Rule made by Person A (killjoyd) about Person B (Partner Browser)
      const aboutPartner = killjoyJson(
        killjoydSock,
        ["rule", "add", "-"],
        JSON.stringify({
          kind: "block",
          name: "Partner Vimeo agreement",
          subject: partnerPersonId,
          target: { any: [{ domain: "vimeo.com" }] },
          action: [{ do: "block" }],
          retire: { delay_ms: 0 },
        })
      );
      const aboutPartnerId = aboutPartner.rule.id;

      // 2) ask_someone rule on Person A (killjoyd) naming Person B (Partner Browser) as approver
      const approvalRes = await killjoydApi(killjoydSock, "POST", "/v1/rules/from-template", {
        template: "ask_someone",
        params: {
          name: "Partner-approved focus",
          target: { any: [{ domain: "twitch.tv" }] },
          approver: { kind: "person", person: partnerPersonId },
          opens_minutes: 15,
          condition: "Finished sprint review",
        },
      });
      assert.equal(approvalRes.status, 200, `ask_someone rule failed: ${JSON.stringify(approvalRes)}`);
      const approvalRuleId = approvalRes.body.rule.id;

      // Person A (killjoyd) requests an unlock
      killjoy(killjoydSock, ["unlock", "request", approvalRuleId, "--note", "Need to check live docs"]);

      // Partner Browser opens Inbox (#/proposals)
      await appPage.goto(p2.extUrl("app.html#/proposals"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        async () => {
          const text = (await appPage.locator("body").textContent()) ?? "";
          return (
            text.includes("Partner-approved focus") &&
            text.includes("Need to check live docs") &&
            text.includes("Partner Vimeo agreement")
          );
        },
        "unlock request and waiting rule to arrive in extension Inbox",
        25_000
      );
      await capturePage(appPage, "inbox-unlock-and-waiting");

      // Approve the unlock request in extension Inbox
      await appPage.getByRole("button", { name: "Approve (15 min)" }).click();
      const unlockDialog = appPage.getByRole("dialog", { name: /Approve 15-minute unlock/ });
      await unlockDialog.getByLabel("Note (optional)").fill("Go ahead from browser");
      await unlockDialog.getByRole("button", { name: "Approve unlock" }).click();
      await appPage.getByText("Granted unlock for Partner-approved focus").waitFor({ timeout: 15_000 });

      await waitForCondition(() => {
        const rs = killjoyJson(killjoydSock, ["rules"]).rules ?? [];
        const found = rs.find((r) => r.rule.id === approvalRuleId);
        return found && found.lifted === true;
      }, "killjoyd to see Partner-approved focus lifted after browser approval", 25_000);

      // Accept the rule waiting for Partner
      const waitRow = appPage.locator(".proposal", { hasText: "Partner Vimeo agreement" });
      await waitRow.getByRole("button", { name: "Accept…" }).click();
      const ruleDialog = appPage.getByRole("dialog", { name: "Accept Partner Vimeo agreement?" });
      await ruleDialog.getByRole("button", { name: "Accept rule" }).click();
      await appPage.getByText("Accepted Partner Vimeo agreement").waitFor({ timeout: 15_000 });

      await waitForCondition(() => {
        const rs = killjoyJson(killjoydSock, ["rules"]).rules ?? [];
        const found = rs.find((r) => r.rule.id === aboutPartnerId);
        return found && !found.awaiting_acceptance && typeof found.accepted === "number";
      }, "killjoyd to see Partner Vimeo agreement accepted", 25_000);
      console.log("PASS P2.2: Answered unlock request and accepted waiting rule in extension Inbox, verified on killjoyd");

      // P2.3: Removed-from-account banner when killjoyd revokes this browser
      await appPage.goto(p2.extUrl("app.html#/today"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "Today", exact: true }).waitFor({ timeout: 10_000 });

      killjoy(killjoydSock, ["device", "revoke", partnerDeviceId]);
      await appPage
        .getByText("This device was removed from the account.")
        .waitFor({ timeout: 25_000 });
      await capturePage(appPage, "removed-banner");

      await appPage.goto(p2.extUrl("app.html#/devices"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "Rejoin the account" }).waitFor({ timeout: 10_000 });
      console.log("PASS P2.3: Removed-from-account banner appeared live on Today and Devices offered Rejoin");

      await p2.context.close();
      activeContext = null;
    }

    // =========================================================================
    // Part P3: Block page — Delayed-ask way through (ask, wait out 1m delay,
    //          auto-open) AND Earned time (earn 1m on browser, claim on block
    //          page, auto-open, verified on killjoyd)
    // =========================================================================
    if (runPart("p3")) {
      const profile = path.join(workDir, "profile-p3");
      const p3 = await launchBrowser({
        chromiumExe,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
        allowedOrigins: baseAllowedOrigins,
        onError: onExtError,
        onForeignRequest,
      });
      activeContext = p3.context;

      // Pair with Desktop killjoyd
      const pairStart = await p3.api("POST", "/pairing/start", {
        relay: relayUrl,
        device_name: "Ways Browser",
      });
      assert.equal(pairStart.status, 200);
      killjoy(killjoydSock, ["pair", "accept", "--yes", pairStart.body.code]);
      await waitForCondition(async () => (await p3.mode()).mode === "device", "P3 pairing to finish", 20_000);

      // 1) Create Delayed-ask rule (1 min wait, 10 min open) through the Builder UI
      const appPage = await p3.context.newPage();
      await appPage.setViewportSize({ width: 1280, height: 800 });
      await appPage.goto(p3.extUrl("app.html#/rules/new/build"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "Build a rule" }).waitFor({ timeout: 10_000 });
      await appPage.getByRole("textbox", { name: "Name", exact: true }).fill("Delayed ask Reddit");
      await addDomainInMatcherAdder(appPage, "reddit.com");
      await appPage.getByLabel("This block has an exit").check();
      await appPage.getByRole("radio", { name: "Ask, then wait", exact: true }).check();
      await appPage.getByLabel("Wait before opening (minutes)").fill("1");
      await appPage.getByLabel("Opens for (minutes)").fill("10");
      await appPage.getByRole("button", { name: "Review and add" }).click();
      await appPage.getByRole("button", { name: "Add the block" }).click();
      await appPage.getByRole("heading", { name: "Delayed ask Reddit" }).waitFor({ timeout: 10_000 });

      const askRuleState = await waitForCondition(async () => {
        const rs = await p3.api("GET", "/rules");
        return rs.body.rules?.find((r) => r.rule.name === "Delayed ask Reddit") ?? null;
      }, "Delayed ask rule id", 10_000);
      const askRuleId = askRuleState.rule.id;

      // 2) Add Earned-time rule (1 min of video category unlocks 10 min on twitch.tv)
      const earnId = randomRuleId();
      const earnAdd = await p3.api("POST", "/rules", earnedRule(earnId, "twitch.tv", "video", 1, 10));
      assert.equal(earnAdd.status, 200, `earned rule add failed: ${JSON.stringify(earnAdd)}`);

      // First visit twitch.tv before earning -> verify progress meter on block page
      const twitchUrl = p3.siteUrl("twitch.tv", "/live");
      await p3.browsePage.bringToFront();
      await p3.browsePage.goto(twitchUrl, { waitUntil: "domcontentloaded" });
      await waitForCondition(
        () => p3.browsePage.url().startsWith(p3.extUrl("blocked.html")),
        "twitch.tv earned-time block redirect",
        12_000
      );
      await p3.browsePage
        .getByText(/1 minute of earning activity unlocks 10 minutes of access today/)
        .waitFor({ timeout: 10_000 });
      await capturePage(p3.browsePage, "blocked-earned-progress", { sizes: [390, 1280], themes: ["dark"] });

      // Open a dedicated tab for reddit.com delayed-ask block
      const askTab = await p3.context.newPage();
      const redditUrl = p3.siteUrl("reddit.com", "/r/programming");
      await askTab.bringToFront();
      await askTab.goto(redditUrl, { waitUntil: "domcontentloaded" });
      await waitForCondition(
        () => askTab.url().startsWith(p3.extUrl("blocked.html")),
        "reddit.com delayed-ask block redirect",
        12_000
      );
      const requestBtn = askTab.getByRole("button", { name: "Request access" });
      await requestBtn.waitFor({ timeout: 10_000 });
      await capturePage(askTab, "blocked-ask-before", { sizes: [390, 1280], themes: ["dark"] });

      // Click Request access -> starts 1-minute relay-stamped wait
      const askClickedAt = Date.now();
      await requestBtn.click();
      await askTab.locator(".block-way-text", { hasText: /Requested\. Opens at/ }).waitFor({ timeout: 15_000 });
      await capturePage(askTab, "blocked-ask-waiting", { sizes: [390, 1280], themes: ["dark"] });

      // While the 1-minute delayed-ask wait runs, earn 1+ minute of "video" on youtube.com
      await p3.browsePage.bringToFront();
      await p3.browsePage.goto(p3.siteUrl("youtube.com", "/watch?v=earn"), { waitUntil: "domcontentloaded" });
      const earnUntil = Math.max(askClickedAt + 63_000, Date.now() + 62_000);
      console.log(`Waiting ${Math.ceil((earnUntil - Date.now()) / 1000)}s to satisfy 1m delayed-ask wait and earn 1m video time in parallel...`);
      while (Date.now() < earnUntil) {
        await p3.browsePage.waitForTimeout(5_000);
      }
      // Switch briefly to example.com so the 62s youtube.com interval closes cleanly
      await p3.browsePage.goto(p3.siteUrl("example.com", "/after-earn"), { waitUntil: "domcontentloaded" });
      await p3.browsePage.waitForTimeout(800);

      // Verify delayed-ask tab automatically returned to reddit.com!
      await askTab.bringToFront();
      await waitForCondition(
        () => askTab.url().startsWith(redditUrl),
        "delayed-ask reddit.com tab to open automatically after 1m wait",
        25_000
      );
      await askTab.locator("#page-heading", { hasText: "reddit.com" }).waitFor({ timeout: 8_000 });
      await waitForCondition(() => {
        const rs = killjoyJson(killjoydSock, ["rules"]).rules ?? [];
        return rs.some((r) => r.rule.id === askRuleId && r.lifted === true);
      }, "killjoyd to see delayed-ask rule lifted", 20_000);
      console.log("PASS P3.1: Delayed-ask waited out 1m delay, auto-opened reddit.com, and synced lift to killjoyd");

      // Now visit twitch.tv -> earned time is ready -> Hold to use earned time -> auto-opens twitch.tv
      await p3.browsePage.bringToFront();
      await p3.browsePage.goto(twitchUrl, { waitUntil: "domcontentloaded" });
      await waitForCondition(
        () => p3.browsePage.url().startsWith(p3.extUrl("blocked.html")),
        "twitch.tv block page with earned time ready",
        12_000
      );
      await p3.browsePage
        .getByText("You’ve earned 10 minutes of access today.")
        .waitFor({ timeout: 15_000 });
      const claimBtn = p3.browsePage.getByRole("button", { name: "Hold to use earned time" });
      await claimBtn.waitFor({ timeout: 8_000 });
      await capturePage(p3.browsePage, "blocked-earned-ready", { sizes: [390, 1280], themes: ["dark"] });

      await holdButton(p3.browsePage, claimBtn, 1300);
      await waitForCondition(
        () => p3.browsePage.url().startsWith(twitchUrl),
        "twitch.tv to open automatically after claiming earned time",
        15_000
      );
      await p3.browsePage.locator("#page-heading", { hasText: "twitch.tv" }).waitFor({ timeout: 8_000 });
      await waitForCondition(() => {
        const rs = killjoyJson(killjoydSock, ["rules"]).rules ?? [];
        return rs.some((r) => r.rule.id === earnId && r.lifted === true);
      }, "killjoyd to see earned-time rule lifted", 20_000);
      console.log("PASS P3.2: Earned time claimed on block page, auto-opened twitch.tv, and synced lift to killjoyd");

      await p3.context.close();
      activeContext = null;
    }

    // =========================================================================
    // Part P4: Today notices — Clock-behind (standalone) + Missing-rules &
    //          7-day release flow (withholding relay-proxy) + Sync-error
    // =========================================================================
    // P4.1: Clock-behind notice on Today (standalone)
    if (runPart("p4") || runPart("p4.1")) {
      const profile = path.join(workDir, "profile-p4-clock");
      const c = await launchBrowser({
        chromiumExe,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
        allowedOrigins: baseAllowedOrigins,
        onError: onExtError,
        onForeignRequest,
      });
      activeContext = c.context;

      const appPage = await c.context.newPage();
      await appPage.setViewportSize({ width: 1280, height: 800 });
      await appPage.goto(c.extUrl("app.html"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("button", { name: "Use on this browser only" }).click();
      await appPage.getByRole("button", { name: "Finish" }).click();
      await appPage.getByRole("heading", { name: "Today", exact: true }).waitFor({ timeout: 15_000 });

      // Simulate 20 minutes of sleep/downtime by shifting Date.now() forward in the service worker
      // while performance.now() stays monotonic — TimeKeeper's real wall_ahead() sees +20m behind.
      await c.sw.evaluate(() => {
        const origNow = Date.now.bind(Date);
        Date.now = () => origNow() + 20 * 60_000;
      });

      const clockNotice = appPage.locator('[data-testid="clock-behind-notice"]');
      await clockNotice.waitFor({ timeout: 15_000 });
      const clockText = (await clockNotice.textContent()) ?? "";
      assert.match(clockText, /Killjoy’s clock is behind/i);
      assert.match(clockText, /(19|20) minutes late/i);
      await capturePage(appPage, "today-clock-behind");

      // Click Fix clock -> Settings -> enable time relay -> notice clears
      await clockNotice.getByRole("link", { name: "Fix clock" }).click();
      await appPage.getByRole("heading", { name: "Settings", exact: true }).waitFor({ timeout: 8_000 });
      await appPage.getByLabel("Time relay address").fill(relayUrl);
      await appPage.getByRole("button", { name: "Use this time relay" }).click();
      await appPage.getByText(/Asking http:\/\/127\.0\.0\.1:/).waitFor({ timeout: 15_000 });

      await appPage.goto(c.extUrl("app.html#/today"), { waitUntil: "domcontentloaded" });
      await appPage.getByRole("heading", { name: "Today", exact: true }).waitFor({ timeout: 8_000 });
      await waitForCondition(
        async () => (await appPage.locator('[data-testid="clock-behind-notice"]').count()) === 0,
        "clock-behind notice to disappear after enabling time relay",
        10_000
      );
      console.log("PASS P4.1: Clock-behind notice appeared on Today and cleared after configuring time relay");

      await c.context.close();
      activeContext = null;
    }

    // P4.2 & P4.3: Missing-rules notice, 7-day release flow, and Sync-error notice on Today
    if (runPart("p4") || runPart("p4.2")) {
      proxy = await startRelayProxy(relayUrl);
      const allowedWithProxy = [...baseAllowedOrigins, new URL(proxy.proxyUrl).origin];

      // Fresh account with RootDesktop, LostDevice, and Chromium (connected via relay-proxy)
      const rootDesk = await startKilljoydInstance("ReleaseRoot", { dashboard: false });
      killjoy(rootDesk.sockPath, [
        "account",
        "create",
        "--relay",
        relayUrl,
        "--signup-token",
        "test",
        "--device-name",
        "Release Root",
      ]);

      // Pair LostDevice directly to relayUrl
      const lostDev = await startKilljoydInstance("LostDevice", { dashboard: false });
      const lostPair = spawn(
        killjoyBin,
        [
          "--socket",
          lostDev.sockPath,
          "pair",
          "start",
          "--relay",
          relayUrl,
          "--device-name",
          "Lost Phone",
        ],
        { stdio: ["ignore", "pipe", "pipe"] }
      );
      let lostPairOut = "";
      lostPair.stdout.on("data", (d) => {
        lostPairOut += d.toString();
      });
      lostPair.stderr.on("data", (d) => {
        lostPairOut += d.toString();
      });
      const lostCode = await waitForCondition(() => {
        if (lostPair.exitCode !== null) {
          throw new Error(`LostDevice killjoy pair start exited early: ${lostPairOut}`);
        }
        const m = lostPairOut.match(/Pairing code:\s*(\S+)/);
        return m ? m[1] : null;
      }, "LostDevice pairing code", 15_000);
      killjoy(rootDesk.sockPath, ["pair", "accept", "--yes", lostCode]);
      await waitForCondition(() => lostPair.exitCode !== null, "LostDevice pairing to finish", 20_000);
      assert.equal(lostPair.exitCode, 0, `LostDevice pairing failed: ${lostPairOut}`);
      const lostStatus = await waitForCondition(() => {
        const st = killjoyJson(lostDev.sockPath, ["status"]);
        return st.account?.connected ? st : null;
      }, "LostDevice to connect", 20_000);
      const lostDeviceId = lostStatus.device;

      // Launch Chromium paired through relay-proxy
      const profile = path.join(workDir, "profile-p4-missing");
      const m = await launchBrowser({
        chromiumExe,
        profileDir: profile,
        isolatedHome,
        isolatedConfig,
        isolatedData,
        sitePort,
        allowedOrigins: allowedWithProxy,
        onError: onExtError,
        onForeignRequest,
      });
      activeContext = m.context;

      const pairStart = await m.api("POST", "/pairing/start", {
        relay: proxy.proxyUrl,
        device_name: "Proxy Browser",
      });
      assert.equal(pairStart.status, 200);
      killjoy(rootDesk.sockPath, ["pair", "accept", "--yes", pairStart.body.code]);
      await waitForCondition(async () => {
        const pState = await m.api("GET", "/pairing");
        if (pState.body?.state === "failed") {
          throw new Error(`Proxy Browser pairing failed: ${JSON.stringify(pState.body)}`);
        }
        return (await m.mode()).mode === "device";
      }, "Proxy Browser pairing", 20_000);

      // Add a seed rule on Release Root so the rules stream ID is easy to read from GET /events
      killjoy(
        rootDesk.sockPath,
        ["rule", "add", "-"],
        JSON.stringify({
          kind: "block",
          name: "Seed rule",
          target: { any: [{ domain: "twitch.tv" }] },
          action: [{ do: "block" }],
          retire: { delay_ms: 0 },
        })
      );

      const rulesStreamId = await waitForCondition(async () => {
        const evs = await m.api("GET", "/events?stream_class=rules&limit=10");
        return evs.body.events?.[0]?.stream ?? null;
      }, "rules stream id on Proxy Browser", 20_000);

      // Withhold LostDevice's rules events from Proxy Browser via relay-proxy
      await proxy.holdEvents(rulesStreamId, lostDeviceId);

      // Now LostDevice adds a rule, then restarts to emit an immediate startup heartbeat
      // reporting the new rules log count while its rules event is withheld by relay-proxy.
      killjoy(
        lostDev.sockPath,
        ["rule", "add", "-"],
        JSON.stringify({
          kind: "block",
          name: "Withheld Lost Phone rule",
          target: { any: [{ domain: "vimeo.com" }] },
          action: [{ do: "block" }],
          retire: { delay_ms: 0 },
        })
      );
      await waitForCondition(() => {
        const rs = killjoyJson(rootDesk.sockPath, ["rules"]).rules ?? [];
        return rs.some((r) => r.rule.name === "Withheld Lost Phone rule");
      }, "Release Root to receive Lost Phone rule", 20_000);
      await lostDev.restart();

      const appPage = await m.context.newPage();
      await appPage.setViewportSize({ width: 1280, height: 800 });
      await appPage.goto(m.extUrl("app.html#/today"), { waitUntil: "domcontentloaded" });

      // Wait for missing-rules to register in Proxy Browser's node and banner on Today
      try {
        await waitForCondition(
          async () => {
            const rel = await m.api("GET", "/releases");
            return (rel.body?.missing ?? []).some((x) => x.blocking);
          },
          "missing-rules in /releases",
          25_000
        );
      } catch (err) {
        const rel = await m.api("GET", "/releases");
        const wh = await proxy.withheld();
        const st = await m.api("GET", "/status");
        const evs = await m.api("GET", "/events?stream_class=rules&limit=20");
        throw new Error(
          `${err.message} (withheld=${wh.trim()}, releases=${JSON.stringify(rel.body)}, account=${JSON.stringify(st.body?.account)}, rulesEvents=${JSON.stringify(evs.body?.events?.map((e) => ({ id: e.id, sender: e.sender, type: e.type })))})`
        );
      }
      try {
        await appPage
          .locator(".banner", { hasText: /Everything is blocked.*Lost Phone/i })
          .waitFor({ timeout: 15_000 });
      } catch (err) {
        const bodyText = await appPage.locator("body").textContent();
        const rel = await m.api("GET", "/releases");
        throw new Error(`${err.message}\nreleases=${JSON.stringify(rel.body)}\nbody=${bodyText}`);
      }
      await appPage.getByRole("button", { name: "Give up its missing rules…" }).waitFor({ timeout: 10_000 });
      await capturePage(appPage, "today-missing-rules");

      // Verify fail-closed enforcement in browsePage too
      await m.browsePage.bringToFront();
      await m.browsePage.goto(m.siteUrl("example.com", "/should-block"), { waitUntil: "domcontentloaded" });
      await waitForCondition(
        () => m.browsePage.url().startsWith(m.extUrl("blocked.html")),
        "missing-rules fail-closed block on example.com",
        15_000
      );
      await m.browsePage.locator("#rule-name", { hasText: "Missing rules from Lost Phone" }).waitFor({ timeout: 8_000 });
      await m.browsePage.locator("#rule-reason", { hasText: /missing rules from Lost Phone/i }).waitFor({ timeout: 8_000 });
      await m.browsePage.getByRole("button", { name: "View missing rules" }).waitFor({ timeout: 8_000 });
      await capturePage(m.browsePage, "blocked-missing-rules", { sizes: [390, 1280], themes: ["dark"] });

      // Start the 7-day release flow from Today
      await appPage.bringToFront();
      await appPage.getByRole("button", { name: "Give up its missing rules…" }).click();
      const releaseDialog = appPage.getByRole("dialog", { name: /Give up the missing rules of Lost Phone/ });
      await releaseDialog.waitFor({ timeout: 8_000 });
      await releaseDialog.getByRole("button", { name: "Give up its missing rules" }).click();

      await appPage.getByText(/Its missing rules are given up on/).waitFor({ timeout: 20_000 });
      await appPage.getByRole("button", { name: "Cancel it…" }).waitFor({ timeout: 10_000 });
      await capturePage(appPage, "today-release-pending");

      // Verify on Release Root killjoyd: Lost Phone is revoked and release is pending
      await waitForCondition(() => {
        const ds = killjoyJson(rootDesk.sockPath, ["devices"]).devices ?? [];
        const rels = killjoyJson(rootDesk.sockPath, ["releases"]).releases ?? [];
        const lostRevoked = ds.some((d) => d.id === lostDeviceId && d.valid === false);
        const hasPending = rels.some((r) => r.device === lostDeviceId && !r.cancelled);
        return lostRevoked && hasPending;
      }, "Release Root killjoyd to see Lost Phone revoked and pending release", 25_000);

      // Cancel the pending release and verify on Release Root
      await appPage.getByRole("button", { name: "Cancel it…" }).click();
      const cancelDialog = appPage.getByRole("dialog", { name: "Cancel giving up these rules?" });
      await cancelDialog.getByRole("button", { name: "Cancel it" }).click();
      await appPage.getByRole("button", { name: "Give up its missing rules…" }).waitFor({ timeout: 20_000 });

      await waitForCondition(() => {
        const rels = killjoyJson(rootDesk.sockPath, ["releases"]).releases ?? [];
        return rels.some((r) => r.device === lostDeviceId && r.cancelled === true);
      }, "Release Root killjoyd to see cancelled release", 25_000);

      // Re-initiate release for the now-revoked device, then release proxy hold so withheld rule arrives
      await appPage.getByRole("button", { name: "Give up its missing rules…" }).click();
      await appPage
        .getByRole("dialog", { name: /Give up the missing rules of Lost Phone/ })
        .getByRole("button", { name: "Give up its missing rules" })
        .click();
      await appPage.getByText(/Its missing rules are given up on/).waitFor({ timeout: 20_000 });

      await proxy.release();
      // Wait for Proxy Browser to catch up with the withheld rule and lift the missing-rules banner
      await waitForCondition(
        async () => {
          const rs = await m.api("GET", "/rules");
          return rs.body.rules?.some((r) => r.rule.name === "Withheld Lost Phone rule");
        },
        "withheld rule from Lost Phone to arrive after proxy release",
        40_000
      );
      await waitForCondition(
        async () =>
          (await appPage.locator(".banner", { hasText: /Everything is blocked/i }).count()) === 0,
        "missing-rules banner to clear once withheld rule arrives",
        20_000
      );
      console.log("PASS P4.2: Missing-rules banner, 7-day release initiation, cancel, re-release, and catch-up verified");

      // P4.3: Sync-error notice on Today when relay becomes unreachable
      await proxy.stop();
      proxy = null;

      // Trigger an outbox flush attempt by adding a local rule so relay_error is recorded immediately
      await m.api("POST", "/rules", {
        kind: "block",
        name: "Offline test rule",
        target: { any: [{ domain: "reddit.com" }] },
        action: [{ do: "block" }],
        retire: { delay_ms: 0 },
      });

      const syncNotice = appPage.locator('[data-testid="sync-error-notice"]');
      await syncNotice.waitFor({ timeout: 25_000 });
      const syncText = (await syncNotice.textContent()) ?? "";
      assert.match(syncText, /Not syncing/i);
      await capturePage(appPage, "today-sync-error");
      console.log("PASS P4.3: Sync-error notice appeared live on Today when relay went down");

      await m.context.close();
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

    if (SAVE_SCREENSHOTS) {
      const shotCount = fs.readdirSync(shotsDir).filter((f) => f.endsWith(".png")).length;
      console.log(`ALL PARITY E2E ASSERTIONS PASSED! (${shotCount} total screenshots in design/extension/integrated/)`);
    } else {
      console.log("ALL PARITY E2E ASSERTIONS PASSED! (set SCREENSHOTS=1 to write screenshots)");
    }
  } catch (err) {
    console.error("PARITY E2E FAILURE:", err);
    if (errors.length) console.error("Captured console/page errors:\n", errors.join("\n"));
    if (foreignRequests.length) console.error("Captured foreign requests:\n", foreignRequests.join("\n"));
    if (services?.killjoydLogs.length) console.error("killjoyd stderr:\n", services.killjoydLogs.join("").slice(-3000));
    if (services?.relayLogs.length) console.error("relay logs:\n", services.relayLogs.join("").slice(-2000));
    if (services?.accountsLogs.length) console.error("accounts logs:\n", services.accountsLogs.join("").slice(-2000));
    if (proxy?.logs.length) console.error("relay-proxy logs:\n", proxy.logs.join("").slice(-2000));
    throw err;
  } finally {
    if (activeContext) {
      await activeContext.close().catch(() => {});
    }
    if (proxy) {
      await proxy.stop().catch(() => {});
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
