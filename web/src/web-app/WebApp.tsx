// The web app around the dashboard's screens: joining the account, what this
// browser can do, and what happens when its access ends.

import { useEffect, useState } from 'preact/hooks';
import { App, type Shell } from '../app';
import { durationWords, list, relative, when } from '../lib/format';
import { Mark } from '../mark.gen';
import { type Rights, rights } from '../state/rights';
import { devices, now } from '../state/store';
import { SignInPrivacy } from '../ui/SignInPrivacy';
import { Confirm } from '../ui/common';
import { accountsUrl, commit, relays, version } from 'virtual:killjoy-build';
import { grantOrderDisputes, lastHeard, online, phase, type Session } from '../account/session';

/** What we suggest a device grants this browser; see docs/web-app.md. */
export const RECOMMENDED = '--kind app --read summary,rules,state,detail --rule-cap add-block:24h,retire --expires 30d';

function friendlyError(e: unknown): string {
  const raw = e instanceof Error ? e.message : String(e);
  if (/failed to fetch|networkerror|load failed|transport/i.test(raw)) {
    return 'Check your internet connection and try again.';
  }
  return raw;
}

function CopyButton({ text, label = 'Copy', copiedLabel = 'Copied' }: { text: string; label?: string; copiedLabel?: string }) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    void navigator.clipboard?.writeText(text).then(
      () => {
        setCopied(true);
        setTimeout(() => setCopied(false), 2000);
      },
      () => undefined,
    );
  };
  return (
    <button type="button" class="button small" onClick={copy}>
      {copied ? copiedLabel : label}
    </button>
  );
}

/** The hash of the page's script, which pins everything else it loads. */
function buildHash(): string {
  const script = document.querySelector<HTMLScriptElement>('script[type="module"][integrity]');
  return script?.integrity.replace(/^sha384-/, '').slice(0, 16) ?? 'development';
}

export function WebApp({ session }: { session: Session | null }) {
  const p = phase.value;
  if (!session || p.kind === 'loading') {
    return (
      <div class="full-state">
        <p class="loading" role="status">
          Loading…
        </p>
      </div>
    );
  }
  switch (p.kind) {
    case 'new':
      return <Join session={session} />;
    case 'pairing':
      return <Pairing session={session} code={p.code.formatted} raw={p.code.code} expiresAt={p.code.expiresAt} />;
    case 'signing_in':
      return <SigningIn session={session} url={p.url} checkCode={p.checkCode} expiresAt={p.expiresAt} />;
    case 'revoked':
      return <Ended session={session} title="This browser was disconnected" text={p.message} />;
    case 'failed':
      return <Ended session={session} title="Couldn’t connect" text={p.message} retry />;
    case 'joined':
      if (!p.ready) {
        return (
          <div class="full-state">
            <p class="loading" role="status">
              Loading your account…
            </p>
          </div>
        );
      }
      return <App shell={shell(session)} />;
  }
}

