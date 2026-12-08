import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import { clockNeedsAdvice, clockWords } from '../lib/clock';
import { list, relative } from '../lib/format';
import { href } from '../lib/route';
import { useLoad } from '../state/hooks';
import { api, connection, devices, now, refreshStatus, status, webApp } from '../state/store';
import { Fact, Field, Loading } from '../ui/common';

export interface SettingsProps {
  /** Extension-only: whether private-window access is enabled in the browser. */
  incognitoAllowed?: boolean | null;
  /** Extension-only: reopen the first-run walk-through. */
  onRunSetup?: () => void;
}

function relayHost(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/**
 * Settings hub matching Android's `SettingsScreen.kt`: Account and devices,
 * Places, Usage & data links, This device/browser, Time, and About.
 */
export function Settings({ incognitoAllowed, onRunSetup }: SettingsProps = {}) {
  const s = status.value;
  const devs = devices.value ?? [];
  const t = now.value;
  const web = webApp.value;

  const extra = useLoad(async () => {
    const [signIn, places, context] = await Promise.all([
      web ? Promise.resolve(null) : api.accountSignInStatus().catch(() => null),
      api.places().catch(() => null),
      api.context().catch(() => null),
    ]);
    return { signIn, places: places?.places ?? [], context };
  }, [s?.account?.account, s?.account?.revoked]);

  const [timeRelay, setTimeRelay] = useState('https://relay.killjoy.day');
  const [busy, setBusy] = useState(false);
  const [clockError, setClockError] = useState<string | null>(null);

  const updateTimeRelay = async (address: string | null) => {
    setBusy(true);
    setClockError(null);
    try {
      await api.setTimeRelay({ relay: address });
      await refreshStatus();
    } catch (e) {
      setClockError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!s) {
    return (
      <div class="page">
        <header class="page-head">
          <h1>Settings</h1>
        </header>
        <Loading what="Loading settings" />
      </div>
    );
  }

  const activeDevices = devs.filter((d) => d.valid && d.kind === 'device').length;
  const inside = extra.data?.context?.inside_places ?? [];
  const placesCount = extra.data?.places.length ?? 0;
  const isBrowser = s.capabilities.platform === 'browser' || s.capabilities.platform === 'extension';

  return (
    <div class="page measure">
      <header class="page-head">
        <div>
          <h1>Settings</h1>
        </div>
      </header>

      <section class="settings-group" aria-labelledby="settings-account">
        <h2 id="settings-account">Account and devices</h2>
        {!s.account ? (
          <>
            <p class="muted">
              This {isBrowser ? 'browser' : 'device'} isn’t linked to an account. Link one to sync rules and limits across
              your devices.
            </p>
            <div class="action-links">
              <a href={href('account')}>Account</a>
              <a href={href('devices')}>Pair with a device</a>
            </div>
          </>
        ) : s.account.revoked ? (
          <>
            <p class="danger-text" style={{ fontWeight: 600 }}>
              This {isBrowser ? 'browser' : 'device'} was removed from your account
            </p>
            <p class="small muted" style={{ marginTop: '4px' }}>
              Existing rules still apply and usage is still tracked locally, but syncing is stopped.
            </p>
            <div class="action-links">
              <a href={href('account')}>Sign in to rejoin</a>
              <a href={href('devices')}>Rejoin with pairing code</a>
            </div>
          </>
        ) : (
          <>
            {extra.data?.signIn && (
              <Fact
                label="Sign-in"
                value={extra.data.signIn.signed_in ? 'Attached' : 'Not attached'}
                tone={extra.data.signIn.signed_in ? 'tide' : undefined}
              />
            )}
            <Fact label="Devices" value={activeDevices === 1 ? '1 device' : `${activeDevices} linked`} />
            <Fact
              label="Sync"
              value={s.account.connected ? 'Connected' : s.account.last_heard ? `Offline (${relative(s.account.last_heard, t)})` : 'Offline'}
              tone={s.account.connected ? 'tide' : 'brass'}
            />
            <Fact label="Relay" value={relayHost(s.account.relay)} />
            {!s.account.connected && s.relay_error && <p class="small warn">{s.relay_error}</p>}
            <div class="action-links">
              <a href={href('account')}>Account</a>
              <a href={href('devices')}>Devices, apps, and agents</a>
            </div>
          </>
        )}
      </section>

      <section class="settings-group" aria-labelledby="settings-places">
        <h2 id="settings-places">Places</h2>
        <Fact
          label="Saved places"
          value={
            extra.loading && !extra.data
              ? 'Loading…'
              : inside.length > 0
                ? `${placesCount} (at ${list(inside.slice(0, 2))})`
                : placesCount === 0
                  ? 'None yet'
                  : placesCount === 1
                    ? '1 place'
                    : `${placesCount} places`
          }
          tone={inside.length > 0 ? 'tide' : undefined}
        />
        <div class="action-links">
          <a href={href('places')}>Manage places</a>
        </div>
      </section>

      <section class="settings-group" aria-labelledby="settings-data">
        <h2 id="settings-data">Usage and labels</h2>
        <div class="action-links">
          <a href={href('history')}>History</a>
          <a href={href('categories')}>Categories and services</a>
          <a href={href('activity')}>Activity log</a>
        </div>
      </section>

      <section class="settings-group" aria-labelledby="settings-this">
        <h2 id="settings-this">{isBrowser ? 'This browser' : 'This device'}</h2>
        <Fact label="Name" value={s.device_name} />
        <Fact label="Platform" value={s.capabilities.platform} />
        {incognitoAllowed !== undefined && incognitoAllowed !== null && (
          <Fact
            label="Private windows"
            value={incognitoAllowed ? 'Allowed' : 'Not allowed'}
            tone={incognitoAllowed ? undefined : 'brass'}
          />
        )}
        <Fact label="Day resets at" value="04:00" />
        {incognitoAllowed === false && (
          <p class="small muted" style={{ marginTop: '6px' }}>
            Allow this extension in private or incognito windows in your browser’s extension settings so rules stay active
            there too.
          </p>
        )}
      </section>

      <section class="settings-group" aria-labelledby="settings-time">
        <h2 id="settings-time">Time</h2>
        <p>{clockWords(s)}</p>
        {clockNeedsAdvice(s) && (
          <p class="small muted" style={{ marginTop: '6px' }}>
            Killjoy counts only the time this device is on, so time spent offline can put its clock behind. Sync time with a
            relay below, or link an account.
          </p>
        )}
        {!s.account && !web && (
          <div style={{ marginTop: '12px' }}>
            {s.clock.time_relay ? (
              <>
                <p class="small muted">
                  Asking <code>{s.clock.time_relay}</code>
                  {s.clock.measured_at ? `, last answered ${relative(s.clock.measured_at, t)}` : ''}.
                </p>
                <div class="action-links">
                  <button
                    type="button"
                    class="link-button fog"
                    disabled={busy || connection.value === 'offline'}
                    onClick={() => void updateTimeRelay(null)}
                  >
                    Stop syncing time with relay
                  </button>
                </div>
              </>
            ) : (
              <form
                class="stack"
                onSubmit={(e) => {
                  e.preventDefault();
                  if (timeRelay.trim()) void updateTimeRelay(timeRelay.trim());
                }}
              >
                <Field label="Time relay address">
                  <input
                    type="url"
                    value={timeRelay}
                    onInput={(e) => {
                      setTimeRelay(e.currentTarget.value);
                      setClockError(null);
                    }}
                  />
                </Field>
                <div class="action-links">
                  <button
                    type="submit"
                    class="link-button"
                    disabled={busy || !timeRelay.trim() || connection.value === 'offline'}
                  >
                    {busy ? 'Enabling…' : 'Use this time relay'}
                  </button>
                </div>
              </form>
            )}
            {clockError && (
              <p class="error-text" role="alert" style={{ marginTop: '6px' }}>
                {clockError}
              </p>
            )}
          </div>
        )}
      </section>

      <section class="settings-group" aria-labelledby="settings-about">
        <h2 id="settings-about">About</h2>
        <Fact label="Killjoy" value={s.version} />
        <Fact label="Rule model" value={`Version ${s.model_version}`} />
        {onRunSetup && (
          <div class="action-links">
            <button type="button" class="link-button" onClick={onRunSetup}>
              Run setup again
            </button>
          </div>
        )}
      </section>
    </div>
  );
}
