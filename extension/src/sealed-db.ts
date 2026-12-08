// Sealed IndexedDB persistence for the extension's SQLite device database.
//
// Stores the serialized SQLite image encrypted with AES-256-GCM under a
// non-extractable WebCrypto CryptoKey kept in the same IndexedDB database
// (the same design as `sdk/ts/src/storage-sealed.ts`).
//
// Also coordinates exclusive access with the Web Locks API when available so
// two background worker instances never overwrite one database concurrently.

const DB_NAME = "killjoy-extension-device";
const DB_VERSION = 1;
const STORE_VALUES = "values";
const STORE_KEYS = "keys";
const WRAP_KEY_NAME = "wrap";
const SNAPSHOT_KEY = "sqlite-db-v1";
const SNAPSHOT_AAD_V1 = new TextEncoder().encode(SNAPSHOT_KEY);
const SNAPSHOT_AAD_V2 = new TextEncoder().encode("sqlite-db-v2:deflate-raw");
const LOCK_NAME = "killjoy-extension-device-db";

interface SealedRecordV1 {
  v: 1;
  iv: Uint8Array;
  ciphertext: Uint8Array;
}

interface SealedRecordV2 {
  v: 2;
  encoding: "deflate-raw";
  iv: Uint8Array;
  ciphertext: Uint8Array;
}

type SealedRecord = SealedRecordV1 | SealedRecordV2;

function toBufferSource(bytes: Uint8Array): Uint8Array<ArrayBuffer> {
  if (
    bytes.buffer instanceof ArrayBuffer &&
    bytes.byteOffset === 0 &&
    bytes.byteLength === bytes.buffer.byteLength
  ) {
    return bytes as Uint8Array<ArrayBuffer>;
  }
  return new Uint8Array(bytes);
}

async function compressDeflateRaw(bytes: Uint8Array): Promise<Uint8Array<ArrayBuffer>> {
  const cs = new CompressionStream("deflate-raw");
  const stream = new Blob([toBufferSource(bytes)]).stream().pipeThrough(cs);
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

async function decompressDeflateRaw(bytes: ArrayBuffer): Promise<Uint8Array> {
  const ds = new DecompressionStream("deflate-raw");
  const stream = new Blob([bytes]).stream().pipeThrough(ds);
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

function idbRequest<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () =>
      reject(new Error(`IndexedDB error: ${req.error?.message ?? "unknown"}`));
  });
}

function idbTxComplete(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onabort = () =>
      reject(new Error(`IndexedDB transaction aborted: ${tx.error?.message ?? "unknown"}`));
    tx.onerror = () =>
      reject(new Error(`IndexedDB transaction error: ${tx.error?.message ?? "unknown"}`));
  });
}

export class SealedDeviceDb {
  private dbPromise: Promise<IDBDatabase> | null = null;
  private keyPromise: Promise<CryptoKey> | null = null;

  constructor(private readonly dbName = DB_NAME) {}

  private open(): Promise<IDBDatabase> {
    if (!this.dbPromise) {
      this.dbPromise = new Promise((resolve, reject) => {
        if (typeof indexedDB === "undefined") {
          reject(new Error("IndexedDB is not available in this context"));
          return;
        }
        const req = indexedDB.open(this.dbName, DB_VERSION);
        req.onupgradeneeded = () => {
          const db = req.result;
          if (!db.objectStoreNames.contains(STORE_VALUES)) {
            db.createObjectStore(STORE_VALUES);
          }
          if (!db.objectStoreNames.contains(STORE_KEYS)) {
            db.createObjectStore(STORE_KEYS);
          }
        };
        req.onsuccess = () => resolve(req.result);
        req.onerror = () =>
          reject(new Error(`Failed to open IndexedDB: ${req.error?.message ?? "unknown"}`));
      });
    }
    return this.dbPromise;
  }