function Join({ session }: { session: Session }) {
  const [relay, setRelay] = useState(relays[0] ?? '');
  const [busy, setBusy] = useState<'sign-in' | 'other-device' | 'pair' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const signIn = async (otherDevice = false) => {
    setBusy(otherDevice ? 'other-device' : 'sign-in');
    setError(null);
    try {
      const started = await session.startSignIn(accountsUrl, { otherDevice });
      if (!started.redirected) {
        try {
          window.open(started.url, '_blank', 'noopener,noreferrer');
        } catch {
          // Blocked popups still leave the open button on the next screen.
        }
      }
    } catch (e) {
      setError(`Couldn’t start sign-in. ${friendlyError(e)}`);
      setBusy(null);
    }
  };
  const start = async () => {
    setBusy('pair');
    setError(null);
    try {
      await session.startPairing(relay);
    } catch (e) {
      setError(`Couldn’t get a pairing code. ${friendlyError(e)}`);
      setBusy(null);
    }
  };
  return (
    <div class="full-state">
      <div>
        <div class="join-brand">
          <Mark />
          <h1>Killjoy</h1>
        </div>
        <p class="sentence-lead">See your screen time and manage your rules from this browser.</p>
        <div class="row" style={{ marginTop: '20px' }}>
          <button type="button" class="button primary" disabled={busy !== null} onClick={() => void signIn(false)}>
            {busy === 'sign-in' ? 'Signing in…' : 'Sign in'}
          </button>
        </div>
        <p class="small" style={{ marginTop: '10px' }}>
          <button
            type="button"
            class="link-button small"
            disabled={busy !== null}
            onClick={() => void signIn(true)}
          >
            {busy === 'other-device' ? 'Starting…' : 'Sign in on another device'}
          </button>
        </p>
        <SignInPrivacy />
        <hr class="join-divider" />
        <h2>New to Killjoy?</h2>
        <p class="small muted">Create a free account here, then sign in on the first device where you want rules to apply.</p>
        <div class="row" style={{ marginTop: '12px' }}>
          <button type="button" class="button" disabled={busy !== null} onClick={() => void signIn(false)}>
            Create a free account
          </button>
        </div>
        <div class="row small" style={{ marginTop: '12px' }}>
          <a href="https://killjoy.day/android" target="_blank" rel="noopener noreferrer">Get Android app</a>
          <a href="https://killjoy.day/#get" target="_blank" rel="noopener noreferrer">Get browser extension</a>
        </div>
        <hr class="join-divider" />
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void start();
          }}
        >
          <p class="small">
            <strong>Pair with another device</strong>
          </p>
          <p class="small muted">Connect directly from a phone or computer that already has Killjoy, without signing in.</p>
          {relays.length > 1 && (
            <details style={{ marginTop: '12px' }}>
              <summary class="small muted">Advanced</summary>
              <label class="field-label" style={{ display: 'block', marginTop: '8px' }}>
                Sync server
                <select value={relay} onChange={(e) => setRelay(e.currentTarget.value)} style={{ display: 'block', marginTop: '4px' }}>
                  {relays.map((r) => (
                    <option key={r} value={r}>
                      {r}
                    </option>
                  ))}
                </select>
              </label>
            </details>
          )}
          <div class="row" style={{ marginTop: '12px' }}>
            <button type="submit" class="button" disabled={busy !== null || !relay}>
              {busy === 'pair' ? 'Getting code…' : 'Get a pairing code'}
            </button>
          </div>
          {error && (
            <p class="error-text" role="alert">
              {error}
            </p>
          )}
        </form>
        <p class="small faint" style={{ marginTop: '28px' }}>
          Killjoy {version} · build {buildHash()}
        </p>
      </div>
    </div>
  );
}

