import { type Page, test } from '@playwright/test';
import { Device } from './device';
import { RELAY, SIGNUP_TOKEN } from './target';

// Screenshots of the web app: joining, and a few screens, light and dark,
// narrow and wide. Only runs with SCREENSHOTS=1; they land in
// test-results/app-screens/.

test.skip(!process.env.SCREENSHOTS, 'set SCREENSHOTS=1');
test.describe.configure({ mode: 'serial' });

const SIZES: [string, number, number][] = [
  ['narrow', 380, 860],
  ['wide', 1440, 960],
];
const SCREENS = ['today', 'rules', 'proposals', 'devices', 'browser'];

let device: Device;
let page: Page;

async function shoot(name: string): Promise<void> {
  for (const scheme of ['light', 'dark'] as const) {
    for (const [size, width, height] of SIZES) {
      await page.emulateMedia({ colorScheme: scheme });
      await page.setViewportSize({ width, height });
      await page.waitForTimeout(300);
      // Choosing a screen scrolls the narrow nav sideways, which can scroll the page too.
      await page.evaluate(() => window.scrollTo(0, 0));
      await page.screenshot({ path: `test-results/app-screens/${name}-${scheme}-${size}.png`, fullPage: true });
    }
  }
}

test.beforeAll(async ({ browser }) => {
  device = new Device('laptop');
  await device.start();
  await device.killjoy('account', 'create', '--relay', RELAY, '--signup-token', SIGNUP_TOKEN, '--device-name', 'laptop');
  for (const [app, domain] of [
    ['firefox', 'youtube.com'],
    ['org.example.chess', undefined],
    ['firefox', 'wikipedia.org'],
    ['foot', undefined],
  ] as const) {
    device.observe({ foreground: { app, ...(domain ? { domain } : {}) } });
    await new Promise((resolve) => setTimeout(resolve, 3000));
  }
  await device.killjoy('limit', '--target', 'category:video', '--per-day', '45m', '--name', 'Video budget');
  await device.addRule({
    name: 'No chess on weekdays',
    kind: 'block',
    target: { any: [{ app: 'org.example.chess' }] },
    action: [{ do: 'block' }],
    retire: { delay_ms: 24 * 3_600_000 },
  });
  page = await (await browser.newContext()).newPage();
});

test.afterAll(async () => {
  await page?.context().close();
  await device?.stop();
});

test('join', async () => {
  await page.goto('/');
  await page.getByRole('heading', { name: 'Killjoy in this browser' }).waitFor();
  await shoot('join');
  await page.getByRole('button', { name: 'Get a pairing code' }).click();
  await page.locator('pre.command').waitFor();
  await shoot('pairing');
  const code = /killjoy pair accept (\S+)/.exec(await page.locator('pre.command').innerText())![1]!;
  await device.killjoy('pair', 'accept', code, '--kind', 'app', '--read', 'summary,rules,state,detail', '--rule-cap', 'add-block:24h,retire', '--expires', '30d', '-y');
  await page.getByRole('heading', { name: 'Today', level: 1 }).waitFor();
});

for (const screen of SCREENS) {
  test(screen, async () => {
    await page.goto(`/#/${screen}`);
    await page.locator('main h1').first().waitFor();
    await page.waitForTimeout(500);
    await shoot(screen);
  });
}
