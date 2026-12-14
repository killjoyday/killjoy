import type { ComponentChildren } from 'preact';
import { useEffect } from 'preact/hooks';
import { forgetToken } from './api/client';
import { count, relative } from './lib/format';
import { href, route } from './lib/route';
import { Account } from './screens/Account';
import { Activity } from './screens/Activity';
import { Categories } from './screens/Categories';
import { Devices } from './screens/Devices';
import { History } from './screens/History';
import { Places } from './screens/Places';
import { Proposals } from './screens/Proposals';
import { RuleDetail, Rules } from './screens/Rules';
import { Settings } from './screens/Settings';
import { Mark } from './mark.gen';
import { NewRule } from './screens/NewRule';
import { Today } from './screens/Today';
import { awaitsMe } from './lib/describe';
import { connection, ctx, now, proposals, rules, status, unlockRequests } from './state/store';

const SCREENS: [string, string][] = [
  ['today', 'Today'],
  ['history', 'History'],
  ['rules', 'Rules'],
  ['proposals', 'Inbox'],
  ['activity', 'Activity'],
  ['categories', 'Categories'],
  ['devices', 'Devices'],
];

const DASHBOARD_SCREENS: [string, string][] = [...SCREENS, ['account', 'Account']];

/**
 * What the web app adds to the dashboard: its own screens, and words for a
 * page that reads the account through the relay rather than from a device.
 */
export interface Shell {
  screens: [string, string][];
  /** If true, `screens` replaces the default sidebar list rather than appending to it. */
  replaceScreens?: boolean;
  /** Optional compact bottom tab bar for phone-width screens (matching Android TabBar). */
  bottomTabs?: [string, string][];
  /** Map a sub-screen to which bottom tab should appear active (e.g. account/devices -> settings). */
  bottomTabFor?: (screen: string) => string;
  screen: (name: string) => ComponentChildren | null;
  /** Under the screens: who this is, and whether the relay answers. */
  foot: () => ComponentChildren;
  offline: { title: string; body: ComponentChildren; banner: ComponentChildren };
  /** Shown above every screen. */
  notice?: () => ComponentChildren;
}

function Screen({ shell }: { shell: Shell | undefined }) {
  const { parts } = route.value;
  const [first = 'today', second, third] = parts;
  const own = shell?.screen(first);
  if (own) return <>{own}</>;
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
    case 'places':
      return <Places />;
    case 'devices':
      return <Devices />;
    case 'account':
      return <Account />;
    case 'settings':
      return <Settings />;
    default:
      return <Today />;
  }
}

export function Foot() {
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
      {s?.account && s.outbox > 0 && <div class="num">{count(s.outbox)} waiting to send</div>}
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
          The dashboard needs the key the Killjoy service keeps on this computer, so that other websites can’t read your
          data or change your rules. {refused ? 'The key this tab had is no longer valid. ' : ''}Run this, and it opens a
          signed-in tab:
        </p>
        <pre class="command">killjoy open</pre>
        <p>The key lasts for this tab only. Closing the tab signs it out.</p>
      </div>
    </div>
  );
}

export function App({ shell }: { shell?: Shell } = {}) {
  const c = connection.value;
  const parts = route.value.parts;
  const active = parts[0] ?? 'today';
  const screens = shell
    ? shell.replaceScreens
      ? shell.screens
      : [...SCREENS, ...shell.screens]
    : DASHBOARD_SCREENS;
  const inboxCount =
    (proposals.value?.length ?? 0) +
    (rules.value ?? []).filter((r) => awaitsMe(r, ctx.value)).length +
    (unlockRequests.value ?? []).filter((r) => r.status === 'open' && r.can_answer).length;
  const bottomTabs = shell?.bottomTabs;
  const activeBottomTab = shell?.bottomTabFor ? shell.bottomTabFor(active) : active;

  useEffect(() => {
    const name = screens.find(([k]) => k === active)?.[1] ?? (active === 'places' ? 'Places' : active === 'settings' ? 'Settings' : 'Today');
    document.title = `${name} · Killjoy`;
    // On narrow screens the nav scrolls sideways; keep the current screen in view.
    document.querySelector('.nav a[aria-current]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [active]);

  if (!shell && (c === 'no-token' || c === 'unauthorized')) {
    if (c === 'unauthorized') forgetToken();
    return <NoToken refused={c === 'unauthorized'} />;
  }

  return (
    <div class={`shell${bottomTabs ? ' has-bottom-tabs' : ''}`}>
      <a class="skip" href="#main" onClick={(e) => (e.preventDefault(), document.getElementById('main')?.focus())}>
        Skip to content
      </a>
      <nav class="nav" aria-label="Screens">
        <div class="brand">
          <Mark />
          Killjoy<small>You asked it to stop you</small>
        </div>
        <ul>
          {screens.map(([key, name]) => {
            const badge = key === 'proposals' ? inboxCount : 0;
            return (
              <li key={key}>
                <a href={href(key)} aria-current={active === key ? 'page' : undefined}>
                  <span>{name}</span>
                  {badge > 0 && (
                    <span class="nav-count num" aria-label={`${badge} open`}>
                      {badge}
                    </span>
                  )}
                </a>
              </li>
            );
          })}
        </ul>
        {shell ? shell.foot() : <Foot />}
      </nav>
      <main id="main" tabIndex={-1}>
        {c === 'offline' && !status.value ? (
          shell ? (
            <div class="state">
              <h1>{shell.offline.title}</h1>
              <p>{shell.offline.body}</p>
            </div>
          ) : (
            <div class="state">
              <h1>The Killjoy service isn’t running</h1>
              <p>
                This page talks to the Killjoy service on this computer, and it isn’t answering. Start it again (the
                program is <code>killjoyd</code>) and this page connects by itself; there’s no need to reload.
              </p>
            </div>
          )
        ) : (
          <>
            {c === 'offline' &&
              (shell ? (
                <div class="banner" role="alert">
                  {shell.offline.banner}
                </div>
              ) : (
                <div class="banner" role="alert">
                  <strong>The Killjoy service isn’t running.</strong> What you see may be out of date, and changes can’t be
                  made. This page reconnects by itself when <code>killjoyd</code> starts again.
                </div>
              ))}
            {status.value?.account?.revoked && (
              <div class="banner" role="alert">
                <strong>This device was removed from the account.</strong> Existing rules still apply here, and nothing
                is syncing with your other devices. To rejoin, start a new pairing on{' '}
                <a href={href('devices')}>Devices</a> or run <code>killjoy pair start</code>.
              </div>
            )}
            {shell?.notice?.()}
            {!status.value ? (
              <p class="loading">{shell ? 'Loading…' : 'Connecting to the Killjoy service…'}</p>
            ) : (
              <Screen shell={shell} />
            )}
          </>
        )}
      </main>
      {bottomTabs && (
        <nav class="bottom-tabs" aria-label="Main sections">
          {bottomTabs.map(([key, name]) => {
            const badge = key === 'proposals' ? inboxCount : 0;
            return (
              <a key={key} href={href(key)} aria-current={activeBottomTab === key ? 'page' : undefined}>
                <span>
                  {name}
                  {badge > 0 ? ` ${badge}` : ''}
                </span>
              </a>
            );
          })}
        </nav>
      )}
    </div>
  );
}
