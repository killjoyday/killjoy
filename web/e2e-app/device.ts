// A real device for the web app's end-to-end tests: `killjoyd` with its
// scripted test platform (nothing on this computer is observed or enforced
// on), on a socket and data directory of its own, on an account it creates
// on the local relay. The `killjoy` command drives it.

import { type ChildProcess, execFile, spawn } from 'node:child_process';
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { DEPLOYED, SIGNUP_TOKEN } from './target';

const root = join(import.meta.dirname, '../..');
export const KILLJOYD = join(root, 'target/debug/killjoyd');
export const KILLJOY = join(root, 'target/debug/killjoy');

export async function until<T>(check: () => T | undefined | false | Promise<T | undefined | false>, what: string, ms = 20_000): Promise<T> {
  const deadline = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value !== undefined && value !== false) return value;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

export class Device {
  private process: ChildProcess | undefined;
  log = '';
  readonly dir: string;
  readonly socket: string;
  private readonly socketDir: string;

  /**
   * `dashboardPort` serves the device's own dashboard on that loopback port,
   * for tests of the dashboard against a real device; by default it serves
   * none.
   */
  constructor(
    readonly name = 'laptop',
    readonly dashboardPort: number | null = null,
  ) {
    const scratch = join(import.meta.dirname, '../.e2e');
    mkdirSync(scratch, { recursive: true });
    this.dir = mkdtempSync(join(scratch, 'device-'));
    // A Unix socket path is limited to about 100 bytes.
    this.socketDir = process.env.XDG_RUNTIME_DIR ? mkdtempSync(join(process.env.XDG_RUNTIME_DIR, 'killjoy-web-e2e-')) : this.dir;
    this.socket = join(this.socketDir, 'killjoy.sock');
  }

  async start(): Promise<void> {
    for (const binary of [KILLJOYD, KILLJOY]) {
      if (!existsSync(binary)) throw new Error(`${binary} is missing: run \`rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli\``);
    }
    // Never the person's own configuration or service.
    const env: NodeJS.ProcessEnv = { ...process.env, XDG_CONFIG_HOME: join(this.dir, 'config') };
    for (const name of ['KILLJOY_CONFIG', 'KILLJOY_LOG', 'KILLJOY_SOCKET', 'KILLJOY_DATA_DIR', 'KILLJOY_DRY_RUN']) delete env[name];
    const args = ['--data-dir', join(this.dir, 'data'), '--socket', this.socket, '--test-platform', join(this.dir, 'platform')];
    args.push('--device-name', this.name, '--zone', 'Etc/UTC', '-v');
    args.push(...(this.dashboardPort === null ? ['--no-dashboard'] : ['--dashboard-port', String(this.dashboardPort)]));
    this.process = spawn(KILLJOYD, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
    this.process.stdout?.on('data', (chunk) => (this.log += chunk));
    this.process.stderr?.on('data', (chunk) => (this.log += chunk));
    await until(
      async () => {
        if (this.process?.exitCode !== null) throw new Error(`killjoyd exited:\n${this.log}`);
        return existsSync(this.socket) && (await this.killjoy('status').then(() => true, () => false));
      },
      'killjoyd to answer',
      60_000,
    ).catch((error: Error) => {
      throw new Error(`${error.message}\nkilljoyd log:\n${this.log.slice(-4_000)}`);
    });
  }

  async stop(): Promise<void> {
    const p = this.process;
    if (p && p.exitCode === null) {
      const exited = new Promise((resolve) => p.once('exit', resolve));
      p.kill('SIGTERM');
      await Promise.race([exited, new Promise((resolve) => setTimeout(resolve, 10_000))]);
      if (p.exitCode === null) p.kill('SIGKILL');
    }
    rmSync(this.dir, { recursive: true, force: true });
    if (this.socketDir !== this.dir) rmSync(this.socketDir, { recursive: true, force: true });
  }

  /** Runs `killjoy --json <args>` and returns what it printed. */
  async killjoy<T = any>(...args: string[]): Promise<T> {
    try {
      // In UTC, as the device and the browser reckon days, so `today` agrees.
      const env = { ...process.env, TZ: 'Etc/UTC' };
      const { stdout } = await promisify(execFile)(KILLJOY, ['--socket', this.socket, '--json', ...args], { timeout: 60_000, env });
      if (DEPLOYED && args[0] === 'account' && args[1] === 'create') {
        // An account on a deployed relay can't be deleted: say which.
        const { account } = await this.killjoy<{ account?: { account: string; relay: string } }>('status');
        console.log(`made account ${account?.account} on ${account?.relay}`);
      }
      return (stdout.trim() ? JSON.parse(stdout) : {}) as T;
    } catch (error) {
      const stderr = (error as { stderr?: string }).stderr ?? '';
      // The signup token is a credential against a deployed relay.
      const hide = (text: string) => text.replaceAll(SIGNUP_TOKEN, '<signup token>');
      throw new Error(hide(`killjoy ${args.join(' ')} failed: ${stderr.trim() || error}\nkilljoyd log:\n${this.log.slice(-4_000)}`));
    }
  }

  /** What the scripted platform sees next, such as `{ foreground: { app: 'x' } }`. */
  observe(kind: unknown): void {
    mkdirSync(join(this.dir, 'platform'), { recursive: true });
    appendFileSync(join(this.dir, 'platform/observations.jsonl'), `${JSON.stringify(kind)}\n`);
  }

  /** Every directive the device applied, oldest first. */
  directives(): { directive: any; outcome: any }[] {
    const path = join(this.dir, 'platform/directives.jsonl');
    if (!existsSync(path)) return [];
    return readFileSync(path, 'utf8')
      .split('\n')
      .filter(Boolean)
      .map((line) => JSON.parse(line));
  }

  /** Adds a rule as the person would on this device. */
  async addRule(rule: unknown): Promise<{ rule: { id: string } }> {
    const file = join(this.dir, `rule-${Date.now()}.json`);
    writeFileSync(file, JSON.stringify(rule));
    return this.killjoy('rule', 'add', file);
  }

  /** Whether the device blocks `app` right now. */
  async blocks(app: string): Promise<boolean> {
    return !(await this.killjoy<{ allowed: boolean }>('decide', '--app', app)).allowed;
  }
}
