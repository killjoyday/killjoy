import { useEffect, useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { Capabilities, ClientKind, DeviceInfo, PairingPreview, PairingState, StreamClass } from '../api/types';
import { clockNeedsAdvice, clockWords } from '../lib/clock';
import { clock, count, date, list, relative } from '../lib/format';
import {
  defaultDraft,
  describeGrant,
  draftToSpec,
  type ExpiryPreset,
  type GrantDraft,
  hasRuleRights,
  inactiveReason,
  matchingPreset,
  normalizeGrantSpec,
  presetsFor,
  STREAM_CLASS_ORDER,
  validateGrantDraft,
} from '../lib/grants';
import { api, connection, currentNow, devices, devicesError, now, refreshDevices, refreshStatus, status, webApp, zone } from '../state/store';
import { href } from '../lib/route';
import { Confirm, DurationInput, Empty, Field, Loading, Segmented } from '../ui/common';

const KIND_NAMES: Record<ClientKind, string> = { device: 'Device', app: 'App', agent: 'Agent' };
const KIND_GROUPS: Record<ClientKind, string> = { device: 'Devices', app: 'Apps', agent: 'Agents' };

const READ_CLASS_OPTIONS: [StreamClass, string, string][] = [
  ['summary', 'Daily totals', 'Totals per category and service'],
  ['rules', 'Rules and mappings', 'Active rules, limits and categories'],
  ['detail', 'Detailed usage', 'Individual apps, websites, opens and notifications'],
  ['state', 'Device status', 'Heartbeats, device capabilities and approvals'],
  ['ext', 'App and agent events', 'Events and proposals sent by connected apps and agents'],
];

const EXPIRY_OPTIONS: [ExpiryPreset, string][] = [
  ['never', 'Never'],
  ['24h', '24 hours'],
  ['7d', '7 days'],
  ['30d', '30 days'],
  ['90d', '90 days'],
  ['custom', 'Custom'],
];

/** A heartbeat older than this reads as "quiet". Devices send one every few minutes. */
const QUIET_MS = 15 * 60_000;

const PLATFORM_NAMES: Record<string, string> = {
  linux: 'Linux',
  android: 'Android',
  windows: 'Windows',
  macos: 'macOS',
  ios: 'iOS',
  browser: 'Browser',
  extension: 'Browser extension',
  web: 'Web browser',
};

const OBSERVE_NAMES: Record<string, string> = {
  foreground: 'active apps',
  presence: 'active/idle',
  session: 'opens',
  notification: 'notifications',
  audio: 'audio',
  video: 'video',
  floating: 'mini viewers',
  context: 'context',
  location: 'location',
};

const ENFORCE_NAMES: Record<string, string> = {
  inform: 'show notices',
  wait: 'add waits',
  intent: 'ask intent',
  task: 'require tasks',
  grayscale: 'grayscale',
  slow_network: 'slow network',
  hide_section: 'hide sections',
  hold_notifications: 'hold notifications',
  block: 'block',
  lock_out: 'lock device',
  screen_off: 'turn screen off',
};

function capabilityText(c: Capabilities): string {
  const parts = [PLATFORM_NAMES[c.platform] ?? c.platform];
  if (c.observe.length) parts.push(`tracks ${list(c.observe.map((o) => OBSERVE_NAMES[o] ?? o.replace(/_/g, ' ')))}`);
  parts.push(
    c.enforce.length
      ? `can ${list(c.enforce.map((e) => ENFORCE_NAMES[e] ?? e.replace(/_/g, ' ')), 'and')}`
      : 'view-only',
  );
  return parts.join(' · ');
}

function message(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
}

export function Devices() {
  const s = status.value;
  // The web app is not a device: it can't add or remove anything here.
  const web = webApp.value;
  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>Devices</h1>
          <p>
            {web ? (
              <>
                Every device, app, and agent connected to your account. Adding or removing them happens on one of your
                devices for security. See what this browser can do under <a href={href('browser')}>This browser</a>.
              </>
            ) : (
              'This device, your account, and every connected device, app, or agent.'
            )}
          </p>
        </div>
      </header>
      {!s ? (
        <Loading what="Loading this device" />
      ) : web ? (
        <DeviceList />
      ) : (
        <>
          <ThisDevice />
          {s.account ? (
            s.account.revoked ? (
              <>
                <Rejoin relay={s.account.relay} deviceName={s.device_name} />
                <DeviceList readOnly />
              </>
            ) : (
              <>
                <AdmitClient />
                <InvitePerson />
                <DeviceList />
              </>
            )
          ) : (
            <Setup />
          )}
        </>
      )}
    </div>
  );
}

