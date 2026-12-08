import { type Browser, type BrowserContext, type Page, expect, test } from '@playwright/test';
import { duration } from '../src/lib/format';
import { Device, until } from './device';
import { APP, RELAY, SIGNUP_TOKEN, pageIsCurrent } from './target';

// One person's account: a laptop running killjoyd, and the web app in a
// browser, joined through the relay the way a person would.

const GAME = 'org.example.game';
const CHESS = 'org.example.chess';
const RECOMMENDED = ['--kind', 'app', '--read', 'summary,rules,state,detail', '--rule-cap', 'add-block:24h,retire', '--expires', '30d'];

test.describe.configure({ mode: 'serial' });

let device: Device;
let context: BrowserContext;
let page: Page;
const problems: string[] = [];

async function openApp(browser: Browser): Promise<void> {
  // A page published before it sent COEP makes WebKit warn on every load.
  const current = await pageIsCurrent();
  context = await browser.newContext();
  page = await context.newPage();
  page.on('console', (m) => {
    // The browser logs every 4xx; those are checked below by URL instead.
    if (m.text().startsWith('Failed to load resource')) return;
    if (!current && m.text().includes('the Cross-Origin-Embedder-Policy header is missing')) return;
    if (m.type() === 'error' || m.type() === 'warning') problems.push(`${m.type()}: ${m.text()}`);
  });
  page.on('pageerror', (e) => problems.push(`pageerror: ${e.message}`));
  // No request leaves for anywhere but the page's own origin and the relay.
  page.on('request', (r) => {
    const origin = new URL(r.url()).origin;
    if (origin !== new URL(APP).origin && origin !== new URL(RELAY).origin) problems.push(`request to ${r.url()}`);
  });
  page.on('response', (r) => {
    // Polling a pairing mailbox: 404 until a device answers.
    if (r.status() === 404 && /\/v1\/pairings\/[^/]+\/response$/.test(r.url())) return;
    if (r.status() >= 400) problems.push(`${r.status()} from ${r.url()}`);
  });
}

/** Has the device admit the browser showing a pairing code. */
async function admit(...flags: string[]): Promise<void> {
  await page.getByRole('button', { name: 'Get a pairing code' }).click();
  const formatted = (await page.locator('.pairing-code').innerText()).trim();
  const code = formatted.replace(/-/g, '');
  expect(code).toBeTruthy();
  await device.killjoy('pair', 'accept', code, ...flags, '-y');
}

test.beforeAll(async ({ browser }) => {
  device = new Device('laptop');
  await device.start();
  await device.killjoy('account', 'create', '--relay', RELAY, '--signup-token', SIGNUP_TOKEN, '--device-name', 'laptop');
  // Some time on the laptop before the browser joins: a game, then chess.
  device.observe('active');
  device.observe({ foreground: { app: GAME } });
  await new Promise((resolve) => setTimeout(resolve, 2500));
  device.observe({ foreground: { app: CHESS } });
  await openApp(browser);
});

test.afterAll(async () => {
  await context?.close();
  await device?.stop();
});

test('joins with a pairing code a device accepts', async () => {
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Killjoy', exact: true })).toBeVisible();
  await expect(page.getByText(RELAY)).toBeVisible();
  await admit(...RECOMMENDED);
  await expect(page.getByRole('heading', { name: 'Today', level: 1 })).toBeVisible();
  // The identity and sealed event cache are kept: a reload resumes from the
  // cached cursor (after > 0) instead of fetching from 0 again.
  const eventFetches: string[] = [];
  const track = (r: { url(): string }) => {
    if (/\/v1\/accounts\/[^/]+\/events\?/.test(r.url())) eventFetches.push(r.url());
  };
  page.on('request', track);
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Today', level: 1 })).toBeVisible();
  expect(eventFetches.length).toBeGreaterThan(0);
  expect(eventFetches.every((u) => Number(new URL(u).searchParams.get('after')) > 0)).toBe(true);

  // Corrupting the sealed cache falls back cleanly to a full fetch (after=0).
  eventFetches.length = 0;
  await page.evaluate(async () => {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const req = indexedDB.open('killjoy-web-app');
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction('values', 'readwrite');
      tx.objectStore('values').put('sealed/v1.corrupt.payload', 'killjoy/cache/v1/meta');
      tx.oncomplete = () => {
        db.close();
        resolve();
      };
      tx.onerror = () => reject(tx.error);
    });
  });
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Today', level: 1 })).toBeVisible();
  page.off('request', track);
  expect(eventFetches.some((u) => new URL(u).searchParams.get('after') === '0')).toBe(true);
  expect(problems).toEqual([]);
});


