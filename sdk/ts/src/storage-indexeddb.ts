// Storage in the browser's IndexedDB. The values are as readable as anything
// else the origin stores: any script running on the page's origin can read
// them, so serve the page with a strict content security policy.

import { KilljoyError } from "./errors.ts";
import type { Storage } from "./storage.ts";

const STORE = "values";

function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(new KilljoyError("invalid_argument", `IndexedDB failed: ${req.error?.message ?? "unknown"}`));
  });
}

export class IndexedDbStorage implements Storage {
  readonly #name: string;
  #db: Promise<IDBDatabase> | undefined;

  /** `name` is the database name. Use one per client identity. */
  constructor(name = "killjoy-client") {
    this.#name = name;
  }

  #open(): Promise<IDBDatabase> {
    this.#db ??= new Promise((resolve, reject) => {
      if (typeof indexedDB === "undefined") {
        reject(new KilljoyError("invalid_argument", "IndexedDB is not available here"));
        return;
      }
      const req = indexedDB.open(this.#name, 1);
      req.onupgradeneeded = () => req.result.createObjectStore(STORE);
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(new KilljoyError("invalid_argument", `could not open IndexedDB: ${req.error?.message}`));
    });
    return this.#db;
  }

  async get(key: string): Promise<string | undefined> {
    const db = await this.#open();
    const value: unknown = await request(db.transaction(STORE, "readonly").objectStore(STORE).get(key));
    return typeof value === "string" ? value : undefined;
  }

  async set(key: string, value: string): Promise<void> {
    const db = await this.#open();
    await request(db.transaction(STORE, "readwrite").objectStore(STORE).put(value, key));
  }

  async remove(key: string): Promise<void> {
    const db = await this.#open();
    await request(db.transaction(STORE, "readwrite").objectStore(STORE).delete(key));
  }

  /** Closes the database, so it can be deleted or reopened elsewhere. */
  async close(): Promise<void> {
    if (!this.#db) return;
    (await this.#db).close();
    this.#db = undefined;
  }
}
