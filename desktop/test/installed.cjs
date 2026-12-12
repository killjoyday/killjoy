const { _electron } = require('playwright');
const { join, resolve, dirname } = require('node:path');
const { once } = require('node:events');
const { existsSync, mkdtempSync, rmSync } = require('node:fs');
const { execFileSync, spawn } = require('node:child_process');
const assert = require('node:assert/strict');

const win = process.platform === 'win32';
const executablePath = resolve(process.argv[2]);
const base = resolve('dist');
const dir = mkdtempSync(join(base, 'profile-'));
const runtime = win ? dir : mkdtempSync(join(process.env.XDG_RUNTIME_DIR || dir, 'kj-'));
const env = {
  ...process.env,
  HOME: dir,
  XDG_RUNTIME_DIR: runtime,
  XDG_CONFIG_HOME: join(dir, 'config'),
  XDG_DATA_HOME: join(dir, 'data'),
  XDG_CACHE_HOME: join(dir, 'cache'),
  TMPDIR: runtime,
};
for (const key of Object.keys(env))
  if (/^(KILLJOY_|WAYLAND_DISPLAY|HYPRLAND_|INVOCATION_ID|XDG_CURRENT_DESKTOP)/.test(key)) delete env[key];
if (win) {
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  env.LOCALAPPDATA = dir;
} else {
  env.KILLJOY_SOCKET = join(runtime, 'device.sock');
  env.XDG_SESSION_TYPE = 'x11';
}
const cli = join(dirname(executablePath), 'resources/bin', win ? 'killjoy.exe' : 'killjoy');
const status = () =>
  JSON.parse(execFileSync(cli, ['--json', 'status'], { env, timeout: 8000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }));
let owned, wm, sample;
async function closeWindow(app) {
  if (!win) return app.close();
  // Playwright's close event also waits for inherited output handles.
  // The standalone service stays alive until both launches are checked.
  const exited = once(app.process(), 'exit', { signal: AbortSignal.timeout(15000) });
  app.close().catch((error) => console.warn(error.message));
  const [code] = await exited;
  assert.equal(code, 0);
  console.log('Electron process exited cleanly');
}

