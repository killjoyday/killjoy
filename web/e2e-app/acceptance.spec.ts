import { spawn } from 'node:child_process';
import { type BrowserContext, type Page, expect, test } from '@playwright/test';
import { Device, KILLJOY, until } from './device';
import { RELAY, SIGNUP_TOKEN, pageIsCurrent } from './target';

// Two people in one account: this person's laptop, with the web app joined
// to it, and a partner's phone. The partner makes a rule about this person;
// it waits until a device of this person accepts it (docs/protocol.md,
// "Accepting a rule about you"). The web app is an app client, so it shows
// the rule but can't accept it.

const GAME = 'org.example.dinnergame';

test.describe.configure({ mode: 'serial' });

let laptop: Device;
let phone: Device;
let context: BrowserContext;
let page: Page;
let me: string;

/** Has the partner's phone join as a new person, invited and admitted by the laptop. */
async function joinAsPartner(): Promise<void> {
  const invite = await laptop.killjoy<{ code: string }>('person', 'invite');
  const join = spawn(KILLJOY, ['--socket', phone.socket, '--json', 'pair', 'join', invite.code, '--relay', RELAY, '--device-name', 'Sam phone'], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let out = '';
  join.stdout.on('data', (chunk) => (out += chunk));
  join.stderr.on('data', (chunk) => (out += chunk));
  const exited = new Promise<number | null>((resolve) => join.once('exit', resolve));
  const code = await until(() => /"code":\s*"([^"]+)"/.exec(out)?.[1], 'the phone to answer the invitation', 60_000);
  await laptop.killjoy('person', 'admit', code);
  expect(await exited, out).toBe(0);
}

test.beforeAll(async ({ browser }) => {
  laptop = new Device('laptop');
  phone = new Device('Sam phone');
  await Promise.all([laptop.start(), phone.start()]);
  await laptop.killjoy('account', 'create', '--relay', RELAY, '--signup-token', SIGNUP_TOKEN, '--device-name', 'laptop');
  me = (await laptop.killjoy<{ person: string }>('status')).person;
  await joinAsPartner();

  context = await browser.newContext();
  page = await context.newPage();
  await page.goto('/');
  await page.getByRole('button', { name: 'Get a pairing code' }).click();
  const command = await page.locator('pre.command').innerText();
  const code = /killjoy pair accept (\S+)/.exec(command)?.[1];
  expect(code).toBeTruthy();
  await laptop.killjoy('pair', 'accept', code!, '--kind', 'app', '--read', 'summary,rules,state,detail', '--rule-cap', 'add-block:24h,retire', '--expires', '30d', '-y');
  await expect(page.getByRole('heading', { name: 'Today', level: 1 })).toBeVisible({ timeout: 60_000 });
});

test.afterAll(async () => {
  await context?.close();
  await Promise.all([laptop?.stop(), phone?.stop()]);
});

test('a rule the partner makes about this person waits for them to accept it on a device', async () => {
  const added = await phone.addRule({
    name: 'No games at dinner',
    kind: 'block',
    subject: me,
    target: { any: [{ app: GAME }] },
    action: [{ do: 'block' }],
    retire: { delay_ms: 60 * 60 * 1000 },
  });

  // The web app shows it waiting, and says where to accept it.
  await page.goto('/#/proposals');
  const row = page.locator('.proposal', { hasText: 'No games at dinner' });
  await expect(row).toBeVisible({ timeout: 30_000 });
  await expect(row).toContainText('from the person on Sam phone');
  await expect(row).toContainText('Accept it on one of your devices.');
  await expect(row.getByRole('button', { name: /Accept/ })).toHaveCount(0);

  // Nothing is blocked until the laptop accepts it.
  await until(async () => (await laptop.killjoy<{ rules: { rule: { id: string }; awaiting_acceptance?: boolean }[] }>('rules')).rules.some((r) => r.rule.id === added.rule.id && r.awaiting_acceptance), 'the laptop to hear of the rule', 30_000);
  expect(await laptop.blocks(GAME)).toBe(false);

  await laptop.killjoy('rule', 'accept', added.rule.id);
  await until(() => laptop.blocks(GAME), 'the laptop to block the app');
  // Live, not at the page's 30-second refresh (a page published before
  // that was fixed waits for it).
  await expect(row).toBeHidden({ timeout: (await pageIsCurrent()) ? 15_000 : 45_000 });
  await page.goto('/#/rules');
  const rule = page.locator('.rule', { hasText: 'No games at dinner' });
  await expect(rule).toBeVisible();
  await expect(rule).not.toContainText('Waiting for');
});