function ThisDevice() {
  const s = status.value!;
  return (
    <section class="section" aria-labelledby="this-device">
      <div class="section-head">
        <h2 id="this-device">This device</h2>
      </div>
      <dl class="kv">
        <dt>Name</dt>
        <dd>{s.device_name}</dd>
        <dt>Can do</dt>
        <dd>{capabilityText(s.capabilities)}</dd>
        <dt>Account</dt>
        <dd>
          {s.account ? (
            s.account.revoked ? (
              <>
                <strong>Removed from the account</strong> on <code>{s.account.relay}</code>
                {s.account.last_heard && `, last heard ${relative(s.account.last_heard, now.value)}`}. Existing rules
                still apply here, but nothing syncs until this device rejoins.
              </>
            ) : (
              <>
                {s.account.connected ? 'Synced through ' : 'Can’t reach '}
                <code>{s.account.relay}</code>
                {s.account.last_heard && !s.account.connected && `, last heard ${relative(s.account.last_heard, now.value)}`}
              </>
            )
          ) : (
            'None. This device runs on its own: its rules apply here only.'
          )}
        </dd>
        {s.outbox > 0 && (
          <>
            <dt>Waiting to send</dt>
            <dd class="num">
              {count(s.outbox)} {s.outbox === 1 ? 'event' : 'events'}, sent when the relay is reachable
            </dd>
          </>
        )}
        {s.rejected > 0 && (
          <>
            <dt>Refused by relay</dt>
            <dd class="warn num">
              {count(s.rejected)} {s.rejected === 1 ? 'event' : 'events'} refused by the relay since this service
              started
            </dd>
          </>
        )}
        {s.dropped > 0 && (
          <>
            <dt>Dropped incoming</dt>
            <dd class="muted num">
              {count(s.dropped)} incoming {s.dropped === 1 ? 'event' : 'events'} failed checks and{' '}
              {s.dropped === 1 ? 'was' : 'were'} ignored
            </dd>
          </>
        )}
        {s.relay_error && (
          <>
            <dt>Relay error</dt>
            <dd class="warn">{s.relay_error}</dd>
          </>
        )}
        <dt>Clock</dt>
        <dd>
          {clockWords(s)}
          {s.zone ? `. Time zone ${s.zone.replace(/_/g, ' ')}` : ''}
          {clockNeedsAdvice(s) && (
            <p class="muted measure">
              Killjoy counts only the time this device is on, so after it has been off its clock runs behind, and
              schedules and the daily reset come late. To keep it right, ask a relay the time below (nothing else is
              sent), or set up an account.
            </p>
          )}
        </dd>
        {!s.account && (
          <>
            <dt>Keep time</dt>
            <dd>
              <TimeRelay />
            </dd>
          </>
        )}
        <dt>Places</dt>
        <dd>
          <a href={href('places')}>Manage saved places</a>
        </dd>
        <dt>Software</dt>
        <dd>
          Killjoy {s.version}, rule model {s.model_version}
        </dd>
      </dl>
    </section>
  );
}

/**
 * With no account, whether Killjoy asks a relay the time. Only the time is
 * asked; the relay learns nothing about this device but its address.
 */
