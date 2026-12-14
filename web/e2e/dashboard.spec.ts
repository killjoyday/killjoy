import { spawn, type ChildProcess } from 'node:child_process';
import { expect, test } from '@playwright/test';
import { DEMO_NOW, TOKEN } from '../playwright.config';
import { open, settled } from './screens';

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

// The main path of each screen, against the demo server. Tests share one
// server, so each one adds things under names no other test uses.

test('without a token the page says how to open it', async ({ page }) => {
  await page.goto('/#/today');
  await expect(page.getByRole('heading', { name: 'Open the dashboard from your terminal' })).toBeVisible();
  await expect(page.getByText('killjoy open')).toBeVisible();
});

test('the token is taken from the address and removed from it', async ({ page }) => {
  await open(page, 'today');
  expect(page.url()).not.toContain('token=');
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Today', level: 1 })).toBeVisible();
});

test('today shows time, what is in force and what comes next', async ({ page }) => {
  await open(page, 'today');
  await expect(page.getByText('Screen time across devices')).toBeVisible();
  const now = page.getByRole('region', { name: 'Right now' });
  await expect(now.getByRole('link', { name: 'Focus session' }).first()).toBeVisible();
  await expect(now.getByText('Coming up')).toBeVisible();
  await expect(page.getByRole('heading', { name: 'The day' })).toBeVisible();

  // Grouping by service, then one device.
  await page.getByRole('radio', { name: 'Service' }).check();
  await expect(page.getByText('YouTube').first()).toBeVisible();
  await page.getByRole('radio', { name: 'Pixel 8' }).check();
  await expect(page.getByText(/Screen time on Pixel 8/)).toBeVisible();
});

test('history goes from a range down to single intervals', async ({ page }) => {
  await open(page, 'history');
  await page.getByRole('radio', { name: '14 days' }).check();
  await expect(page.getByRole('heading', { name: 'Each day' })).toBeVisible();
  await page.getByRole('radio', { name: 'Service' }).check();
  await settled(page);
  await page.getByRole('button', { name: 'YouTube' }).first().click();
  await expect(page.getByRole('columnheader', { name: 'Length' }).first()).toBeVisible();
  await expect(page.getByRole('cell', { name: /youtube/i }).first()).toBeVisible();
});

