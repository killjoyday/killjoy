#!/usr/bin/env node
// Regenerates all Chrome Web Store assets under `design/extension/store/`
// directly from the built Chromium extension (`dist/chromium`) using the
// test-only stand-in background (`standin-background.mjs`) and the existing
// mark (`design/icons/killjoy.svg`) + bundled Bricolage Grotesque font.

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
const storeDir = path.join(repoRoot, "design", "extension", "store");
const markSvgPath = path.join(repoRoot, "design", "icons", "killjoy.svg");
const fontPath = path.join(repoRoot, "web", "src", "assets", "bricolage-grotesque.woff2");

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

function buildPromoHtml({ width, height, fontB64, markSvg, variant }) {
  const baseCss = `
    @font-face {
      font-family: 'Bricolage Grotesque';
      src: url(data:font/woff2;base64,${fontB64}) format('woff2');
      font-weight: 200 800;
      font-stretch: 75% 100%;
      font-display: block;
    }
    * { box-sizing: border-box; margin: 0; padding: 0; }
    html, body {
      width: ${width}px;
      height: ${height}px;
      overflow: hidden;
      background: #17102b;
      color: #f3ead3;
      font-family: 'Bricolage Grotesque', system-ui, sans-serif;
      -webkit-font-smoothing: antialiased;
    }
  `;

  if (variant === "small") {
    return `<!doctype html><html><head><meta charset="utf-8"><style>
      ${baseCss}
      body {
        padding: 36px 38px;
        display: flex;
        flex-direction: column;
        justify-content: space-between;
      }
      .top {
        display: flex;
        align-items: center;
        gap: 16px;
      }
      .mark {
        width: 56px;
        height: 56px;
        flex: none;
        border-radius: 13px;
        overflow: hidden;
      }
      .mark svg { width: 100%; height: 100%; display: block; }
      .wordmark {
        font-size: 52px;
        line-height: 1;
        font-weight: 700;
        font-variation-settings: 'wght' 700, 'wdth' 88, 'opsz' 96;
        letter-spacing: -0.035em;
        color: #f3ead3;
      }
      .sun-rule {
        width: 36px;
        height: 3px;
        background: #ffd60a;
        border-radius: 2px;
        margin-bottom: 14px;
      }
      .tagline {
        font-size: 20px;
        line-height: 1.25;
        font-weight: 500;
        color: #f3ead3;
        letter-spacing: -0.01em;
      }
      .sub {
        margin-top: 8px;
        font-size: 13.5px;
        line-height: 1.4;
        color: #a79fc4;
      }
    </style></head><body>
      <div class="top">
        <div class="mark">${markSvg}</div>
        <div class="wordmark">killjoy</div>
      </div>
      <div>
        <div class="sun-rule"></div>
        <div class="tagline">You tell it when to stop you, and it does.</div>
        <div class="sub">Rules that wait out your delay before coming off.</div>
      </div>
    </body></html>`;
  }

  // Marquee 1400x560
  const bars = [
    0, 0, 0, 0, 0, 0, 0, 0,
    22, 34, 8, 28, 16, 24, 30, 12,
    0, 0, 0, 0, 0, 0, 0, 0,
  ];
  const barSvg = bars
    .map((m, i) => {
      const x = i * 24 + 2;
      const h = m > 0 ? Math.max(4, Math.round((m / 40) * 116)) : 3;
      const y = 128 - h;
      const fill = m > 0 ? "#f3ead3" : "#261c44";
      return `<rect x="${x}" y="${y}" width="18" height="${h}" rx="2" fill="${fill}" />`;
    })
    .join("");

  return `<!doctype html><html><head><meta charset="utf-8"><style>
    ${baseCss}
    body {
      padding: 64px 84px;
      display: grid;
      grid-template-columns: 1.05fr 1fr;
      gap: 72px;
      align-items: center;
    }
    .brand {
      display: flex;
      align-items: center;
      gap: 20px;
      margin-bottom: 28px;
    }
    .mark {
      width: 68px;
      height: 68px;
      flex: none;
      border-radius: 16px;
      overflow: hidden;
    }
    .mark svg { width: 100%; height: 100%; display: block; }
    .wordmark {
      font-size: 72px;
      line-height: 1;
      font-weight: 700;
      font-variation-settings: 'wght' 700, 'wdth' 88, 'opsz' 96;
      letter-spacing: -0.035em;
    }
    h1 {
      font-size: 32px;
      line-height: 1.2;
      font-weight: 500;
      letter-spacing: -0.02em;
      color: #f3ead3;
      max-width: 520px;
    }
    .sub {
      margin-top: 16px;
      font-size: 17px;
      line-height: 1.5;
      color: #a79fc4;
      max-width: 500px;
    }
    .sun-rule {
      width: 40px;
      height: 3px;
      background: #ffd60a;
      border-radius: 2px;
      margin-top: 28px;
    }
    .panel {
      display: flex;
      flex-direction: column;
      gap: 28px;
      border-left: 1px solid #3a2f5e;
      padding-left: 56px;
    }
    .figure {
      display: flex;
      align-items: baseline;
      gap: 8px;
      font-variant-numeric: tabular-nums;
    }
    .figure-num {
      font-size: 64px;
      line-height: 1;
      font-weight: 700;
      font-variation-settings: 'wght' 700, 'wdth' 75, 'opsz' 96;
      letter-spacing: -0.02em;
    }
    .figure-unit {
      font-size: 28px;
      font-weight: 600;
      font-variation-settings: 'wght' 600, 'wdth' 75, 'opsz' 36;
      color: #a79fc4;
      margin-right: 10px;
    }
    .figure-cap {
      font-size: 14px;
      color: #a79fc4;
      margin-top: 6px;
    }
    .meter-block {
      display: flex;
      flex-direction: column;
      gap: 14px;
    }
    .meter-row {
      display: flex;
      flex-direction: column;
      gap: 7px;
    }
    .meter-head {
      display: flex;
      justify-content: space-between;
      align-items: baseline;
      gap: 12px;
      font-size: 15px;
    }
    .meter-val {
      font-variant-numeric: tabular-nums;
      color: #a79fc4;
    }
    .meter-pill {
      display: inline-block;
      margin-left: 8px;
      padding: 1px 7px;
      border-radius: 4px;
      background: #ffd60a;
      color: #17102b;
      font-size: 12px;
      font-weight: 600;
    }
    .meter-track {
      height: 5px;
      background: #3a2f5e;
      border-radius: 3px;
      overflow: hidden;
    }
    .meter-fill {
      height: 100%;
      border-radius: 3px;
    }
    .meter-fill.sun { background: #ffd60a; }
    .meter-fill.ink { background: #f3ead3; }
  </style></head><body>
    <div>
      <div class="brand">
        <div class="mark">${markSvg}</div>
        <div class="wordmark">killjoy</div>
      </div>
      <h1>You tell it when to stop you, and it does, however you feel about that at the time.</h1>
      <p class="sub">Limits and schedules across your browser and devices that take effect at once and wait out your delay before coming off.</p>
      <div class="sun-rule"></div>
    </div>
    <div class="panel">
      <div>
        <div class="figure">
          <span class="figure-num">3</span><span class="figure-unit">h</span>
          <span class="figure-num">20</span><span class="figure-unit">min</span>
        </div>
        <div class="figure-cap">Screen time across your devices today</div>
      </div>
      <svg width="576" height="162" viewBox="0 0 576 162" aria-hidden="true">
        <line x1="0" y1="42" x2="576" y2="42" stroke="#3a2f5e" stroke-width="1" />
        <text x="574" y="36" text-anchor="end" fill="#a79fc4" font-size="11" font-family="Bricolage Grotesque">30 min</text>
        ${barSvg}
        <line x1="0" y1="133" x2="576" y2="133" stroke="#a79fc4" stroke-width="1" />
        <line x1="376" y1="12" x2="376" y2="152" stroke="#ff5c9d" stroke-width="1.5" />
        <rect x="0" y="148" width="168" height="4" rx="2" fill="#ffd60a" />
        <rect x="216" y="148" width="192" height="4" rx="2" fill="#ffd60a" />
        <rect x="540" y="148" width="36" height="4" rx="2" fill="#ffd60a" />
      </svg>
      <div class="meter-block">
        <div class="meter-row">
          <div class="meter-head">
            <span>Social daily limit</span>
            <span class="meter-val">49m of 45m<span class="meter-pill">in force</span></span>
          </div>
          <div class="meter-track"><div class="meter-fill sun" style="width:100%"></div></div>
        </div>
        <div class="meter-row">
          <div class="meter-head">
            <span>Video cap</span>
            <span class="meter-val">41m of 1h</span>
          </div>
          <div class="meter-track"><div class="meter-fill ink" style="width:68%"></div></div>
        </div>
      </div>
    </div>
  </body></html>`;
}

