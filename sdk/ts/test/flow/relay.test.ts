// The SDK's own walk through every endpoint of the relay API, in the order
// "Relay API" in docs/protocol.md lists them, against a running relay.

import { describe, expect, test } from "vitest";
import {
  ALL_STREAMS,
  AccountSecret,
  EncKeyPair,
  GrantSet,
  Identity,
  KilljoyError,
  PairingSecret,
  REVOCATION,
  RelayClient,
  RelayError,
  STREAM_KEY,
  b64,
  decodeEvent,
  newAccountId,
  newEventId,
  newExtStreamId,
  randomBytes,
  sealEvent,
  personIdFor,
  signGrant,
  signPayload,
  unwrapStreamKey,
  wrapStreamKey,
  type Envelope,
} from "../../src/index.ts";
import { RELAY, SIGNUP_TOKEN, until } from "../support/env.ts";

async function refusal(promise: Promise<unknown>): Promise<RelayError> {
  const error = await promise.then(
    () => undefined,
    (e: unknown) => e,
  );
  expect(error).toBeInstanceOf(RelayError);
  return error as RelayError;
}

declare const __KILLJOY_TEST_ACCOUNT__: string;

describe("every relay endpoint", () => {
  const root = Identity.generate();
  const relay = new RelayClient({ baseUrl: RELAY, identity: root });
  const account = __KILLJOY_TEST_ACCOUNT__ || newAccountId();
  // The person key signs the root grant once; only its public half stays in the grants.
  const personKey = Identity.generate();
  const person = personIdFor(personKey.signKey);
  const secret = AccountSecret.generate();
  const summary = secret.streamId("summary");
  const streamKey = EncKeyPair.generate();
  const app = Identity.generate();
  const appRelay = new RelayClient({ baseUrl: RELAY, identity: app });
  const appStream = newExtStreamId();
  let rootGrant = "";

  const grantFor = (identity: Identity, extra: object, personSigner?: Identity) => {
    const payload = {
      v: 2,
      account,
      client: identity.client,
      sign_key: identity.signKeyB64,
      enc_key: identity.encKeyB64,
      person,
      person_key: personKey.signKeyB64,
      issued_at: relay.now(),
      expires_at: null,
      issuer: root.client,
      kind: "app" as const,
      ...extra,
    };
    return signGrant(root, payload, personSigner);
  };

  test("GET /time and the clock offset", async () => {
    const now = await relay.time();
    expect(Math.abs(now - Date.now())).toBeLessThan(60_000);
    const clock = await relay.syncClock();
    expect(clock.relayNow).toBeGreaterThan(0);
    expect(Math.abs(relay.now() - Date.now() - clock.offsetMs)).toBeLessThan(50);
  });

  test("pairing mailbox: PUT and GET request and response", async () => {
    const pairing = PairingSecret.generate();
    expect((await refusal(relay.getPairingRequest(pairing.id()))).relayCode).toBe("not_found");
    const request = { sign_key: app.signKeyB64, enc_key: app.encKeyB64, name: "walk", kind: "app" as const };
    await relay.putPairingRequest(pairing.id(), pairing.sealRequest(request));
    expect(pairing.openRequest(await relay.getPairingRequest(pairing.id()))).toEqual(request);
    expect((await refusal(relay.getPairingResponse(pairing.id()))).relayCode).toBe("not_found");
    const junk = b64(randomBytes(64));
    await relay.putPairingResponse(pairing.id(), junk);
    expect(await relay.getPairingResponse(pairing.id())).toBe(junk);
    // The box is opaque to the relay, and only the code opens it.
    expect(() => pairing.openResponse(junk)).toThrow(KilljoyError);
  });

  test("POST /accounts and GET /accounts/{a}", async () => {
    const rootExtra = {
      kind: "device",
      streams: { [ALL_STREAMS]: ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
      issue: true,
    };
    rootGrant = grantFor(root, rootExtra, personKey);
    const wrongToken = await refusal(relay.createAccount(account, rootGrant, "not the token"));
    expect(wrongToken.relayCode).toBe("forbidden");
    expect(wrongToken.status).toBe(403);
    const created = await relay.createAccount(account, rootGrant, SIGNUP_TOKEN);
    expect(created).toEqual({ account, roots: [root.signKeyB64], created_at: created.created_at });
    expect(await relay.getAccount(account)).toEqual(created);
    expect((await refusal(relay.createAccount(account, rootGrant, SIGNUP_TOKEN))).relayCode).toBe("conflict");
  });

  test("a wrong clock is corrected from the relay's and the request retried", async () => {
    // A machine whose clock is an hour off still gets through: the first
    // signature is refused, the offset measured, and the second accepted.
    const skewed = new RelayClient({ baseUrl: RELAY, identity: root, now: () => Date.now() + 3_600_000 });
    expect((await skewed.getAccount(account)).account).toBe(account);
    expect(Math.abs(skewed.offsetMs + 3_600_000)).toBeLessThan(5_000);
  });

  test("a client with no grant is unauthenticated", async () => {
    const error = await refusal(appRelay.getAccount(account));
    expect(error.relayCode).toBe("unauthenticated");
    expect(error.code).toBe("relay");
    expect(error.retryable).toBe(false);
  });

  test("POST and GET grants", async () => {
    const grant = grantFor(app, { streams: { [appStream]: ["append", "read"], [summary]: ["read"] } });
    const registeredAt = await relay.registerGrant(account, grant);
    expect(registeredAt).toBeGreaterThan(0);
    const listed = await appRelay.listGrants(account);
    expect(listed.grants.map((entry) => entry.grant)).toEqual([rootGrant, grant]);
    expect(listed.grants[1]!.registered_at).toBe(registeredAt);
    expect(listed.revocations).toEqual([]);
    // An app may not issue grants.
    const self = signGrant(app, {
      v: 2,
      account,
      client: app.client,
      sign_key: app.signKeyB64,
      enc_key: app.encKeyB64,
      kind: "app",
      person,
      person_key: personKey.signKeyB64,
      streams: { [ALL_STREAMS]: ["read"] },
      issued_at: relay.now(),
      expires_at: null,
      issuer: app.client,
    });
    expect((await refusal(appRelay.registerGrant(account, self))).relayCode).toBe("forbidden");
  });

  test("PUT stream keys, GET streams, PUT and GET wrapped keys", async () => {
    const record = (stream: string, key: EncKeyPair) =>
      signPayload(root, STREAM_KEY, {
        v: 1,
        account,
        stream,
        epoch: 1,
        enc_key: key.publicKeyB64,
        issued_at: relay.now(),
        issuer: root.client,
      });
    const summaryRecord = record(summary, streamKey);
    expect(await relay.putStreamKey(account, summary, 1, summaryRecord)).toBeGreaterThan(0);
    const appKey = EncKeyPair.generate();
    const appRecord = record(appStream, appKey);
    await relay.putStreamKey(account, appStream, 1, appRecord);
    // An epoch's key can't be replaced.
    expect((await refusal(relay.putStreamKey(account, summary, 1, record(summary, EncKeyPair.generate())))).relayCode).toBe("conflict");
    // Only devices announce keys.
    expect((await refusal(appRelay.putStreamKey(account, appStream, 2, appRecord))).relayCode).toBe("forbidden");

    const hidden = newExtStreamId();
    await relay.putStreamKey(account, hidden, 1, record(hidden, EncKeyPair.generate()));
    expect((await relay.listStreams(account)).map((entry) => entry.stream).sort()).toEqual([summary, appStream, hidden].sort());
    // The app is told only about the streams its grant names.
    const visible = await appRelay.listStreams(account);
    expect(visible.map((entry) => entry.stream).sort()).toEqual([summary, appStream].sort());
    expect(visible.find((entry) => entry.stream === summary)).toEqual({ stream: summary, epoch: 1, record: summaryRecord });

    expect((await refusal(appRelay.getWrappedKey(account, summary, 1))).relayCode).toBe("not_found");
    await relay.putWrappedKey(account, summary, 1, app.client, wrapStreamKey(streamKey, summary, 1, app.client, app.encKey));
    await relay.putWrappedKey(account, appStream, 1, app.client, wrapStreamKey(appKey, appStream, 1, app.client, app.encKey));
    const unwrapped = unwrapStreamKey(app, await appRelay.getWrappedKey(account, summary, 1), summary, 1);
    expect(unwrapped.publicKeyB64).toBe(streamKey.publicKeyB64);
    // A device may fetch another reader's wrap; the reader only its own.
    expect(await relay.getWrappedKey(account, summary, 1, app.client)).toBeTypeOf("string");
    expect((await refusal(appRelay.getWrappedKey(account, summary, 1, root.client))).relayCode).toBe("forbidden");
  });

  const seal = (sender: Identity, stream: string, key: Uint8Array, type: string, slotKey?: string): Envelope =>
    sealEvent({
      sender,
      stream,
      epoch: 1,
      streamKey: key,
      id: newEventId(relay.now()),
      slotKey,
      body: { type, time: relay.now(), data: { day: "2026-12-06", category: "video", seconds: 60 } },
    });

  test("POST and GET events, and the subscription with resume", async () => {
    const received: Envelope[] = [];
    const hellos: number[] = [];
    const subscription = appRelay.subscribe(account, {
      onEvents: (events) => received.push(...events),
      onHello: (hello) => hellos.push(hello.head),
    });
    await until(() => hellos.length > 0, "the hello");
    expect((await appRelay.listGrants(account)).grants.length).toBeGreaterThan(0);
    expect((await appRelay.listStreams(account)).length).toBeGreaterThan(0);

    const first = seal(root, summary, streamKey.publicKey, "core/total", "total/2026-12-06/video");
    const appended = await relay.appendEvents(account, [first]);
    expect(appended.rejected).toEqual([]);
    expect(appended.accepted).toEqual([{ id: first.id, seq: appended.accepted[0]!.seq, received: appended.accepted[0]!.received }]);
    await until(() => received.length === 1, "the live event");
    expect(received[0]!.id).toBe(first.id);
    expect(subscription.after).toBe(appended.accepted[0]!.seq);

    // The app may read the summary but not write it, and may not write as
    // someone else. Each bad event is rejected by itself.
    const forbidden = seal(app, summary, streamKey.publicKey, "core/total");
    const unannounced = { ...seal(root, summary, streamKey.publicKey, "core/total"), epoch: 9 };
    const mixed = await appRelay.appendEvents(account, [forbidden]);
    expect(mixed.accepted).toEqual([]);
    expect(mixed.rejected).toEqual([{ id: forbidden.id, code: "forbidden" }]);
    const bad = await relay.appendEvents(account, [unannounced]);
    expect(bad.accepted).toEqual([]);
    expect(bad.rejected[0]!.id).toBe(unannounced.id);

    const page = await appRelay.fetchEvents(account, { after: 0, limit: 10, streams: [summary] });
    expect(page.events.map((event) => event.id)).toEqual([first.id]);
    expect(page.more).toBe(false);
    expect(page.next).toBe(appended.accepted[0]!.seq);
    const grants = new GrantSet(account, [root.signKeyB64]);
    for (const { grant, registered_at } of (await appRelay.listGrants(account)).grants) grants.addGrant(grant, registered_at);
    grants.verifyEvent(page.events[0]!, page.events[0]!.received!);
    expect(decodeEvent(page.events[0]!, grants.signKey(root.client)!, streamKey).body.type).toBe("core/total");
    expect((await refusal(appRelay.fetchEvents(account, { streams: [newExtStreamId()] }))).relayCode).toBe("forbidden");
    expect((await refusal(appRelay.fetchEvents(account, { limit: -1 }))).relayCode).toBe("bad_request");

    // A subscription opened later resumes after what was already seen.
    subscription.close();
    expect(await subscription.ended).toBeUndefined();
    const second = seal(root, summary, streamKey.publicKey, "core/total", "total/2026-12-06/video");
    await relay.appendEvents(account, [second]);
    const resumed: Envelope[] = [];
    const again = appRelay.subscribe(account, { after: subscription.after, onEvents: (events) => resumed.push(...events) });
    await until(() => resumed.length > 0, "the backlog");
    expect(resumed.map((event) => event.id)).toEqual([second.id]);
    again.close();
  });

  test("a dropped connection is resumed without repeating or losing events", async () => {
    // A WebSocket factory that lets the test cut the connection. The relay
    // doesn't answer a client's close frame, so a real close takes seconds
    // to be noticed; the test reports the loss to the SDK itself.
    const sockets: { socket: WebSocket; drop: () => void }[] = [];
    const flaky = new RelayClient({
      baseUrl: RELAY,
      identity: app,
      webSocket: (url) => {
        const socket = new WebSocket(url);
        const closeListeners: ((event: { code?: number }) => void)[] = [];
        sockets.push({
          socket,
          drop: () => {
            socket.close();
            for (const listener of closeListeners) listener({ code: 1006 });
          },
        });
        return {
          send: (data) => socket.send(data),
          close: (code, reason) => socket.close(code, reason),
          addEventListener: (type, listener) => {
            if (type === "close") closeListeners.push(listener);
            else socket.addEventListener(type, listener);
          },
        };
      },
    });
    const received: Envelope[] = [];
    const drops: number[] = [];
    const subscription = flaky.subscribe(account, {
      onEvents: (events) => received.push(...events),
      onDisconnect: (_error, retryInMs) => drops.push(retryInMs),
      initialBackoffMs: 50,
    });
    // The two totals so far share a slot, so the newer replaced the older.
    await until(() => received.length >= 1, "the backlog");
    const before = received.length;
    sockets[0]!.drop();
    const third = seal(root, summary, streamKey.publicKey, "core/total", "total/2026-12-06/video");
    await relay.appendEvents(account, [third]);
    await until(() => received.length > before, "the event sent while disconnected");
    expect(received.slice(before).map((event) => event.id)).toEqual([third.id]);
    expect(new Set(received.map((event) => event.id)).size).toBe(received.length);
    expect(drops.length).toBe(1);
    expect(drops[0]).toBeGreaterThanOrEqual(25);
    expect(sockets.length).toBe(2);
    subscription.close();
  });

  test("POST revocations ends the client's access and its subscription", async () => {
    const subscription = appRelay.subscribe(account, { onEvents: () => {}, initialBackoffMs: 50 });
    const revocation = signPayload(root, REVOCATION, {
      v: 1,
      account,
      client: app.client,
      revoked_at: relay.now(),
      issuer: root.client,
    });
    expect(await relay.registerRevocation(account, revocation)).toBeGreaterThan(0);
    const ended = await subscription.ended;
    expect(ended?.code).toBe("revoked");
    expect((await refusal(appRelay.listGrants(account))).relayCode).toBe("unauthenticated");
    expect((await relay.listGrants(account)).revocations.map((entry) => entry.revocation)).toEqual([revocation]);
    // A subscription a revoked client tries to open is not retried forever.
    const refused = appRelay.subscribe(account, { onEvents: () => {}, initialBackoffMs: 50 });
    expect((await refused.ended)?.code).toBe("revoked");
  });
});
