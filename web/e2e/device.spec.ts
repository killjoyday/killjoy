import { execFileSync } from 'node:child_process';
import { expect, test } from '@playwright/test';
import { Device, until } from '../e2e-app/device';

// The dashboard against a real device, not the demo's fake backend: a
// standalone `killjoyd` on its scripted test platform (nothing on this computer
// is observed or enforced on), serving its own dashboard on a loopback port.
// Needs target/debug/killjoyd and target/debug/killjoy (README.md).

const PORT = Number(process.env.KILLJOY_E2E_DEVICE_PORT ?? 47396);
const CHESS = 'org.example.chess';

/** A rule id of the model's shape, so the rule's way through can name it. */
function ruleId(): string {
  const alphabet = 'abcdefghijklmnopqrstuvwxyz234567';
  let id = 'r_';
  for (let i = 0; i < 26; i += 1) id += alphabet[Math.floor(Math.random() * alphabet.length)];
  return id;
}

/** A block with two passes a day, each opening it for 10 minutes, as `killjoy_view::ways::exit_of` builds it. */
function passesRule(id: string) {
  const uses = { events: { type: 'core/attestation', matching: { kind: 'pass', subject: id } } };
  return {
    id,
    kind: 'block',
    name: 'Chess, two passes a day',
    target: { any: [{ app: CHESS }] },
    action: [{ do: 'block' }],
    unless: {
      when: {
        all: [
          { aggregate: { source: uses, window: { rolling_ms: 60_000 }, scope: 'local', cmp: 'at_least', value: 1 } },
          { aggregate: { source: uses, window: 'day', scope: 'local', cmp: 'under', value: 3 } },
        ],
      },
      grants_ms: 600_000,
    },
    retire: { delay_ms: 86_400_000 },
  };
}

let device: Device;

test.beforeAll(async () => {
  device = new Device('desk', PORT);
  await device.start();
});

test.afterAll(async () => {
  await device?.stop();
});

test('a pass used on the dashboard opens the block on the device, and the CLI agrees', async ({ page }) => {
  const id = ruleId();
  await device.addRule(passesRule(id));
  device.observe('active');
  device.observe({ foreground: { app: CHESS } });
  await until(async () => (await device.blocks(CHESS)) || undefined, 'the device to block chess');

  type Listed = { rules: { rule: { id: string }; lifted: boolean; way_through?: { used?: number; way: { how: unknown } } }[] };
  const listed = async () => (await device.killjoy<Listed>('rules')).rules.find((r) => r.rule.id === id)!;
  expect((await listed()).way_through?.used ?? 0).toBe(0);

  // Signed in as `killjoy open` signs in.
  const printed = execFileSync('../target/debug/killjoy', ['--socket', device.socket, 'open', '--print'], { encoding: 'utf8' });
  const url = printed.trim().split(/\s+/).find((word) => word.startsWith('http'));
  expect(url).toBeTruthy();
  await page.goto(url!.replace(/#.*$/, '') + '#/rules');
  const rule = page.locator('.rule', { hasText: 'Chess, two passes a day' });
  await expect(rule).toContainText('2 of 2 passes left today. A pass opens it for 10 minutes.');
  await rule.getByRole('button', { name: 'Use a pass…' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('2 passes a day open it for 10 minutes each.');
  await dialog.getByRole('button', { name: 'Use a pass' }).click();
  await expect(dialog).toBeHidden();

  // The count goes down on the page, the device lets chess through, and
  // the CLI says the same.
  await expect(rule).toContainText('1 of 2 passes left today.');
  await until(async () => !(await device.blocks(CHESS)) || undefined, 'the device to open chess');
  const after = await listed();
  expect(after.way_through?.used).toBe(1);
  expect(after.lifted).toBe(true);
  const text = execFileSync('../target/debug/killjoy', ['--socket', device.socket, 'rules'], { encoding: 'utf8', env: { ...process.env, TZ: 'Etc/UTC' } });
  expect(text).toContain('1 of 2 passes left today.');
});
