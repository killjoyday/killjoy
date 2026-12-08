// The web app around the dashboard's screens: joining the account, what this
// browser may do, and what happens when its access ends.

import { useEffect, useState } from 'preact/hooks';
import { App, type Shell } from '../app';
import { durationWords, list, relative, when } from '../lib/format';
import { type Rights, rights } from '../state/rights';
import { devices, now } from '../state/store';
import { Confirm } from '../ui/common';
import { accountsUrl, commit, relays, version } from 'virtual:killjoy-build';
import { grantOrderDisputes, lastHeard, online, phase, type Session } from '../account/session';

/** What we suggest a device grants this browser; see docs/web-app.md. */
export const RECOMMENDED = '--kind app --read summary,rules,state,detail --rule-cap add-block:24h,retire --expires 30d';

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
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
          Opening…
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
      return <Ended session={session} title="This browser was removed from your account" text={p.message} />;
    case 'failed':
      return <Ended session={session} title="Something went wrong" text={p.message} retry />;
    case 'joined':
      if (!p.ready) {
        return (
          <div class="full-state">
            <p class="loading" role="status">
              Reading your account…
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
          // Blocked popups still leave the clickable URL on the next screen.
        }
      }
    } catch (e) {
      setError(`Couldn’t start sign-in: ${message(e)}`);
      setBusy(null);
    }
  };
  const start = async () => {
    setBusy('pair');
    setError(null);
    try {
      await session.startPairing(relay);
    } catch (e) {
      setError(`Couldn’t connect right now: ${message(e)}`);
      setBusy(null);
    }
  };
  return (
    <div class="full-state">
      <div>
        <h1>Killjoy in this browser</h1>
        <p>See your account’s screen time and rules here, decrypted in this browser.</p>
        <div class="row" style={{ marginTop: '16px' }}>
          <button type="button" class="button primary" disabled={busy !== null} onClick={() => void signIn(false)}>
            {busy === 'sign-in' ? 'Signing in…' : 'Sign in'}
          </button>
          <button type="button" class="button" disabled={busy !== null || !relay} onClick={() => void start()}>
            Get a pairing code
          </button>
        </div>
        <p class="small" style={{ marginTop: '10px' }}>
          <button
            type="button"
            class="link-button small"
            disabled={busy !== null}
            onClick={() => void signIn(true)}
          >
            {busy === 'other-device' ? 'Starting…' : 'Use another device to sign in'}
          </button>
        </p>
        <p class="small muted" style={{ marginTop: '14px' }}>
          Signing in keeps a copy of your account’s keys with Killjoy so new devices can join.
        </p>
        <details style={{ marginTop: '6px' }}>
          <summary class="small muted">How this works</summary>
          <p class="small muted" style={{ marginTop: '6px' }}>
            Keeping a copy of your keys lets new devices and this browser join by signing in. After signing in, you can
            lock your account with a passkey so Killjoy can’t read it, or pair this browser from a device instead.{' '}
            <a href="https://killjoy.day/privacy" target="_blank" rel="noopener noreferrer">
              Privacy
            </a>
          </p>
        </details>
        {relays.length > 1 && (
          <details style={{ marginTop: '12px' }}>
            <summary class="small muted">Advanced</summary>
            <label class="field-label" style={{ display: 'block', marginTop: '8px' }}>
              Server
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
        {error && (
          <p class="error-text" role="alert" style={{ marginTop: '12px' }}>
            {error}
          </p>
        )}
        <p class="small muted" style={{ marginTop: '24px' }}>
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
          Expires in {durationWords(Math.ceil(left / 60_000) * 60_000)}.
        </p>
        <p class="loading" role="status" style={{ marginTop: '16px' }}>
          Waiting for sign-in…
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
  return (
    <div class="full-state">
      <div>
        <h1>Let this browser in from a device</h1>
        <p>On one of your devices with Killjoy, run:</p>
        <pre class="command wrap">
          killjoy pair accept {raw} {RECOMMENDED}
        </pre>
        <p>
          The code is <span class="mono">{code}</span>. It works once, and for {durationWords(Math.ceil(left / 60_000) * 60_000)}{' '}
          more.
        </p>
        <p>With these settings, this browser may:</p>
        <ul class="bullets">
          <li>see your rules, what is in force, and time spent on the devices on your account now</li>
          <li>add blocks that can be retired within a day</li>
          <li>start retiring a rule, which still waits out the rule’s own delay</li>
          <li>ask a device for anything more, such as a stricter block or an allow</li>
        </ul>
        <p>
          It may not add allows, change categories, or add and remove devices. Its access ends after 30 days, and you
          can remove it from a device at any time. The device shows what it is about to grant before you confirm.
        </p>
        <p class="loading" role="status" style={{ marginTop: '16px' }}>
          Waiting for a device…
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
          <button type="button" class={`button ${retry ? 'quiet' : 'primary'}`} onClick={() => void session.forget().then(() => location.reload())}>
            Forget this browser and start again
          </button>
        </div>
      </div>
    </div>
  );
}

/** What a grant allows, in plain words: what this browser may and may not do. */
function RightsList({ r, names }: { r: Rights; names: Record<string, string> }) {
  const may: string[] = [];
  const not: string[] = [];
  (r.readRules ? may : not).push('see your rules and what is in force');
  if (r.detail.length > 0) may.push(`see time spent on ${list(r.detail.map((d) => names[d] ?? 'a device'))}`);
  else not.push('see time spent on your devices');
  (r.readState ? may : not).push('see when devices were last heard from');
  if (r.addBlock) {
    may.push(r.addBlock.maxRetireMs === null ? 'add blocks' : `add blocks that can be retired within ${durationWords(r.addBlock.maxRetireMs)}`);
  } else not.push('add blocks');
  (r.addAllow ? may : not).push('add allows');
  (r.retire ? may : not).push('start retiring a rule, which still waits out the rule’s own delay');
  if (r.mapAdd) {
    may.push(
      r.addBlock?.maxRetireMs == null
        ? 'add apps and sites to categories'
        : `add apps and sites to categories, which counts only for blocks that can be retired within ${durationWords(r.addBlock.maxRetireMs)}`,
    );
  } else not.push('add apps and sites to categories');
  (r.mapRemove ? may : not).push('take apps and sites out of categories');
  if (!r.appendRules && (r.addBlock || r.addAllow || r.retire)) not.push('send rule changes at all: its grant has no access to the rules stream');
  if (r.propose) may.push('ask a device for anything else, which the person then accepts or declines there');
  (r.readOthers ? may : not).push('see what other apps and agents ask for');
  not.push('accept or decline what apps and agents ask for: only a device can');
  not.push('add or remove devices, apps or agents');
  return (
    <div class="cols">
      <div>
        <h3 class="small muted">It may</h3>
        <ul class="bullets">
          {may.map((m) => (
            <li key={m}>{m}</li>
          ))}
        </ul>
      </div>
      <div>
        <h3 class="small muted">It may not</h3>
        <ul class="bullets">
          {not.map((m) => (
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
          <p>What this browser may see and do on your account, as a device granted it.</p>
        </div>
      </header>
      <section class="section" aria-labelledby="may">
        <div class="section-head">
          <h2 id="may">What it may do</h2>
        </div>
        {r && <RightsList r={r} names={Object.fromEntries((devices.value ?? []).map((d) => [d.id, d.name]))} />}
        <details style={{ marginTop: '8px' }}>
          <summary class="small muted">The grant as the device wrote it</summary>
          <pre class="command wrap">
            {r?.describe}
          </pre>
        </details>
        <p class="help" style={{ marginTop: '8px' }}>
          For more, a device can admit this browser again with a wider grant, or it can ask: where something is out of
          reach, the page offers to send the request to a device.
        </p>
      </section>
      <section class="section" aria-labelledby="where">
        <div class="section-head">
          <h2 id="where">Where it reads from</h2>
        </div>
        <dl class="kv">
          <dt>Name</dt>
          <dd>
            {access.name} <span class="mono small muted">{access.client}</span>
          </dd>
          <dt>Relay</dt>
          <dd>
            <code>{records.relay}</code>
            {online.value ? ', answering' : ', not answering'}
            {lastHeard.value !== null && !online.value && `, last heard ${relative(lastHeard.value, now.value)}`}
          </dd>
          <dt>Access ends</dt>
          <dd>{access.expiresAt === null ? 'Not by itself' : when(access.expiresAt, Intl.DateTimeFormat().resolvedOptions().timeZone, now.value)}</dd>
          <dt>Sees</dt>
          <dd>
            Only what devices have sent to the relay, in what its grant lets it read. Time on a device shows here once that device
            has synced.
          </dd>
          <dt>Software</dt>
          <dd>
            Killjoy {version}, commit <span class="mono">{commit.slice(0, 12)}</span>, build <span class="mono">{buildHash()}</span>
          </dd>
        </dl>
        {access.problems.length > 0 && (
          <ul class="issues" style={{ marginTop: '12px' }}>
            {access.problems.map((p) => (
              <li key={p}>{p}</li>
            ))}
          </ul>
        )}
      </section>
      <section class="section" aria-labelledby="forget">
        <div class="section-head">
          <h2 id="forget">Forget this browser</h2>
        </div>
        <p>
          Removes this browser’s key and everything it holds from this browser. Its access stays valid on the account
          until a device removes it, so remove “{access.name}” under Devices on one of your devices as well.
        </p>
        <div class="row" style={{ marginTop: '12px' }}>
          <button type="button" class="button" onClick={() => setForgetting(true)}>
            Forget this browser…
          </button>
        </div>
      </section>
      <Confirm
        open={forgetting}
        title="Forget this browser?"
        confirm="Forget it"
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
        <p>This browser stops showing your account, and joining again needs a new code from a device.</p>
        <p class="muted">
          Then, on a device: <code>killjoy device revoke {access.client}</code>, or remove “{access.name}” from its
          dashboard.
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
        {live ? 'Live' : 'Relay not answering'}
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
      <strong>The relay’s record of your account doesn’t match what this browser saw before.</strong> It now says some
      devices or apps were let in at different times from when it said so on an earlier visit. An honest relay never
      changes this. This browser kept what it saw first and ignored the change, so what you see here is counted as before.
      The relay may be faulty, or someone may be tampering with it; your devices check the same thing and record it.
      <details style={{ marginTop: '6px' }}>
        <summary class="small">What changed</summary>
        <ul class="bullets small">
          {disputes.map((d) => (
            <li key={`${d.kind}:${d.client}:${d.listed_at}`}>
              {names[d.client] ?? <span class="mono">{d.client}</span>}:{' '}
              {d.kind === 'earlier_version2'
                ? `listed as let in ${when(d.listed_at, zone, now.value)}, but this browser saw nothing let in this way before ${when(d.cut_off, zone, now.value)}`
                : `listed under the older kind of access after ${when(d.cut_off, zone, now.value)}, which doesn’t happen; it isn’t counted`}
            </li>
          ))}
        </ul>
      </details>
    </div>
  );
}

function shell(session: Session): Shell {
  return {
    notice: () => <GrantOrderNotice />,
    screens: [['browser', 'This browser']],
    screen: (name) => (name === 'browser' ? <ThisBrowser session={session} /> : null),
    foot: () => <Foot />,
    offline: {
      title: 'The relay isn’t answering',
      body: 'This page reads your account through the relay, and it isn’t answering. The page reconnects by itself.',
      banner: (
        <>
          <strong>The relay isn’t answering.</strong> What you see may be out of date, and changes can’t be made. The
          page reconnects by itself.
        </>
      ),
    },
  };
}
