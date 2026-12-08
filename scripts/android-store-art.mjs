#!/usr/bin/env node
// Generates Google Play store graphics in design/android/store/ from the
// existing Killjoy mark (design/icons/killjoy.svg), brand tokens (docs/brand.md),
// and the self-hosted Bricolage Grotesque font:
//
//   - design/android/store/icon-512.png        (512x512, full-bleed square, opaque)
//   - design/android/store/feature-graphic.png (1024x500, opaque)
//
// Needs: rsvg-convert (librsvg) and a headless Chromium binary (system or
// Playwright cache under ~/.cache/ms-playwright/).

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const storeDir = path.join(root, 'design/android/store');
const iconSvgPath = path.join(root, 'design/icons/killjoy.svg');
const fontPath = path.join(root, 'android/app/src/main/res/font/bricolage_grotesque.ttf');

function findChromium() {
  for (const name of ['chromium', 'chromium-browser', 'google-chrome']) {
    try {
      const resolved = execFileSync('which', [name], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
      if (resolved) return resolved;
    } catch {
      // keep looking
    }
  }
  const cache = path.join(os.homedir(), '.cache/ms-playwright');
  if (fs.existsSync(cache)) {
    const dirs = fs.readdirSync(cache).filter((d) => d.startsWith('chromium-')).sort().reverse();
    for (const dir of dirs) {
      for (const rel of ['chrome-linux64/chrome', 'chrome-linux/chrome']) {
        const candidate = path.join(cache, dir, rel);
        if (fs.existsSync(candidate)) return candidate;
      }
    }
  }
  throw new Error('No Chromium executable found (install chromium or playwright chromium).');
}

function buildFeatureHtml(markSvg, fontB64) {
  // 24 hourly buckets (04:00 -> 04:00 day), matching DayLine proportions.
  const bars = [0, 0, 0, 0, 0, 0, 0, 0, 14, 24, 9, 21, 13, 18, 23, 11, 0, 0, 0, 0, 0, 0, 0, 0];
  const barW = 14;
  const gap = 3.5;
  const maxBarH = 82;
  const baseY = 104;
  const barSvg = bars
    .map((m, i) => {
      const x = +(i * (barW + gap)).toFixed(2);
      const h = m > 0 ? Math.max(4, Math.round((m / 30) * maxBarH)) : 2;
      const y = baseY - h;
      const fill = m > 0 ? '#f3ead3' : '#261c44';
      return `<rect x="${x}" y="${y}" width="${barW}" height="${h}" rx="2" fill="${fill}" />`;
    })
    .join('');

  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @font-face {
    font-family: "Bricolage Grotesque";
    src: url(data:font/ttf;base64,${fontB64}) format("truetype");
    font-weight: 200 800;
    font-stretch: 75% 100%;
    font-style: normal;
  }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  html, body {
    width: 1024px;
    height: 500px;
    overflow: hidden;
    background: #17102b;
    color: #f3ead3;
    font-family: "Bricolage Grotesque", sans-serif;
    -webkit-font-smoothing: antialiased;
  }
  body {
    display: grid;
    grid-template-columns: 1.05fr 0.95fr;
    align-items: center;
    padding: 50px 58px;
    gap: 44px;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 14px;
    margin-bottom: 24px;
  }
  .mark {
    width: 56px;
    height: 56px;
    flex: none;
  }
  .mark svg {
    display: block;
    width: 100%;
    height: 100%;
  }
  .wordmark {
    font-size: 46px;
    font-weight: 700;
    font-stretch: 86%;
    letter-spacing: -0.035em;
    line-height: 1;
    color: #f3ead3;
  }
  h1 {
    font-size: 32px;
    font-weight: 600;
    font-stretch: 92%;
    letter-spacing: -0.025em;
    line-height: 1.15;
    color: #f3ead3;
    margin-bottom: 16px;
  }
  .sub {
    font-size: 16px;
    line-height: 1.48;
    color: #a79fc4;
    max-width: 40ch;
  }
  .sun-rule {
    width: 34px;
    height: 3px;
    background: #ffd60a;
    border-radius: 2px;
    margin-top: 24px;
  }
  .panel {
    border-left: 1px solid #3a2f5e;
    padding-left: 40px;
    display: flex;
    flex-direction: column;
    gap: 20px;
  }
  .figure {
    display: flex;
    align-items: baseline;
    gap: 6px;
    line-height: 1;
  }
  .figure-num {
    font-size: 54px;
    font-weight: 700;
    font-stretch: 82%;
    letter-spacing: -0.03em;
    font-variant-numeric: tabular-nums;
  }
  .figure-unit {
    font-size: 22px;
    font-weight: 500;
    color: #a79fc4;
    margin-right: 6px;
  }
  .figure-cap {
    font-size: 13px;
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
    gap: 6px;
  }
  .meter-head {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    font-size: 14px;
    font-weight: 600;
  }
  .meter-val {
    font-size: 13px;
    font-weight: 500;
    color: #a79fc4;
    font-variant-numeric: tabular-nums;
  }
  .meter-pill {
    display: inline-block;
    background: #ffd60a;
    color: #17102b;
    font-size: 11px;
    font-weight: 700;
    padding: 2px 7px;
    border-radius: 4px;
    margin-left: 8px;
    vertical-align: 1px;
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
</style>
</head>
<body>
  <div>
    <div class="brand">
      <div class="mark">${markSvg}</div>
      <div class="wordmark">killjoy</div>
    </div>
    <h1>You tell it when to stop you, and it does, however you feel about that at the time.</h1>
    <p class="sub">App and site limits that take effect at once and wait out your delay before coming off.</p>
    <div class="sun-rule"></div>
  </div>
  <div class="panel">
    <div>
      <div class="figure">
        <span class="figure-num">2</span><span class="figure-unit">h</span>
        <span class="figure-num">14</span><span class="figure-unit">min</span>
      </div>
      <div class="figure-cap">Screen time on this phone today</div>
    </div>
    <svg width="417" height="124" viewBox="0 0 417 124" aria-hidden="true">
      <line x1="0" y1="22" x2="417" y2="22" stroke="#3a2f5e" stroke-width="1" />
      <text x="415" y="16" text-anchor="end" fill="#a79fc4" font-size="10" font-family="Bricolage Grotesque">30 min</text>
      ${barSvg}
      <line x1="0" y1="104" x2="417" y2="104" stroke="#a79fc4" stroke-width="1" />
      <line x1="276" y1="8" x2="276" y2="118" stroke="#ff5c9d" stroke-width="1.5" />
      <rect x="0" y="114" width="122" height="4" rx="2" fill="#ffd60a" />
      <rect x="158" y="114" width="140" height="4" rx="2" fill="#ffd60a" />
      <rect x="382" y="114" width="35" height="4" rx="2" fill="#ffd60a" />
    </svg>
    <div class="meter-block">
      <div class="meter-row">
        <div class="meter-head">
          <span>Social daily limit</span>
          <span class="meter-val">49m of 45m<span class="meter-pill">Active</span></span>
        </div>
        <div class="meter-track"><div class="meter-fill sun" style="width:100%"></div></div>
      </div>
      <div class="meter-row">
        <div class="meter-head">
          <span>Video cap</span>
          <span class="meter-val">38m of 1h</span>
        </div>
        <div class="meter-track"><div class="meter-fill ink" style="width:63%"></div></div>
      </div>
    </div>
  </div>
</body>
</html>`;
}

fs.mkdirSync(storeDir, { recursive: true });

const markSvg = fs.readFileSync(iconSvgPath, 'utf8').trim();
// Google Play requires an opaque full-bleed 512x512 icon (Play applies its own mask and shadow).
const squareIconSvg = markSvg.replace(/ rx="[^"]*"/, '');
const iconOut = path.join(storeDir, 'icon-512.png');
execFileSync('rsvg-convert', ['-w', '512', '-h', '512', '-o', iconOut], { input: squareIconSvg });
console.log('Wrote design/android/store/icon-512.png (512x512)');

const fontB64 = fs.readFileSync(fontPath).toString('base64');
const html = buildFeatureHtml(markSvg, fontB64);
const workDir = path.join(root, '.android-store-art');
fs.rmSync(workDir, { recursive: true, force: true });
fs.mkdirSync(workDir, { recursive: true });
const htmlFile = path.join(workDir, 'feature.html');
const featureOut = path.join(storeDir, 'feature-graphic.png');
try {
  fs.writeFileSync(htmlFile, html);
  const chromium = findChromium();
  execFileSync(
    chromium,
    [
      '--headless=new',
      '--no-sandbox',
      '--disable-gpu',
      '--hide-scrollbars',
      '--force-device-scale-factor=1',
      '--window-size=1024,500',
      `--screenshot=${featureOut}`,
      `file://${htmlFile}`,
    ],
    { stdio: 'pipe' },
  );
  console.log('Wrote design/android/store/feature-graphic.png (1024x500)');
} finally {
  fs.rmSync(workDir, { recursive: true, force: true });
}
