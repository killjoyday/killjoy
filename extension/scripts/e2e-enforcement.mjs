// Real Chromium, isolated profiles and local HTTPS sites. No relay required.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";
import {
  appendObservation, findChromiumExecutable, installNativeHostManifest, killjoyJson,
  killjoydBin, launchBrowser, repoRoot, startSiteServer, waitForCondition, waitForFile,
} from "./e2e-helpers.mjs";

async function exercise(mode) {
  const dir = fs.mkdtempSync(path.join(repoRoot, ".e2e-"));
  const profile = {
    profileDir: path.join(dir, "profile"),
    isolatedHome: path.join(dir, "home"),
    isolatedConfig: path.join(dir, "config"),
    isolatedData: path.join(dir, "data"),
  };
  for (const p of Object.values(profile)) fs.mkdirSync(p);
  const { server, port } = await startSiteServer(dir);
  const sockPath = path.join(dir, "s");
  const platform = path.join(dir, "p");
  fs.mkdirSync(platform);
  let daemon, b;
  async function start() {
    daemon = spawn(killjoydBin, ["--data-dir", path.join(dir, "d"), "--socket", sockPath,
      "--test-platform", platform, "--zone", "Etc/UTC", "--no-guard", "--dashboard-port", "0"],
      { stdio: ["ignore", "ignore", "inherit"] });
    await waitForFile(sockPath);
    if (process.env.KILLJOY_E2E_BIN_DIR) {
      const address = path.join(dir, "loopback-address");
      await waitForFile(address);
      const dashboard = await fetch("http://" + fs.readFileSync(address, "utf8").trim() + "/");
      assert.ok(dashboard.ok);
      assert.match(await dashboard.text(), /src="\/assets\/index-/);
      console.log(mode, "PASS embedded dashboard");
    }
    appendObservation(platform, "active");
    appendObservation(platform, { foreground: { app: "chromium" } });
  }
  async function stop() {
    if (daemon && daemon.exitCode === null && daemon.signalCode === null) {
      daemon.kill("SIGTERM");
      await new Promise(resolve => daemon.once("exit", resolve));
    }
    fs.rmSync(sockPath, { force: true });
    fs.rmSync(path.join(dir, "loopback-address"), { force: true });
  }
  try {
    if (mode === "service") {
      await start();
      installNativeHostManifest({ sockPath, ...profile });
    }
    b = await launchBrowser({ ...profile, chromiumExe: findChromiumExecutable(), sitePort: port });
    if (mode === "device") assert.equal((await b.sendMsg({ type: "killjoy/standalone" })).ok, true);
    assert.equal((await b.mode()).mode, mode);
    const add = async (domain, when, target = { any: [{ domain }] }) => {
      const rule = { kind: "block", name: domain, target,
        when, action: [{ do: "block" }], retire: { delay_ms: 0 } };
      if (mode === "service") return killjoyJson(sockPath, ["rule", "add", "-"], JSON.stringify(rule)).rule.id;
      const result = await b.api("POST", "/rules", rule);
      assert.equal(result.status, 200);
      return result.body.rule.id;
    };
    const first = b.browsePage;
    const original = b.siteUrl("reddit.com", "/one");
    await first.goto(original);
    const other = b.siteUrl("reddit.com", "/two");
    await b.controlPage.evaluate(url => chrome.windows.create({ url, focused: true }), other);
    const second = await waitForCondition(() => b.context.pages().find(p => p.url() === other), "second window");
    const blocked = (page, url) => page.url().startsWith(b.extUrl("blocked.html?"))
      && new URL(page.url()).searchParams.get("url") === url;
    const id = await add("reddit.com");
    await waitForCondition(() => blocked(second, other), "second window blocked", 8000);
    await waitForCondition(() => blocked(first, original), "other window blocked with its own URL", 5000);
    console.log(mode, "PASS new rule applied to both windows");
    // Terminate the real MV3 worker with block pages still open. A fresh
    // worker must finish startup and recheck these pages without a new visit.
    await b.sw.evaluate(() => { globalThis.beforeRestart = true; });
    const cdp = await b.context.newCDPSession(first);
    await cdp.send("ServiceWorker.enable");
    await cdp.send("ServiceWorker.stopAllWorkers");
    await cdp.detach();
    await waitForCondition(async () => (await b.mode()).mode === mode, "worker restart");
    const restarted = b.context.serviceWorkers()[0];
    assert.equal(await restarted.evaluate(() => globalThis.beforeRestart), undefined);
    assert.ok(blocked(first, original) && blocked(second, other));

    if (mode === "service") {
      await stop();
      const offline = b.siteUrl("reddit.com", "/offline");
      await second.goto(offline, { waitUntil: "commit" });
      await waitForCondition(() => blocked(second, offline), "known block during service outage");
      await start();
      console.log(mode, "PASS cached block during outage");
    }
    const retire = async rule => {
      if (mode === "service") killjoyJson(sockPath, ["rule", "retire", rule]);
      else assert.equal((await b.api("POST", "/rules/" + rule + "/retire", {})).status, 200);
    };
    const overlap = await add("reddit.com");
    await retire(id);
    await waitForCondition(() => blocked(first, original)
      && new URL(first.url()).searchParams.get("rule") === overlap, "overlapping rule still applies");
    await retire(overlap);
    await waitForCondition(() => first.url() === original && second.url() === (mode === "service" ? b.siteUrl("reddit.com", "/offline") : other), "both pages restored");
    console.log(mode, "PASS worker restart and restore after retirement");
    await second.close();
    await first.bringToFront();
    await add("Shorts", undefined, { any: [{ section: { service: "youtube", section: "shorts" } }] });
    const watch = b.siteUrl("youtube.com", "/watch?v=abc");
    await first.goto(watch);
    assert.equal(first.url(), watch);
    await first.evaluate(() => {
      history.pushState({}, "", "/shorts/first");
      history.replaceState({}, "", "/shorts/second#final");
    });
    await waitForCondition(() => blocked(first, b.siteUrl("youtube.com", "/shorts/second#final")),
      "SPA section block with the latest URL");
    const redirect = b.siteUrl("example.com", "/redirect");
    const destination = b.siteUrl("youtube.com", "/shorts/redirected");
    await first.route(redirect, route => route.fulfill({ status: 302, headers: { location: destination } }));
    await first.goto(redirect, { waitUntil: "commit" });
    await waitForCondition(() => blocked(first, destination), "redirect destination");
    console.log(mode, "PASS history, fragment and redirect changes");

    await add("vimeo.com", {
      aggregate: { source: "target_seconds", window: "day", scope: "local", cmp: "at_least", value: 4 },
    });
    const video = b.siteUrl("vimeo.com", "/movie");
    const startTime = Date.now();
    await first.goto(video);
    assert.equal(first.url(), video);
    await waitForCondition(() => blocked(first, video), "budget exhaustion without navigation", 10000);
    console.log(mode, "PASS stationary four-second budget", Date.now() - startTime, "ms");
    const next = b.siteUrl("vimeo.com", "/second");
    const tab = await b.controlPage.evaluate(url => chrome.tabs.create({ url, active: false }), next);
    const page = await waitForCondition(() => b.context.pages().find(p => p.url() === next), "inactive tab");
    await b.controlPage.evaluate(id => chrome.tabs.update(id, { active: true }), tab.id);
    await waitForCondition(() => blocked(page, next), "second tab blocked on activation");
    console.log(mode, "PASS activating another tab after the limit");
  } finally {
    await b?.context.close();
    await stop();
    server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

for (const mode of process.argv.length > 2 ? process.argv.slice(2) : ["device", "service"]) await exercise(mode);
