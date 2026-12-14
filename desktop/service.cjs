const { execFile, spawn } = require('node:child_process');
const { promisify } = require('node:util');
const fs = require('node:fs/promises');
const { existsSync } = require('node:fs');
const { join, dirname } = require('node:path');
const { setTimeout: wait } = require('node:timers/promises');

const win = process.platform === 'win32';
const mac = process.platform === 'darwin';
const run = async (file, args, timeout = 4000) =>
  (await promisify(execFile)(file, args, { windowsHide: true, timeout })).stdout.trim();

function endpoint(raw) {
  const match = /^http:\/\/127\.0\.0\.1:(\d{1,5})\/\?token=([a-zA-Z0-9_-]+)$/.exec(raw);
  if (!match || !Number(match[1]) || Number(match[1]) > 65535) throw Error('address');
  return { origin: 'http://127.0.0.1:' + match[1], token: match[2] };
}

// Only the main process sees the bearer. Never retry a write after a disconnect.
async function forward(request, target) {
  const url = new URL(request.url);
  if (!target || !url.pathname.startsWith('/v1/') || !['GET', 'POST'].includes(request.method))
    return new Response(null, { status: 502 });
  try {
    const response = await fetch(target.origin + url.pathname + url.search, {
      method: request.method,
      redirect: 'error',
      signal: request.signal,
      headers: {
        Authorization: 'Bearer ' + target.token,
        'Content-Type': 'application/json',
        Accept: request.headers.get('accept') || 'application/json',
      },
      body: request.method === 'POST' ? await request.arrayBuffer() : undefined,
    });
    return new Response(response.body, {
      status: response.status === 401 ? 502 : response.status,
      headers: {
        'Content-Type': response.headers.get('content-type') || 'application/json',
        'Cache-Control': 'no-store',
        'Content-Security-Policy': "default-src 'none'",
      },
    });
  } catch {
    return new Response(null, { status: 502 });
  }
}

