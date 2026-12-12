import { useEffect, useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { AccountLinkState, AccountSignInStatus, LinkPurpose } from '../api/types';
import { clock, relative } from '../lib/format';
import { href } from '../lib/route';
import { api, now, refreshDevices, refreshStatus, status, webApp, zone } from '../state/store';
import { Confirm, Loading } from '../ui/common';

const PRIVACY_URL = 'https://killjoy.day/privacy';

function message(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
}

/**
 * Returns the same-device return destination for this browser context:
 * `"tab"` inside the browser extension, or `http://127.0.0.1:<port>/account/return`
 * on the local loopback dashboard. Returns `undefined` elsewhere.
 */
function sameDeviceReturnTarget(): string | undefined {
  if (typeof window === 'undefined') return undefined;
  const { protocol, hostname, port } = window.location;
  if (protocol === 'chrome-extension:' || protocol === 'moz-extension:') {
    return 'tab';
  }
  if (protocol === 'http:' && (hostname === '127.0.0.1' || hostname === 'localhost') && port) {
    return `http://127.0.0.1:${port}/account/return`;
  }
  return undefined;
}

function isBrowserContext(): boolean {
  if (typeof window === 'undefined') return false;
  return window.location.protocol === 'chrome-extension:' || window.location.protocol === 'moz-extension:';
}

function friendlyBlockedReason(reason: string | undefined): string {
  if (!reason) return 'Sign-in cannot be turned on from this device right now.';
  const lower = reason.toLowerCase();
  if (lower.includes('revoked')) return 'This device was removed from your account.';
  if (lower.includes('issue') || lower.includes('permission')) {
    return 'This device does not have permission to add new devices.';
  }
  if (lower.includes('connect') || lower.includes('offline') || lower.includes('relay')) {
    return 'Connect to the internet first to turn on sign-in.';
  }
  return 'Sign-in cannot be turned on from this device right now.';
}

function HowSignInWorks() {
  return (
    <details style={{ marginTop: '8px' }}>
      <summary class="small muted">How this works</summary>
      <p class="small muted measure" style={{ marginTop: '6px' }}>
        Keeping a copy of your keys lets new devices join with your email, Google, GitHub, or a passkey. Locking with a
        passkey encrypts that copy under your passkey so Killjoy can’t open it.{' '}
        <a href={PRIVACY_URL} target="_blank" rel="noopener noreferrer">
          Privacy
        </a>
      </p>
    </details>
  );
}

export function Account() {
  const web = webApp.value;
  if (web) {
    return (
      <div class="page">
        <header class="page-head">
          <div>
            <h1>Account</h1>
            <p>
              Account settings are managed on one of your devices. See what this browser can do under{' '}
              <a href={href('browser')}>This browser</a>.
            </p>
          </div>
        </header>
      </div>
    );
  }
  return <DeviceAccount />;
}

export function DeviceAccount({ returnTarget = sameDeviceReturnTarget }: { returnTarget?: () => string | undefined | Promise<string | undefined> }) {
  const s = status.value;
  const browser = isBrowserContext();
  const thisDevice = browser ? 'this browser' : 'this computer';
  const [info, setInfo] = useState<AccountSignInStatus | null>(null);
  const [link, setLink] = useState<AccountLinkState | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [confirmSignOut, setConfirmSignOut] = useState(false);

  const loadStatus = async () => {
    try {
      const next = await api.accountSignInStatus();
      setInfo(next);
      setLink(next.link ?? null);
      setError(null);
    } catch (e) {
      setError(message(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void loadStatus();
  }, [s?.account?.account, s?.account?.revoked]);

  useEffect(() => {
    if (link?.state !== 'waiting') return;
    let alive = true;
    const poll = async () => {
      try {
        const next = await api.accountLink();
        if (!alive) return;
        setLink(next);
        if (next.state === 'done') {
          setNotice(
            next.purpose === 'join'
              ? `Signed in. ${browser ? 'This browser' : 'This computer'} is syncing with your account.`
              : 'Sign-in is on. New devices can now join by signing in.',
          );
          await Promise.all([refreshStatus(), refreshDevices(), loadStatus()]);
        } else if (next.state === 'failed') {
          setError(next.reason);
          await loadStatus();
        } else if (next.state === 'cancelled') {
          await loadStatus();
        }
      } catch (e) {
        if (!alive) return;
        if (e instanceof ApiError && e.kind === 'not_found') {
          setLink(null);
        }
      }
    };
    const timer = window.setInterval(() => void poll(), 1500);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [link?.state]);

  const startSignIn = async (purpose: LinkPurpose, sameDevice = true) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const returnTo = sameDevice ? await returnTarget() : undefined;
      const started = await api.startAccountLink({
        purpose,
        ...(returnTo ? { return: returnTo } : {}),
      });
      setLink({
        state: 'waiting',
        id: started.id,
        url: started.url,
        check_code: started.check_code,
        purpose: started.purpose,
        expires_at: started.expires_at,
      });
      if (sameDevice) {
        try {
          window.open(started.url, '_blank', 'noopener,noreferrer');
        } catch {
          // Blocked popups still leave the clickable button below.
        }
      }
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const switchToOtherDevice = async (purpose: LinkPurpose) => {
    setBusy(true);
    setError(null);
    try {
      try {
        await api.cancelAccountLink();
      } catch {
        // Ignore if already finished or absent.
      }
      const started = await api.startAccountLink({ purpose });
      setLink({
        state: 'waiting',
        id: started.id,
        url: started.url,
        check_code: started.check_code,
        purpose: started.purpose,
        expires_at: started.expires_at,
      });
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const cancelSignIn = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.cancelAccountLink();
      setLink(null);
      setNotice('Sign-in cancelled.');
      await loadStatus();
    } catch (e) {
      if (e instanceof ApiError && e.kind === 'not_found') setLink(null);
      else setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const signOutNewDevices = async () => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await api.detachAccount();
      setConfirmSignOut(false);
      setNotice('Signed out everywhere new. Devices already in your account keep working.');
      await Promise.all([refreshStatus(), refreshDevices(), loadStatus()]);
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const waiting = link?.state === 'waiting' ? link : null;
  const accountsPageUrl = `${(info?.accounts_url || 'https://accounts.killjoy.day').replace(/\/+$/, '')}/account`;

  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>Account</h1>
          <p>
            {!info?.has_account
              ? `Sign in to sync rules and screen time across your devices.`
              : info.signed_in
                ? 'New devices can join your account by signing in.'
                : 'New devices currently join by pairing.'}
          </p>
        </div>
      </header>

      {loading && !info ? (
        <Loading what="Loading account" />
      ) : (
        <>
          <section class="section" aria-labelledby="account-state">
            <div class="section-head">
              <h2 id="account-state">Status</h2>
            </div>
            <dl class="kv">
              <dt>Account</dt>
              <dd>
                {!info?.has_account
                  ? `Not signed in (${thisDevice} only)`
                  : info.signed_in
                    ? 'Signed in'
                    : 'Signed in on devices only (pairing)'}
              </dd>
            </dl>
          </section>

          {notice && (
            <p class="small" role="status">
              {notice}
            </p>
          )}
          {error && (
            <p class="error-text" role="alert">
              {error}
            </p>
          )}

          {waiting ? (
            <section class="section" aria-labelledby="sign-in-waiting">
              <div class="section-head">
                <h2 id="sign-in-waiting">
                  {waiting.check_code ? 'Sign in on another device' : 'Finish signing in'}
                </h2>
              </div>
              <div class="pairing measure" aria-live="polite">
                {waiting.check_code ? (
                  <>
                    <p>
                      Open{' '}
                      <a href={waiting.url} target="_blank" rel="noopener noreferrer">
                        {waiting.url}
                      </a>{' '}
                      on another device and confirm the code below:
                    </p>
                    <p class="pairing-code" aria-label={`Check code ${waiting.check_code.split('').join(' ')}`}>
                      {waiting.check_code}
                    </p>
                    <p class="small muted">
                      This code must match the code shown on the page, so that nobody else’s device can be added to your
                      account.
                    </p>
                  </>
                ) : (
                  <p>Finish signing in in the browser tab that opened.</p>
                )}
                <p class="muted" style={{ marginTop: '8px' }}>
                  {waiting.expires_at <= now.value
                    ? 'Sign-in expired.'
                    : `Waiting for sign-in. Expires at ${clock(waiting.expires_at, zone.value)} (${relative(waiting.expires_at, now.value)}).`}
                </p>
                <div class="row" style={{ marginTop: '12px' }}>
                  <a class="button primary" href={waiting.url} target="_blank" rel="noopener noreferrer">
                    Open sign-in page
                  </a>
                  {!waiting.check_code && (
                    <button
                      type="button"
                      class="button"
                      disabled={busy}
                      onClick={() => void switchToOtherDevice(waiting.purpose)}
                    >
                      Sign in on another device instead
                    </button>
                  )}
                  <button type="button" class="button quiet" disabled={busy} onClick={() => void cancelSignIn()}>
                    {busy ? 'Cancelling…' : 'Cancel'}
                  </button>
                </div>
              </div>
            </section>
          ) : info ? (
            <>
              {!info.has_account ? (
                <section class="section" aria-labelledby="sign-in-start">
                  <div class="section-head">
                    <h2 id="sign-in-start">Sign in</h2>
                  </div>
                  <div class="measure">
                    <p class="muted">
                      Signing in keeps a copy of your account’s keys with Killjoy so new devices can join.
                    </p>
                    <HowSignInWorks />
                    <div class="row" style={{ marginTop: '14px' }}>
                      <button
                        type="button"
                        class="button primary"
                        disabled={busy}
                        onClick={() => void startSignIn('join', true)}
                      >
                        Sign in
                      </button>
                      <button
                        type="button"
                        class="button quiet"
                        disabled={busy}
                        onClick={() => void startSignIn('join', false)}
                      >
                        Use another device to sign in
                      </button>
                    </div>
                  </div>
                </section>
              ) : info.signed_in ? (
                <>
                  <section class="section" aria-labelledby="passkey-lock">
                    <div class="section-head">
                      <h2 id="passkey-lock">Passkey lock</h2>
                    </div>
                    <div class="measure">
                      <p class="muted">Lock with a passkey, so Killjoy can’t read your account.</p>
                      <div class="row" style={{ marginTop: '12px' }}>
                        <a
                          class="button"
                          href={accountsPageUrl}
                          target="_blank"
                          rel="noopener noreferrer"
                        >
                          Manage passkey lock
                        </a>
                      </div>
                      <HowSignInWorks />
                    </div>
                  </section>

                  <section class="section" aria-labelledby="sign-out-new">
                    <div class="section-head">
                      <h2 id="sign-out-new">Sign out everywhere new</h2>
                    </div>
                    <div class="measure">
                      <p class="muted">
                        Devices already in your account keep working, and new devices will need pairing unless you sign
                        in again.
                      </p>
                      <div class="row" style={{ marginTop: '12px' }}>
                        <button
                          type="button"
                          class="button danger"
                          disabled={busy}
                          onClick={() => setConfirmSignOut(true)}
                        >
                          Stop new devices from signing in…
                        </button>
                      </div>
                    </div>
                  </section>
                </>
              ) : info.can_attach ? (
                <section class="section" aria-labelledby="turn-on-sign-in">
                  <div class="section-head">
                    <h2 id="turn-on-sign-in">Sign in</h2>
                  </div>
                  <div class="measure">
                    <p class="muted">
                      Signing in keeps a copy of your account’s keys with Killjoy so new devices can join.
                    </p>
                    <HowSignInWorks />
                    <div class="row" style={{ marginTop: '14px' }}>
                      <button
                        type="button"
                        class="button primary"
                        disabled={busy}
                        onClick={() => void startSignIn('attach', true)}
                      >
                        Turn on sign-in
                      </button>
                      <button
                        type="button"
                        class="button quiet"
                        disabled={busy}
                        onClick={() => void startSignIn('attach', false)}
                      >
                        Use another device to sign in
                      </button>
                    </div>
                  </div>
                </section>
              ) : (
                <section class="section">
                  <p class="muted measure">{friendlyBlockedReason(info.attach_blocked_reason)}</p>
                </section>
              )}

              <section class="section" aria-label="Advanced">
                <details>
                  <summary class="small muted">Advanced</summary>
                  <dl class="kv" style={{ marginTop: '12px' }}>
                    {s?.account && !s.account.revoked && (
                      <>
                        <dt>Account ID</dt>
                        <dd>
                          <code>{s.account.account}</code>
                        </dd>
                        <dt>Relay</dt>
                        <dd>
                          <code>{s.account.relay}</code>
                        </dd>
                      </>
                    )}
                    {info.accounts_url && (
                      <>
                        <dt>Sign-in service</dt>
                        <dd>
                          <code>{info.accounts_url}</code>
                        </dd>
                      </>
                    )}
                  </dl>
                  <div class="row" style={{ marginTop: '12px' }}>
                    {info.signed_in && info.can_attach && (
                      <button
                        type="button"
                        class="button quiet"
                        disabled={busy}
                        onClick={() => void startSignIn('attach', true)}
                      >
                        Switch sign-in account
                      </button>
                    )}
                    <a class="button quiet" href={href('devices')}>
                      Pair a device
                    </a>
                  </div>
                </details>
              </section>
            </>
          ) : null}

          <Confirm
            open={confirmSignOut}
            title="Sign out of this account everywhere new?"
            confirm="Stop new devices from signing in"
            danger
            busy={busy}
            error={error}
            onConfirm={signOutNewDevices}
            onClose={() => setConfirmSignOut(false)}
          >
            <p>
              Killjoy will no longer be able to add new devices or read new data for this account.
            </p>
            <p>
              Devices already in your account keep working. Future devices will need pairing unless you turn sign-in
              back on.
            </p>
          </Confirm>
        </>
      )}
    </div>
  );
}
