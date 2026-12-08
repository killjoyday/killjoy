import { spawn, type ChildProcess } from 'node:child_process';
import { test } from '@playwright/test';
import { DEMO_NOW, TOKEN } from '../playwright.config';
import { open, settled } from './screens';

// Screenshots of every screen and new state in light and dark, narrow and wide.
// Only runs with SCREENSHOTS=1; they land in test-results/screens/.
const SCREENS = [
  'today',
  'history',
  'rules',
  'rules/r_videobudgetaaaaaaaaaaaaaaa',
  'rules/new',
  'rules/new/daily_limit',
  'rules/new/build',
  'proposals',
  'activity',
  'categories',
  'devices',
];
const SIZES: [string, number, number][] = [
  ['narrow', 380, 900],
  ['wide', 1440, 1000],
];

test.skip(!process.env.SCREENSHOTS, 'set SCREENSHOTS=1');

async function startDemo(port: number, extraArgs: string[]): Promise<ChildProcess> {
  const bin = process.env.KILLJOY_DEMO_BIN ?? '../target/debug/examples/dashboard-demo';
  const child = spawn(bin, ['--port', String(port), '--token', TOKEN, '--now', DEMO_NOW, ...extraArgs], {
    stdio: 'ignore',
  });
  const url = `http://127.0.0.1:${port}/`;
  for (let i = 0; i < 60; i += 1) {
    try {
      const res = await fetch(url);
      if (res.ok || res.status === 401 || res.status === 503) return child;
    } catch {
      // Starting up.
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill('SIGTERM');
  throw new Error(`demo server on :${port} did not start`);
}

let revokedServer: ChildProcess | null = null;
const revokedPort = Number(process.env.KILLJOY_E2E_PORT ?? 47312) + 2;

test.beforeAll(async () => {
  revokedServer = await startDemo(revokedPort, ['--revoked']);
});

test.afterAll(() => {
  revokedServer?.kill('SIGTERM');
});

for (const scheme of ['light', 'dark'] as const) {
  for (const [size, width, height] of SIZES) {
    test(`${scheme} ${size}`, async ({ page }) => {
      await page.emulateMedia({ colorScheme: scheme });
      await page.setViewportSize({ width, height });
      for (const screen of SCREENS) {
        await open(page, screen);
        await settled(page);
        const slug = screen === 'rules/r_videobudgetaaaaaaaaaaaaaaa' ? 'rule-detail' : screen.replace(/\//g, '-');
        await page.screenshot({ path: `test-results/screens/${slug}-${scheme}-${size}.png`, fullPage: true });
      }

      // Interactive state: inspecting a waiting agent with details expanded.
      await open(page, 'devices');
      await settled(page);
      await page.getByLabel('Pairing code').fill('AGNT-5678');
      await page.getByRole('button', { name: 'Check code' }).click();
      await page.locator('.admit-panel').waitFor();
      await page.getByLabel(/Coach \(blocks up to 1 day\)/).check();
      await page.getByRole('button', { name: 'Adjust access details…' }).click();
      await page.evaluate(() => window.scrollTo(0, 0));
      await settled(page);
      await page.screenshot({
        path: `test-results/screens/devices-admit-agent-${scheme}-${size}.png`,
        fullPage: true,
      });

      // Removed-device state against the --revoked demo server.
      await page.goto(`http://127.0.0.1:${revokedPort}/?token=${TOKEN}#/devices`);
      await page.locator('main h1').first().waitFor();
      await settled(page);
      await page.screenshot({
        path: `test-results/screens/devices-revoked-${scheme}-${size}.png`,
        fullPage: true,
      });
    });
  }
}
