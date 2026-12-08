// Smoke test for a deployed relay. Run with Node 22.18 or later:
//
//   set -a; . ~/.config/killjoy/relay.env; set +a; node scripts/smoke.ts
//
// It checks the clock, creates a throwaway account, announces a stream key,
// opens a subscription, appends an event, reads it back and waits for it to
// arrive live. It prints no secrets.

import { createTestAccount, randomId, signEvent, signStreamKey } from "../test/client.ts";

const base = process.env.KILLJOY_RELAY_URL?.replace(/\/$/, "");
if (!base) throw new Error("set KILLJOY_RELAY_URL");

function check(ok: unknown, what: string): void {
  if (!ok) throw new Error(`smoke test failed: ${what}`);
  console.log(`ok  ${what}`);
}

const time = (await (await fetch(`${base}/v1/time`)).json()) as { now: number };
check(Math.abs(time.now - Date.now()) < 60_000, `GET /v1/time (skew ${time.now - Date.now()} ms)`);

const t = await createTestAccount(base, undefined, process.env.KILLJOY_SIGNUP_TOKEN);
check(t.created.status === 201, `POST /v1/accounts (${t.created.status}) ${t.account}`);

const stream = randomId("s_");
const announced = await t.client.announceKey(t.account, stream, 1, await signStreamKey(t.root, t.account, stream, 1));
check(announced.status === 201, `PUT stream key (${announced.status})`);

const ws = new WebSocket(base.replace(/^http/, "ws") + (await t.client.subscribePath(t.account)));
const messages: Array<{ t: string; events?: Array<{ id: string }> }> = [];
ws.addEventListener("message", (event) => messages.push(JSON.parse(String(event.data))));
await new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve);
  ws.addEventListener("error", reject);
});
const waitFor = async (pred: (m: (typeof messages)[number]) => boolean, what: string) => {
  for (let i = 0; i < 100; i++) {
    if (messages.some(pred)) return check(true, what);
    await new Promise((r) => setTimeout(r, 100));
  }
  check(false, what);
};
await waitFor((m) => m.t === "hello", "subscribe: hello");

const event = await signEvent(t.root, { stream });
const appended = await t.client.append(t.account, [event]);
check(appended.status === 200 && appended.body.accepted.length === 1, `POST events (seq ${appended.body.accepted[0]?.seq})`);

const read = await t.client.read(t.account);
check(read.status === 200 && read.body.events[0]?.id === event.id, "GET events");

await waitFor((m) => m.t === "events" && m.events?.[0]?.id === event.id, "subscribe: live event");
ws.send(JSON.stringify({ t: "ping" }));
await waitFor((m) => m.t === "pong", "subscribe: ping/pong");
ws.close();