test('a relay that lists the grants in another order than before is noticed and not followed', async () => {
  test.skip(!(await pageIsCurrent()), 'the page under test was built before the web app pinned the grant order');
  // The visits above saved the cut-off for version 1 grants with the stored
  // account. Now the relay lists every grant a day earlier than it did: the
  // account's first version 2 grant (the laptop's) is listed before the
  // cut-off the browser holds, which an honest relay never does.
  const DAY = 86_400_000;
  await page.route(/\/v1\/accounts\/[^/]+\/grants$/, async (route) => {
    const response = await route.fetch();
    const listed = (await response.json()) as { grants: { registered_at: number }[] };
    for (const grant of listed.grants) grant.registered_at -= DAY;
    await route.fulfill({ response, json: listed });
  });
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Today', level: 1 })).toBeVisible();
  const notice = page.getByTestId('grant-order-notice');
  await expect(notice).toBeVisible();
  await expect(notice).toContainText('Your sync server’s history doesn’t match what this browser saw before.');
  await expect(notice).toContainText('kept its earlier record');
  await notice.getByText('What changed').click();
  await expect(notice.getByRole('listitem').first()).toContainText('earlier than this browser’s recorded cut-off');
  // The SDK refuses the listing as well, and says so on "This browser".
  await page.goto('/#/browser');
  await expect(page.locator('ul.issues')).toContainText('before the cut-off');
  // Not followed: the account reads as before, the laptop and its rules are
  // still there.
  await page.goto('/#/devices');
  await expect(page.getByText('laptop').first()).toBeVisible();

  // The relay listing the grants as before again: nothing to say.
  await page.unroute(/\/v1\/accounts\/[^/]+\/grants$/);
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Devices', level: 1 })).toBeVisible();
  await expect(page.getByTestId('grant-order-notice')).toHaveCount(0);
  expect(problems).toEqual([]);
});