async function main() {
  assert.ok(fs.existsSync(distChromium), `Build extension first: missing ${distChromium}`);
  assert.ok(fs.existsSync(standinBg), `Missing stand-in background: ${standinBg}`);
  assert.ok(fs.existsSync(markSvgPath), `Missing mark SVG: ${markSvgPath}`);
  assert.ok(fs.existsSync(fontPath), `Missing font: ${fontPath}`);

  fs.mkdirSync(storeDir, { recursive: true });
  const chromiumPath = findChromiumExecutable();
  const workDir = path.join(repoRoot, ".store-shots");
  fs.rmSync(workDir, { recursive: true, force: true });
  const extDir = path.join(workDir, "ext");
  const profileDir = path.join(workDir, "profile");
  copyDir(distChromium, extDir);
  fs.copyFileSync(standinBg, path.join(extDir, "background.js"));
  fs.mkdirSync(profileDir, { recursive: true });

  const markSvg = fs.readFileSync(markSvgPath, "utf8");
  const fontB64 = fs.readFileSync(fontPath).toString("base64");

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
    const extUrl = (rel) => `chrome-extension://${extId}/${rel}`;

    const page = context.pages()[0] || (await context.newPage());
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.emulateMedia({ colorScheme: "light" });

    // 1. Today (1280x800)
    await sendControl(sw, { action: "reset", preset: "device" });
    await page.goto(extUrl("app.html#/today"), { waitUntil: "networkidle" });
    await page.locator("main").getByText("Social daily limit").first().waitFor({ state: "visible" });
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: path.join(storeDir, "01-today.png") });
    console.log("Wrote design/extension/store/01-today.png (1280x800)");

    // 2. A rule with progress (1280x800)
    await page.goto(extUrl("app.html#/rules/r_social_limit"), { waitUntil: "networkidle" });
    await page.locator("main").getByText("49m of 45m used").first().waitFor({ state: "visible" });
    await page.locator("main").getByText("What counted").first().waitFor({ state: "visible" });
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: path.join(storeDir, "02-rule-progress.png") });
    console.log("Wrote design/extension/store/02-rule-progress.png (1280x800)");

    // 3. The builder (1280x800) — populated with a real rule so the live plain-language reading shines
    await page.goto(extUrl("app.html#/rules/new/build"), { waitUntil: "networkidle" });
    await page.locator("main").getByText("Build a rule").first().waitFor({ state: "visible" });
    await page.locator("main input[placeholder='Evening video']").fill("Evening social");
    // Choose category "social" and click Add
    const catSelect = page.locator("main select").nth(1);
    await catSelect.selectOption("social");
    await page.locator("main").getByRole("button", { name: /^Add$/ }).click();
    // Add a "Times and days" (schedule) condition so the live reading shows it
    const condSelect = page.locator("main select:has(option[value='schedule'])").first();
    await condSelect.selectOption("schedule");
    await page.locator("main").getByRole("button", { name: /Add a condition/i }).click();
    await page.locator("main").getByText(/PM|AM|every day/i).first().waitFor({ state: "visible" });
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: path.join(storeDir, "03-builder.png") });
    console.log("Wrote design/extension/store/03-builder.png (1280x800)");

    // 4. The block page (1280x800)
    const blockUrl = extUrl(
      `blocked.html?rule=r_social_limit&name=${encodeURIComponent("Social daily limit")}&domain=reddit.com&reason=${encodeURIComponent("Over 45m daily limit")}&url=${encodeURIComponent("https://www.reddit.com/r/programming")}`,
    );
    await page.goto(blockUrl, { waitUntil: "networkidle" });
    await page.getByText("Social daily limit").waitFor({ state: "visible" });
    await page.getByRole("button", { name: /Hold to use a pass/i }).waitFor({ state: "visible" });
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: path.join(storeDir, "04-block-page.png") });
    console.log("Wrote design/extension/store/04-block-page.png (1280x800)");

    // 5. First run (1280x800)
    await sendControl(sw, { action: "reset", preset: "none" });
    await page.goto(extUrl("app.html"), { waitUntil: "networkidle" });
    await page.getByRole("button", { name: /^Get started$/ }).waitFor({ state: "visible" });
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: path.join(storeDir, "05-first-run.png") });
    console.log("Wrote design/extension/store/05-first-run.png (1280x800)");

    // 6. Small promo tile (440x280)
    await page.setViewportSize({ width: 440, height: 280 });
    await page.setContent(
      buildPromoHtml({ width: 440, height: 280, fontB64, markSvg, variant: "small" }),
      { waitUntil: "load" },
    );
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: path.join(storeDir, "promo-small.png") });
    console.log("Wrote design/extension/store/promo-small.png (440x280)");

    // 7. Marquee promo tile (1400x560)
    await page.setViewportSize({ width: 1400, height: 560 });
    await page.setContent(
      buildPromoHtml({ width: 1400, height: 560, fontB64, markSvg, variant: "marquee" }),
      { waitUntil: "load" },
    );
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: path.join(storeDir, "promo-marquee.png") });
    console.log("Wrote design/extension/store/promo-marquee.png (1400x560)");

    console.log("ALL CHROME WEB STORE ASSETS GENERATED!");
  } finally {
    if (context) await context.close();
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
