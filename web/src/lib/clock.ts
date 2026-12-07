import type { Status } from '../api/types';
import { durationWords } from './format';

/** Within this, Mast's clock and the device's agree well enough to say so. */
const AGREE_MS = 2000;
/** Behind by this much with nothing correcting it, the person is told what to do. */
export const ADVISE_MS = 60_000;

/**
 * How Mast's clock compares with the device's, in words. Mast never takes
 * the device's clock as the truth (someone can set it), so this only
 * describes the difference and what keeps Mast's own clock right.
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

/** Whether to tell the person why Mast's clock is behind and what to do. */
export function clockNeedsAdvice(s: Pick<Status, 'clock'>): boolean {
  return !s.clock.corrected && s.clock.ahead_ms >= ADVISE_MS;
}