test('every screen agrees with the device', async () => {
  // Finish the foreground and active presence intervals before adding the
  // limit so the device has closed and sent both and publishes a non-zero
  // contribution for Chess hour right away.
  device.observe({ foreground: null });
  device.observe('idle');
  await until(async () => {
    const { events } = await device.killjoy<{ events: { data: { app?: string } }[] }>('events', '--type', 'core/foreground');
    return events.some((e) => e.data.app === CHESS);
  }, 'the device to finish the interval');
  await until(async () => {
    const { events } = await device.killjoy<{ events: { data: { state?: string } }[] }>('events', '--type', 'core/presence');
    return events.some((e) => e.data.state === 'active');
  }, 'the device to finish the active presence interval');

  await device.addRule({
    name: 'No game',
    kind: 'block',
    target: { any: [{ app: GAME }] },
    action: [{ do: 'block' }],
    retire: { delay_ms: 3_600_000 },
  });
  await device.killjoy('limit', '--target', `app:${CHESS}`, '--per-day', '1h', '--name', 'Chess hour');
  await until(async () => (await device.killjoy<{ outbox: number }>('status')).outbox === 0, 'the device to send rules and contribution');

  // Rules: the same rules, in the same states.
  await page.goto('/#/rules');
  const rules = (await device.killjoy<{ rules: { rule: { name?: string }; in_force: boolean }[] }>('rules')).rules;
  for (const r of rules) await expect(page.locator('.rule', { hasText: r.rule.name! }).first()).toBeVisible();
  const inForce = rules.filter((r) => r.in_force).length;
  await expect(page.getByRole('heading', { name: 'Rules', level: 1 }).locator('..')).toContainText(`${inForce} active now, ${rules.length - inForce} other`);
  const decision = await device.blocks(GAME);
  expect(decision).toBe(true);

  // Today: the same time spent.
  await page.goto('/#/today');
  await expect(page.getByRole('note')).toContainText('once your devices sync');
  // Today adds up the intervals with their fractions of a second, as the
  // device's own dashboard does; `killjoy usage` floors each group's total.
  const { intervals } = await device.killjoy<{ intervals: { start: number; end: number }[] }>('usage', 'detail');
  const seconds = intervals.reduce((a, i) => a + (i.end - i.start) / 1000, 0);
  expect(seconds).toBeGreaterThan(0);
  // The figure shows whole minutes; its spoken label carries the seconds.
  await expect(page.locator('.hero-figure').first()).toHaveAttribute('aria-label', duration(seconds));
  await expect(page.getByRole('region', { name: 'Right now' })).toContainText('No game');

  // Rule detail: "What counted" lists the pieces counted by the limit and
  // agrees with the progress shown above it.
  await page.goto('/#/rules');
  await page.getByRole('link', { name: 'Chess hour' }).click();
  await expect(page.getByRole('heading', { name: 'Chess hour', level: 1 })).toBeVisible();
  const explain = page.locator('section.explain');
  await expect(explain.getByRole('heading', { name: 'What counted' })).toBeVisible();
  await expect(explain).toContainText('laptop');
  await expect(explain).toContainText(CHESS);
  await expect(explain.locator('.explain-basis', { hasText: 'active' }).first()).toBeVisible();
  const progressSummary = await page.locator('.progress-box .spread .num').first().innerText();
  const usedAmount = progressSummary.replace(/ of .*$/, '');
  await expect(explain.locator('.explain-total')).toContainText(usedAmount);

  // Devices: the laptop, and this browser among the apps, each with what it
  // may do. Nothing to admit or remove here: only a device may.
  await page.goto('/#/devices');
  await expect(page.locator('.client-row', { has: page.getByRole('heading', { name: 'laptop', exact: true }) })).toBeVisible();
  const self = page.locator('.client-row', { hasText: 'this browser' });
  await expect(self).toContainText('Web app');
  await expect(self.locator('.access')).not.toBeEmpty();
  await expect(page.getByRole('heading', { name: 'Connect a device, app or agent' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: /Remove/ })).toHaveCount(0);

  // Inbox (proposals): listed as a device lists them, answered only on a device.
  await page.goto('/#/proposals');
  await expect(page.getByRole('heading', { name: 'Inbox', level: 1 })).toBeVisible();
  await expect(page.getByRole('note')).toContainText('approve or decline them on one of your devices');

  // History and Activity read the same events.
  await page.goto('/#/history');
  await expect(page.getByRole('heading', { name: 'Each day' })).toBeVisible();
  await page.goto('/#/activity');
  await expect(page.locator('.log').getByText(/No game/).first()).toBeVisible();

  // Categories: nested tree, a section mapping made on the device appears
  // under Sections, the Section picker is enabled with add_block, and removing
  // stays disabled without add_allow.
  await device.killjoy('map', 'add', 'section:youtube/shorts', '--category', 'social');
  await until(async () => (await device.killjoy<{ outbox: number }>('status')).outbox === 0, 'the device to send the mapping');
  await page.goto('/#/categories');
  const catNav = page.getByRole('navigation', { name: 'Categories and services' });
  await expect(catNav.locator('ul.label-sub a', { hasText: 'Messaging' })).toBeVisible();
  await catNav.getByRole('link', { name: /^Social/ }).click();
  await expect(page.locator('.members').getByText('YouTube Shorts', { exact: true })).toBeVisible();
  await expect(page.getByRole('note')).toContainText('Removing items requires approving a request');
  // Without the right, removing becomes a request to a device.
  await page.getByRole('button', { name: 'Remove YouTube Shorts from Social' }).click();
  await expect(page.getByRole('dialog')).toContainText('requires permission to loosen blocks');
  await expect(page.getByRole('dialog').getByRole('button', { name: 'Ask a device' })).toBeVisible();
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
  await page.getByRole('radio', { name: 'Section' }).check();
  await page.getByRole('combobox', { name: 'Service', exact: true }).selectOption('instagram');
  await page.getByRole('combobox', { name: 'Section', exact: true }).selectOption('reels');
  await expect(page.getByRole('button', { name: 'Add', exact: true })).toBeEnabled();
  expect(problems).toEqual([]);
});

