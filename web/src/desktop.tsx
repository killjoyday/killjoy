import { useEffect, useState } from 'preact/hooks';
import { App, Foot, type Shell } from './app';
import { Api } from './api/client';
import { watch } from './api/watch';
import { go, href } from './lib/route';
import { DeviceAccount } from './screens/Account';
import { Mark } from './mark.gen';
import { api, connection, current, currentNow, refreshRules, rules, start, status, useBackend } from './state/store';
import './desktop.css';

const failures = {
  missing: 'The command that talks to Killjoy is missing. Reinstall the app. Your rules and history stay here.',
  start:
    'Sign in to your desktop and try again. If another copy is starting, give it a moment. Keep your data folder in place.',
  dashboard:
    'The service is running but its dashboard isn’t answering. Check that the existing service has its dashboard enabled. Your rules may still apply.',
  login:
    'Check that Killjoy can start at login, then try again. On a Mac, look in System Settings under General and Login Items.',
};
type Result = 'welcome' | 'ready' | keyof typeof failures;
interface Details {
  gnome: boolean;
  managed: boolean;
}
declare global {
  interface Window {
    desktop: {
      platform: string;
      connect(): Promise<Result>;
      start(): Promise<Result>;
      returnTo(): Promise<string | undefined>;
      details(): Promise<Details>;
      permissions(): Promise<boolean>;
      remove(): Promise<boolean>;
      showCLI(): Promise<string>;
      state(index: number): void;
      onScreen(cb: (name: string) => void): void;
    };
  }
}
const host = window.desktop;
host.onScreen(go);
const mac = host.platform === 'darwin';
const windows = host.platform === 'win32';

function capable() {
  const caps = status.value?.capabilities;
  return caps?.observe.includes('foreground') && caps.enforce.includes('block');
}

function Setup() {
  const [details, setDetails] = useState<Details>();
  const [message, setMessage] = useState('');
  const [apps, setApps] = useState<string[]>([]);
  const [choice, choose] = useState('');
  const [delay, setDelay] = useState(0);
  const [busy, setBusy] = useState(false);
  const s = status.value!;
  const live = connection.value === 'ok';
  const app = current.value?.activity.app;
  const committed =
    !live ||
    !rules.value ||
    rules.value.some((r) => r.rule.kind === 'block' && (!r.retired || r.retired > currentNow()));
  useEffect(() => {
    void host.details().then(setDetails);
    let active = true;
    async function recent() {
      const end = currentNow();
      const usage = await api
        .usageDetail({ from: end - 86400000, to: end, device: s.device, limit: 200 })
        .catch(() => null);
      if (active && usage)
        setApps((previous) => [...new Set([...previous, ...usage.intervals.map((interval) => interval.app || '')])]);
    }
    void recent();
    const timer = setInterval(recent, 5000);
    return () => {
      active = false;
      clearInterval(timer);
    };
  }, [s.device]);
  useEffect(() => {
    if (app) setApps((previous) => (previous.includes(app) ? previous : [app, ...previous]));
  }, [app]);
  const available = apps.filter((id) => id && !/killjoy|^unknown$|^electron$/i.test(id));
  async function block() {
    if (busy || !choice || !live || !capable()) return;
    setBusy(true);
    try {
      const added = await api.addRule({
        name: 'Block ' + choice,
        kind: 'block',
        target: { any: [{ app: choice }] },
        when: { device: { client: s.device } },
        action: [{ do: 'block', close: false }],
        retire: { delay_ms: delay },
      });
      await refreshRules();
      go('rules/' + added.rule.id);
    } catch {
      setMessage('Couldn’t confirm the block. Check Rules before trying again in case it was saved.');
    } finally {
      setBusy(false);
    }
  }
  return (
    <section class="desktop-setup">
      <h1>Set up this computer</h1>
      <p class="setup-state">
        {s.device_name} · {live ? (capable() ? 'Ready to block apps' : 'App blocking unavailable') : 'Reconnecting…'}
      </p>
      {!capable() ? (
        <>
          <h2>Killjoy can’t block apps here yet</h2>
          <p>
            {details?.gnome
              ? 'GNOME needs a small extension to see and close windows. Install it here, then sign out and back in if GNOME hasn’t picked it up.'
              : windows
                ? 'Open Killjoy in your signed-in desktop session. A background Windows service can’t see your windows.'
                : mac
                  ? 'Check Login Items in System Settings, then switch between two apps and come back.'
                  : 'Use a graphical session in GNOME, KDE Plasma, Hyprland, X11 or a supported Wayland compositor. Killjoy checks again automatically.'}
          </p>
        </>
      ) : (
        <>
          <h2>Block an app</h2>
          <p>
            Switch to an app you’d like to see less of, then come back here. Give it a couple of seconds to make the
            list.
          </p>
          <div class="setup-fields">
            <label>
              App on this computer
              <select value={choice} onChange={(e) => choose(e.currentTarget.value)}>
                <option value="">{available.length ? 'Choose a recent app' : 'Waiting for an app…'}</option>
                {available.map((id) => (
                  <option key={id} value={id}>
                    {id}
                  </option>
                ))}
              </select>
            </label>
            <label>
              When you ask to end the block
              <select value={delay} onChange={(e) => setDelay(Number(e.currentTarget.value))}>
                <option value={0}>End immediately</option>
                <option value={600000}>Wait 10 minutes</option>
                <option value={86400000}>Wait 24 hours</option>
              </select>
            </label>
          </div>
          {choice && (
            <p class="setup-review">
              Save your work first. Killjoy will {windows ? 'minimise' : mac ? 'hide' : 'ask to close'} {choice} on this
              computer whenever you open it, starting now.{' '}
              {delay ? 'The wait starts when you ask to remove the rule.' : 'You can remove it anytime in Rules.'}
            </p>
          )}
          <div class="setup-actions">
            <button class="button primary" disabled={!choice || !live || busy} onClick={block}>
              {busy ? 'Saving…' : 'Block app now'}
            </button>
            <a href={href('rules/new')}>Set a schedule or limit</a>
          </div>
        </>
      )}
      {message && (
        <p class="setup-review" role="status">
          {message}
        </p>
      )}
      <h2>This device</h2>
      {(mac || (details?.gnome && !capable())) && (
        <button
          class="button"
          onClick={async () =>
            setMessage(
              (await host.permissions())
                ? 'Check the status above after switching apps.'
                : details?.gnome
                  ? 'Sign out and back in, then enable Killjoy Screen Time Bridge in Extensions.'
                  : 'Check Killjoy in System Settings and try again.',
            )
          }
        >
          {mac ? 'Review permissions' : 'Enable GNOME extension'}
        </button>
      )}
      <p>
        {s.account ? (
          <a href={href('devices')}>Manage paired devices</a>
        ) : (
          <>
            No account needed. <a href={href('account')}>Sign in</a> or{' '}
            <a href={href('devices')}>pair with an existing device</a> to share rules.
          </>
        )}
      </p>
      <p>
        {details?.managed
          ? 'Killjoy starts at login and keeps working after you close this window.'
          : 'The service is managed separately.'}
      </p>
      <div class="setup-actions">
        <button
          class="button"
          onClick={async () => {
            if (await host.showCLI()) setMessage('Couldn’t open the folder. Reinstall Killjoy to restore the command.');
          }}
        >
          Show bundled commands
        </button>
        {details?.managed && committed && (
          <p>
            Remove your blocks in <a href={href('rules')}>Rules</a> and wait for them to end before removing Killjoy
            from login.
          </p>
        )}
        {details?.managed && !committed && (
          <button
            class="button quiet"
            onClick={async () => {
              try {
                if (await host.remove()) {
                  setDetails(await host.details());
                  setMessage('Startup removed. You can now uninstall the app. Your saved rules stay here.');
                }
              } catch {
                setMessage('Couldn’t remove startup. Check that all blocks have ended and the service is connected.');
              }
            }}
          >
            Remove from login…
          </button>
        )}
      </div>
    </section>
  );
}