function TimeRelay() {
  const c = status.value!.clock;
  const [relay, setRelay] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const set = async (address: string | null) => {
    setBusy(true);
    setError(null);
    try {
      await api.setTimeRelay({ relay: address });
      setRelay('');
      await refreshStatus();
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  if (c.time_relay) {
    return (
      <div class="stack">
        <span>
          Asks <code>{c.time_relay}</code> the time
          {c.measured_at ? `, last answered ${relative(c.measured_at, now.value)}` : ', no answer yet'}.
        </span>
        <div>
          <button type="button" class="button" disabled={busy} onClick={() => set(null)}>
            Stop asking
          </button>
        </div>
        {error && <p class="danger-text">{error}</p>}
      </div>
    );
  }
  return (
    <form
      class="stack measure"
      onSubmit={(e) => {
        e.preventDefault();
        if (relay.trim()) void set(relay.trim());
      }}
    >
      <span class="muted">
        Off. A relay can tell Killjoy the time, so time this device is off isn’t lost. Only the time is asked; the relay
        sees nothing else.
      </span>
      <Field label="Relay address">
        <input type="url" required placeholder="https://relay.example" value={relay} onInput={(e) => setRelay(e.currentTarget.value)} />
      </Field>
      <div>
        <button type="submit" class="button" disabled={busy || !relay.trim() || connection.value === 'offline'}>
          Ask this relay the time
        </button>
      </div>
      {error && <p class="danger-text">{error}</p>}
    </form>
  );
}

// ---------------------------------------------------------------- setup

function Setup() {
  const [mode, setMode] = useState<'create' | 'join'>('join');
  return (
    <section class="section" aria-labelledby="setup">
      <div class="section-head">
        <h2 id="setup">Join or start an account</h2>
      </div>
      <p class="muted measure">
        An account links your devices, so a rule made on one applies on all of them and time adds up across them. If
        you already use Killjoy on another device, join that account. Otherwise start one here.
      </p>
      <div class="row" role="group" aria-label="Choose" style={{ margin: '16px 0' }}>
        <button type="button" class={`button ${mode === 'join' ? 'primary' : ''}`} aria-pressed={mode === 'join'} onClick={() => setMode('join')}>
          Join an account
        </button>
        <button type="button" class={`button ${mode === 'create' ? 'primary' : ''}`} aria-pressed={mode === 'create'} onClick={() => setMode('create')}>
          Start a new account
        </button>
      </div>
      {mode === 'join' ? <Join /> : <Create />}
    </section>
  );
}

function Create() {
  const s = status.value!;
  const [relay, setRelay] = useState('');
  const [token, setToken] = useState('');
  const [name, setName] = useState(s.device_name);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ready = relay.trim() && token.trim() && name.trim();

  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.createAccount({ relay: relay.trim(), signup_token: token.trim(), device_name: name.trim() });
      setConfirm(false);
      await Promise.all([refreshStatus(), refreshDevices()]);
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      class="stack measure"
      onSubmit={(e) => {
        e.preventDefault();
        if (ready) setConfirm(true);
      }}
    >
      <Field label="Relay address" help="The server that passes encrypted events between your devices. It can’t read them.">
        <input type="url" required placeholder="https://relay.example" value={relay} onInput={(e) => setRelay(e.currentTarget.value)} />
      </Field>
      <Field label="Signup token" help="Given by whoever runs the relay.">
        <input type="text" required autocomplete="off" spellcheck={false} value={token} onInput={(e) => setToken(e.currentTarget.value)} />
      </Field>
      <Field label="Name for this device">
        <input type="text" required value={name} onInput={(e) => setName(e.currentTarget.value)} />
      </Field>
      <div>
        <button type="submit" class="button primary" disabled={!ready || connection.value === 'offline'}>
          Start the account…
        </button>
      </div>
      <Confirm open={confirm} title="Start a new account?" confirm="Start the account" busy={busy} error={error} onConfirm={create} onClose={() => setConfirm(false)}>
        <p>
          This makes a new account on <code>{relay.trim()}</code> with <strong style={{ fontWeight: 600 }}>{name.trim()}</strong> as its first device.
          Rules already on this device move into the account and start applying to every device that joins.
        </p>
        <p>A device belongs to one account. Leaving it later means resetting this device.</p>
      </Confirm>
    </form>
  );
}

function Rejoin({ relay, deviceName }: { relay: string; deviceName: string }) {
  return (
    <section class="section" aria-labelledby="rejoin-account">
      <div class="section-head">
        <h2 id="rejoin-account">Rejoin the account</h2>
      </div>
      <div class="stack measure" style={{ marginBottom: '16px' }}>
        <p class="muted">
          This device was removed from the account. Rules already on it still apply, and it can’t sync, admit other
          clients or remove them until it rejoins.
        </p>
        <p class="muted">
          Start a new pairing below and enter the code on another device in your account. You can also rejoin from a
          terminal:
        </p>
        <pre class="command">{`killjoy pair start --relay ${relay} --device-name ${deviceName}`}</pre>
      </div>
      <Join initialRelay={relay} rejoin />
    </section>
  );
}

function Join({ initialRelay = '', rejoin = false }: { initialRelay?: string; rejoin?: boolean }) {
  const s = status.value!;
  const [relay, setRelay] = useState(initialRelay);
  const [name, setName] = useState(s.device_name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pairing, setPairing] = useState<PairingState | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  // Ask the service once on arrival: a pairing may already be waiting.
  useEffect(() => {
    api.pairing().then(setPairing, () => setPairing(null));
  }, []);

  // While a code is waiting, ask each second. This stops as soon as the
  // pairing finishes, fails or expires, or the page is left.
  const waiting = pairing?.state === 'waiting';
  useEffect(() => {
    if (!waiting) return;
    const timer = setInterval(() => {
      api.pairing().then(
        (p) => {
          setPairing(p);
          if (p.state === 'done') void Promise.all([refreshStatus(), refreshDevices()]);
        },
        (e) => {
          if (e instanceof ApiError && e.kind === 'not_found') setPairing({ state: 'failed', reason: 'the code expired' });
        },
      );
    }, 1000);
    return () => clearInterval(timer);
  }, [waiting]);

  const start = async () => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const started = await api.startPairing({ relay: relay.trim(), device_name: name.trim() });
      setPairing({ state: 'waiting', ...started });
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  // Stops the waiting pairing, say one started against the wrong relay, so
  // another can start.
  const cancel = async () => {
    setBusy(true);
    setError(null);
    try {
      const cancelled = await api.cancelPairing();
      setPairing(null);
      setNotice(
        cancelled.withdrawn
          ? `Cancelled pairing ${cancelled.code}.`
          : `Cancelled pairing ${cancelled.code}. The relay couldn’t be reached, so a device there could still accept the code until it expires, but this device won’t join.`,
      );
    } catch (e) {
      if (e instanceof ApiError && e.kind === 'not_found') setPairing(null);
      else setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  if (pairing?.state === 'waiting') {
    const expired = pairing.expires_at <= now.value;
    return (
      <div class="pairing measure" aria-live="polite">
        <p class="muted">On a device already in your account, open its dashboard, go to Devices, and enter:</p>
        <p class="pairing-code" aria-label={`Pairing code ${pairing.code.split('').join(' ')}`}>
          {pairing.code}
        </p>
        <p class="muted">
          {expired ? 'This code has expired.' : `Waiting. The code works until ${clock(pairing.expires_at, zone.value)} (${relative(pairing.expires_at, now.value)}).`} Or run{' '}
          <code>killjoy pair accept {pairing.code}</code> there.
        </p>
        {error && (
          <p class="error-text" role="alert">
            {error}
          </p>
        )}
        {expired ? (
          <button type="button" class="button" onClick={() => setPairing(null)}>
            Get a new code
          </button>
        ) : (
          <button type="button" class="button" disabled={busy} onClick={() => void cancel()}>
            {busy ? 'Cancelling…' : 'Cancel pairing'}
          </button>
        )}
      </div>
    );
  }

  return (
    <form
      class="stack measure"
      onSubmit={(e) => {
        e.preventDefault();
        void start();
      }}
    >
      {pairing?.state === 'failed' && (
        <p class="error-text" role="alert">
          Pairing didn’t finish: {pairing.reason}. Try again with a new code.
        </p>
      )}
      {notice && (
        <p class="muted" role="status">
          {notice}
        </p>
      )}
      {!rejoin && <p class="muted">This shows a code. Enter it on a device already in the account to let this one in.</p>}
      <Field
        label="Relay address"
        help={rejoin ? 'The relay this device belonged to.' : 'The same relay your other devices use. Its Devices screen shows it.'}
      >
        <input type="url" required placeholder="https://relay.example" value={relay} onInput={(e) => setRelay(e.currentTarget.value)} />
      </Field>
      <Field label="Name for this device">
        <input type="text" required value={name} onInput={(e) => setName(e.currentTarget.value)} />
      </Field>
      {error && (
        <p class="error-text" role="alert">
          {error}
        </p>
      )}
      <div>
        <button type="submit" class="button primary" disabled={busy || !relay.trim() || !name.trim() || connection.value === 'offline'}>
          {busy ? 'Asking the relay…' : 'Show a pairing code'}
        </button>
      </div>
    </form>
  );
}

function InvitePerson() {
  const [invite, setInvite] = useState<{ code: string; expires_at: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [admitted, setAdmitted] = useState<string | null>(null);
  const offline = connection.value === 'offline';

  const startInvite = async () => {
    setBusy(true);
    setError(null);
    setAdmitted(null);
    try {
      const started = await api.invitePerson();
      setInvite(started);
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const admit = async () => {
    if (!invite) return;
    setBusy(true);
    setError(null);
    try {
      const done = await api.admitPerson({ code: invite.code });
      setAdmitted(`${done.name || 'Their device'} is now on your account as a new person’s device.`);
      setInvite(null);
      await refreshDevices();
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section class="section" aria-labelledby="add-person">
      <div class="section-head">
        <h2 id="add-person">Add a person</h2>
      </div>
      <p class="muted measure">
        Add someone else (such as a partner or child) to this account with their own rules and usage. Share the
        invitation code with them, then admit their device here.
      </p>
      {admitted && (
        <p class="small" role="status" style={{ marginTop: '10px' }}>
          {admitted}
        </p>
      )}
      {error && (
        <p class="error-text" role="alert" style={{ marginTop: '10px' }}>
          {error}
        </p>
      )}
      {!invite ? (
        <div class="row" style={{ marginTop: '12px' }}>
          <button type="button" class="button" disabled={busy || offline} onClick={() => void startInvite()}>
            {busy ? 'Creating code…' : 'Get invitation code'}
          </button>
        </div>
      ) : (
        <div class="pairing measure" style={{ marginTop: '12px' }} aria-live="polite">
          <p class="small muted">
            Have them choose “Join as a new person” (or run <code>killjoy pair join</code>) and enter this code:
          </p>
          <p class="pairing-code" aria-label={`Invitation code ${invite.code.split('').join(' ')}`}>
            {invite.code}
          </p>
          <p class="small muted">
            {invite.expires_at <= now.value
              ? 'Code expired.'
              : `Expires at ${clock(invite.expires_at, zone.value)} (${relative(invite.expires_at, now.value)}).`}
          </p>
          <div class="row" style={{ marginTop: '12px' }}>
            {invite.expires_at > now.value ? (
              <>
                <button type="button" class="button primary" disabled={busy || offline} onClick={() => void admit()}>
                  {busy ? 'Admitting…' : 'Admit person'}
                </button>
                <button type="button" class="button quiet soft" disabled={busy} onClick={() => setInvite(null)}>
                  Cancel
                </button>
              </>
            ) : (
              <button type="button" class="button" disabled={busy || offline} onClick={() => void startInvite()}>
                Get new code
              </button>
            )}
          </div>
        </div>
      )}
    </section>
  );
}

// ----------------------------------------------------- admit a new client

function AdmitClient() {
  const [code, setCode] = useState('');
  const [inspectedCode, setInspectedCode] = useState('');
  const [preview, setPreview] = useState<PairingPreview | null>(null);
  const [draft, setDraft] = useState<GrantDraft>(() => defaultDraft('agent'));
  const [showDetails, setShowDetails] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [added, setAdded] = useState<string | null>(null);
  const clean = code.trim().toUpperCase();
  const offline = connection.value === 'offline';

  const inspect = async () => {
    if (!clean) return;
    setBusy(true);
    setError(null);
    setAdded(null);
    try {
      const found = await api.inspectPairing({ code: clean });
      setPreview(found);
      setInspectedCode(clean);
      if (found.kind !== 'device') {
        setDraft(defaultDraft(found.kind));
        setShowDetails(false);
      }
    } catch (e) {
      setError(
        e instanceof ApiError && e.kind === 'not_found'
          ? 'No device, app or agent is waiting with that code. Check it, or ask for a new one.'
          : message(e),
      );
    } finally {
      setBusy(false);
    }
  };

  const reset = () => {
    setPreview(null);
    setInspectedCode('');
    setError(null);
  };

  const t = status.value?.now ?? now.value;
  const tz = zone.value;
  const limitedKind = preview && preview.kind !== 'device' ? preview.kind : null;
  const draftError = limitedKind ? validateGrantDraft(draft) : null;
  const spec = limitedKind ? draftToSpec(draft, t) : undefined;
  const previewStatement =
    preview &&
    (preview.kind === 'device'
      ? 'Full device access. It gets the account’s keys, so it can read and add to everything, add and remove rules, and admit other clients. Does not expire.'
      : describeGrant(preview.kind, normalizeGrantSpec(spec!), tz, t, true));

  const admit = async () => {
    if (!preview || draftError) return;
    setBusy(true);
    setError(null);
    try {
      const nowMs = status.value?.now ?? currentNow();
      const body =
        preview.kind === 'device'
          ? { code: inspectedCode, kind: 'device' as const }
          : { code: inspectedCode, kind: preview.kind, grant: draftToSpec(draft, nowMs) };
      const done = await api.acceptPairing(body);
      const kind = done.kind ?? preview.kind;
      const summary = done.grant ? ` ${describeGrant(kind, done.grant, tz, nowMs)}` : '';
      setAdded(`Admitted ${done.name} (${KIND_NAMES[kind].toLowerCase()}).${summary}`);
      setCode('');
      setPreview(null);
      setInspectedCode('');
      await refreshDevices();
    } catch (e) {
      setError(
        e instanceof ApiError && e.kind === 'not_found'
          ? 'That pairing code is no longer waiting. Ask for a new one and try again.'
          : message(e),
      );
    } finally {
      setBusy(false);
    }
  };

  const toggleRead = (cls: StreamClass) => {
    const has = draft.read.includes(cls);
    const next = has ? draft.read.filter((c) => c !== cls) : [...draft.read, cls];
    setDraft({ ...draft, read: STREAM_CLASS_ORDER.filter((c) => next.includes(c)) });
  };

  const activePreset = limitedKind ? matchingPreset(limitedKind, draft) : null;
  const rulesEnabled = hasRuleRights(draft);

  return (
    <section class="section" aria-labelledby="add-client">
      <div class="section-head">
        <h2 id="add-client">Connect a device, app or agent</h2>
      </div>
      {!preview ? (
        <>
          <p class="muted measure">
            Start pairing on the new device, app or agent to get a code, then enter it here to see who is asking and
            choose what it can access.
          </p>
          <form
            class="row"
            style={{ marginTop: '12px', alignItems: 'flex-end' }}
            onSubmit={(e) => {
              e.preventDefault();
              void inspect();
            }}
          >
            <Field label="Pairing code">
              <input
                type="text"
                class="mono"
                autocomplete="off"
                autocapitalize="characters"
                spellcheck={false}
                placeholder="WXYZ-2345"
                value={code}
                onInput={(e) => setCode(e.currentTarget.value)}
              />
            </Field>
            <button type="submit" class="button" disabled={!clean || busy || offline}>
              {busy ? 'Checking…' : 'Check code'}
            </button>
          </form>
          {error && (
            <p class="error-text" role="alert" style={{ marginTop: '8px' }}>
              {error}
            </p>
          )}
        </>
      ) : (
        <div class="admit-panel stack" aria-live="polite">
          <div class="spread">
            <div class="row" style={{ gap: '8px' }}>
              <h3>{preview.name}</h3>
              <span class="tag active">{KIND_NAMES[preview.kind].toLowerCase()}</span>
              <span class="faint mono small">{preview.client}</span>
            </div>
            <button type="button" class="button quiet small" onClick={reset} disabled={busy}>
              Use another code
            </button>
          </div>
          <p class="muted small measure">
            Code <code>{inspectedCode}</code>. Only go ahead if you can see this code on the{' '}
            {KIND_NAMES[preview.kind].toLowerCase()} you’re connecting right now.
          </p>

          {limitedKind && (
            <>
              <fieldset class="stack">
                <legend class="field-label">Choose access</legend>
                <div class="preset-list">
                  {presetsFor(limitedKind).map((p) => {
                    const checked = activePreset === p.id;
                    return (
                      <label key={p.id} class={`preset${checked ? ' chosen' : ''}`}>
                        <input
                          type="radio"
                          name="grant-preset"
                          checked={checked}
                          onChange={() => setDraft({ ...p.draft, read: [...p.draft.read] })}
                        />
                        <span>
                          <strong>{p.label}</strong>
                          <span class="muted small">{p.summary}</span>
                        </span>
                      </label>
                    );
                  })}
                  <label class={`preset${activePreset === 'custom' ? ' chosen' : ''}`}>
                    <input
                      type="radio"
                      name="grant-preset"
                      checked={activePreset === 'custom'}
                      onChange={() => setShowDetails(true)}
                    />
                    <span>
                      <strong>Custom</strong>
                      <span class="muted small">Pick individual data, rule rights and expiry below.</span>
                    </span>
                  </label>
                </div>
              </fieldset>

              <div>
                <button
                  type="button"
                  class="link-button small"
                  aria-expanded={showDetails}
                  onClick={() => setShowDetails(!showDetails)}
                >
                  {showDetails ? 'Hide access details' : 'Adjust access details…'}
                </button>
              </div>

              {showDetails && (
                <div class="admit-details stack">
                  <fieldset class="stack">
                    <legend class="field-label">Can read</legend>
                    {READ_CLASS_OPTIONS.map(([cls, label, help]) => (
                      <label key={cls} class="check check-block">
                        <input type="checkbox" checked={draft.read.includes(cls)} onChange={() => toggleRead(cls)} />
                        <span>
                          {label} <span class="faint small">— {help}</span>
                        </span>
                      </label>
                    ))}
                  </fieldset>

                  <fieldset class="stack">
                    <legend class="field-label">Can add</legend>
                    <label class="check check-block">
                      <input type="checkbox" checked disabled />
                      <span>
                        Its own events and proposals <span class="faint small">— always included for apps and agents</span>
                      </span>
                    </label>
                    <label class="check check-block">
                      <input
                        type="checkbox"
                        checked={rulesEnabled || draft.writeRules}
                        disabled={rulesEnabled}
                        onChange={(e) => setDraft({ ...draft, writeRules: e.currentTarget.checked })}
                      />
                      <span>
                        Rules stream{' '}
                        <span class="faint small">
                          — {rulesEnabled ? 'included automatically while any rule right is selected' : 'needed to send rule events'}
                        </span>
                      </span>
                    </label>
                  </fieldset>

                  <fieldset class="stack">
                    <legend class="field-label">Rule rights</legend>
                    <label class="check check-block">
                      <input
                        type="checkbox"
                        checked={draft.addBlock}
                        onChange={(e) => setDraft({ ...draft, addBlock: e.currentTarget.checked })}
                      />
                      <span>Add blocks</span>
                    </label>
                    {draft.addBlock && (
                      <div class="indent stack">
                        <Segmented
                          label="Block retirement delay cap"
                          value={draft.blockCapMode}
                          options={[
                            ['capped', 'Cap retirement delay'],
                            ['uncapped', 'No cap'],
                          ]}
                          onChange={(v) => setDraft({ ...draft, blockCapMode: v })}
                        />
                        {draft.blockCapMode === 'capped' && (
                          <Field
                            label="Longest retirement delay"
                            help="Blocks this client adds must be retirable within this delay (and can’t set a fixed end date or approver)."
                          >
                            <DurationInput
                              label="Longest retirement delay"
                              value={draft.blockCapMs}
                              onChange={(ms) => setDraft({ ...draft, blockCapMs: ms })}
                              units={['minutes', 'hours', 'days']}
                            />
                          </Field>
                        )}
                      </div>
                    )}
                    <label class="check check-block">
                      <input
                        type="checkbox"
                        checked={draft.addAllow}
                        onChange={(e) => setDraft({ ...draft, addAllow: e.currentTarget.checked })}
                      />
                      <span>
                        Add allows <span class="faint small">— usually left off; it can propose allows instead</span>
                      </span>
                    </label>
                    <label class="check check-block">
                      <input
                        type="checkbox"
                        checked={draft.retire}
                        onChange={(e) => setDraft({ ...draft, retire: e.currentTarget.checked })}
                      />
                      <span>
                        Start removing rules{' '}
                        <span class="faint small">— usually left off; normal retirement delays still apply</span>
                      </span>
                    </label>
                  </fieldset>

                  <div class="stack">
                    <Segmented
                      label="Access expires"
                      hideLabel={false}
                      value={draft.expiry}
                      options={EXPIRY_OPTIONS}
                      onChange={(v) => setDraft({ ...draft, expiry: v })}
                    />
                    {draft.expiry === 'custom' && (
                      <Field label="Expires after">
                        <DurationInput
                          label="Expires after"
                          value={draft.customExpiryMs}
                          min={1}
                          onChange={(ms) => setDraft({ ...draft, customExpiryMs: ms })}
                          units={['hours', 'days']}
                        />
                      </Field>
                    )}
                  </div>
                </div>
              )}
            </>
          )}

          <div class="statement measure">
            <h3>What {preview.name} will be allowed to do</h3>
            <p>{previewStatement}</p>
          </div>

          {(draftError || error) && (
            <p class="error-text" role="alert">
              {draftError ?? error}
            </p>
          )}

          <div class="row">
            <button type="button" class="button primary" disabled={busy || !!draftError || offline} onClick={() => void admit()}>
              {busy ? 'Admitting…' : `Admit ${KIND_NAMES[preview.kind].toLowerCase()}`}
            </button>
            <button type="button" class="button" disabled={busy} onClick={reset}>
              Cancel
            </button>
          </div>
        </div>
      )}
      {added && (
        <p role="status" style={{ marginTop: '10px' }} class="measure">
          {added}
        </p>
      )}
    </section>
  );
}

// ------------------------------------------------------------ device list

function DeviceList({ readOnly = false }: { readOnly?: boolean }) {
  const list_ = devices.value;
  const err = devicesError.value;
  const [revoking, setRevoking] = useState<DeviceInfo | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const revoke = async () => {
    if (!revoking) return;
    setBusy(true);
    setError(null);
    try {
      await api.revokeDevice(revoking.id);
    } catch (e) {
      // Already gone is what we wanted.
      if (!(e instanceof ApiError && e.kind === 'not_found')) {
        setError(message(e));
        setBusy(false);
        return;
      }
    }
    setBusy(false);
    setRevoking(null);
    await refreshDevices();
  };

  const groups: [ClientKind, DeviceInfo[]][] = list_
    ? (['device', 'app', 'agent'] as const)
        .map((k): [ClientKind, DeviceInfo[]] => [k, list_.filter((d) => d.kind === k)])
        .filter(([, ds]) => ds.length > 0)
    : [];

  return (
    <section class="section" aria-labelledby="device-list">
      <div class="section-head">
        <h2 id="device-list">Connected to this account</h2>
        <p>{readOnly ? 'Last known devices and apps before this device was removed' : 'What each device, app, or agent can access'}</p>
      </div>
      {err ? (
        <p class="error-text">Couldn’t load devices: {err}</p>
      ) : !list_ ? (
        <Loading what="Loading devices" />
      ) : list_.length === 0 ? (
        <Empty title="No devices connected yet" />
      ) : (
        <div>
          {groups.map(([kind, ds]) => (
            <div key={kind} class="client-group">
              <h3 class="label">{KIND_GROUPS[kind]}</h3>
              <ul class="list">
                {ds.map((d) => (
                  <ClientRow key={d.id} d={d} readOnly={readOnly} onRevoke={() => (setError(null), setRevoking(d))} />
                ))}
              </ul>
            </div>
          ))}
        </div>
      )}
      <Confirm
        open={revoking !== null}
        title={`Remove ${revoking?.name ?? ''}?`}
        confirm={revoking ? `Remove ${KIND_NAMES[revoking.kind].toLowerCase()}` : 'Remove it'}
        danger
        busy={busy}
        error={error}
        onConfirm={revoke}
        onClose={() => setRevoking(null)}
      >
        {revoking?.kind === 'device' ? (
          <>
            <p>
              {revoking.name} is cut off from the account. The relay stops accepting its events and stream keys are
              rotated so it can’t read anything new. What it sent before stays.
            </p>
            <p>
              Its usage stops counting toward your limits, so this can loosen rules. Do it for a device you’ve lost or
              no longer use. Adding it back means pairing again.
            </p>
          </>
        ) : revoking?.kind === 'agent' ? (
          <p>
            {revoking.name} is cut off from the account at once. It can’t add new events or blocks, and stream keys are
            rotated so it can’t read anything new. Rules it already added stay in force until you retire them.
          </p>
        ) : (
          <p>
            {revoking?.name} is cut off from the account at once. It can’t add new events, and stream keys are rotated
            so it can’t read anything new. Anything it already sent stays, including events that already lifted a rule.
          </p>
        )}
      </Confirm>
    </section>
  );
}

function ClientRow({ d, readOnly = false, onRevoke }: { d: DeviceInfo; readOnly?: boolean; onRevoke: () => void }) {
  const t = now.value;
  const tz = zone.value;
  const inactive = inactiveReason(d, t);
  const quiet = d.valid && d.kind === 'device' && !d.this_device && (!d.last_heartbeat || t - d.last_heartbeat > QUIET_MS);
  const accessText = d.grant
    ? describeGrant(d.kind, d.grant, tz, t)
    : d.kind === 'device'
      ? 'Device access.'
      : 'Access details not reported.';

  return (
    <li class={`client-row${inactive ? ' inactive' : ''}`}>
      <div class="title">
        <h4>{d.name}</h4>
        <span class="tag">{KIND_NAMES[d.kind].toLowerCase()}</span>
        {d.this_device && <span class="faint small">{webApp.value ? 'this browser' : 'this device'}</span>}
        {inactive && <span class="state-word quiet">{inactive === 'expired' ? 'Expired' : 'Removed'}</span>}
        {quiet && <span class="state-word warning">Quiet</span>}
      </div>
      <p class="access">{accessText}</p>
      {(d.kind === 'device' || d.last_heartbeat !== undefined) && (
        <p class="meta">
          {d.kind === 'device' && (
            <span>
              {d.this_device ? (
                'Active now'
              ) : d.last_heartbeat !== undefined ? (
                <>
                  Last synced{' '}
                  <time title={`${date(d.last_heartbeat, tz, t)} ${clock(d.last_heartbeat, tz)}`}>
                    {relative(d.last_heartbeat, t)}
                  </time>
                </>
              ) : (
                'Never synced'
              )}
            </span>
          )}
          {d.kind === 'device' && d.capabilities && ` · ${capabilityText(d.capabilities)}`}
          {d.kind === 'device' && !d.capabilities && ' · Capabilities unknown'}
          {d.kind !== 'device' && d.last_heartbeat !== undefined && (
            <>
              Last synced{' '}
              <time title={`${date(d.last_heartbeat, tz, t)} ${clock(d.last_heartbeat, tz)}`}>
                {relative(d.last_heartbeat, t)}
              </time>
            </>
          )}
        </p>
      )}
      {!readOnly && !webApp.value && !d.this_device && d.valid && (
        <div class="controls">
          <button
            type="button"
            class="button quiet small"
            disabled={connection.value === 'offline'}
            onClick={onRevoke}
            aria-label={`Remove ${d.name}`}
          >
            Remove…
          </button>
        </div>
      )}
    </li>
  );
}
