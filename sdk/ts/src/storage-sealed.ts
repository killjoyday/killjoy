// Storage in the browser's IndexedDB with every value encrypted under a
// WebCrypto key that can't be exported.
//
// The key is an AES-GCM key made with `extractable: false` and kept in the
// same database as a CryptoKey object. Scripts on the page's origin can use
// it to decrypt, but no script can read its bytes, so the stored values on
// their own (a copied value, an export of the database's records as text, a
// backup that keeps records but not keys) are ciphertext.
//
// What it does not do: a script running on the origin can still decrypt the
// values through the key, so a cross-site scripting bug is as bad as with
// `IndexedDbStorage`. And browsers write a non-extractable key's bytes to the
// profile on disk with the database, so a copy of the whole browser profile
// carries the key along. See "Key at rest" in docs/web-app.md.

import { b64, fromB64 } from "./encoding.ts";
import { KilljoyError } from "./errors.ts";
import type { Storage } from "./storage.ts";

const VALUES = "values";
const KEYS = "keys";
const KEY_NAME = "wrap";
const PREFIX = "sealed/v1.";

function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(new KilljoyError("invalid_argument", `IndexedDB failed: ${req.error?.message ?? "unknown"}`));
  });
}

export class SealedIndexedDbStorage implements Storage {
  readonly #name: string;
  #db: Promise<IDBDatabase> | undefined;
  #key: Promise<CryptoKey> | undefined;

  /** `name` is the database name. Use one per client identity. */
  constructor(name = "killjoy-client-sealed") {
    this.#name = name;
  }

  #open(): Promise<IDBDatabase> {
    this.#db ??= new Promise((resolve, reject) => {
      if (typeof indexedDB === "undefined") {
        reject(new KilljoyError("invalid_argument", "IndexedDB is not available here"));
        return;
      }
      const req = indexedDB.open(this.#name, 1);
      req.onupgradeneeded = () => {
        req.result.createObjectStore(VALUES);
        req.result.createObjectStore(KEYS);
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(new KilljoyError("invalid_argument", `could not open IndexedDB: ${req.error?.message}`));
    });
    return this.#db;
  }

  /** The wrapping key, made the first time it is needed. */
  #wrapKey(): Promise<CryptoKey> {
    this.#key ??= (async () => {
      const db = await this.#open();
      const found: unknown = await request(db.transaction(KEYS, "readonly").objectStore(KEYS).get(KEY_NAME));
      if (found instanceof CryptoKey) return found;
      const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]);
      // `add` refuses if another tab stored a key meanwhile; use that one.
      try {
        await request(db.transaction(KEYS, "readwrite").objectStore(KEYS).add(key, KEY_NAME));
        return key;
      } catch {
        const winner: unknown = await request(db.transaction(KEYS, "readonly").objectStore(KEYS).get(KEY_NAME));
        if (winner instanceof CryptoKey) return winner;
        throw new KilljoyError("invalid_argument", "could not store the wrapping key");
      }
    })();
    return this.#key;
  }

  async get(key: string): Promise<string | undefined> {
    const db = await this.#open();
    const value: unknown = await request(db.transaction(VALUES, "readonly").objectStore(VALUES).get(key));
    if (typeof value !== "string") return undefined;
    if (!value.startsWith(PREFIX)) throw new KilljoyError("malformed", `stored value of ${key} is not sealed`);
    const [iv, sealed] = value.slice(PREFIX.length).split(".");
    if (iv === undefined || sealed === undefined) throw new KilljoyError("malformed", `stored value of ${key} is malformed`);
    let plain: ArrayBuffer;
    try {
      plain = await crypto.subtle.decrypt(
        { name: "AES-GCM", iv: Uint8Array.from(fromB64(iv)), additionalData: new TextEncoder().encode(key) },
        await this.#wrapKey(),
        Uint8Array.from(fromB64(sealed)),
      );
    } catch {
      // Another key, or a value moved from another name.
      throw new KilljoyError("decrypt", `stored value of ${key} can't be opened with this browser's key`);
    }
    return new TextDecoder().decode(plain);
  }

  async set(key: string, value: string): Promise<void> {
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const sealed = await crypto.subtle.encrypt(
      { name: "AES-GCM", iv, additionalData: new TextEncoder().encode(key) },
      await this.#wrapKey(),
      new TextEncoder().encode(value),
    );
    const db = await this.#open();
    await request(db.transaction(VALUES, "readwrite").objectStore(VALUES).put(`${PREFIX}${b64(iv)}.${b64(new Uint8Array(sealed))}`, key));
  }

  async remove(key: string): Promise<void> {
    const db = await this.#open();
    await request(db.transaction(VALUES, "readwrite").objectStore(VALUES).delete(key));
  }

  /** Every stored key, optionally filtered to those starting with `prefix`. */
  async keys(prefix = ""): Promise<string[]> {
    const db = await this.#open();
    const all = await request(db.transaction(VALUES, "readonly").objectStore(VALUES).getAllKeys());
    return all.filter((k): k is string => typeof k === "string" && k.startsWith(prefix)).sort();
  }

  /**
   * Removes every value and the wrapping key, then the database itself.
   * Nothing stored can be opened in this browser afterwards.
   */
  async destroy(): Promise<void> {
    const db = await this.#open();
    await request(db.transaction(VALUES, "readwrite").objectStore(VALUES).clear());
    await request(db.transaction(KEYS, "readwrite").objectStore(KEYS).clear());
    db.close();
    this.#db = undefined;
    this.#key = undefined;
    await request(indexedDB.deleteDatabase(this.#name) as unknown as IDBRequest<undefined>);
  }

  /** Closes the database, so it can be deleted or reopened elsewhere. */
  async close(): Promise<void> {
    if (!this.#db) return;
    (await this.#db).close();
    this.#db = undefined;
    this.#key = undefined;
  }
}
