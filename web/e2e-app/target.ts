// What the web app's end-to-end tests run against: a page, a relay and a
// signup token for making accounts on it.
//
// By default all of it is local: the page built into build-app/ and served by
// `vite preview`, and `wrangler dev` with the token `test`. Set
// KILLJOY_E2E_APP_URL to run against a published page instead; then the relay
// (KILLJOY_E2E_RELAY) and its signup token (KILLJOY_E2E_SIGNUP_TOKEN) are usually
// the deployed ones too, and the config starts no servers. The device is
// always a local `killjoyd`.

import { execFileSync } from 'node:child_process';
import { join } from 'node:path';

export const DEPLOYED = Boolean(process.env.KILLJOY_E2E_APP_URL);
export const APP = (process.env.KILLJOY_E2E_APP_URL ?? `http://127.0.0.1:${process.env.KILLJOY_E2E_APP_PORT ?? 5175}`).replace(/\/+$/, '');
export const RELAY = (process.env.KILLJOY_E2E_RELAY ?? 'http://127.0.0.1:8789').replace(/\/+$/, '');
/** Never print this: against a deployed relay it is a real credential. */
export const SIGNUP_TOKEN = process.env.KILLJOY_E2E_SIGNUP_TOKEN ?? 'test';

if (DEPLOYED && !process.env.KILLJOY_E2E_SIGNUP_TOKEN) {
  throw new Error('KILLJOY_E2E_APP_URL is set but KILLJOY_E2E_SIGNUP_TOKEN is not: a deployed relay needs its signup token');
}

// What the page is built from, as far as these tests can tell.
const SOURCES = ['web/src', 'web/app', 'web/index.html', 'web/vite.config.ts', 'crates/killjoy-web', 'crates/killjoy-view', 'crates/killjoy-engine', 'crates/killjoy-model', 'crates/killjoy-crypto', 'sdk/ts/src'];

let current: Promise<boolean> | undefined;

/**
 * Whether the page under test was built from these sources. Locally it is
 * (build-app/ is built from the checkout). A published page names its commit
 * in build.txt; it is current if no commit since then changed what it is
 * built from. Tests of anything newer skip themselves when it isn't.
 */
export function pageIsCurrent(): Promise<boolean> {
  current ??= (async () => {
    if (!DEPLOYED) return true;
    const response = await fetch(`${APP}/build.txt`);
    const line = /^commit: ([0-9a-f]{7,40})(.*)$/m.exec(await response.text());
    const commit = line?.[1];
    if (!commit) throw new Error(`${APP}/build.txt names no commit`);
    if (line[2]) {
      console.log(`The page under test is built from ${commit}${line[2]}: treating it as older.`);
      return false;
    }
    const root = join(import.meta.dirname, '../..');
    let newer: string;
    try {
      newer = execFileSync('git', ['log', '--format=%h %s', `${commit}..HEAD`, '--', ...SOURCES], { cwd: root, encoding: 'utf8' }).trim();
    } catch {
      console.log(`The published page is built from ${commit}, which this checkout doesn't have: treating it as older.`);
      return false;
    }
    console.log(
      newer
        ? `The published page is built from ${commit}; tests of these later changes are skipped:\n${newer}`
        : `The published page is built from ${commit}, and nothing it is built from has changed since.`,
    );
    return newer === '';
  })();
  return current;
}
