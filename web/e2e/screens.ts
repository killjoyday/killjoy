import type { Page } from '@playwright/test';
import { TOKEN } from '../playwright.config';

/** Opens a screen signed in, as `killjoy open` would. */
export async function open(page: Page, path = 'today'): Promise<void> {
  await page.goto(`/?token=${TOKEN}#/${path}`);
  await page.locator('main h1').first().waitFor();
}

/** Waits until nothing on the page is loading. */
export async function settled(page: Page): Promise<void> {
  await page.waitForTimeout(300);
  await page.locator('.loading').first().waitFor({ state: 'detached', timeout: 15_000 }).catch(() => {});
  await page.waitForTimeout(200);
}
