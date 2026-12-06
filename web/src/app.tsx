import { useEffect } from 'preact/hooks';
import { forgetToken } from './api/client';
import { count, relative } from './lib/format';
import { href, route } from './lib/route';
import { Activity } from './screens/Activity';
import { Categories } from './screens/Categories';
import { Devices } from './screens/Devices';
import { History } from './screens/History';
import { Proposals } from './screens/Proposals';
import { RuleDetail, Rules } from './screens/Rules';
import { NewRule } from './screens/NewRule';
import { Today } from './screens/Today';
import { connection, now, proposals, status } from './state/store';

const SCREENS: [string, string][] = [
  ['today', 'Today'],
  ['history', 'History'],
  ['rules', 'Rules'],
  ['proposals', 'Proposals'],
  ['activity', 'Activity'],
  ['categories', 'Categories'],
  ['devices', 'Devices'],
];

function Screen() {
  const { parts } = route.value;
  const [first = 'today', second, third] = parts;
  switch (first) {
    case 'history':
      return <History />;
    case 'rules':
      if (second === 'new') return <NewRule template={third ?? null} />;
      if (second) return <RuleDetail id={second} />;
      return <Rules />;
    case 'proposals':
      return <Proposals />;
    case 'activity':
      return <Activity />;
    case 'categories':
      return <Categories />;
    case 'devices':
      return <Devices />;
    default:
      return <Today />;
  }
}

function Foot() {
  const s = status.value;
  const c = connection.value;
  const live = c === 'ok';
  return (
    <div class="foot" aria-live="polite">
      <div>
        <span class={`dot ${live ? 'live' : c === 'offline' ? 'down' : ''}`} aria-hidden="true" />
        {live ? 'Live' : c === 'offline' ? 'Service not running' : 'Connecting'}
      </div>
      {s && (
        <div>
          {s.device_name}
          {s.account
            ? s.account.revoked
              ? ', removed from account'
              : s.account.connected
                ? ', synced'
                : ', relay unreachable'
            : ', standalone'}
        </div>
      )}
      {s?.account?.last_heard && !s.account.connected && !s.account.revoked && (
        <div>Last heard {relative(s.account.last_heard, now.value)}</div>
      )}
      {s && s.outbox > 0 && <div class="num">{count(s.outbox)} waiting to send</div>}
      {s && (s.rejected > 0 || s.dropped > 0) && (
        <div class="num">
          <a href={href('devices')} class="foot-link">
            {[
              s.rejected > 0 ? `${count(s.rejected)} refused` : null,
              s.dropped > 0 ? `${count(s.dropped)} dropped` : null,
            ]
              .filter(Boolean)
              .join(', ')}
          </a>
        </div>
      )}
      {s?.relay_error && !s.account?.revoked && (
        <div class="foot-error">
          <a href={href('devices')} class="foot-link warn" title={s.relay_error}>
            Relay: {s.relay_error}
          </a>
        </div>
      )}
    </div>
  );
}

function NoToken({ refused }: { refused: boolean }) {
  return (
    <div class="full-state">
      <div>
        <h1>{refused ? 'This page’s key was refused' : 'Open the dashboard from your terminal'}</h1>
        <p>
          The dashboard needs the key the Mast service keeps on this computer, so that other websites can’t read your
          data or change your rules. {refused ? 'The key this tab had is no longer valid. ' : ''}Run this, and it opens a
          signed-in tab:
        </p>
        <pre class="command">mast open</pre>
        <p>The key lasts for this tab only. Closing the tab signs it out.</p>
      </div>
    </div>
  );
}

export function App() {
  const c = connection.value;
  const parts = route.value.parts;
  const active = parts[0] ?? 'today';

  useEffect(() => {
    const name = SCREENS.find(([k]) => k === active)?.[1] ?? 'Today';
    document.title = `${name} · Mast`;
    // On narrow screens the nav scrolls sideways; keep the current screen in view.
    document.querySelector('.nav a[aria-current]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [active]);

  if (c === 'no-token' || c === 'unauthorized') {
    if (c === 'unauthorized') forgetToken();
    return <NoToken refused={c === 'unauthorized'} />;
  }

  return (
    <div class="shell">
      <a class="skip" href="#main" onClick={(e) => (e.preventDefault(), document.getElementById('main')?.focus())}>
        Skip to content
      </a>
      <nav class="nav" aria-label="Screens">
        <div class="brand">
          Mast<small>Screen time, by your rules</small>
        </div>
        <ul>
          {SCREENS.map(([key, name]) => {
            const count = key === 'proposals' ? (proposals.value?.length ?? 0) : 0;
            return (
              <li key={key}>
                <a href={href(key)} aria-current={active === key ? 'page' : undefined}>
                  <span>{name}</span>
                  {count > 0 && (
                    <span class="nav-count num" aria-label={`${count} open`}>
                      {count}
                    </span>
                  )}
                </a>
              </li>
            );
          })}
        </ul>
        <Foot />
      </nav>
      <main id="main" tabIndex={-1}>
        {c === 'offline' && !status.value ? (
          <div class="state">
            <h1>The Mast service isn’t running</h1>
            <p>
              This page talks to the Mast service on this computer, and it isn’t answering. Start it again (the
              program is <code>mastd</code>) and this page connects by itself; there’s no need to reload.
            </p>
          </div>
        ) : (
          <>
            {c === 'offline' && (
              <div class="banner" role="alert">
                <strong>The Mast service isn’t running.</strong> What you see may be out of date, and changes can’t be
                made. This page reconnects by itself when <code>mastd</code> starts again.
              </div>
            )}
            {status.value?.account?.revoked && (
              <div class="banner" role="alert">
                <strong>This device was removed from the account.</strong> Existing rules still apply here, and nothing
                is syncing with your other devices. To rejoin, start a new pairing on{' '}
                <a href={href('devices')}>Devices</a> or run <code>mast pair start</code>.
              </div>
            )}
            {c === 'starting' && !status.value ? <p class="loading">Connecting to the Mast service…</p> : <Screen />}
          </>
        )}
      </main>
    </div>
  );
}
