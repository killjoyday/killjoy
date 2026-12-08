import type { Status } from '../api/types';
import { durationWords } from './format';

/** Within this, Killjoy's clock and the device's agree well enough to say so. */
const AGREE_MS = 2000;
/** Behind by this much with nothing correcting it, the person is told what to do. */
export const ADVISE_MS = 60_000;
/** Behind by this much with nothing correcting it, Today warns as well as Settings. */
export const WARN_MS = 5 * 60_000;

/**
 * How Killjoy's clock compares with the device's, in words. Killjoy never takes
 * the device's clock as the truth (someone can set it), so this only
 * describes the difference and what keeps Killjoy's own clock right.
 */
export function clockWords(s: Pick<Status, 'account' | 'clock'>): string {
  const { ahead_ms: ahead, corrected, time_relay: relay } = s.clock;
  const gap = durationWords(Math.abs(ahead));
  const compared =
    Math.abs(ahead) < AGREE_MS
      ? 'Agrees with this device’s clock'
      : ahead > 0
        ? `${gap} behind this device’s clock`
        : `${gap} ahead of this device’s clock`;
  if (s.account && corrected) return `${compared}; the account’s relay keeps it right`;
  if (!s.account && relay) return `${compared}; kept right by asking ${relay} the time`;
  if (!s.account && corrected) return `${compared}; kept right by the time this device gets from the network`;
  return `${compared}; nothing corrects it`;
}

/** Whether to tell the person why Killjoy's clock is behind and what to do. */
export function clockNeedsAdvice(s: Pick<Status, 'clock'>): boolean {
  return !s.clock.corrected && s.clock.ahead_ms >= ADVISE_MS;
}

/** Whether Today should warn that Killjoy's clock is behind (matches Android `ClockWords.needsWarning`). */
export function clockNeedsWarning(s: Pick<Status, 'clock'>): boolean {
  return !s.clock.corrected && s.clock.ahead_ms >= WARN_MS;
}

/** Plain warning for Today when Killjoy's clock is behind (whole minutes, matching Android `ClockWords.warning`). */
export function clockWarning(s: Pick<Status, 'clock'> & { capabilities?: { platform?: string } }): string {
  const mins = Math.floor(s.clock.ahead_ms / 60_000) * 60_000;
  const isBrowser = s.capabilities?.platform === 'browser' || s.capabilities?.platform === 'extension';
  return `Schedules and daily resets are running ${durationWords(mins)} late because Killjoy only counts time while ${isBrowser ? 'this browser' : 'this device'} is on.`;
}
