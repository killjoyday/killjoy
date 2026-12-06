import { test } from '@playwright/test';
import { open, settled } from './screens';

// Screenshots of every screen in light and dark, narrow and wide. Only runs
// with SCREENSHOTS=1; they land in test-results/screens/.
const SCREENS = ['today', 'history', 'rules', 'rules/new', 'rules/new/daily_limit', 'rules/new/build', 'activity', 'categories', 'devices'];
const SIZES: [string, number, number][] = [
  ['narrow', 380, 900],
  ['wide', 1440, 1000],
];

test.skip(!process.env.SCREENSHOTS, 'set SCREENSHOTS=1');

for (const scheme of ['light', 'dark'] as const) {
  for (const [size, width, height] of SIZES) {
    test(`${scheme} ${size}`, async ({ page }) => {
      await page.emulateMedia({ colorScheme: scheme });
      await page.setViewportSize({ width, height });
      for (const screen of SCREENS) {
        await open(page, screen);
        await settled(page);
        await page.screenshot({ path: `test-results/screens/${screen.replace(/\//g, '-')}-${scheme}-${size}.png`, fullPage: true });
      }
    });
  }

}