function desktopExec(path) {
  if (/[\r\n]/.test(path)) throw Error('path');
  return (
    '"' +
    path
      .replace(/(["`$\\])/g, '\\$1')
      .replaceAll('\\', '\\\\')
      .replaceAll('%', '%%') +
    '"'
  );
}

function service(app) {
  const resources = app.isPackaged ? process.resourcesPath : __dirname;
  const bin = join(resources, app.isPackaged ? 'bin' : 'native');
  const cli = join(bin, win ? 'killjoy.exe' : 'killjoy');
  const helper = join(bin, 'killjoy-macos');
  const home = app.getPath('home');
  const config = process.env.XDG_CONFIG_HOME || join(home, '.config');
  const data = process.env.XDG_DATA_HOME || join(home, '.local/share');
  const startup = join(config, 'autostart/day.killjoy.app.desktop');
  const marker = join(app.getPath('userData'), 'service-enabled');
  const gnome = /gnome/i.test(process.env.XDG_CURRENT_DESKTOP || '') && !!process.env.WAYLAND_DISPLAY;
  let pending, child, target;
  // A desktop session without a runtime directory still needs a private socket.
  if (!mac && !win && !process.env.XDG_RUNTIME_DIR && !process.env.KILLJOY_SOCKET)
    process.env.KILLJOY_SOCKET = join(app.getPath('userData'), 'run', 'killjoy.sock');
  const status = async () => JSON.parse(await run(cli, ['--json', 'status']));
  const enabled = () => existsSync(marker);

  async function login(enable) {
    if (!app.isPackaged || mac) return;
    if (win) {
      app.setLoginItemSettings({ name: 'day.killjoy.app', openAtLogin: enable, args: ['--background'] });
    } else if (enable) {
      await fs.mkdir(dirname(startup), { recursive: true });
      const file = desktopExec(process.env.APPIMAGE || process.execPath);
      await fs.writeFile(
        startup,
        '[Desktop Entry]\nType=Application\nName=Killjoy\nTryExec=' +
          (process.env.APPIMAGE || process.execPath) +
          '\nExec=' +
          file +
          ' --background\n',
      );
    } else await fs.rm(startup, { force: true });
  }

  async function start() {
    if (mac) {
      if (!existsSync(helper)) throw Error('login');
      await run(helper, ['start'], 120000);
      return;
    }
    if (child && child.exitCode === null && child.signalCode === null) return;
    // A mounted AppImage disappears on exit. Windows cannot replace an open
    // executable. Run a separate copy so installers never have to kill the node.
    const name = win ? 'killjoy-windows-service.exe' : 'killjoyd';
    let file = join(bin, name);
    if (win || process.env.APPIMAGE) {
      const dir = join(app.getPath('userData'), 'service');
      await fs.mkdir(dir, { recursive: true });
      const dest = join(dir, name);
      await fs.copyFile(file, dest + '.new');
      await fs.rename(dest + '.new', dest);
      file = dest;
    }
    const args = ['--dashboard-port', '0'];
    // Electron can leave Chromium profile locks and pipes open across exec.
    // Close inherited descriptors before the long-lived Linux service starts.
    const launch =
      'for path in /proc/self/fd/*; do fd=${path##*/}; if (( fd > 2 )); then exec {fd}>&-; fi; done; exec "$@"';
    child = spawn(win ? file : '/bin/bash', win ? args : ['-c', launch, 'killjoy', file, ...args], {
      detached: true,
      stdio: 'ignore',
      windowsHide: true,
    });
    child.on('error', () => {
      child = null;
    });
    child.unref();
  }

  async function connect(consent) {
    if (!existsSync(cli)) return 'missing';
    let live = await status().catch(() => null);
    let started = false;
    if (mac && existsSync(helper)) {
      // The login agent can outlive its original application bundle.
      const agent = await run(helper, ['status'])
        .then(JSON.parse)
        .catch(() => null);
      if (agent?.installed && !agent.current) {
        try {
          await start();
        } catch {
          return 'login';
        }
        started = true;
        live = null;
      }
      if (agent?.installed && !enabled()) await fs.writeFile(marker, '1');
      if (!consent && !agent?.installed && !live) return 'welcome';
    }
    if (!live && !consent && !enabled()) return 'welcome';
    if (consent || (process.env.APPIMAGE && enabled())) {
      try {
        await login(true);
      } catch {
        return 'login';
      }
    }
    if (!live) {
      try {
        if (!started) await start();
      } catch {
        return mac ? 'login' : 'start';
      }
      if (consent) await fs.writeFile(marker, '1');
      for (let i = 0; !live && i < 24; i++) {
        await wait(250);
        live = await status().catch(() => null);
      }
      if (!live) return 'start';
    }
    if (consent && !enabled()) await fs.writeFile(marker, '1');
    try {
      const next = endpoint(await run(cli, ['open', '--print']));
      const check = await fetch(next.origin + '/v1/status', {
        redirect: 'error',
        signal: AbortSignal.timeout(4000),
        headers: { Authorization: 'Bearer ' + next.token },
      });
      if (!check.ok || !live.device || (await check.json()).device !== live.device) return 'dashboard';
      target = next;
      return 'ready';
    } catch {
      return 'dashboard';
    }
  }

  async function permissions() {
    if (mac) return run(helper, ['permissions'], 120000);
    if (!gnome) return;
    const id = 'killjoy@killjoy.day';
    const dest = join(data, 'gnome-shell/extensions', id);
    if (!existsSync(dest))
      await fs.cp(join(resources, 'gnome-shell', id), dest, { recursive: true, force: false, errorOnExist: true });
    await run('gnome-extensions', ['enable', id]);
  }

  return {
    bin,
    gnome,
    enabled,
    permissions,
    returnTo: () => target && target.origin + '/account/return',
    async removeLogin() {
      // Check again after the native confirmation. The window can be stale.
      const live = await status();
      const { rules } = JSON.parse(await run(cli, ['--json', 'rules']));
      if (
        !enabled() ||
        rules.some(
          (state) =>
            state.unreadable || (state.rule.kind === 'block' && !(state.retired != null && state.retired <= live.now)),
        )
      )
        throw Error('Check Rules before removing startup');
      if (mac) await run(helper, ['remove'], 120000);
      else await login(false);
      await fs.rm(marker, { force: true });
    },
    connect(consent) {
      return (pending ??= connect(consent)
        .catch(() => 'start')
        .finally(() => {
          pending = null;
        }));
    },
    route: (request) => forward(request, target),
  };
}
module.exports = { service, endpoint, forward, desktopExec };
