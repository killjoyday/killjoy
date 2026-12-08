import { expect, test } from "vitest";
import { IndexedDbStorage, KilljoyClient } from "../../src/index.ts";

test("IndexedDB storage keeps values across connections", async () => {
  const name = `killjoy-test-${Math.random()}`;
  const storage = new IndexedDbStorage(name);
  expect(await storage.get("a")).toBeUndefined();
  await storage.set("a", "1");
  await storage.set("b", "2");
  await storage.set("a", "3");
  await storage.remove("b");
  await storage.close();
  const reopened = new IndexedDbStorage(name);
  expect(await reopened.get("a")).toBe("3");
  expect(await reopened.get("b")).toBeUndefined();
  await reopened.close();
});

test("a client's identity survives in IndexedDB", async () => {
  const name = `killjoy-test-${Math.random()}`;
  const first = await KilljoyClient.open({ storage: new IndexedDbStorage(name) });
  const again = await KilljoyClient.open({ storage: new IndexedDbStorage(name) });
  expect(again.clientId).toBe(first.clientId);
});
