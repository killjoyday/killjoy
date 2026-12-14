// Run the packaged shell against a disposable, already-running daemon.
// Do not register a real login item or dismiss a consent prompt in CI.
const { _electron } = require(process.cwd() + '/node_modules/playwright')
const { join, resolve } = require('node:path')
const { execFileSync, spawn } = require('node:child_process')
const { mkdtempSync, rmSync } = require('node:fs')
const { once } = require('node:events')
const { setTimeout: wait } = require('node:timers/promises')
const assert = require('node:assert/strict')

async function main() {
  const bundle = resolve(process.arch === 'arm64' ? 'dist/mac-arm64' : 'dist/mac', 'Killjoy.app/Contents')
  const bin = join(bundle, 'Resources/bin')
  const home = mkdtempSync(resolve('mac-'))
  const env = { ...process.env, HOME: home, KILLJOY_SOCKET: join(home, 'run/k.sock'),
    KILLJOY_DATA_DIR: join(home, 'data'), XDG_CONFIG_HOME: join(home, 'config') }
  const device = () => JSON.parse(execFileSync(join(bin, 'killjoy'), ['--json', 'status'],
    {env, stdio: ['ignore', 'pipe', 'ignore']})).device
  const daemon = spawn(join(bin, 'killjoyd'), ['--dashboard-port', '0'], {env, stdio: 'inherit'})
  const exited = once(daemon, 'exit')
  let app
  try {
    let id
    for (let i = 0; !id && i < 50; i++) {
      await wait(200)
      try { id = device() } catch { /* socket not ready */ }
    }
    assert.ok(id)
    app = await _electron.launch({ executablePath: join(bundle, 'MacOS/Killjoy'),
      args: ['--user-data-dir=' + join(home, 'profile')], env, timeout: 30000 })
    const page = await app.firstWindow({timeout: 20000})
    page.setDefaultTimeout(15000)
    await page.getByRole('link', { name: 'Rules', exact: true }).click()
    await page.getByRole('heading', { name: 'Rules', exact: true }).waitFor()
    await app.close()
    app = undefined
    assert.equal(device(), id)
    console.log('The packaged window opened Rules and quit without stopping the node')
  } finally {
    if (app) await app.close().catch(() => {})
    daemon.kill('SIGTERM')
    await exited
    rmSync(home, {recursive: true, force: true})
  }
}
main().catch(error => { console.error(error); process.exitCode = 1 })
