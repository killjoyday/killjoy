// Sealed SQLite-backed key-value storage for a connection's Durable Object.
//
// Every value (the SDK identity, account details, cursor and cached events) is
// encrypted with AES-256-GCM under STORE_KEY with the connection id and key
// name as associated data (`docs/connector.md`), so a copy of the Durable
// Object storage alone opens nothing and ciphertext cannot be moved across
// connections or keys.

import type { CacheStorage } from "../../sdk/ts/src/cache.ts";
import { fromB64Exact, fromUtf8, utf8 } from "../../sdk/ts/src/encoding.ts";

const AAD_PREFIX = "killjoy/connector/store/v1";
const NONCE_BYTES = 12;

export function parseStoreKeyBytes(raw: string): Uint8Array<ArrayBuffer> {
  const bytes = fromB64Exact("STORE_KEY", raw.trim(), 32);
  const copy = new Uint8Array(new ArrayBuffer(32));
  copy.set(bytes);
  return copy;
}

export async function importStoreKey(raw: string): Promise<CryptoKey> {
  const bytes = parseStoreKeyBytes(raw);
  try {
    return await crypto.subtle.importKey("raw", bytes, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
  } finally {
    bytes.fill(0);
  }
}

function aadFor(connectionId: string, key: string): Uint8Array<ArrayBuffer> {
  const encoded = utf8(`${AAD_PREFIX}\n${connectionId}\n${key}`);
  const copy = new Uint8Array(new ArrayBuffer(encoded.byteLength));
  copy.set(encoded);
  return copy;
}

export async function sealValue(
  storeKey: CryptoKey,
  connectionId: string,
  key: string,
  plaintext: string,
): Promise<Uint8Array<ArrayBuffer>> {
  const nonce = new Uint8Array(new ArrayBuffer(NONCE_BYTES));
  crypto.getRandomValues(nonce);
  const data = utf8(plaintext);
  const input = new Uint8Array(new ArrayBuffer(data.byteLength));
  input.set(data);
  const ciphertext = new Uint8Array(
    await crypto.subtle.encrypt(
      { name: "AES-GCM", iv: nonce, additionalData: aadFor(connectionId, key) },
      storeKey,
      input,
    ),
  );
  const out = new Uint8Array(new ArrayBuffer(NONCE_BYTES + ciphertext.byteLength));
  out.set(nonce, 0);
  out.set(ciphertext, NONCE_BYTES);
  return out;
}

export async function openValue(
  storeKey: CryptoKey,
  connectionId: string,
  key: string,
  blob: Uint8Array,
): Promise<string> {
  if (blob.byteLength < NONCE_BYTES + 16) {
    throw new Error("sealed value is truncated");
  }
  const nonce = new Uint8Array(new ArrayBuffer(NONCE_BYTES));
  nonce.set(blob.subarray(0, NONCE_BYTES));
  const ciphertext = new Uint8Array(new ArrayBuffer(blob.byteLength - NONCE_BYTES));
  ciphertext.set(blob.subarray(NONCE_BYTES));
  const plaintext = await crypto.subtle.decrypt(
    { name: "AES-GCM", iv: nonce, additionalData: aadFor(connectionId, key) },
    storeKey,
    ciphertext,
  );
  return fromUtf8(new Uint8Array(plaintext));
}

export class SealedSqlStorage implements CacheStorage {
  readonly #sql: SqlStorage;
  readonly #storeKeyPromise: Promise<CryptoKey>;
  readonly #connectionId: string;

  constructor(sql: SqlStorage, storeKeyRaw: string, connectionId: string) {
    this.#sql = sql;
    this.#storeKeyPromise = importStoreKey(storeKeyRaw);
    this.#connectionId = connectionId;
  }

  static initSchema(sql: SqlStorage): void {
    sql.exec(`
      CREATE TABLE IF NOT EXISTS kv (
        k TEXT PRIMARY KEY,
        v BLOB NOT NULL
      );
      CREATE TABLE IF NOT EXISTS lifecycle (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        connection_id TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        last_used_at INTEGER NOT NULL
      );
    `);
  }

  async get(key: string): Promise<string | undefined> {
    const rows = this.#sql.exec<{ v: ArrayBuffer }>("SELECT v FROM kv WHERE k = ?", key).toArray();
    const row = rows[0];
    if (!row) return undefined;
    const storeKey = await this.#storeKeyPromise;
    return openValue(storeKey, this.#connectionId, key, new Uint8Array(row.v));
  }

  async set(key: string, value: string): Promise<void> {
    const storeKey = await this.#storeKeyPromise;
    const sealed = await sealValue(storeKey, this.#connectionId, key, value);
    this.#sql.exec("INSERT OR REPLACE INTO kv (k, v) VALUES (?, ?)", key, sealed);
  }

  async remove(key: string): Promise<void> {
    this.#sql.exec("DELETE FROM kv WHERE k = ?", key);
  }

  async keys(prefix = ""): Promise<string[]> {
    const rows =
      prefix === ""
        ? this.#sql.exec<{ k: string }>("SELECT k FROM kv ORDER BY k").toArray()
        : this.#sql.exec<{ k: string }>("SELECT k FROM kv WHERE k >= ? AND k < ? ORDER BY k", prefix, `${prefix}\uffff`).toArray();
    return rows.map((r) => r.k);
  }
}
