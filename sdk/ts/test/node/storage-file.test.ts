import { mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterAll, expect, test } from "vitest";
import { KilljoyClient } from "../../src/index.ts";
import { FileStorage } from "../../src/storage-file.ts";

// Under the package, not the shared /tmp.
const dir = await mkdtemp(join(import.meta.dirname, "../../.scratch-files-"));
afterAll(() => rm(dir, { recursive: true, force: true }));

test("file storage writes one private file and reads it back", async () => {
  const path = join(dir, "nested", "client.json");
  const storage = new FileStorage(path);
  expect(await storage.get("a")).toBeUndefined();
  await Promise.all([storage.set("a", "1"), storage.set("b", "2"), storage.set("c", "3")]);
  await storage.remove("b");
  expect((await stat(path)).mode & 0o777).toBe(0o600);
  expect(JSON.parse(await readFile(path, "utf8"))).toEqual({ a: "1", c: "3" });
  const reopened = new FileStorage(path);
  expect(await reopened.get("a")).toBe("1");
  expect(await reopened.get("b")).toBeUndefined();
});

test("a client's identity survives in a file", async () => {
  const path = join(dir, "identity.json");
  const first = await KilljoyClient.open({ storage: new FileStorage(path) });
  const again = await KilljoyClient.open({ storage: new FileStorage(path) });
  expect(again.clientId).toBe(first.clientId);
});

test("a file that is not a client file is refused, not overwritten", async () => {
  const path = join(dir, "other.json");
  await writeFile(path, "important notes, not JSON");
  const storage = new FileStorage(path);
  await expect(storage.get("a")).rejects.toThrow(/not a Killjoy client file/);
  await expect(storage.set("a", "1")).rejects.toThrow(/not a Killjoy client file/);
  expect(await readFile(path, "utf8")).toBe("important notes, not JSON");
});