  private wrapKey(): Promise<CryptoKey> {
    if (!this.keyPromise) {
      this.keyPromise = (async () => {
        const db = await this.open();
        const found: unknown = await idbRequest(
          db.transaction(STORE_KEYS, "readonly").objectStore(STORE_KEYS).get(WRAP_KEY_NAME)
        );
        if (found instanceof CryptoKey) return found;

        const key = await crypto.subtle.generateKey(
          { name: "AES-GCM", length: 256 },
          false,
          ["encrypt", "decrypt"]
        );
        try {
          const tx = db.transaction(STORE_KEYS, "readwrite");
          await idbRequest(tx.objectStore(STORE_KEYS).add(key, WRAP_KEY_NAME));
          await idbTxComplete(tx);
          return key;
        } catch {
          const winner: unknown = await idbRequest(
            db.transaction(STORE_KEYS, "readonly").objectStore(STORE_KEYS).get(WRAP_KEY_NAME)
          );
          if (winner instanceof CryptoKey) return winner;
          throw new Error("Could not store non-extractable wrapping key");
        }
      })();
    }
    return this.keyPromise;
  }

  /** Returns true if a sealed SQLite snapshot already exists in IndexedDB. */
  async hasSnapshot(): Promise<boolean> {
    const db = await this.open();
    const key = await idbRequest(
      db.transaction(STORE_VALUES, "readonly").objectStore(STORE_VALUES).getKey(SNAPSHOT_KEY)
    );
    return key === SNAPSHOT_KEY;
  }

  /** Loads and decrypts the SQLite snapshot, or returns an empty Uint8Array on first run. */
  async loadSnapshot(): Promise<Uint8Array> {
    const db = await this.open();
    const raw: unknown = await idbRequest(
      db.transaction(STORE_VALUES, "readonly").objectStore(STORE_VALUES).get(SNAPSHOT_KEY)
    );
    if (raw === undefined || raw === null) {
      return new Uint8Array(0);
    }
    const rec = raw as Partial<SealedRecord>;
    if (
      (rec.v !== 1 && rec.v !== 2) ||
      !(rec.iv instanceof Uint8Array) ||
      !(rec.ciphertext instanceof Uint8Array)
    ) {
      throw new Error("Stored device database snapshot is malformed");
    }
    const key = await this.wrapKey();
    const aad = rec.v === 2 ? SNAPSHOT_AAD_V2 : SNAPSHOT_AAD_V1;
    const plain = await crypto.subtle.decrypt(
      {
        name: "AES-GCM",
        iv: toBufferSource(rec.iv),
        additionalData: aad,
      },
      key,
      toBufferSource(rec.ciphertext)
    );
    if (rec.v === 2) {
      return decompressDeflateRaw(plain);
    }
    return new Uint8Array(plain);
  }

  /** Compresses, encrypts, and atomically replaces the SQLite snapshot in IndexedDB. */
  async saveSnapshot(bytes: Uint8Array): Promise<void> {
    const key = await this.wrapKey();
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const useCompression = typeof CompressionStream !== "undefined";
    const payload = useCompression ? await compressDeflateRaw(bytes) : toBufferSource(bytes);
    const aad = useCompression ? SNAPSHOT_AAD_V2 : SNAPSHOT_AAD_V1;
    const sealed = await crypto.subtle.encrypt(
      {
        name: "AES-GCM",
        iv,
        additionalData: aad,
      },
      key,
      payload
    );
    const record: SealedRecord = useCompression
      ? {
          v: 2,
          encoding: "deflate-raw",
          iv,
          ciphertext: new Uint8Array(sealed),
        }
      : {
          v: 1,
          iv,
          ciphertext: new Uint8Array(sealed),
        };
    const db = await this.open();
    const tx = db.transaction(STORE_VALUES, "readwrite");
    tx.objectStore(STORE_VALUES).put(record, SNAPSHOT_KEY);
    await idbTxComplete(tx);
  }

  /** Closes the open IndexedDB handle. */
  async close(): Promise<void> {
    if (!this.dbPromise) return;
    const db = await this.dbPromise;
    db.close();
    this.dbPromise = null;
    this.keyPromise = null;
  }
}

/**
 * Acquires an exclusive browser Web Lock for the device database so two
 * extension background worker instances cannot run over one database at once.
 * Returns a release function to call when shutting the node down.
 */
export async function acquireDbLock(lockName = LOCK_NAME): Promise<() => void> {
  const nav = globalThis.navigator as { locks?: LockManager } | undefined;
  if (!nav?.locks?.request) {
    return () => {};
  }
  return new Promise<() => void>((resolveAcquired) => {
    void nav.locks!.request(lockName, { mode: "exclusive" }, () => {
      return new Promise<void>((releaseLock) => {
        resolveAcquired(releaseLock);
      });
    });
  });
}
