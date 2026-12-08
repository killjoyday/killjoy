import { expect, test } from "vitest";
import { KilljoyClient, MemoryStorage } from "../../src/index.ts";

test("memory storage keeps, replaces and removes values", async () => {
  const storage = new MemoryStorage();
  expect(await storage.get("a")).toBeUndefined();
  await storage.set("a", "1");
  await storage.set("a", "2");
  expect(await storage.get("a")).toBe("2");
  await storage.remove("a");
  expect(await storage.get("a")).toBeUndefined();
});

test("a client keeps one identity per storage, and forgets it when asked", async () => {
  const storage = new MemoryStorage();
  const first = await KilljoyClient.open({ storage });
  const again = await KilljoyClient.open({ storage });
  expect(again.clientId).toBe(first.clientId);
  expect(again.identity.encKeyB64).toBe(first.identity.encKeyB64);
  expect((await KilljoyClient.open({ storage: new MemoryStorage() })).clientId).not.toBe(first.clientId);
  await first.forget();
  expect((await KilljoyClient.open({ storage })).clientId).not.toBe(first.clientId);
});
