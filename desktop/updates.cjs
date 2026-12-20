const { copyFile, chmod, mkdtemp, rename, rm } = require('node:fs/promises');
const { createReadStream } = require('node:fs');
const { createHash } = require('node:crypto');
const { basename, dirname, join } = require('node:path');

// Keep the exact path registered at login, even if the user renamed the image.
// Stage alongside it so a failed copy never removes the working application.
async function replaceImage(file, image) {
  const dir = await mkdtemp(join(dirname(image), '.killjoy-'));
  try {
    const next = join(dir, 'Killjoy.AppImage');
    await copyFile(file, next);
    await chmod(next, 0o755);
    await rename(next, image);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

function updates({ updater, win, app, dialog, shell, image }) {
  // Check the channel and package URLs before starting an automatic download.
  updater.autoDownload = false;
  updater.autoInstallOnAppQuit = false;
  updater.disableDifferentialDownload = true;
  updater.disableWebInstaller = true;
  updater.logger = null;
  let pending, busy = false, installing = false;
  const failed = () => dialog.showErrorBox('Killjoy', 'Couldn’t update Killjoy. Try again later or download the installer from killjoy.day.');
  // Network errors also reject the check or download promise. Stay quiet for
  // scheduled checks, especially on devices that are usually offline.
  updater.on('error', () => {
    if (installing) failed();
  });

  async function offer() {
    if (!pending || busy || !win.isVisible()) return;
    busy = true;
    const { version, file, sha512 } = pending;
    try {
      const system = /\.(deb|rpm)$/.test(file);
      const { response } = await dialog.showMessageBox(win, {
        type: 'info',
        message: 'Killjoy ' + version + ' is ready',
        detail: 'This beta is unsigned. Your rules stay in place. Sign out and back in after installing to update the background service.',
        buttons: [system ? 'Open software installer' : 'Install and restart', 'Later'],
        defaultId: 1, cancelId: 1,
      });
      pending = null;
      if (response !== 0) return;
      // A cached download may have sat on disk while the window was hidden.
      const hash = createHash('sha512');
      for await (const chunk of createReadStream(file)) hash.update(chunk);
      if (hash.digest('base64') !== sha512) throw Error('Invalid update');
      if (system) {
        // Let the desktop software manager handle privileges and confirmation.
        if (await shell.openPath(file)) {
          shell.showItemInFolder(file);
          failed();
        }
      } else if (image) {
        await replaceImage(file, image);
        app.relaunch({ execPath: image, args: [] });
        app.quit();
      } else {
        installing = true;
        updater.quitAndInstall();
      }
    } catch {
      failed();
    } finally {
      busy = false;
    }
  }

  async function check(manual = false) {
    if (busy) return;
    if (pending) return offer();
    busy = true;
    try {
      const result = await updater.checkForUpdates();
      if (result?.isUpdateAvailable) {
        const { version, files } = result.updateInfo;
        const base = 'https://github.com/killjoyday/killjoy/releases/download/desktop-v' + version + '/';
        const names = ['Killjoy-Setup-x64.exe', 'Killjoy-x64.AppImage', 'killjoy-amd64.deb', 'killjoy-x86_64.rpm'];
        if (!/^\d+\.\d+\.\d+$/.test(version) || !files.length ||
            !files.every(f => names.some(name => f.url === base + name) && f.sha512))
          throw Error('Unexpected release');
        const [file] = await updater.downloadUpdate();
        const { sha512 } = files.find(f => f.url === base + basename(file));
        pending = { version, file, sha512 };
      } else if (manual) {
        if (!result) failed();
        else await dialog.showMessageBox(win, { message: 'Killjoy is up to date.' });
      }
    } catch {
      if (manual) failed();
    } finally {
      busy = false;
    }
    await offer();
  }
  win.on('show', offer);
  return check;
}

module.exports = { updates, replaceImage };