const shell: Shell = {
  screens: [
    ['account', 'Account'],
    ['setup', 'Setup'],
  ],
  screen: (name) => {
    if (name === 'setup') return <Setup />;
    if (name === 'account') return <DeviceAccount returnTarget={host.returnTo} />;
    return null;
  },
  notice: () =>
    status.value && !capable() && location.hash !== '#/setup' ? (
      <div class="banner" role="alert">
        App blocking is unavailable here. <a href={href('setup')}>Check setup</a>
      </div>
    ) : null,
  foot: () => <Foot />,
  offline: {
    title: 'Reconnecting to Killjoy',
    body: 'Keep this window open while we try again.',
    banner: 'The service isn’t answering. This view may be out of date. Killjoy is trying to reconnect.',
  },
};

export function Desktop() {
  const [result, setResult] = useState<Result>();
  const [busy, setBusy] = useState(false);
  async function connect(consent = false) {
    setBusy(true);
    const next = await (consent ? host.start() : host.connect());
    if (next === 'ready') {
      if (consent) go('setup');
      // Authentication happens in the main process. A placeholder lets the
      // same API client run without giving the window the service credential.
      useBackend(new Api('desktop'), watch, { webApp: false });
      start();
    }
    setResult(next);
    setBusy(false);
  }
  useEffect(() => {
    void connect();
  }, []);
  const c = connection.value;
  const ready = capable();
  const holding = rules.value?.some((r) => r.in_force && !r.lifted && r.rule.kind === 'block');
  useEffect(() => {
    host.state(
      result === 'welcome' ? 2 : !result ? 0 : result !== 'ready' || c === 'offline' ? 1 : !ready ? 2 : holding ? 4 : 3,
    );
    if (result && result !== 'ready' && result !== 'welcome' && result !== 'login' && !busy) {
      const timer = setTimeout(() => void connect(), 10000);
      return () => clearTimeout(timer);
    }
    if (result === 'ready' && c === 'offline') {
      const timer = setInterval(() => void host.connect(), 4000);
      return () => clearInterval(timer);
    }
  }, [result, c, ready, holding, busy]);
  if (result === 'ready') return <App shell={shell} />;
  return (
    <main class="desktop-start">
      <div>
        <div class="desktop-word">
          <Mark />
          killjoy
        </div>
        {!result ? (
          <p role="status">Connecting to this computer…</p>
        ) : result === 'welcome' ? (
          <>
            <h1>Which app was only going to take a minute?</h1>
            <p>Try blocking it on this computer. You won’t need an account.</p>
            <p>
              Starting Killjoy lets it record which app is in front and when you’re idle. It starts at login and keeps
              your rules in force when you close this window.
            </p>
            <button class="button primary" disabled={busy} onClick={() => connect(true)}>
              {busy ? 'Starting…' : 'Start at login and choose an app'}
            </button>
          </>
        ) : (
          <>
            <h1>Killjoy couldn’t connect</h1>
            <p role="alert">{failures[result]}</p>
            <button class="button primary" disabled={busy} onClick={() => connect()}>
              {busy ? 'Checking…' : 'Try again'}
            </button>
          </>
        )}
      </div>
    </main>
  );
}
