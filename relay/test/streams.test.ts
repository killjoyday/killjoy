import { describe, expect, it } from "vitest";
import { b64, randomBytes, randomId, signStreamKey } from "./client";
import { addClient, newAccount, newStream, rootOf } from "./helpers";

describe("stream keys", () => {
  it("announces a key once per epoch", async () => {
    const t = await newAccount();
    const stream = randomId("s_");
    const record = await signStreamKey(t.root, t.account, stream, 1);
    const first = await t.client.announceKey(t.account, stream, 1, record);
    expect(first.status).toBe(201);
    const again = await t.client.announceKey(t.account, stream, 1, record);
    expect(again).toEqual({ status: 200, body: first.body });
    const other = await t.client.announceKey(t.account, stream, 1, await signStreamKey(t.root, t.account, stream, 1));
    expect(other.status).toBe(409);
    expect((await t.client.announceKey(t.account, stream, 2, await signStreamKey(t.root, t.account, stream, 2))).status).toBe(201);
  });

  it("checks the record against the path and its signature", async () => {
    const t = await newAccount();
    const stream = randomId("s_");
    const record = await signStreamKey(t.root, t.account, stream, 1);
    expect((await t.client.announceKey(t.account, stream, 2, record)).status).toBe(400);
    expect((await t.client.announceKey(t.account, randomId("s_"), 1, record)).status).toBe(400);
    const tampered = `${record.split(".")[0]}.${b64(randomBytes(64))}`;
    expect((await t.client.announceKey(t.account, stream, 1, tampered)).status).toBe(403);
  });

  it("only lets devices announce, and only issuing devices sign records", async () => {
    const t = await newAccount();
    const stream = randomId("s_");
    const app = await addClient(t, rootOf(t), { streams: { "*": ["append", "read"] } });
    const reply = await app.client.announceKey(t.account, stream, 1, await signStreamKey(t.root, t.account, stream, 1));
    expect(reply.status).toBe(403);
    expect(reply.body.error.code).toBe("forbidden");

    const plainDevice = await addClient(t, rootOf(t), { kind: "device", issue: false });
    const record = await signStreamKey(plainDevice.identity, t.account, stream, 1);
    expect((await t.client.announceKey(t.account, stream, 1, record)).status).toBe(403);
  });

  it("lists the streams the caller may append to or read", async () => {
    const t = await newAccount();
    const [s1, s2, s3] = [await newStream(t), await newStream(t), await newStream(t)];
    await t.client.announceKey(t.account, s1, 2, await signStreamKey(t.root, t.account, s1, 2));
    const app = await addClient(t, rootOf(t), { streams: { [s1]: ["append"], [s2]: ["read"] } });

    const all = await t.client.listStreams(t.account);
    expect(all.body.streams.map((s: { stream: string }) => s.stream).sort()).toEqual([s1, s1, s2, s3].sort());

    const mine = await app.client.listStreams(t.account);
    expect(mine.body.streams.map((s: { stream: string; epoch: number }) => `${s.stream}/${s.epoch}`).sort()).toEqual(
      [`${s1}/1`, `${s1}/2`, `${s2}/1`].sort(),
    );
    expect(mine.body.streams[0].record).toEqual(expect.stringContaining("."));
  });
});

describe("wrapped keys", () => {
  it("stores a wrapped key for a reader", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const reader = await addClient(t, rootOf(t), { streams: { [stream]: ["read"] } });
    const other = await addClient(t, rootOf(t), { streams: { [stream]: ["read"] } });
    const wrapped = b64(randomBytes(80));

    expect((await t.client.putWrapped(t.account, stream, 1, reader.identity.client, wrapped)).status).toBe(200);
    expect(await reader.client.getWrapped(t.account, stream, 1, reader.identity.client)).toEqual({ status: 200, body: { wrapped } });
    expect((await t.client.getWrapped(t.account, stream, 1, reader.identity.client)).body).toEqual({ wrapped });
    expect((await other.client.getWrapped(t.account, stream, 1, reader.identity.client)).status).toBe(403);
    expect((await other.client.getWrapped(t.account, stream, 1, other.identity.client)).status).toBe(404);

    // Re-wrapping replaces the stored value.
    const rewrapped = b64(randomBytes(80));
    await t.client.putWrapped(t.account, stream, 1, reader.identity.client, rewrapped);
    expect((await reader.client.getWrapped(t.account, stream, 1, reader.identity.client)).body).toEqual({ wrapped: rewrapped });
  });

  it("only lets devices store keys, for announced epochs, within the size limit", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const app = await addClient(t, rootOf(t), { streams: { "*": ["append", "read"] } });
    const wrapped = b64(randomBytes(80));
    expect((await app.client.putWrapped(t.account, stream, 1, app.identity.client, wrapped)).status).toBe(403);
    expect((await t.client.putWrapped(t.account, stream, 2, app.identity.client, wrapped)).status).toBe(404);
    expect((await t.client.putWrapped(t.account, stream, 1, app.identity.client, b64(randomBytes(2000)))).status).toBe(413);
    expect((await t.client.putWrapped(t.account, stream, 1, app.identity.client, "not base64!")).status).toBe(400);
  });
});
