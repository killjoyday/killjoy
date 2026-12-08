import { expect, test } from "vitest";
import { KilljoyClient, SealedIndexedDbStorage } from "../../src/index.ts";

function raw(name: string, key: string): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const open = indexedDB.open(name);
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const get = open.result.transaction("values", "readonly").objectStore("values").get(key);
      get.onsuccess = () => {
        open.result.close();
        resolve(get.result);
      };
      get.onerror = () => reject(get.error);
    };
  });
}

test("sealed storage keeps values across connections and stores only ciphertext", async () => {
  const name = `killjoy-sealed-${Math.random()}`;
  const storage = new SealedIndexedDbStorage(name);
  expect(await storage.get("a")).toBeUndefined();
  await storage.set("a", "secret value");
  await storage.set("b", "2");
  await storage.remove("b");
  await storage.close();

  const stored = await raw(name, "a");
  expect(typeof stored).toBe("string");
  expect(stored as string).toMatch(/^sealed\/v1\./);
  expect(stored as string).not.toContain("secret");

  const reopened = new SealedIndexedDbStorage(name);
  expect(await reopened.get("a")).toBe("secret value");
  expect(await reopened.get("b")).toBeUndefined();
  expect(await reopened.keys()).toEqual(["a"]);
  await reopened.set("cache/1", "one");
  await reopened.set("cache/2", "two");
  expect(await reopened.keys("cache/")).toEqual(["cache/1", "cache/2"]);
  await reopened.destroy();
});

test("the wrapping key can't be exported", async () => {
  const name = `killjoy-sealed-${Math.random()}`;
  const storage = new SealedIndexedDbStorage(name);
  await storage.set("a", "1");
  await storage.close();
  const key = await new Promise<CryptoKey>((resolve, reject) => {
    const open = indexedDB.open(name);
    open.onsuccess = () => {
      const get = open.result.transaction("keys", "readonly").objectStore("keys").get("wrap");
      get.onsuccess = () => {
        open.result.close();
        resolve(get.result as CryptoKey);
      };
      get.onerror = () => reject(get.error);
    };
  });
  expect(key.extractable).toBe(false);
  await expect(crypto.subtle.exportKey("raw", key)).rejects.toThrow();
  await new SealedIndexedDbStorage(name).destroy();
});

test("a value moved to another name doesn't open", async () => {
  const name = `killjoy-sealed-${Math.random()}`;
  const storage = new SealedIndexedDbStorage(name);
  await storage.set("a", "1");
  const sealed = (await raw(name, "a")) as string;
  await new Promise<void>((resolve, reject) => {
    const open = indexedDB.open(name);
    open.onsuccess = () => {
      const put = open.result.transaction("values", "readwrite").objectStore("values").put(sealed, "b");
      put.onsuccess = () => {
        open.result.close();
        resolve();
      };
      put.onerror = () => reject(put.error);
    };
  });
  await expect(storage.get("b")).rejects.toThrow(/can't be opened/);
  await storage.destroy();
});

test("a client's identity survives in sealed storage", async () => {
  const name = `killjoy-sealed-${Math.random()}`;
  const a = new SealedIndexedDbStorage(name);
  const b = new SealedIndexedDbStorage(name);
  const first = await KilljoyClient.open({ storage: a });
  const again = await KilljoyClient.open({ storage: b });
  expect(again.clientId).toBe(first.clientId);
  await a.close();
  await b.destroy();
});
