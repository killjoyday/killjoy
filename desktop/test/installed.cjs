const { _electron } = require('playwright')
const { join, resolve, dirname } = require('node:path')
const { mkdirSync, mkdtempSync, rmSync, existsSync } = require('node:fs')
const { execFileSync } = require('node:child_process')
const assert = require('node:assert/strict')

const win = process.platform === 'win32'
const executablePath = resolve(process.argv[2])
const base = resolve('dist')
const dir = mkdtempSync(join(base, 'profile-'))
const runtime = win ? dir : mkdtempSync(join(process.env.XDG_RUNTIME_DIR || dir, 'kj-'))
const env = { ...process.env, HOME: dir, XDG_RUNTIME_DIR: runtime, XDG_CONFIG_HOME: join(dir,'config'),
  XDG_DATA_HOME: join(dir,'data'), XDG_CACHE_HOME: join(dir,'cache'), TMPDIR: runtime }
for (const key of Object.keys(env)) if (/^(KILLJOY_|WAYLAND_DISPLAY|HYPRLAND_|INVOCATION_ID|XDG_CURRENT_DESKTOP)/.test(key)) delete env[key]
if (win) {
  assert.equal(process.env.GITHUB_ACTIONS,'true')
  env.LOCALAPPDATA = dir
} else {
  env.KILLJOY_SOCKET = join(runtime, 'device.sock')
  env.XDG_SESSION_TYPE = 'x11'
}
const cli = join(dirname(executablePath), 'resources/bin', win ? 'killjoy.exe' : 'killjoy')
const status = () => JSON.parse(execFileSync(cli,['--json','status'],{env,encoding:'utf8',stdio:['ignore','pipe','ignore']}))
async function main() {
  const app = await _electron.launch({ executablePath, args: ['--user-data-dir=' + join(dir,'profile')], env, timeout: 20000 })
  const page = await app.firstWindow()
  page.setDefaultTimeout(14000)
  page.on('pageerror', err => console.error(err.message))
  try {
    await page.getByRole('button', { name: /Start at login/ }).waitFor()
    await page.evaluate(() => document.fonts.ready)
    await page.screenshot({path:join(base,'welcome.png')})
    await page.getByRole('button', { name: /Start at login/ }).click()
    await page.getByText('Set up this computer').waitFor()
    await page.screenshot({path:join(base,'setup.png')})
    const device = status().device
    assert.ok(device)
    await page.getByRole('link',{name:'Rules',exact:true}).click()
    await page.getByRole('heading',{name:'Rules',exact:true}).waitFor()
    await page.getByRole('link',{name:'Today',exact:true}).click()
    await page.getByRole('heading',{name:'Today',exact:true}).waitFor()
    await page.emulateMedia({colorScheme:'dark'})
    await page.waitForTimeout(600)
    await page.screenshot({path:join(base,'today.png')})
    await app.evaluate(({BrowserWindow}) => BrowserWindow.getAllWindows()[0].close())
    assert.equal(status().device, device)
    console.log('Installed app connected, navigated and left the same device running')
  } catch (error) {
    console.error((await page.locator('body').innerText()).slice(0,350))
    await page.screenshot({path:join(base,'failure.png')})
    throw error
  } finally { await app.close() }
}
main().catch(error => { console.error(error); process.exitCode=1 }).finally(() => {
  if (!win) {
    const fs = require('node:fs')
    for (const pid of fs.readdirSync('/proc').filter(name => /^\d+$/.test(name))) {
      try {
        if (fs.readlinkSync('/proc/'+pid+'/exe').endsWith('/killjoyd') &&
            fs.readFileSync('/proc/'+pid+'/environ','utf8').split('\0').includes('KILLJOY_SOCKET='+env.KILLJOY_SOCKET))
          process.kill(Number(pid),'SIGTERM')
      } catch {}
    }
    setTimeout(() => { rmSync(runtime,{recursive:true,force:true}); rmSync(dir,{recursive:true,force:true}) }, 1200)
  }
})
