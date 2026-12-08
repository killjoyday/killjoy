import { useEffect, useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { AccountLinkState, AccountSignInStatus, LinkPurpose } from '../api/types';
import { clock, relative } from '../lib/format';
import { href } from '../lib/route';
import { api, now, refreshDevices, refreshStatus, status, webApp, zone } from '../state/store';
import { Confirm, Loading } from '../ui/common';

function message(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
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
              Sign-in is managed from one of your devices. See what this browser can do under{' '}
              <a href={href('browser')}>This browser</a>.
            </p>
          </div>
        </header>
      </div>
    );
  }
  return <DeviceAccount />;
}

function DeviceAccount() {
  const s = status.value;
  const [info, setInfo] = useState<AccountSignInStatus | null>(null);
  const [link, setLink] = useState<AccountLinkState | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [confirmDetach, setConfirmDetach] = useState(false);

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
              ? `Signed in to account ${next.account}.`
              : `Sign-in attached to account ${next.account}.`,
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

  const startLink = async (purpose: LinkPurpose) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const started = await api.startAccountLink({ purpose });
      setLink({
        state: 'waiting',
        id: started.id,
        url: started.url,
        check_code: started.check_code,
        purpose: started.purpose,
        expires_at: started.expires_at,
      });
      // Open in a new tab when allowed; the URL is also shown below.
      try {
        window.open(started.url, '_blank', 'noopener,noreferrer');
      } catch {
        // Blocked popups still leave the clickable URL below.
      }
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const cancelLink = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.cancelAccountLink();
      setLink(null);
      setNotice('Cancelled the sign-in link.');
      await loadStatus();
    } catch (e) {
      if (e instanceof ApiError && e.kind === 'not_found') setLink(null);
      else setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const detach = async () => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await api.detachAccount();
      setConfirmDetach(false);
      setNotice('Detached sign-in. Stream keys were rotated; new devices will need pairing unless you attach a sign-in again.');
      await Promise.all([refreshStatus(), refreshDevices(), loadStatus()]);
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const waiting = link?.state === 'waiting' ? link : null;

  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>Account</h1>
          <p>Sign-in for this account: join new devices without pairing, attach a sign-in, or detach it.</p>
        </div>
      </header>

      {loading && !info ? (
        <Loading what="Loading sign-in status" />
      ) : (
        <>
          <section class="section" aria-labelledby="sign-in-state">
            <div class="section-head">
              <h2 id="sign-in-state">Sign-in</h2>
            </div>
            <dl class="kv">
              <dt>Status</dt>
              <dd>
                {!info?.has_account
                  ? 'Not signed in (this device has no account yet)'
                  : info.signed_in
                    ? 'Signed in'
                    : 'Not signed in (account uses pairing only)'}
              </dd>
              {s?.account && !s.account.revoked && (
                <>
                  <dt>Account</dt>
                  <dd>
                    <code>{s.account.account}</code> on <code>{s.account.relay}</code>
                  </dd>
                </>
              )}
              {info?.signed_in && info.keeper && (
                <>
                  <dt>Keeper</dt>
                  <dd>
                    <code>{info.keeper}</code>{' '}
                    <span class="muted">(kept in your sign-in bundle; never listed under Devices)</span>
                  </dd>
                </>
              )}
              {info?.accounts_url && (
                <>
                  <dt>Service</dt>
                  <dd>
                    <code>{info.accounts_url}</code>
                  </dd>
                </>
              )}
            </dl>
            <p class="small muted measure" style={{ marginTop: '12px' }}>
              In default sign-in mode, the accounts service holds the sign-in bundle and could read your account’s data;
              passkey lock keeps the bundle encrypted under your passkey so the service can’t open it.
            </p>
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
            <section class="section" aria-labelledby="sign-in-link">
              <div class="section-head">
                <h2 id="sign-in-link">Confirm in your browser</h2>
              </div>
              <div class="pairing measure" aria-live="polite">
                <p>
                  Open{' '}
                  <a href={waiting.url} target="_blank" rel="noopener noreferrer">
                    {waiting.url}
                  </a>{' '}
                  and check that the browser page shows this exact code before confirming:
                </p>
                <p class="pairing-code" aria-label={`Check code ${waiting.check_code.split('').join(' ')}`}>
                  {waiting.check_code}
                </p>
                <p class="muted">
                  {waiting.expires_at <= now.value
                    ? 'This link has expired.'
                    : `Waiting for confirmation. Expires at ${clock(waiting.expires_at, zone.value)} (${relative(waiting.expires_at, now.value)}).`}
                </p>
                <div class="row" style={{ marginTop: '12px' }}>
                  <a class="button primary" href={waiting.url} target="_blank" rel="noopener noreferrer">
                    Open sign-in page
                  </a>
                  <button type="button" class="button quiet" disabled={busy} onClick={() => void cancelLink()}>
                    {busy ? 'Cancelling…' : 'Cancel link'}
                  </button>
                </div>
              </div>
            </section>
          ) : info ? (
            <section class="section" aria-labelledby="sign-in-actions">
              <div class="section-head">
                <h2 id="sign-in-actions">{info.has_account ? 'Manage sign-in' : 'Get started'}</h2>
              </div>
              {!info.has_account ? (
                <div class="measure">
                  <p class="muted">
                    Sign in to join an existing account, or create a new account. You can also pair from another device
                    with no sign-in under <a href={href('devices')}>Devices</a>.
                  </p>
                  <div class="row" style={{ marginTop: '12px' }}>
                    <button type="button" class="button primary" disabled={busy} onClick={() => void startLink('join')}>
                      Sign in
                    </button>
                    <button type="button" class="button" disabled={busy} onClick={() => void startLink('attach')}>
                      Create account
                    </button>
                  </div>
                </div>
              ) : info.signed_in ? (
                <div class="measure">
                  <p class="muted">
                    This account has a sign-in attached. Detaching revokes the keeper and rotates every stream key;
                    devices already on your account keep working.
                  </p>
                  <div class="row" style={{ marginTop: '12px' }}>
                    <button
                      type="button"
                      class="button danger"
                      disabled={busy}
                      onClick={() => setConfirmDetach(true)}
                    >
                      Detach sign-in…
                    </button>
                    {info.can_attach && (
                      <button
                        type="button"
                        class="button quiet"
                        disabled={busy}
                        onClick={() => void startLink('attach')}
                      >
                        Replace sign-in
                      </button>
                    )}
                  </div>
                </div>
              ) : info.can_attach ? (
                <div class="measure">
                  <p class="muted">
                    Attach a sign-in so new devices and the web app can join without typing a pairing code.
                  </p>
                  <div class="row" style={{ marginTop: '12px' }}>
                    <button
                      type="button"
                      class="button primary"
                      disabled={busy}
                      onClick={() => void startLink('attach')}
                    >
                      Attach sign-in
                    </button>
                  </div>
                </div>
              ) : (
                <p class="muted measure">
                  {info.attach_blocked_reason ?? 'This device cannot attach a sign-in right now.'}
                </p>
              )}
            </section>
          ) : null}

          <Confirm
            open={confirmDetach}
            title="Detach sign-in?"
            confirm="Detach sign-in"
            danger
            busy={busy}
            error={error}
            onConfirm={detach}
            onClose={() => setConfirmDetach(false)}
          >
            <p>
              This revokes the sign-in keeper on the relay and rotates every stream key, so the accounts service’s
              stored bundle can no longer read new events or admit new devices.
            </p>
            <p>
              Devices already on your account stay signed in. Future devices will need a pairing code unless you attach
              a sign-in again.
            </p>
          </Confirm>
        </>
      )}
    </div>
  );
}
