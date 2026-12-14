// Synthetic day. All decisions about which events to send happen before signing.
// The storage experiments see only signed envelopes with opaque random bodies.
import { b64, Identity, randomBytes, randomId, signEvent, type Envelope } from "../../test/client.ts";

export const cases = {
  idle:   { hours: 8, switches: 0, contributions: 0, devices: 1, offline: 0, active: false },
  light:  { hours: 2, switches: 12, contributions: 0, devices: 1, offline: 0, active: true },
  base:   { hours: 8, switches: 60, contributions: 60, devices: 1, offline: 0, active: true },
  heavy:  { hours: 8, switches: 300, contributions: 60, devices: 1, offline: 0, active: true },
  multi:  { hours: 8, switches: 60, contributions: 60, devices: 3, offline: 0, active: true },
  catchup:{ hours: 8, switches: 60, contributions: 60, devices: 1, offline: 240, active: true },
  shared: { hours: 8, switches: 60, contributions: 240, devices: 2, offline: 0, active: true },
};
export type Scenario = keyof typeof cases;
export type Stamped = Envelope & { seq: number; received: number };

export async function replay(name: Scenario, localDetail = false) {
  const c = cases[name];
  const state = randomId("s_");
  const summary = randomId("s_");
  const batches: Stamped[][] = [];
  const keys = new Map<string, string>();
  for (let i = 0; i < c.devices; i++) {
    const device = await Identity.generate();
    keys.set(device.client, device.signKey);
    const detail = randomId("s_");
    const slots = Array.from({ length: 4 }, () => b64(randomBytes(16)));
    const event = (stream: string, slot?: string, bytes = 256) =>
      signEvent(device, { stream, slot, body: randomBytes(bytes) });
    async function send(ms: number, pending: Promise<Envelope>[]) {
      const received = 1_790_035_200_000 + ms + i;
      batches.push((await Promise.all(pending)).map(e => ({ ...e, received, seq: 0 })));
    }
    const duration = c.hours * 3600000;
    for (let ms = 0; ms < duration; ms += 300000) {
      const batch = [event(state, slots[0])];
      if (c.active) {
        if (localDetail) batch.push(event(summary, slots[1], 320));
        else batch.push(event(summary, slots[1]), event(summary, slots[2]));
      }
      await send(ms, batch);
    }
    for (let j = 0; j < c.contributions; j++) {
      await send(j * 60000, [event(state, slots[3])]);
    }
    if (!localDetail) {
      for (let j = 0; j < c.switches; j++) {
        await send(Math.floor(j * duration / c.switches), [event(detail), event(detail)]);
      }
      for (let n = c.offline * 2; n > 0; n -= 256) {
        await send(duration, Array.from({ length: Math.min(256, n) }, () => event(detail)));
      }
    }
  }
  batches.sort((a, b) => a[0]!.received - b[0]!.received);
  let seq = 0;
  for (const batch of batches) for (const event of batch) event.seq = ++seq;
  return { batches, keys };
}
