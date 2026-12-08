import { expect, test } from '@playwright/test';
import {
  fromB64,
  linkCheckCode,
  linkIdBytes,
  sealLinkAnswer,
} from '../../sdk/ts/src/protocol.ts';
import { TestDevice } from '../../sdk/ts/src/testing.ts';
import { APP, DEPLOYED, RELAY, SIGNUP_TOKEN } from './target';

// Web app sign-in flow: signs in via a bundle from a mocked accounts service
// (no real accounts.killjoy.day traffic), joins as an `app` client on the local
// relay, hides the keeper from Devices, and shows the account's usage.

test('signs in through a bundle, joins as an app client, and hides the keeper', async ({ browser }) => {
  test.skip(DEPLOYED, 'sign-in test intercepts accounts.killjoy.day against the local relay');

  const device = await TestDevice.createAccount({
    relay: RELAY,
    signupToken: SIGNUP_TOKEN,
    name: 'Work laptop',
  });
  await device.publish(device.streamId('detail', device.client), 'core/usage', {
    seconds: 420,
    app: 'org.example.notes',
    category: 'work',
  });
  const bundle = await device.makeKeeperBundle();

  const context = await browser.newContext();
  const page = await context.newPage();

  const links = new Map<string, { key: string; name: string; kind: string; purpose: string; box?: string }>();
  let expectedCheckCode = '';

  // Intercept all accounts.killjoy.day traffic (API + popup tab) locally.
  await context.route('https://accounts.killjoy.day/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const cors = {
      'access-control-allow-origin': new URL(APP).origin,
      'access-control-allow-methods': 'GET, POST, PUT, OPTIONS',
      'access-control-allow-headers': 'content-type',
    };
    if (req.method() === 'OPTIONS') {
      await route.fulfill({ status: 204, headers: cors });
      return;
    }
    if (req.method() === 'POST' && url.pathname === '/v1/links') {
      const body = JSON.parse(req.postData() ?? '{}') as {
        id: string;
        key: string;
        name: string;
        kind: string;
        purpose: string;
      };
      expectedCheckCode = linkCheckCode(linkIdBytes(body.id), fromB64(body.key));
      links.set(body.id, { ...body });
      await route.fulfill({
        status: 201,
        headers: { ...cors, 'content-type': 'application/json' },
        body: '{}',
      });
      return;
    }
    const answerMatch = url.pathname.match(/^\/v1\/links\/([^/]+)\/answer$/);
    if (req.method() === 'GET' && answerMatch) {
      const entry = links.get(answerMatch[1]!);
      if (!entry?.box) {
        await route.fulfill({
          status: 404,
          headers: { ...cors, 'content-type': 'application/json' },
          body: JSON.stringify({ error: { code: 'not_found', message: 'waiting' } }),
        });
        return;
      }
      await route.fulfill({
        status: 200,
        headers: { ...cors, 'content-type': 'application/json' },
        body: JSON.stringify({ box: entry.box }),
      });
      return;
    }
    await route.fulfill({ status: 200, headers: { 'content-type': 'text/plain' }, body: 'fake accounts page' });
  });

  try {
    await page.goto('/');
    await expect(page.getByRole('heading', { name: 'Killjoy in this browser' })).toBeVisible();
    await expect(page.getByText(/accounts service holds your sign-in bundle/i)).toBeVisible();

    await page.getByRole('button', { name: 'Sign in' }).click();
    await expect(page.getByRole('heading', { name: 'Sign in to Killjoy' })).toBeVisible();
    await expect(page.locator('.pairing-code')).toHaveText(expectedCheckCode);

    // Simulate the user confirming the check code on the accounts page: seal the bundle.
    const first = [...links.entries()][0];
    expect(first).toBeDefined();
    const [id, entry] = first!;
    expect(entry.kind).toBe('app');
    expect(entry.purpose).toBe('join');
    entry.box = sealLinkAnswer(fromB64(entry.key), linkIdBytes(id), bundle);

    // Web app polls, opens the bundle, registers its app grant, wraps keys, and loads Today.
    await expect(page.getByRole('heading', { name: 'Today', level: 1 })).toBeVisible({ timeout: 20_000 });
    await expect(page.getByText('7m').first()).toBeVisible();

    // Devices lists only the real laptop (1 device) and this browser (1 app),
    // and NEVER lists the keeper.
    await page.getByRole('link', { name: 'Devices' }).click();
    await expect(page.getByRole('heading', { name: 'Devices', level: 1 })).toBeVisible();
    await expect(page.getByText('Full device access.')).toHaveCount(1);
    await expect(page.getByText('this browser', { exact: true })).toBeVisible();
    await expect(page.getByText(bundle.keeper.client)).toHaveCount(0);

    // This browser shows 30-day app rights.
    await page.getByRole('navigation', { name: 'Screens' }).getByRole('link', { name: 'This browser' }).click();
    await expect(page.getByRole('heading', { name: 'This browser', level: 1 })).toBeVisible();
    await expect(page.getByText(/add blocks/i).first()).toBeVisible();
  } finally {
    await context.close();
  }
});