test('a rule made on the device appears without a reload', async () => {
  await page.goto('/#/rules');
  await expect(page.getByRole('heading', { name: 'Rules', level: 1 })).toBeVisible();
  await device.addRule({
    name: 'No chess at all',
    kind: 'block',
    target: { any: [{ app: CHESS }] },
    action: [{ do: 'block' }],
    retire: { delay_ms: 0 },
  });
  await expect(page.locator('.rule', { hasText: 'No chess at all' }).first()).toBeVisible({ timeout: 30_000 });
});

/** Builds a block on `app` in the builder, retired after `delayMinutes`. */
async function buildBlock(name: string, app: string, delayMinutes: number): Promise<void> {
  await page.goto('/#/rules/new/build');
  await page.getByRole('textbox', { name: 'Name', exact: true }).fill(name);
  const target = page.locator('#step-target');
  await target.getByRole('combobox', { name: 'Kind', exact: true }).selectOption('app');
  await target.getByRole('combobox', { name: 'App id', exact: true }).fill(app);
  await target.getByRole('button', { name: 'Add', exact: true }).click();
  const retire = page.locator('#step-retire');
  await retire.getByLabel('Removal delay, unit').selectOption({ label: 'minutes' });
  await retire.getByLabel('Removal delay, number of minutes').fill(String(delayMinutes));
}

const TETRIS = 'org.example.blocks';
const NOTES = 'org.example.notes';

test('the grant’s cap is shown before trying', async () => {
  // This browser may add blocks that can be retired within a day: not one of two days.
  await buildBlock('Two days of no blocks', TETRIS, 2 * 24 * 60);
  const reading = page.getByRole('complementary', { name: 'Reading of the rule' });
  await expect(reading).toContainText('This browser can only add blocks with a removal delay of 1 day or less; this one takes 2 days.');
  await expect(reading.getByRole('button', { name: 'Review and add' })).toBeDisabled();
  await expect(reading.getByRole('button', { name: 'Ask a device to add it' })).toBeVisible();
});

test('a rule made in the browser is enforced by the device', async () => {
  await buildBlock('No blocks game', TETRIS, 1);
  const reading = page.getByRole('complementary', { name: 'Reading of the rule' });
  await reading.getByRole('button', { name: 'Review and add' }).click();
  await page.getByRole('dialog', { name: 'Add this block?' }).getByRole('button', { name: 'Add the block' }).click();
  await expect(page.getByRole('heading', { name: 'No blocks game', level: 1 })).toBeVisible();

  // The device hears it from the relay and enforces it.
  await until(() => device.blocks(TETRIS), 'the device to block the app');
  device.observe({ foreground: { app: TETRIS } });
  await until(
    () => device.directives().some((d) => JSON.stringify(d.directive).includes(TETRIS) && d.outcome?.enforced !== false),
    'the device to apply a directive',
  );
});