async function main() {
  if (!win) {
    wm = spawn('openbox', [], { env, stdio: 'ignore' });
    await new Promise((resolve) => setTimeout(resolve, 600));
  }
  const app = await _electron.launch({
    executablePath,
    args: ['--user-data-dir=' + join(dir, 'profile')],
    env,
    timeout: 20000,
  });
  const page = await app.firstWindow({ timeout: 20000 });
  page.setDefaultTimeout(14000);
  page.on('pageerror', (err) => console.error(err.message));
  try {
    await page.getByRole('button', { name: /Start at login/ }).waitFor();
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: join(base, 'welcome.png') });
    await page.getByRole('button', { name: /Start at login/ }).click();
    await page.getByText('Set up this computer').waitFor();
    const device = status().device;
    assert.ok(device);
    console.log('Connected to the local service. Block supported:', status().capabilities.enforce.includes('block'));
    if (!win) {
      const pid = app.process().pid;
      owned = Number(execFileSync('pgrep', ['-P', String(pid), '-x', 'killjoyd'], { encoding: 'utf8' }).trim());
      assert.ok(owned);
      sample = spawn('xterm', ['-class', 'SampleGame', '-title', 'Sample game', '-e', 'sleep', '90'], {
        env,
        stdio: 'ignore',
      });
      execFileSync(
        'xdotool',
        ['search', '--sync', '--name', 'Sample game', 'windowactivate', '--sync', 'key', 'space'],
        { env, timeout: 10000 },
      );
      await page.waitForTimeout(2200);
      await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].focus());
      await page.waitForFunction(() => [...document.querySelectorAll('option')].some((o) => /xterm/i.test(o.value)));
      console.log('Observed apps', await page.locator('select').first().innerText());
      await page.locator('select').first().selectOption('xterm');
      await page.screenshot({ path: join(base, 'setup.png') });
      await page.getByRole('button', { name: 'Block app now' }).click();
      await page.waitForURL(/#\/rules\/r_/);
      await page.screenshot({ path: join(base, 'block.png') });
      // The foreground window may already be gone by the time the receipt renders.
      if (sample.exitCode === null && !sample.signalCode)
        require('node:child_process').spawnSync('xdotool', ['search', '--name', 'Sample game', 'windowactivate'], {
          env,
        });
      for (let i = 0; i < 60 && sample.exitCode === null && !sample.signalCode; i++) await page.waitForTimeout(200);
      assert.ok(sample.exitCode !== null || sample.signalCode, 'sample window was closed');
      console.log('Rust enforced first block on X11');
      process.kill(owned, 'SIGTERM');
      owned = null;
      await page.getByText(/service isn’t answering/i).waitFor();
      await page.getByText('Live', { exact: true }).waitFor({ timeout: 35000 });
      owned = Number(execFileSync('pgrep', ['-P', String(pid), '-x', 'killjoyd'], { encoding: 'utf8' }).trim());
      assert.ok(owned);
      assert.equal(status().device, device);
      await page.getByRole('heading', { name: /Block xterm/i }).waitFor();
      console.log('Same device and rule after service restart');
    } else {
      if (status().capabilities.enforce.includes('block')) {
        const launchGame = (receipt) =>
          spawn(join(base, 'SampleGame.exe'), [receipt], { env, stdio: 'ignore', windowsHide: false });
        sample = launchGame(join(dir, 'initial'));
        await page.waitForFunction(() =>
          [...document.querySelectorAll('option')].some((o) => o.value === 'samplegame'),
        );
        await page.locator('select').first().selectOption('samplegame');
        await page.screenshot({ path: join(base, 'setup.png') });
        await page.getByRole('button', { name: 'Block app now' }).click();
        await page.waitForURL(/#\/rules\/r_/);
        console.log('Initial window minimised:', existsSync(join(dir, 'initial')));
        sample.kill();
        await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].focus());
        await page.waitForTimeout(1600);
        const receipt = join(dir, 'reopened');
        sample = launchGame(receipt);
        for (let i = 0; i < 80 && !existsSync(receipt); i++) await page.waitForTimeout(200);
        console.log('Reopened sample activated:', existsSync(receipt + '.active'), 'exit code:', sample.exitCode);
        if (!existsSync(receipt)) {
          const trace = await page.evaluate(async () => {
            const { events } = await (await fetch('/v1/events?limit=30&order=desc')).json();
            return events.map(({ type, data }) => [type, data?.app ?? data?.front?.app, data?.detail]);
          });
          console.log('Fixture event types, apps and outcomes', trace);
        }
        assert.ok(existsSync(receipt), 'the reopened sample window was minimised');
        assert.equal(sample.exitCode, null);
        console.log('Rust minimised the Windows sample app');
      } else {
        await page.getByText('Killjoy can’t block apps here yet').waitFor();
        console.log('Windows runner lacks interactive enforcement. Checked the setup guidance.');
      }
    }
    await page.locator('nav').getByRole('link', { name: 'Rules', exact: true }).click();
    await page.getByRole('heading', { name: 'Rules', exact: true }).waitFor();
    await page.locator('nav').getByRole('link', { name: 'Account', exact: true }).click();
    await page.getByText('Not signed in (this computer only)').waitFor();
    assert.match(await page.evaluate(() => window.desktop.returnTo()), /^http:\/\/127\.0\.0\.1:\d+\/account\/return$/);
    await page.getByRole('link', { name: 'Today', exact: true }).click();
    await page.getByRole('heading', { name: 'Today', exact: true }).waitFor();
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.waitForTimeout(600);
    await page.screenshot({ path: join(base, 'today.png') });
    if (!win) {
      // CDP keyboard events skip the native Electron application menu.
      await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].focus());
      execFileSync('xdotool', ['key', '--clearmodifiers', 'ctrl+5'], { env });
      await page.getByRole('heading', { name: 'Set up this computer' }).waitFor();
      assert.equal(await page.getByRole('button', { name: /Remove from login/ }).count(), 0);
      await page.setViewportSize({ width: 420, height: 680 });
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      await page.screenshot({ path: join(base, 'narrow.png'), fullPage: true });
    }
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].close());
    assert.equal(status().device, device);
    console.log('Installed app connected, navigated and left the same device running');
  } catch (error) {
    console.error((await page.locator('body').innerText()).slice(0, 350));
    await page.screenshot({ path: join(base, 'failure.png') });
    throw error;
  } finally {
    await closeWindow(app);
  }
  const before = status().device;
  const reopened = await _electron.launch({
    executablePath,
    args: ['--user-data-dir=' + join(dir, 'profile')],
    env,
    timeout: 20000,
  });
  try {
    const window = await reopened.firstWindow({ timeout: 20000 });
    await window.getByRole('heading', { name: 'Today', exact: true }).waitFor({ timeout: 15000 });
    assert.equal(status().device, before);
    if (!win) process.kill(owned, 0);
    console.log('Reopened the installed app on the existing service');
  } finally {
    await closeWindow(reopened);
  }
}
main()
  .catch((error) => {
    console.error(error);
    process.exitCode = 1;
  })
  .finally(() => {
    sample?.kill();
    if (win) {
      // The fixture is restricted to a fresh hosted runner. Finish the
      // detached test service before the next step replaces the installer.
      const stop = require('node:child_process').spawnSync(join(dirname(cli), 'killjoy-windows-service.exe'), ['stop'], {
        env,
        timeout: 10000,
        stdio: 'ignore',
      });
      assert.equal(stop.status, 0, 'fixture service stopped');
      console.log('Stopped the Windows fixture service');
    } else {
      wm?.kill();
      if (owned) {
        try {
          process.kill(owned, 'SIGTERM');
        } catch {}
      }
      setTimeout(() => {
        rmSync(runtime, { recursive: true, force: true });
        rmSync(dir, { recursive: true, force: true });
      }, 1200);
    }
  });
