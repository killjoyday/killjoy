const {
  app,
  BrowserWindow,
  Menu,
  Tray,
  ipcMain,
  protocol,
  session,
  shell,
  nativeImage,
  nativeTheme,
  dialog,
} = require('electron');
const { join, extname } = require('node:path');
const { readFile } = require('node:fs/promises');
const { service } = require('./service.cjs');

const mac = process.platform === 'darwin';
const root = 'killjoy://desktop/';
const image = join(__dirname, 'icon.png');
app.setName('Killjoy');
app.setAppUserModelId('day.killjoy.app');
protocol.registerSchemesAsPrivileged([
  { scheme: 'killjoy', privileges: { standard: true, secure: true, supportFetchAPI: true, stream: true } },
]);
let win,
  tray,
  quitting = false;
function show(screen) {
  if (!win) return;
  if (win.isMinimized()) win.restore();
  win.show();
  win.focus();
  if (screen) win.webContents.send('screen', screen);
}

function openLink(value) {
  if (!URL.canParse(value)) return;
  const url = new URL(value);
  if (['https://accounts.killjoy.day', 'https://killjoy.day'].includes(url.origin))
    shell
      .openExternal(url.href)
      .catch(() =>
        dialog.showErrorBox('Killjoy', 'Couldn’t open your browser. Check the default browser in Settings.'),
      );
}

async function launch() {
  const node = service(app);
  const dashboard = app.isPackaged ? join(__dirname, 'dashboard') : join(__dirname, '../web/build');
  const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.woff2': 'font/woff2' };
  protocol.handle('killjoy', async (request) => {
    if (!request.url.startsWith(root)) return new Response(null, { status: 403 });
    const path = new URL(request.url).pathname;
    if (path.startsWith('/v1/')) return node.route(request);
    const file = path === '/' ? 'index.html' : path.slice(1);
    if (file !== 'index.html' && !/^assets\/[\w.-]+\.(js|css|woff2)$/.test(file))
      return new Response(null, { status: 404 });
    return new Response(await readFile(join(dashboard, file)), {
      headers: {
        'Content-Type': types[extname(file)],
        'Content-Security-Policy':
          "default-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; frame-src 'none'; form-action 'none'; frame-ancestors 'none'",
      },
    });
  });
  session.defaultSession.setPermissionRequestHandler((_wc, _name, answer) => answer(false));
  session.defaultSession.setPermissionCheckHandler(() => false);
  win = new BrowserWindow({
    title: 'Killjoy',
    width: 1080,
    height: 760,
    minWidth: 380,
    minHeight: 440,
    backgroundColor: nativeTheme.shouldUseDarkColors ? '#17102b' : '#f3ead3',
    icon: image,
    show: false,
    autoHideMenuBar: !mac,
    webPreferences: {
      preload: join(__dirname, 'preload.cjs'),
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      devTools: !app.isPackaged,
    },
  });
  win.webContents.setWindowOpenHandler(({ url }) => {
    openLink(url);
    return { action: 'deny' };
  });
  win.webContents.on('will-navigate', (e, url) => {
    e.preventDefault();
    openLink(url);
  });
  win.webContents.on('render-process-gone', () => {
    if (!quitting) win.reload();
  });
  win.on('close', (e) => {
    if (!quitting) {
      e.preventDefault();
      win.hide();
    }
  });
  const updateItems = [];
  if (!mac && app.isPackaged && process.arch === 'x64') {
    const check = require('./updates.cjs').updates({
      updater: require('electron-updater').autoUpdater, win, app, dialog, shell,
      image: process.platform === 'linux' && process.env.APPIMAGE,
    });
    updateItems.push({ label: 'Check for updates…', click: () => { show(); void check(true); } });
    setTimeout(check, 30_000).unref();
    setInterval(check, 24 * 60 * 60 * 1000).unref();
  }
  const screens = ['Today', 'Rules', 'History', 'Devices', 'Setup'];
  const links = () =>
    screens.map((label, index) => ({
      label,
      accelerator: 'CmdOrCtrl+' + (index + 1),
      click: () => show(label.toLowerCase()),
    }));
  const quit = { label: 'Quit Killjoy window', accelerator: 'CmdOrCtrl+Q', click: () => app.quit() };
  Menu.setApplicationMenu(
    Menu.buildFromTemplate([
      ...(mac ? [{ role: 'appMenu' }] : []),
      { label: 'Killjoy', submenu: [...links(), ...updateItems, { type: 'separator' }, { role: 'close' }, quit] },
      { role: 'editMenu' },
      {
        label: 'View',
        submenu: [
          { role: 'reload' },
          { role: 'resetZoom' },
          { role: 'zoomIn' },
          { role: 'zoomOut' },
          { role: 'togglefullscreen' },
        ],
      },
      { role: 'windowMenu' },
    ]),
  );
  tray = new Tray(nativeImage.createFromPath(image).resize({ width: mac ? 18 : 24 }));
  tray.on('click', () => show());
  let last;
  function update(label) {
    if (last === label) return;
    last = label;
    tray.setToolTip('Killjoy · ' + label);
    tray.setContextMenu(
      Menu.buildFromTemplate([
        { label, enabled: false },
        ...links(),
        ...updateItems,
        { type: 'separator' },
        { label: 'Quitting leaves the service running', enabled: false },
        quit,
      ]),
    );
  }
  update('Connecting…');
  for (const [name, action] of Object.entries({
    returnTo: node.returnTo,
    details: () => ({ gnome: node.gnome, managed: node.enabled() }),
    connect: () => node.connect(false),
    start: () => node.connect(true),
    permissions: () =>
      node.permissions().then(
        () => true,
        () => false,
      ),
    cli: () => shell.openPath(node.bin),
    state: (index) => {
      update(['Connecting…', 'Service offline', 'Setup needed', 'Live', 'Block in force'][index] || 'Connecting…');
      if (index === 1 && process.argv.includes('--background') && !win.isVisible()) show();
    },
    remove: async () => {
      const { response } = await dialog.showMessageBox(win, {
        type: 'warning',
        title: 'Remove from login?',
        message: 'Stop starting Killjoy when you sign in?',
        detail:
          'Removing startup can leave this device unprotected. Your rules, history and any guard restrictions stay in place. ' +
          (mac ? 'The Mac login service will stop.' : 'The service keeps running until you sign out.'),
        buttons: ['Cancel', 'Remove from login'],
        defaultId: 0,
        cancelId: 0,
      });
      if (response !== 1) return false;
      await node.removeLogin();
      return true;
    },
  }))
    ipcMain.handle(name, (event, arg) => {
      if (event.senderFrame === win.webContents.mainFrame && event.senderFrame.url.startsWith(root)) return action(arg);
    });
  await win.loadURL(root);
  if (!process.argv.includes('--background')) show();
}
if (!app.requestSingleInstanceLock()) app.quit();
else {
  app.on('second-instance', () => show());
  app.on('activate', () => show());
  app.on('before-quit', () => {
    quitting = true;
  });
  app
    .whenReady()
    .then(launch)
    .catch(() => {
      dialog.showErrorBox(
        'Killjoy',
        'The window couldn’t start. Reinstall Killjoy to repair the app. Your rules stay on this computer.',
      );
      app.quit();
    });
}