function SigningIn({
  session,
  url,
  checkCode,
  expiresAt,
}: {
  session: Session;
  url: string;
  checkCode: string | null;
  expiresAt: number;
}) {
  const [t, setT] = useState(Date.now());
  useEffect(() => {
    const timer = setInterval(() => setT(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  const left = Math.max(0, expiresAt - t);
  return (
    <div class="full-state">
      <div>
        <h1>{checkCode ? 'Sign in on another device' : 'Sign in'}</h1>
        {checkCode ? (
          <>
            <p>Open this address on another device and confirm the code below:</p>
            <p class="pairing-code" aria-label={`Check code ${checkCode.split('').join(' ')}`}>
              {checkCode}
            </p>
            <p class="small muted">
              This code must match the code shown on the page, so that nobody else’s browser can be added to your
              account.
            </p>
            <p class="small muted" style={{ marginTop: '8px' }}>
              <a href={url} target="_blank" rel="noopener noreferrer">
                {url}
              </a>
            </p>
          </>
        ) : (
          <p>Finish signing in on the page that opened.</p>
        )}
        <p class="small muted" style={{ marginTop: '8px' }}>
          Works once and expires in {durationWords(Math.ceil(left / 60_000) * 60_000)}. Once approved, this browser
          stays connected for 30 days, and you can disconnect it anytime from one of your devices.
        </p>
        <p class="loading" role="status" style={{ marginTop: '16px' }}>
          Waiting for confirmation…
        </p>
        <div class="row" style={{ marginTop: '12px' }}>
          <a class="button primary" href={url} target="_blank" rel="noopener noreferrer">
            Open sign-in page
          </a>
          <button type="button" class="button quiet" onClick={() => session.cancelSignIn()}>
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}

function Pairing({ session, code, raw, expiresAt }: { session: Session; code: string; raw: string; expiresAt: number }) {
  const [t, setT] = useState(Date.now());
  useEffect(() => {
    const timer = setInterval(() => setT(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  const left = Math.max(0, expiresAt - t);
  const cliCommand = `killjoy pair accept ${raw} ${RECOMMENDED}`;
  return (
    <div class="full-state">
      <div>
        <h1>Pair with a device</h1>
        <p>Open Killjoy on your phone or computer, go to Devices, and enter this code:</p>
        <div class="row" style={{ alignItems: 'center', gap: '12px', marginTop: '12px' }}>
          <p class="pairing-code" style={{ margin: 0 }} aria-label={`Pairing code ${code.split('').join(' ')}`}>
            {code}
          </p>
          <CopyButton text={code} label="Copy code" />
        </div>
        <p class="small muted" style={{ marginTop: '10px' }}>
          Works once and expires in {durationWords(Math.ceil(left / 60_000) * 60_000)}. You’ll choose what this browser
          can access on your device before it connects.
        </p>
        <details style={{ marginTop: '16px' }}>
          <summary class="small muted">Using the command line instead</summary>
          <p class="small muted" style={{ marginTop: '8px' }}>
            On a computer with the Killjoy CLI, run this for recommended 30-day access (view screen time and rules, add
            blocks with up to a 1-day removal delay, and start removing rules):
          </p>
          <pre class="command wrap">{cliCommand}</pre>
          <div class="row" style={{ marginTop: '8px' }}>
            <CopyButton text={cliCommand} label="Copy command" />
          </div>
        </details>
        <p class="loading" role="status" style={{ marginTop: '16px' }}>
          Waiting for your device to approve…
        </p>
        <div class="row" style={{ marginTop: '12px' }}>
          <button type="button" class="button quiet" onClick={() => void session.cancelPairing()}>
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}

function Ended({ session, title, text, retry }: { session: Session; title: string; text: string; retry?: boolean }) {
  return (
    <div class="full-state">
      <div>
        <h1>{title}</h1>
        <p>{text}</p>
        <div class="row" style={{ marginTop: '16px' }}>
          {retry && (
            <button type="button" class="button primary" onClick={() => location.reload()}>
              Try again
            </button>
          )}
          <button
            type="button"
            class={`button ${retry ? 'quiet' : 'primary'}`}
            onClick={() => void session.forget().then(() => location.reload())}
          >
            {retry ? 'Disconnect this browser' : 'Reconnect'}
          </button>
        </div>
      </div>
    </div>
  );
}

/** What this browser can and can't do, in plain words. */
function RightsList({ r, names }: { r: Rights; names: Record<string, string> }) {
  const can: string[] = [];
  const cant: string[] = [];
  (r.readRules ? can : cant).push('See your rules and what’s active');
  if (r.detail.length > 0) can.push(`See screen time from ${list(r.detail.map((d) => names[d] ?? 'a device'))}`);
  else cant.push('See screen time from your devices');
  (r.readState ? can : cant).push('See when your devices last synced');
  if (r.addBlock) {
    can.push(
      r.addBlock.maxRetireMs === null
        ? 'Add blocks'
        : `Add blocks with up to a ${durationWords(r.addBlock.maxRetireMs)} removal delay`,
    );
  } else cant.push('Add blocks');
  (r.addAllow ? can : cant).push('Add allow rules');
  (r.retire ? can : cant).push('Start removing rules (they still wait out their delay)');
  if (r.mapAdd) {
    can.push(
      r.addBlock?.maxRetireMs == null
        ? 'Add apps and websites to categories'
        : `Add apps and websites to categories (for blocks with up to a ${durationWords(r.addBlock.maxRetireMs)} delay)`,
    );
  } else cant.push('Add apps and websites to categories');
  (r.mapRemove ? can : cant).push('Remove apps and websites from categories');
  if (!r.appendRules && (r.addBlock || r.addAllow || r.retire)) cant.push('Change rules directly');
  if (r.propose) can.push('Send requests to your devices for anything else');
  (r.readOthers ? can : cant).push('See requests from other apps and agents');
  cant.push('Approve or decline requests (only your devices can)');
  cant.push('Add or remove devices, apps, or agents');
  return (
    <div class="cols">
      <div>
        <h3 class="small muted">Can do</h3>
        <ul class="bullets">
          {can.map((m) => (
            <li key={m}>{m}</li>
          ))}
        </ul>
      </div>
      <div>
        <h3 class="small muted">Can’t do</h3>
        <ul class="bullets">
          {cant.map((m) => (
            <li key={m}>{m}</li>
          ))}
        </ul>
      </div>
    </div>
  );
}

function ThisBrowser({ session }: { session: Session }) {
  const r = rights.value;
  const [forgetting, setForgetting] = useState(false);
  const [busy, setBusy] = useState(false);
  const access = session.access();
  const records = session.client.accountRecords();
  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>This browser</h1>
          <p>Permissions, connection status, and account data stored in this browser.</p>
        </div>
      </header>
      <section class="section" aria-labelledby="may">
        <div class="section-head">
          <h2 id="may">Permissions</h2>
        </div>
        {r && <RightsList r={r} names={Object.fromEntries((devices.value ?? []).map((d) => [d.id, d.name]))} />}
        <p class="help" style={{ marginTop: '12px' }}>
          For anything this browser can’t do directly, Killjoy offers to send a request to your devices instead. To give
          this browser different permissions, pair it again from one of your devices.
        </p>
      </section>
      <section class="section" aria-labelledby="where">
        <div class="section-head">
          <h2 id="where">Connection</h2>
        </div>
        <dl class="kv">
          <dt>Name</dt>
          <dd>{access.name}</dd>
          <dt>Status</dt>
          <dd>
            {online.value ? 'Connected' : 'Offline'}
            {lastHeard.value !== null && !online.value && ` · last synced ${relative(lastHeard.value, now.value)}`}
          </dd>
          <dt>Access expires</dt>
          <dd>
            {access.expiresAt === null
              ? 'Never'
              : when(access.expiresAt, Intl.DateTimeFormat().resolvedOptions().timeZone, now.value)}
          </dd>
          <dt>Sync</dt>
          <dd>
            Shows activity after your devices sync. Time you’re currently spending on a device appears once you switch
            apps or after an hour.
          </dd>
        </dl>
        {access.problems.length > 0 && (
          <ul class="issues" style={{ marginTop: '12px' }}>
            {access.problems.map((p) => (
              <li key={p}>{p}</li>
            ))}
          </ul>
        )}
        <details style={{ marginTop: '16px' }}>
          <summary class="small muted">Technical details</summary>
          <dl class="kv small" style={{ marginTop: '10px' }}>
            <dt>Client ID</dt>
            <dd class="mono">{access.client}</dd>
            <dt>Sync server</dt>
            <dd>
              <code>{records.relay}</code>
            </dd>
            <dt>Version</dt>
            <dd>
              Killjoy {version} · commit <span class="mono">{commit.slice(0, 12)}</span> · build{' '}
              <span class="mono">{buildHash()}</span>
            </dd>
          </dl>
          {r?.describe && (
            <pre class="command wrap" style={{ marginTop: '10px' }}>
              {r.describe}
            </pre>
          )}
        </details>
      </section>
      <section class="section" aria-labelledby="forget">
        <div class="section-head">
          <h2 id="forget">Disconnect this browser</h2>
        </div>
        <p>
          Clears your account data and keys from this browser. To also revoke its access immediately, remove “
          {access.name}” under Devices on your phone or computer.
        </p>
        <div class="row" style={{ marginTop: '12px' }}>
          <button type="button" class="button" onClick={() => setForgetting(true)}>
            Disconnect this browser…
          </button>
        </div>
      </section>
      <Confirm
        open={forgetting}
        title="Disconnect this browser?"
        confirm="Disconnect"
        danger
        busy={busy}
        error={null}
        onConfirm={() => {
          setBusy(true);
          void session.forget().then(() => {
            location.hash = '';
            location.reload();
          });
        }}
        onClose={() => setForgetting(false)}
      >
        <p>This browser will stop showing your account. To reconnect later, sign in or pair from a device again.</p>
        <p class="muted small">
          To revoke access on your account right away, remove “{access.name}” under Devices on one of your devices (or
          run <code>killjoy device revoke {access.client}</code>).
        </p>
      </Confirm>
    </div>
  );
}

function Foot() {
  const live = online.value;
  return (
    <div class="foot" aria-live="polite">
      <div>
        <span class={`dot ${live ? 'live' : 'down'}`} aria-hidden="true" />
        {live ? 'Connected' : 'Offline'}
      </div>
    </div>
  );
}

/**
 * Shown when the relay lists the account's grants in an order that
 * contradicts what this browser saw on an earlier visit (docs/web-app.md,
 * "Security"). The core kept what it saw first.
 */
function GrantOrderNotice() {
  const disputes = grantOrderDisputes.value;
  if (disputes.length === 0) return null;
  const names = Object.fromEntries((devices.value ?? []).map((d) => [d.id, d.name]));
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  return (
    <div class="banner" role="alert" data-testid="grant-order-notice">
      <strong>Your sync server’s history doesn’t match what this browser saw before.</strong> It now reports different
      join dates for some devices or apps, which shouldn’t happen. This browser kept its earlier record and ignored the
      change, so your rules are still counted the same way. Your server may have a bug or someone may be tampering with
      it — your devices check for this too.
      <details style={{ marginTop: '6px' }}>
        <summary class="small">What changed</summary>
        <ul class="bullets small">
          {disputes.map((d) => (
            <li key={`${d.kind}:${d.client}:${d.listed_at}`}>
              {names[d.client] ?? <span class="mono">{d.client}</span>}:{' '}
              {d.kind === 'earlier_version2'
                ? `listed as added ${when(d.listed_at, zone, now.value)}, earlier than this browser’s recorded cut-off of ${when(d.cut_off, zone, now.value)}`
                : `listed under an older access format after ${when(d.cut_off, zone, now.value)}, so it was ignored`}
            </li>
          ))}
        </ul>
      </details>
    </div>
  );
}

const WEB_APP_SCREENS: [string, string][] = [
  ['today', 'Today'],
  ['history', 'History'],
  ['rules', 'Rules'],
  ['proposals', 'Inbox'],
  ['categories', 'Categories'],
  ['devices', 'Devices'],
  ['activity', 'Activity'],
  ['browser', 'This browser'],
];

function shell(session: Session): Shell {
  return {
    notice: () => <GrantOrderNotice />,
    screens: WEB_APP_SCREENS,
    replaceScreens: true,
    screen: (name) => (name === 'browser' ? <ThisBrowser session={session} /> : null),
    foot: () => <Foot />,
    offline: {
      title: 'Can’t reach Killjoy',
      body: 'This page can’t connect right now. It will reconnect automatically once you’re back online.',
      banner: (
        <>
          <strong>Offline.</strong> What you see may be out of date, and changes can’t be made right now. This page
          reconnects automatically.
        </>
      ),
    },
  };
}