test('rules read in plain words, show richer state, and retiring says how long it takes', async ({ page }) => {
  await open(page, 'rules');
  await expect(page.getByText('Block video after more than 45 minutes of use today across your devices.')).toBeVisible();
  await expect(page.locator('.rule', { hasText: 'Evening Reddit pause' })).toContainText('added by Claude (coach)');
  await expect(page.locator('.rule', { hasText: 'Break the Reels loop' })).toContainText('2 of 4 opens');

  const bedtime = page.locator('.rule', { hasText: 'Bedtime' });
  await bedtime.getByRole('button', { name: /Remove/ }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('1 day');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toBeHidden();

  // A pending removal can be cancelled.
  const loop = page.locator('.rule', { hasText: 'Break the Reels loop' });
  await expect(loop).toContainText('removing in');
  await loop.getByRole('button', { name: 'Cancel removal' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel removal' }).click();
  await expect(loop).not.toContainText('removing in');

  // Rule detail shows sender, progress from RuleState and "What counted" breakdown.
  await page.getByRole('link', { name: 'Video budget' }).click();
  await expect(page.getByRole('heading', { name: 'Video budget', level: 1 })).toBeVisible();
  await expect(page.getByText(/added by laptop/)).toBeVisible();
  await expect(page.getByText(/of 45m used/)).toBeVisible();

  const progressSummary = await page.locator('.progress-box .spread .num').first().innerText();
  const usedAmount = progressSummary.replace(/ of .*$/, '');
  const explain = page.locator('section.explain');
  await expect(explain.getByRole('heading', { name: 'What counted' })).toBeVisible();
  await expect(explain).toContainText('laptop');
  await expect(explain).toContainText('Pixel 8');
  await expect(explain).toContainText('YouTube');
  await expect(explain.locator('.explain-basis', { hasText: 'active' }).first()).toBeVisible();
  await expect(explain.locator('.explain-basis', { hasText: 'audio playing' }).first()).toBeVisible();
  await expect(explain.locator('.explain-total')).toContainText(usedAmount);
});

test('a block with passes says how many are left and uses one', async ({ page }) => {
  await open(page, 'rules');
  const chess = page.locator('.rule', { hasText: 'Chess, with passes' });
  await expect(chess).toContainText('1 of 2 passes left today. A pass opens it for 10 minutes.');
  await chess.getByRole('button', { name: 'Use a pass…' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('2 passes a day open it for 10 minutes each.');
  await dialog.getByRole('button', { name: 'Use a pass' }).click();
  await expect(dialog).toBeHidden();
  await expect(chess).toContainText('No passes left today.');

  await chess.getByRole('link', { name: 'Chess, with passes' }).click();
  await expect(page.getByRole('heading', { name: 'A way through' })).toBeVisible();
  await expect(page.getByText('2 passes a day open it for 10 minutes each.').first()).toBeVisible();
  await expect(page.getByText('No passes left today.')).toBeVisible();
});

test('a nested rule built in the builder is added and listed', async ({ page }) => {
  await open(page, 'rules/new/build');
  await page.getByRole('textbox', { name: 'Name', exact: true }).fill('Evening video, unless at the gym');

  await expect(page.getByText('Choose what this rule covers to see how it will work.')).toBeVisible();
  await expect(page.getByLabel('Notice required, unit').locator('option:checked')).toHaveText('day');
  const target = page.locator('#step-target');
  await target.getByRole('combobox', { name: 'Category', exact: true }).selectOption('video');
  await target.getByRole('button', { name: 'Add', exact: true }).click();
  await target.getByRole('combobox', { name: 'Kind', exact: true }).selectOption('domain');
  await target.getByRole('combobox', { name: 'Domain', exact: true }).fill('nebula.tv');
  await target.getByRole('button', { name: 'Add', exact: true }).click();
  await expect(target.getByText('nebula.tv')).toBeVisible();

  // all of: a schedule, and any of (an amount, a context)
  const when = page.locator('#step-when');
  await when.getByLabel('Add a condition: kind').selectOption('schedule');
  await when.getByRole('button', { name: 'Add a condition' }).click();
  await when.getByLabel('Add another condition: kind').selectOption('any');
  await when.getByRole('button', { name: 'Add another condition' }).click();
  const any = when.getByRole('group', { name: 'Any of these' });
  await any.getByLabel('Add to this group: kind').selectOption('aggregate');
  await any.getByRole('button', { name: 'Add to this group' }).click();
  await any.getByLabel('Add to this group: kind').selectOption('context');
  await any.getByRole('button', { name: 'Add to this group' }).click();
  await any.getByRole('textbox', { name: 'Is' }).fill('home');

  // Grayscale first, then block.
  const actions = page.locator('#step-actions');
  await actions.getByLabel('Action to add').selectOption('grayscale');
  await actions.getByRole('button', { name: 'Add action' }).click();
  await actions.getByRole('button', { name: 'Move Greyscale up' }).click();

  const reading = page.getByRole('complementary', { name: 'Reading of the rule' });
  await expect(reading).toContainText('nebula.tv');
  await expect(reading).toContainText('either');

  await reading.getByRole('button', { name: 'Review and add' }).click();
  const dialog = page.getByRole('dialog', { name: 'Add this block?' });
  await expect(dialog).toContainText('stays active for 1 day');
  await dialog.getByRole('button', { name: 'Add the block' }).click();

  await expect(page.getByRole('heading', { name: 'Evening video, unless at the gym', level: 1 })).toBeVisible();
  await page.getByRole('link', { name: 'Rules', exact: true }).first().click();
  await expect(page.locator('.rule', { hasText: 'Evening video, unless at the gym' })).toContainText('nebula.tv');
});

test('the builder shows problems where they are, before saving', async ({ page }) => {
  await open(page, 'rules/new/build');
  await page.getByRole('button', { name: 'Review and add' }).click();
  await expect(page.getByRole('dialog')).toBeHidden();
  await expect(page.locator('#step-target')).toHaveClass(/has-error/);
});

test('a template adds a daily limit', async ({ page }) => {
  await open(page, 'rules/new');
  await page.getByRole('link', { name: /Daily limit/ }).click();
  await page.getByRole('combobox', { name: 'Category', exact: true }).selectOption('shopping');
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  await page.getByLabel('Daily limit, number of hours').fill('2');
  const reading = page.getByRole('complementary', { name: 'Reading of the rule' });
  await expect(reading).toContainText('Block shopping after more than 2 hours of use today');
  await reading.getByRole('button', { name: 'Review and add' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Add the block' }).click();
  await expect(page.getByText(/Block shopping after more than 2 hours/).first()).toBeVisible();
});

test('activity lists events, filters them and shows new ones live', async ({ page, request }) => {
  await open(page, 'activity');
  await expect(page.locator('.log').getByText('Device check-ins').first()).toBeVisible();
  await page.getByLabel('Source').selectOption('rules');
  await expect(page.getByText('Added a block: Video budget')).toBeVisible();
  await expect(page.locator('.log').getByText('Device check-ins')).toHaveCount(0);

  // A mapping recorded through the API appears without reloading.
  const token = 'demo-token-not-secret-demo-token-not-secret-0000';
  await request.post('/v1/mappings', {
    headers: { authorization: `Bearer ${token}` },
    data: { op: 'add', member: { domain: 'live.example' }, label: { category: 'news' } },
  });
  await expect(page.getByText('Added live.example to News')).toBeVisible();
});

test('categories show members, take additions and resolve lookups', async ({ page }) => {
  await open(page, 'categories');
  await expect(page.getByRole('heading', { name: 'Video', level: 2 })).toBeVisible();
  await expect(page.getByText(/Used by .*Video budget/)).toBeVisible();
  await expect(page.getByText('nebula.tv')).toBeVisible();

  await page.getByRole('combobox', { name: 'Domain', exact: true }).fill('https://www.curiositystream.com/watch');
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  await expect(page.getByRole('status')).toContainText('curiositystream.com now counts as Video');
  // `www.` is dropped: a website includes its subdomains.
  await expect(page.locator('.members').getByText('curiositystream.com', { exact: true })).toBeVisible();

  await page.getByRole('searchbox', { name: 'Website' }).fill('youtube.com');
  await page.getByRole('button', { name: 'Look up' }).click();
  // The demo backend doesn't resolve services from the catalogue, so this
  // only checks that the service's answer is reported.
  await expect(page.getByRole('status').filter({ hasText: 'youtube.com' })).toContainText(/youtube\.com (is|isn’t)/);

  // Removing from a category a block uses says the delay first.
  await page.getByRole('button', { name: 'Remove nebula.tv from Video' }).click();
  await expect(page.getByRole('dialog')).toContainText('Video budget: keeps covering it for 1 day');
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();

  // Nested categories appear indented under their parent.
  const nav = page.getByRole('navigation', { name: 'Categories and services' });
  const nestedMessaging = nav.locator('ul.label-sub a', { hasText: 'Messaging' });
  await expect(nestedMessaging).toBeVisible();
  await nestedMessaging.click();
  await expect(page.getByRole('heading', { name: 'Messaging', level: 2 })).toBeVisible();
  await expect(page.getByText('under Social')).toBeVisible();

  // Adding and removing a known section mapping (YouTube Shorts -> Social).
  await nav.getByRole('link', { name: /^Social/ }).click();
  await expect(page.getByRole('heading', { name: 'Social', level: 2 })).toBeVisible();
  await page.getByRole('radio', { name: 'Section' }).check();
  await page.getByRole('combobox', { name: 'Service', exact: true }).selectOption('youtube');
  await page.getByRole('combobox', { name: 'Section', exact: true }).selectOption('shorts');
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: 'YouTube Shorts' })).toContainText('YouTube Shorts now counts as Social');
  await expect(page.locator('.members').getByText('YouTube Shorts', { exact: true })).toBeVisible();

  await page.getByRole('button', { name: 'Remove YouTube Shorts from Social' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Remove it' }).click();
  await expect(page.getByRole('button', { name: 'Remove YouTube Shorts from Social' })).toHaveCount(0);
  await expect(page.getByText('Removed from Social (1)')).toBeVisible();
});

test('devices list clients with access readings, admit an agent and remove an app', async ({ page }) => {
  await open(page, 'devices');
  await expect(page.getByText('Synced through')).toBeVisible();
  await expect(page.getByText('2 incoming events failed checks')).toBeVisible();

  const pixel = page.locator('.client-row', { hasText: 'Pixel 8' });
  await expect(pixel).toContainText('Full device access.');

  const agent = page.locator('.client-row', { hasText: 'Claude (coach)' });
  await expect(agent).toContainText('Can read daily totals and rules.');
  await expect(agent).toContainText('up to 1 day to retire');
  await expect(agent).toContainText('Can’t add allows or start removing rules.');

  // Admit a waiting agent via inspect -> choose preset & customize -> accept.
  await page.getByLabel('Pairing code').fill('AGNT-5678');
  await page.getByRole('button', { name: 'Check code' }).click();
  const panel = page.locator('.admit-panel');
  await expect(panel).toContainText('Focus coach');
  await expect(panel).toContainText('agent');
  await panel.getByLabel(/Coach \(blocks up to 1 day\)/).check();
  await expect(panel.locator('.statement')).toContainText('add blocks (up to 1 day to retire)');
  await panel.getByRole('button', { name: 'Adjust access details…' }).click();
  await panel.getByLabel(/Detailed usage/).check();
  await expect(panel.locator('.statement')).toContainText('detailed usage');
  await panel.getByRole('button', { name: 'Admit agent' }).click();

  await expect(page.getByRole('status')).toContainText('Admitted Focus coach (agent).');
  const admitted = page.locator('.client-row', { hasText: 'Focus coach' });
  await expect(admitted).toContainText('detailed usage');
  await expect(admitted).toContainText('up to 1 day to retire');

  // Removing an app updates its state to Removed.
  await page.getByRole('button', { name: 'Remove Focus timer' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('stream keys are rotated');
  await dialog.getByRole('button', { name: 'Remove app' }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator('.client-row', { hasText: 'Focus timer' })).toContainText('Removed');
});

test('proposals inbox shows count, accepts a retirement with timing, and declines with reason', async ({ page }) => {
  await open(page, 'today');
  const nav = page.getByRole('navigation', { name: 'Screens' });
  const navLink = nav.getByRole('link', { name: /^Inbox/ });
  // Three proposals and one rule waiting for this person to accept it.
  await expect(navLink).toContainText('4');
  await navLink.click();

  await expect(page.getByRole('heading', { name: 'Inbox', level: 1 })).toBeVisible();
  const retireRow = page.locator('.proposal', { hasText: 'You have stayed under the video budget' });
  await expect(retireRow).toContainText('Claude (coach)');
  await expect(retireRow).toContainText('You have stayed under the video budget for a week.');

  // Accept the retirement proposal and check the resulting retirement timing.
  await retireRow.getByRole('button', { name: 'Accept…' }).click();
  const acceptDialog = page.getByRole('dialog');
  await expect(acceptDialog).toContainText('Video budget');
  await acceptDialog.getByRole('button', { name: 'Accept proposal' }).click();
  await expect(acceptDialog).toBeHidden();
  await expect(page.getByRole('status')).toContainText('Removal started for Video budget');
  await expect(page.getByRole('status')).toContainText('in 24 hours');
  await expect(navLink).toContainText('3');

  // Decline the add-allow proposal with a reason.
  const addRow = page.locator('.proposal', { hasText: 'Weekend morning reading' });
  await expect(addRow).toContainText('Allow news.ycombinator.com');
  await addRow.getByRole('button', { name: 'Decline…' }).click();
  const declineDialog = page.getByRole('dialog');
  await declineDialog.getByLabel('Reason (optional)').fill('Keep weekends quiet too');
  await declineDialog.getByRole('button', { name: 'Decline proposal' }).click();
  await expect(declineDialog).toBeHidden();
  await expect(page.getByRole('status')).toContainText('Keep weekends quiet too');
  await expect(navLink).toContainText('2');

  // Accept the proposal to put a site under a category: it says which blocks
  // the site would come under first.
  const mapRow = page.locator('.proposal', { hasText: 'nebula.tv' });
  await expect(mapRow).toContainText('Add to a category');
  await expect(mapRow).toContainText('Put nebula.tv under Video.');
  await expect(mapRow).toContainText(/It would come under “Video budget”, “Focus session”.* as soon as you accept\./);
  await mapRow.getByRole('button', { name: 'Accept…' }).click();
  const mapDialog = page.getByRole('dialog');
  await expect(mapDialog).toContainText('Put nebula.tv under Video.');
  await mapDialog.getByRole('button', { name: 'Accept proposal' }).click();
  await expect(mapDialog).toBeHidden();
  await expect(page.getByRole('status')).toContainText('Put nebula.tv under Video. Blocks that now cover it apply at once.');
  await expect(page.getByRole('heading', { name: 'No pending requests' })).toBeVisible();
  await expect(navLink).toContainText('1');
});

test('a rule someone else made about you waits until you accept it', async ({ page }) => {
  await open(page, 'rules');
  const waiting = page.locator('.rule', { hasText: 'Phones away at dinner' });
  await expect(waiting).toContainText('Waiting for you to accept');
  // Only its owner can remove it.
  await expect(waiting.getByRole('button', { name: /Remove/ })).toHaveCount(0);
  await waiting.getByRole('link', { name: 'Accept in Inbox' }).click();

  await expect(page.getByRole('heading', { name: 'Rules waiting for you' })).toBeVisible();
  const row = page.locator('.proposal', { hasText: 'Phones away at dinner' });
  await expect(row).toContainText('from the person on Sam’s phone');
  await expect(row).toContainText('Only the person on Sam’s phone can remove it');
  await row.getByRole('button', { name: 'Accept…' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('An acceptance can’t be undone.');
  await expect(dialog).toContainText('keeps applying for 1 day after they ask');
  await dialog.getByRole('button', { name: 'Accept rule' }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole('status')).toContainText('Accepted Phones away at dinner');
  await expect(page.getByRole('heading', { name: 'Rules waiting for you' })).toBeHidden();

  await open(page, 'rules');
  await expect(page.locator('.rule', { hasText: 'Phones away at dinner' })).not.toContainText('Waiting for');
});

test('removed device state explains rules still apply and lets the device rejoin', async ({ page }) => {
  const port = Number(process.env.KILLJOY_E2E_PORT ?? 47312) + 1;
  const child = await startDemo(port, ['--revoked']);
  try {
    await page.goto(`http://127.0.0.1:${port}/?token=${TOKEN}#/today`);
    await page.locator('main h1').first().waitFor();
    const banner = page.locator('.banner');
    await expect(banner).toContainText('This device was removed from the account.');
    await expect(banner).toContainText('Existing rules still apply here');

    await banner.getByRole('link', { name: 'Devices' }).click();
    await expect(page.getByRole('heading', { name: 'Rejoin the account' })).toBeVisible();
    await expect(page.getByText('killjoy pair start --relay')).toBeVisible();
    await expect(page.getByText('this device was removed from the account', { exact: true })).toBeVisible();
    await expect(page.getByRole('heading', { name: 'Connect a device, app or agent' })).toHaveCount(0);

    // Starting pairing rejoins the account cleanly.
    await page.getByRole('button', { name: 'Show a pairing code' }).click();
    await expect(page.locator('.pairing-code')).toContainText('WXYZ-2345');
    await expect(banner).toBeHidden({ timeout: 10_000 });
    await expect(page.getByRole('heading', { name: 'Connect a device, app or agent' })).toBeVisible();
  } finally {
    child.kill('SIGTERM');
  }
});

test('a waiting pairing can be cancelled, leaving the device as it was', async ({ page }) => {
  const port = Number(process.env.KILLJOY_E2E_PORT ?? 47312) + 2;
  const child = await startDemo(port, ['--revoked']);
  try {
    await page.goto(`http://127.0.0.1:${port}/?token=${TOKEN}#/devices`);
    await page.getByRole('button', { name: 'Show a pairing code' }).click();
    await expect(page.locator('.pairing-code')).toContainText('WXYZ-2345');
    await page.getByRole('button', { name: 'Cancel pairing' }).click();
    await expect(page.getByRole('status').filter({ hasText: 'Cancelled pairing WXYZ-2345.' })).toBeVisible();
    await expect(page.locator('.pairing-code')).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Show a pairing code' })).toBeVisible();
    // The device is still removed: nothing was joined.
    await expect(page.locator('.banner')).toContainText('This device was removed from the account.');
  } finally {
    child.kill('SIGTERM');
  }
});

test('a device with no account says its clock is behind and can keep time with a relay', async ({ page }) => {
  const port = Number(process.env.KILLJOY_E2E_PORT ?? 47312) + 3;
  const child = await startDemo(port, ['--standalone']);
  try {
    await page.goto(`http://127.0.0.1:${port}/?token=${TOKEN}#/devices`);
    const clock = page.locator('dd', { hasText: 'behind this device’s clock' });
    await expect(clock).toContainText('1 hour 30 minutes behind this device’s clock; nothing corrects it');
    await expect(clock).toContainText('schedules and the daily reset come late');

    await page.getByLabel('Relay address').first().fill('https://relay.example');
    await page.getByRole('button', { name: 'Ask this relay the time' }).click();
    await expect(page.getByText('Asks https://relay.example the time')).toBeVisible();
    await expect(clock).toContainText('kept right by asking https://relay.example the time');
    await expect(clock).not.toContainText('schedules and the daily reset come late');

    await page.getByRole('button', { name: 'Stop asking' }).click();
    await expect(page.getByRole('button', { name: 'Ask this relay the time' })).toBeVisible();
    await expect(clock).toContainText('nothing corrects it');
  } finally {
    child.kill('SIGTERM');
  }
});

test('every screen is reachable from the keyboard', async ({ page }) => {
  await open(page, 'today');
  await page.keyboard.press('Tab');
  await expect(page.getByRole('link', { name: 'Skip to content' })).toBeFocused();
  for (const name of [/^Today$/, /^History$/, /^Rules$/, /^Inbox/, /^Activity$/, /^Categories$/, /^Devices$/, /^Account$/]) {
    await page.keyboard.press('Tab');
    await expect(page.getByRole('navigation', { name: 'Screens' }).getByRole('link', { name })).toBeFocused();
  }
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { name: 'Account', level: 1 })).toBeVisible();
});

test('when the service is down the page says so, then recovers', async ({ page }) => {
  let down = true;
  await page.route('**/v1/**', (route) => (down ? route.abort('connectionrefused') : route.continue()));
  await page.goto(`/?token=demo-token-not-secret-demo-token-not-secret-0000#/today`);
  await expect(page.getByRole('heading', { name: 'The Killjoy service isn’t running' })).toBeVisible();
  down = false;
  await expect(page.getByRole('heading', { name: 'Today', level: 1 })).toBeVisible({ timeout: 15_000 });
});

test('a device missing another device’s rules says why and can give them up after confirming', async ({ page }) => {
  const port = Number(process.env.KILLJOY_E2E_PORT ?? 47312) + 4;
  const child = await startDemo(port, ['--missing-rules']);
  try {
    await page.goto(`http://127.0.0.1:${port}/?token=${TOKEN}#/today`);
    const banner = page.getByRole('alert').filter({ hasText: 'Everything is blocked' });
    await expect(banner).toContainText('missing rules from Pixel 8');
    await expect(banner).toContainText('haven’t synced yet');

    await banner.getByRole('button', { name: 'Give up its missing rules…' }).click();
    const dialog = page.getByRole('dialog');
    await expect(dialog).toContainText('seven days');
    await expect(dialog).toContainText('lost for good');
    await expect(dialog).toContainText('Pixel 8 is removed from the account first.');
    await dialog.getByRole('button', { name: 'Give up its missing rules' }).click();
    await expect(dialog).toBeHidden();

    // Still blocked, now with the date it ends, and the release can be cancelled.
    await expect(banner).toContainText('Its missing rules are given up on');
    const note = page.getByRole('note').filter({ hasText: 'asked to give up the missing rules of Pixel 8' });
    await note.getByRole('button', { name: 'Cancel it…' }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Cancel it' }).click();
    await expect(note).toBeHidden();
    await expect(banner.getByRole('button', { name: 'Give up its missing rules…' })).toBeVisible();
  } finally {
    child.kill('SIGTERM');
  }
});

test('account screen shows sign-in status, uses same-device return by default, and signs out new devices', async ({ page, context }) => {
  // Never touch the real accounts service when window.open fires; instead
  // simulate the service returning the one-time code to the loopback dashboard.
  const baseOrigin = new URL(page.url() === 'about:blank' ? 'http://127.0.0.1:47312' : page.url()).origin;
  let capturedLinkId = '';
  await context.route('https://accounts.killjoy.day/**', (route) => {
    const url = new URL(route.request().url());
    const match = url.pathname.match(/^\/link\/([^/]+)$/);
    if (match) {
      capturedLinkId = match[1]!;
    }
    return route.fulfill({ status: 200, body: 'fake accounts page' });
  });
  await open(page, 'account');
  await expect(page.getByRole('heading', { name: 'Account', level: 1 })).toBeVisible();
  await expect(page.getByText('Signed in on devices only (pairing)')).toBeVisible();
  await expect(page.getByText(/can read your synced data/i)).toBeVisible();

  // Same-device sign-in shows no check code and offers the other-device fallback.
  const popupPromise = context.waitForEvent('page');
  await page.getByRole('button', { name: 'Turn on sign-in' }).click();
  const popup = await popupPromise;
  await popup.waitForLoadState('domcontentloaded');
  await expect(page.getByRole('heading', { name: 'Finish signing in' })).toBeVisible();
  await expect(page.locator('.pairing-code')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Sign in on another device instead' })).toBeVisible();

  // Deliver the one-time return code through the real loopback /account/return handler.
  expect(capturedLinkId).not.toBe('');
  const dashboardOrigin = new URL(page.url()).origin || baseOrigin;
  await popup.goto(`${dashboardOrigin}/account/return?link=${encodeURIComponent(capturedLinkId)}&code=test-return-code`);
  await expect(popup.getByRole('heading', { name: 'Signed in' })).toBeVisible();
  await expect(popup.locator('body')).not.toContainText('test-return-code');
  await popup.close();

  await expect(page.getByText('Signed in', { exact: true })).toBeVisible({ timeout: 10_000 });
  await expect(page.getByText(/Lock with a passkey/i)).toBeVisible();
  await expect(page.getByText('c_eeeeeeeeeeeeeeeeeeeeeeeeee')).toHaveCount(0);

  // Sign out everywhere new behind confirmation dialog.
  await page.getByRole('button', { name: 'Stop new devices from signing in…' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('Devices already in your account keep working');
  await dialog.getByRole('button', { name: 'Stop new devices from signing in' }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText('Signed in on devices only (pairing)')).toBeVisible();
});

test('advanced timing stays editable and a failed removal does not invite another add', async ({ page }) => {
  await open(page, 'rules');
  await page.getByRole('link', { name: 'Video budget', exact: true }).click();
  await page.getByRole('link', { name: 'Change…' }).click();
  const timing = page.getByText('Day and offline settings', { exact: true });
  await expect(page.locator('#step-time')).toBeHidden();
  await timing.click();
  await expect(page.locator('#step-time')).toBeVisible();
  await page.locator('#step-silence select').first().selectOption('enforce');
  await timing.click();
  await timing.click();
  await expect(page.locator('#step-silence select').first()).toHaveValue('enforce');

  await page.getByRole('textbox', { name: 'Name', exact: true }).fill('Replacement video limit');
  await page.route('**/rules/*/retire', (route) => route.abort());
  await page.getByRole('button', { name: 'Review and add' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Add the block' }).click();
  await expect(page.getByRole('alert').filter({ hasText: 'New rule saved' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Review and add' })).toHaveCount(0);
  await expect(page.getByRole('link', { name: 'Check old rule' })).toBeVisible();
  await page.getByRole('link', { name: 'View new rule' }).click();
  await expect(page.getByRole('heading', { name: 'Replacement video limit', level: 1 })).toBeVisible();
});
