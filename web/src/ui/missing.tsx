// Why everything is blocked when this device is missing another device's
// rules, and the way out for a device that is gone: giving up its missing
// rules (`docs/protocol.md`, "Giving up a revoked device's missing rules").

import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { MissingRules, ReleaseInfo } from '../api/types';
import { clock, date } from '../lib/format';
import { useLoad } from '../state/hooks';
import { api, connection, now, refreshDevices, refreshRules, rules, webApp, zone } from '../state/store';
import { Confirm } from './common';

function message(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
}

function named(name: string): string {
  return name || 'an unnamed device';
}

export function MissingRulesNotice() {
  // The answer changes when the rules do: rules missing, a release arriving
  // or taking effect all come with a rules change.
  const state = useLoad(() => api.releases(), [rules.value]);
  const [releasing, setReleasing] = useState<MissingRules | null>(null);
  const [keeping, setKeeping] = useState<ReleaseInfo | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const tz = zone.value;
  const t = now.value;
  const data = state.data;
  if (!data) return null;
  const blocking = data.missing.filter((m) => m.blocking);
  const pending = data.releases.filter((r) => !r.cancelled && (r.at === undefined || r.at > t));
  if (blocking.length === 0 && pending.length === 0) return null;
  const canAct = !webApp.value && connection.value !== 'offline';
  const when = (at: number) => `${date(at, tz, t)} at ${clock(at, tz)}`;

  const act = async (call: () => Promise<unknown>, done: () => void) => {
    setBusy(true);
    setError(null);
    try {
      await call();
    } catch (e) {
      setError(message(e));
      setBusy(false);
      return;
    }
    setBusy(false);
    done();
    state.reload();
    void refreshRules();
    void refreshDevices();
  };

  return (
    <>
      {blocking.map((m) => (
        <div key={m.device} class="banner" role="alert">
          <p>
            <strong>Everything is blocked</strong> because {webApp.value ? 'your devices are' : 'this device is'}{' '}
            missing rules from {named(m.name)}.{' '}
            {m.pruned
              ? `${named(m.name)} tried to delete rules it wasn’t allowed to remove, so they can’t be read.`
              : m.unreadable
                ? `Rules from ${named(m.name)} arrived encrypted with a key ${webApp.value ? 'this browser doesn’t' : 'this device doesn’t'} have yet. It requests the key automatically while syncing.`
                : `${named(m.name)} set rules that haven’t synced yet.`}
          </p>
          {m.released_at !== undefined ? (
            <p>Its missing rules are given up on {when(m.released_at)}. Until then everything stays blocked.</p>
          ) : (
            <p>
              The block lifts as soon as they sync. If {named(m.name)} is lost for good, its missing rules can be given
              up instead, which takes seven days.
            </p>
          )}
          {canAct && m.released_at === undefined && (
            <p>
              <button type="button" class="button small" onClick={() => (setError(null), setReleasing(m))}>
                Give up its missing rules…
              </button>
            </p>
          )}
        </div>
      ))}
      {pending.map((r) => (
        <p key={r.event} class="notice" role="note">
          {r.by_name || 'A device'} asked to give up the missing rules of {named(r.device_name)}.{' '}
          {r.at === undefined ? 'Takes effect seven days after syncing.' : `Takes effect on ${when(r.at)}.`}
          {!r.counts_here && ' It doesn’t lift anything here.'}{' '}
          {canAct && r.can_cancel && (
            <button type="button" class="button quiet small" onClick={() => (setError(null), setKeeping(r))}>
              Cancel it…
            </button>
          )}
        </p>
      ))}
      <Confirm
        open={releasing !== null}
        title={`Give up the missing rules of ${named(releasing?.name ?? '')}?`}
        confirm="Give up its missing rules"
        danger
        busy={busy}
        error={error}
        onConfirm={() => releasing && void act(() => api.releaseDevice(releasing.device), () => setReleasing(null))}
        onClose={() => setReleasing(null)}
      >
        <p>
          {releasing && !releasing.revoked && `${named(releasing.name)} is removed from the account first. `}
          This takes seven days from when the relay receives it. Until then everything stays blocked, and any of your
          devices can cancel it.
        </p>
        <p>
          Rules from {named(releasing?.name ?? '')} that haven’t reached any of your devices by then are lost for good:
          a block it set that never arrived won’t apply. Rules from it that did arrive keep applying.
        </p>
      </Confirm>
      <Confirm
        open={keeping !== null}
        title="Cancel giving up these rules?"
        confirm="Cancel it"
        busy={busy}
        error={error}
        onConfirm={() => keeping && void act(() => api.cancelRelease(keeping.event), () => setKeeping(null))}
        onClose={() => setKeeping(null)}
      >
        <p>Everything stays blocked until the missing rules of {named(keeping?.device_name ?? '')} arrive, or until they are given up again.</p>
      </Confirm>
    </>
  );
}
