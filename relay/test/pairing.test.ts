import { runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { b64, base32, randomBytes } from "./client";
import { BASE, fetchRelay } from "./helpers";

const newId = () => base32(randomBytes(10));
const box = (n = 100) => b64(randomBytes(n));

function put(id: string, side: string, body: unknown) {
  return fetchRelay(new Request(`${BASE}/v1/pairings/${id}/${side}`, { method: "PUT", body: JSON.stringify(body) }));
}

async function get(id: string, side: string) {
  const response = await fetchRelay(new Request(`${BASE}/v1/pairings/${id}/${side}`));
  return { status: response.status, body: (await response.json()) as any };
}

describe("pairing mailbox", () => {
  it("carries a request and a response", async () => {
    const id = newId();
    expect((await get(id, "request")).status).toBe(404);
    const request = box();
    expect((await put(id, "request", { box: request })).status).toBe(201);
    expect(await get(id, "request")).toEqual({ status: 200, body: { box: request } });
    expect((await get(id, "response")).status).toBe(404);
    const response = box(2000);
    expect((await put(id, "response", { box: response })).status).toBe(201);
    expect(await get(id, "response")).toEqual({ status: 200, body: { box: response } });
  });

  it("lets each side be written once", async () => {
    const id = newId();
    const first = box();
    await put(id, "request", { box: first });
    expect((await put(id, "request", { box: first })).status).toBe(200);
    const second = await put(id, "request", { box: box() });
    expect(second.status).toBe(409);
    expect(((await second.json()) as any).error.code).toBe("conflict");
    expect((await get(id, "request")).body.box).toBe(first);
  });

  it("checks ids, boxes and sizes", async () => {
    expect((await put("short", "request", { box: box() })).status).toBe(404);
    expect((await put(newId(), "other", { box: box() })).status).toBe(404);
    expect((await put(newId(), "request", { box: "!!" })).status).toBe(400);
    expect((await put(newId(), "request", { box: box(10) })).status).toBe(400);
    expect((await put(newId(), "request", {})).status).toBe(400);
    expect((await put(newId(), "request", { box: box(5000) })).status).toBe(413);
    expect((await put(newId(), "request", { box: box(9000) })).status).toBe(413);
  });

  it("deletes the mailbox after 10 minutes", async () => {
    const id = newId();
    await put(id, "request", { box: box() });
    const stub = env.PAIRING.getByName(id);
    const alarm = await runInDurableObject(stub, (_, state) => state.storage.getAlarm());
    expect(alarm! - Date.now()).toBeGreaterThan(9 * 60_000);
    expect(alarm! - Date.now()).toBeLessThanOrEqual(10 * 60_000);

    expect(await runDurableObjectAlarm(stub)).toBe(true);
    expect((await get(id, "request")).status).toBe(404);
    // The id can be used again afterwards, as a new mailbox.
    expect((await put(id, "request", { box: box() })).status).toBe(201);
  });

  it("treats a mailbox as gone once it is 10 minutes old, even if the alarm is late", async () => {
    const id = newId();
    await put(id, "request", { box: box() });
    const stub = env.PAIRING.getByName(id);
    await runInDurableObject(stub, (_, state) => state.storage.kv.put("created", Date.now() - 10 * 60_000));
    expect((await get(id, "request")).status).toBe(404);
  });
});
