import { useEffect, useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { Capabilities, DeviceInfo, PairingState } from '../api/types';
import { clock, date, durationWords, list, relative } from '../lib/format';
import { api, connection, devices, devicesError, now, refreshDevices, refreshStatus, status, webApp, zone } from '../state/store';
import { href } from '../lib/route';
import { Confirm, Empty, Field, Loading } from '../ui/common';

const KIND_NAMES = { device: 'Device', app: 'App', agent: 'Agent' } as const;

/** A heartbeat older than this reads as "quiet". Devices send one every few minutes. */
const QUIET_MS = 15 * 60_000;

function capabilityText(c: Capabilities): string {
  const parts = [c.platform];
  if (c.observe.length) parts.push(`sees ${list(c.observe.map((o) => o.replace(/_/g, ' ')))}`);
  parts.push(c.enforce.length ? `can ${list(c.enforce.map((e) => e.replace(/_/g, ' ')), 'and')}` : 'can’t enforce anything');
  return parts.join('; ');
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
                Everything that sends to your account. Devices are added and removed on a device; what this browser may
                do is under <a href={href('browser')}>This browser</a>.
              </>
            ) : (
              'This device, your account, and everything that sends to it.'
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
            <>
              <AddDevice />
              <DeviceList />
            </>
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
  const offset = Math.abs(s.clock_offset_ms);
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
            <>
              {s.account.connected ? 'Synced through ' : 'Can’t reach '}
              <code>{s.account.relay}</code>
              {s.account.last_heard && !s.account.connected && `, last heard ${relative(s.account.last_heard, now.value)}`}
            </>
          ) : (
            'None. This device runs on its own: its rules apply here only.'
          )}
        </dd>
        {s.outbox > 0 && (
          <>
            <dt>Waiting to send</dt>
            <dd>{s.outbox} events, sent when the relay is reachable</dd>
          </>
        )}
        <dt>Clock</dt>
        <dd>
          {offset < 2000 ? 'Agrees with the relay' : `${durationWords(offset)} ${s.clock_offset_ms > 0 ? 'behind' : 'ahead of'} the relay; Mast corrects for it`}
          {s.zone ? `, ${s.zone.replace(/_/g, ' ')}` : ''}
        </dd>
        <dt>Software</dt>
        <dd>
          Mast {s.version}, rule model {s.model_version}
        </dd>
      </dl>
    </section>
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
        you already use Mast on another device, join that account. Otherwise start one here.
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

