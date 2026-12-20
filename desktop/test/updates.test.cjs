const test = require('node:test');
const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const { mkdtemp, writeFile, readFile, rm, stat } = require('node:fs/promises');
const { join } = require('node:path');
const { createHash } = require('node:crypto');
const { updates, replaceImage } = require('../updates.cjs');

async function fixture(t, name = 'Killjoy-Setup-x64.exe') {
  const dir = await mkdtemp(join(__dirname, 'updates-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const file = join(dir, name);
  await writeFile(file, 'installer');
  const asset = {
    url: 'https://github.com/killjoyday/killjoy/releases/download/desktop-v0.2.0/' + name,
    sha512: createHash('sha512').update('installer').digest('base64'),
  };
  const updater = Object.assign(new EventEmitter(), {
    checkForUpdates: async () => ({ isUpdateAvailable: true, updateInfo: { version: '0.2.0', files: [asset] } }),
    downloadUpdate: t.mock.fn(async () => [file]),
    quitAndInstall: t.mock.fn(),
  });
  const win = Object.assign(new EventEmitter(), { isVisible: () => true });
  const dialog = {
    showErrorBox: t.mock.fn(),
    showMessageBox: t.mock.fn(async () => ({ response: 0 })),
  };
  const shell = { openPath: t.mock.fn(async () => '') };
  return { dir, file, updater, win, dialog, shell, asset, check: updates({ updater, win, dialog, shell }) };
}

test('a background download asks on show, never on quit, and respects Later', async t => {
  const { win, updater, dialog, check } = await fixture(t);
  win.isVisible = () => false;
  await check();
  assert.equal(updater.autoInstallOnAppQuit, false);
  assert.equal(updater.downloadUpdate.mock.callCount(), 1);
  assert.equal(dialog.showMessageBox.mock.callCount(), 0);
  win.isVisible = () => true;
  dialog.showMessageBox.mock.mockImplementationOnce(async () => ({ response: 1 }));
  await win.listeners('show')[0]();
  assert.equal(updater.quitAndInstall.mock.callCount(), 0);
  await check(true);
  assert.equal(updater.quitAndInstall.mock.callCount(), 1);
});

test('a changed download or unrelated release cannot be installed', async t => {
  const { updater, file, asset, dialog, check } = await fixture(t);
  await writeFile(file, 'changed');
  await check(true);
  asset.url = asset.url.replace('/killjoyday/', '/another/');
  await check(true);
  assert.equal(updater.downloadUpdate.mock.callCount(), 1);
  assert.equal(updater.quitAndInstall.mock.callCount(), 0);
  assert.equal(dialog.showErrorBox.mock.callCount(), 2);
});

for (const name of ['killjoy-amd64.deb', 'killjoy-x86_64.rpm']) {
  test(name + ' opens in the system installer', async t => {
    const { updater, shell, check, file } = await fixture(t, name);
    await check();
    assert.deepEqual(shell.openPath.mock.calls[0].arguments, [file]);
    assert.equal(updater.quitAndInstall.mock.callCount(), 0);
  });
}

test('an AppImage update preserves the login path and a failed copy leaves it usable', async t => {
  const { dir, file } = await fixture(t, 'Killjoy-x64.AppImage');
  const image = join(dir, 'My Killjoy.AppImage');
  await writeFile(image, 'old');
  await assert.rejects(replaceImage(join(dir, 'missing'), image));
  assert.equal(await readFile(image, 'utf8'), 'old');
  await replaceImage(file, image);
  assert.equal(await readFile(image, 'utf8'), 'installer');
  if (process.platform !== 'win32') assert.ok((await stat(image)).mode & 0o100);
});