test('a retirement started in the browser waits out the rule’s delay', async () => {
  await page.goto('/#/rules');
  const rule = page.locator('.rule', { hasText: 'No blocks game' }).first();
  await rule.getByRole('button', { name: /Remove/ }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('1 minute');
  await dialog.getByRole('button', { name: 'Start removal' }).click();
  await expect(rule).toContainText('removing in');
  const started = Date.now();

  // The device counts the delay from when the relay received the request.
  const state = await until(async () => {
    const all = (await device.killjoy<{ rules: { rule: { name?: string }; retiring?: { at?: number }[] }[] }>('rules')).rules;
    return all.find((r) => r.rule.name === 'No blocks game' && r.retiring?.[0]?.at);
  }, 'the device to hear the retirement');
  const at = state.retiring![0]!.at!;
  expect(at - started).toBeGreaterThan(50_000);
  expect(await device.blocks(TETRIS)).toBe(true);

  // Still in force until then, on both sides; retired after.
  await new Promise((resolve) => setTimeout(resolve, Math.max(0, at - Date.now() - 10_000)));
  expect(await device.blocks(TETRIS)).toBe(true);
  await until(async () => !(await device.blocks(TETRIS)), 'the device to retire the rule', 40_000);
  await page.goto('/#/rules');
  await expect(page.locator('.rule', { hasText: 'No blocks game' })).toHaveCount(0);
  expect(problems).toEqual([]);
});

test('usage in the browser agrees with `killjoy usage` for interval-recorded time', async () => {
  // Some time in two more apps, then nothing in front, so that every
  // interval is finished and sent: the browser can't see one still growing.
  const MAPS = 'org.example.maps';
  device.observe('active');
  device.observe({ foreground: { app: NOTES } });
  await new Promise((resolve) => setTimeout(resolve, 3000));
  device.observe({ foreground: { app: MAPS } });
  await new Promise((resolve) => setTimeout(resolve, 2000));
  device.observe({ foreground: null });
  device.observe('idle');
  // The device recorded intervals (core/foreground), not core/usage.
  const recorded = await until(async () => {
    const { events } = await device.killjoy<{ events: { data: { app?: string } }[] }>('events', '--type', 'core/foreground', '--limit', '1000');
    return events.some((e) => e.data.app === MAPS) && events;
  }, 'the device to record the intervals');
  expect(recorded.some((e) => e.data.app === NOTES)).toBe(true);
  const { events: old } = await device.killjoy<{ events: unknown[] }>('events', '--type', 'core/usage');
  expect(old).toEqual([]);
  await until(async () => (await device.killjoy<{ outbox: number }>('status')).outbox === 0, 'the device to send them');

  // Today, by app, as the device counts it and as History shows it.
  const usage = await device.killjoy<{ total_seconds: number; groups: { key: string | null; seconds: number }[] }>(
    'usage', '--by', 'app', '--from', 'today',
  );
  for (const app of [GAME, CHESS, NOTES, MAPS]) expect(usage.groups.map((g) => g.key)).toContain(app);
  await page.goto('/#/history?by=app&range=1');
  const table = page.locator('table');
  for (const g of usage.groups) {
    await expect(table.locator('tr', { hasText: g.key ?? 'Unknown' }).first()).toContainText(duration(g.seconds));
  }
  await expect(page.locator('.figure').first()).toContainText(duration(usage.total_seconds));
  expect(problems).toEqual([]);
});

test('a rule counted on each device shows the device’s count', async () => {
  test.skip(!(await pageIsCurrent()), 'the published page is older than per-device progress');
  // Counted on each device on its own: the browser has no usage, so it
  // counts the rule as the laptop does, from the intervals the laptop sent.
  await device.addRule({
    name: 'Notes hour on each device',
    kind: 'block',
    target: { any: [{ app: NOTES }] },
    when: { aggregate: { source: 'target_seconds', window: 'day', scope: 'local', cmp: 'over', value: 3600 } },
    action: [{ do: 'block' }],
    retire: { delay_ms: 0 },
  });
  await until(async () => (await device.killjoy<{ outbox: number }>('status')).outbox === 0, 'the device to send the rule');
  const all = (await device.killjoy<{ rules: { rule: { name?: string }; progress?: { value: number } }[] }>('rules')).rules;
  const value = all.find((r) => r.rule.name === 'Notes hour on each device')?.progress?.value;
  expect(value).toBeGreaterThan(0);

  await page.goto('/#/rules');
  await expect(page.locator('.rule', { hasText: 'Notes hour on each device' })).toContainText(`${duration(value!)} of 1h used on laptop`);
  await page.getByRole('link', { name: 'Notes hour on each device' }).click();
  await expect(page.locator('.progress-box .num').first()).toHaveText(`${duration(value!)} of 1h used on laptop`);
  const explain = page.locator('section.explain');
  await expect(explain).toContainText('laptop');
  await expect(explain).toContainText(NOTES);
  await expect(explain.locator('.explain-total')).toContainText(duration(value!));
  expect(problems).toEqual([]);
});

test('a narrow grant degrades and says why', async ({ browser }) => {
  const narrow = await browser.newContext();
  const other = await narrow.newPage();
  await other.goto('/');
  await other.getByRole('button', { name: 'Get a pairing code' }).click();
  const code = (await other.locator('.pairing-code').innerText()).trim().replace(/-/g, '');
  // Its own stream only: nothing of the account is readable.
  await device.killjoy('pair', 'accept', code, '--kind', 'app', '-y');
  await expect(other.getByRole('heading', { name: 'Today', level: 1 })).toBeVisible();
  await expect(other.getByRole('note').filter({ hasText: 'doesn’t have permission to see screen time' })).toBeVisible();
  await other.goto('/#/rules');
  await expect(other.getByRole('note').filter({ hasText: 'doesn’t have permission to view your rules' })).toBeVisible();

  // The builder says what is out of reach before trying, and offers to ask.
  await other.goto('/#/rules/new/build');
  await other.getByRole('textbox', { name: 'Name', exact: true }).fill('Please block chess');
  const target = other.locator('#step-target');
  await target.getByRole('combobox', { name: 'Kind', exact: true }).selectOption('app');
  await target.getByRole('combobox', { name: 'App id', exact: true }).fill(CHESS);
  await target.getByRole('button', { name: 'Add', exact: true }).click();
  const reading = other.getByRole('complementary', { name: 'Reading of the rule' });
  await expect(reading.getByRole('button', { name: 'Review and add' })).toBeDisabled();
  await expect(reading).toContainText('This browser can’t change rules directly.');
  await reading.getByRole('button', { name: 'Ask a device to add it' }).click();
  await expect(reading).toContainText('Approve it on one of your devices to add this rule.');
  const proposals = await until(async () => {
    const open = await device.killjoy<{ proposals: { proposal: { add?: { name?: string } } }[] }>('proposals');
    return open.proposals.length > 0 && open.proposals;
  }, 'the device to see the proposal');
  expect(JSON.stringify(proposals)).toContain('Please block chess');
  // Neither browser answers it: only a device's answer counts. The first
  // reads no other app's stream, and says so.
  await other.goto('/#/proposals');
  await expect(other.getByRole('note').filter({ hasText: 'approve or decline them on one of your devices' })).toBeVisible();
  await expect(other.getByRole('button', { name: /Accept/ })).toHaveCount(0);
  await page.goto('/#/proposals');
  await expect(page.getByRole('note')).toContainText('only sees its own requests');
  await expect(page.locator('.proposal', { hasText: 'Please block chess' })).toHaveCount(0);
  await narrow.close();
});

test('removing the browser on a device ends its access', async () => {
  await page.goto('/#/browser');
  await page.getByText('Technical details').click();
  const text = await page.getByRole('main').innerText();
  const client = /\b(c_[a-z0-9]{26})\b/.exec(text)?.[1];
  expect(client).toBeTruthy();
  await device.killjoy('device', 'revoke', client!);
  await expect(page.getByRole('heading', { name: 'This browser was disconnected' })).toBeVisible({ timeout: 60_000 });
  // Cached events are dropped on revocation.
  const remainingCacheKeys = await page.evaluate(async () => {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const req = indexedDB.open('killjoy-web-app');
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    return await new Promise<string[]>((resolve, reject) => {
      const req = db.transaction('values', 'readonly').objectStore('values').getAllKeys();
      req.onsuccess = () => {
        db.close();
        resolve((req.result as string[]).filter((k) => typeof k === 'string' && k.startsWith('killjoy/cache/')));
      };
      req.onerror = () => reject(req.error);
    });
  });
  expect(remainingCacheKeys).toEqual([]);
  await page.getByRole('button', { name: 'Reconnect' }).click();
  await expect(page.getByRole('heading', { name: 'Killjoy', exact: true })).toBeVisible();
});