function Join() {
  const s = status.value!;
  const [relay, setRelay] = useState('');
  const [name, setName] = useState(s.device_name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pairing, setPairing] = useState<PairingState | null>(null);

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
    try {
      const started = await api.startPairing({ relay: relay.trim(), device_name: name.trim() });
      setPairing({ state: 'waiting', ...started });
    } catch (e) {
      setError(message(e));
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
          <code>mast pair accept {pairing.code}</code> there.
        </p>
        {expired && (
          <button type="button" class="button" onClick={() => setPairing(null)}>
            Get a new code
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
      <p class="muted">This shows a code. Enter it on a device already in the account to let this one in.</p>
      <Field label="Relay address" help="The same relay your other devices use. Its Devices screen shows it.">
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

// ----------------------------------------------------- accept a new device

function AddDevice() {
  const [code, setCode] = useState('');
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [added, setAdded] = useState<string | null>(null);
  const clean = code.trim().toUpperCase();

  const accept = async () => {
    setBusy(true);
    setError(null);
    try {
      const done = await api.acceptPairing({ code: clean });
      setAdded(done.name);
      setCode('');
      setConfirm(false);
      await refreshDevices();
    } catch (e) {
      setError(e instanceof ApiError && e.kind === 'not_found' ? 'No device is waiting with that code. Check it, or get a new one on the other device.' : message(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section class="section" aria-labelledby="add-device">
      <div class="section-head">
        <h2 id="add-device">Add a device</h2>
      </div>
      <p class="muted measure">
        Install Mast on the new device and choose to join an account. It shows a code; enter it here.
      </p>
      <form
        class="row"
        style={{ marginTop: '12px', alignItems: 'flex-end' }}
        onSubmit={(e) => {
          e.preventDefault();
          if (clean) {
            setError(null);
            setConfirm(true);
          }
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
        <button type="submit" class="button" disabled={!clean || connection.value === 'offline'}>
          Add…
        </button>
      </form>
      {added && (
        <p role="status" style={{ marginTop: '8px' }}>
          {added} joined the account.
        </p>
      )}
      <Confirm open={confirm} title="Let this device in?" confirm="Add the device" busy={busy} error={error} onConfirm={accept} onClose={() => setConfirm(false)}>
        <p>
          The device showing <code>{clean}</code> joins your account. It gets the account’s keys, so it can read your
          usage and rules and add rules of its own.
        </p>
        <p>Only go ahead if you can see that code on a device you own right now.</p>
      </Confirm>
    </section>
  );
}

// ------------------------------------------------------------ device list

function DeviceList() {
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

  const groups: [string, DeviceInfo[]][] = list_
    ? (['device', 'app', 'agent'] as const)
        .map((k): [string, DeviceInfo[]] => [k, list_.filter((d) => d.kind === k)])
        .filter(([, ds]) => ds.length > 0)
    : [];

  return (
    <section class="section" aria-labelledby="device-list">
      <div class="section-head">
        <h2 id="device-list">On this account</h2>
      </div>
      {err ? (
        <p class="error-text">Couldn’t load the device list: {err}</p>
      ) : !list_ ? (
        <Loading what="Loading devices" />
      ) : list_.length === 0 ? (
        <Empty title="No devices yet" />
      ) : (
        <div class="table-wrap">
          <table class="devices">
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Last heard</th>
                <th scope="col" class="hide-narrow">
                  Can do
                </th>
                <th scope="col">
                  <span class="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            {groups.map(([kind, ds]) => (
              <tbody key={kind}>
                <tr class="group">
                  <th scope="rowgroup" colSpan={4}>
                    {KIND_NAMES[kind as keyof typeof KIND_NAMES]}s
                  </th>
                </tr>
                {ds.map((d) => (
                  <DeviceRow key={d.id} d={d} onRevoke={() => (setError(null), setRevoking(d))} />
                ))}
              </tbody>
            ))}
          </table>
        </div>
      )}
      <Confirm
        open={revoking !== null}
        title={`Remove ${revoking?.name ?? ''}?`}
        confirm="Remove it"
        danger
        busy={busy}
        error={error}
        onConfirm={revoke}
        onClose={() => setRevoking(null)}
      >
        {revoking?.kind === 'device' ? (
          <>
            <p>
              {revoking.name} is cut off from the account. The relay stops accepting its events and it stops receiving
              yours. What it sent before stays.
            </p>
            <p>
              Its usage stops counting toward your limits, so this can loosen rules. Do it for a device you’ve lost or
              no longer use. Adding it back means pairing again.
            </p>
          </>
        ) : (
          <p>
            {revoking?.name} can no longer send to your account. Anything it sent before stays, including receipts that
            already lifted a rule.
          </p>
        )}
      </Confirm>
    </section>
  );
}

function DeviceRow({ d, onRevoke }: { d: DeviceInfo; onRevoke: () => void }) {
  const t = now.value;
  const quiet = d.kind === 'device' && !d.this_device && (!d.last_heartbeat || t - d.last_heartbeat > QUIET_MS);
  return (
    <tr>
      <td>
        {d.name}
        {d.this_device && <span class="faint"> · {webApp.value ? 'this browser' : 'this device'}</span>}
      </td>
      <td class={quiet ? 'warn' : ''}>
        {d.this_device ? 'Now' : d.last_heartbeat ? <time title={date(d.last_heartbeat, zone.value, t) + ' ' + clock(d.last_heartbeat, zone.value)}>{relative(d.last_heartbeat, t)}</time> : d.kind === 'device' ? 'Never' : '—'}
        {quiet && d.last_heartbeat && <span class="visually-hidden"> (quiet)</span>}
      </td>
      <td class="hide-narrow muted">{d.capabilities ? capabilityText(d.capabilities) : d.kind === 'device' ? 'Not reported' : '—'}</td>
      <td class="num">
        {!d.this_device && !webApp.value && (
          <button type="button" class="button quiet small" onClick={onRevoke} aria-label={`Remove ${d.name}`}>
            Remove…
          </button>
        )}
      </td>
    </tr>
  );
}
