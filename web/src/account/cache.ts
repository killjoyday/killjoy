// Sealed cache of verified, decrypted events for the web app.
//
// Events are stored through the same SealedIndexedDbStorage (and the same
// non-extractable AES-GCM wrapping key) that holds the browser's identity.
// Immutable events are kept in fixed-size chunks so live updates only rewrite
// the tail chunk; replaceable (slotted) events are kept in one map keyed by
// (stream, sender, slot) so repeated heartbeats and contributions don't grow
// storage.
//
// Any corruption, decryption failure, format mismatch, or change in the
// browser's readable stream set discards the cache and falls back to a full
// fetch from the relay. Revocation and "forget this browser" clear it at once.

import type { MastEvent, Storage } from '@mast/client';

export interface CacheStorage extends Storage {
  keys?(prefix?: string): Promise<string[]>;
}

export interface CacheScope {
  account: string;
  client: string;
  /** Sorted ids of streams this browser's grant lets it read. */
  streams: string[];
}

export interface CachedHistory {
  cursor: number;
  events: MastEvent[];
}

interface CacheMeta {
  v: 1;
  account: string;
  client: string;
  cursor: number;
  streams: string[];
  chunkCount: number;
}

const PREFIX = 'mast/cache/';
const VERSION = 1;
const META_KEY = `${PREFIX}v${VERSION}/meta`;
const SLOTS_KEY = `${PREFIX}v${VERSION}/slots`;
const CHUNK_PREFIX = `${PREFIX}v${VERSION}/chunk/`;
const DEFAULT_CHUNK_SIZE = 500;

const STREAM_CLASSES = new Set(['summary', 'rules', 'state', 'detail', 'ext']);
const CLIENT_KINDS = new Set(['device', 'app', 'agent']);

function chunkKey(index: number): string {
  return `${CHUNK_PREFIX}${index}`;
}

function slotKey(event: MastEvent): string {
  return `${event.stream}\0${event.sender}\0${event.slot}`;
}

function sameList(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

function isNonNegInt(v: unknown): v is number {
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 && Number.isSafeInteger(v);
}

function parseMeta(raw: string): CacheMeta | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== 'object') return null;
  const m = parsed as Record<string, unknown>;
  if (m.v !== VERSION) return null;
  if (typeof m.account !== 'string' || typeof m.client !== 'string') return null;
  if (!isNonNegInt(m.cursor) || !isNonNegInt(m.chunkCount)) return null;
  if (!Array.isArray(m.streams) || !m.streams.every((s) => typeof s === 'string')) return null;
  return {
    v: VERSION,
    account: m.account,
    client: m.client,
    cursor: m.cursor,
    streams: m.streams,
    chunkCount: m.chunkCount,
  };
}

function isValidEvent(value: unknown, allowedStreams: ReadonlySet<string>, maxSeq: number): value is MastEvent {
  if (!value || typeof value !== 'object') return false;
  const e = value as Record<string, unknown>;
  if (typeof e.id !== 'string' || !e.id) return false;
  if (typeof e.stream !== 'string' || !allowedStreams.has(e.stream)) return false;
  if (typeof e.streamClass !== 'string' || !STREAM_CLASSES.has(e.streamClass)) return false;
  if (typeof e.sender !== 'string' || !e.sender) return false;
  if (typeof e.senderKind !== 'string' || !CLIENT_KINDS.has(e.senderKind)) return false;
  if (typeof e.senderPerson !== 'string' || typeof e.senderName !== 'string') return false;
  if (!isNonNegInt(e.seq) || e.seq < 1 || e.seq > maxSeq) return false;
  if (!isNonNegInt(e.received)) return false;
  if (e.slot !== undefined && typeof e.slot !== 'string') return false;
  if (typeof e.type !== 'string' || !e.type) return false;
  if (typeof e.time !== 'number' || !Number.isFinite(e.time)) return false;
  return 'data' in e;
}

function parseEventArray(raw: string, allowedStreams: ReadonlySet<string>, maxSeq: number): MastEvent[] | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!Array.isArray(parsed)) return null;
  for (const item of parsed) {
    if (!isValidEvent(item, allowedStreams, maxSeq)) return null;
  }
  return parsed as MastEvent[];
}

export class EventCache {
  readonly #storage: CacheStorage;
  readonly #chunkSize: number;
  #scope: CacheScope | null = null;
  #cursor = 0;
  #chunkCount = 0;
  #tail: MastEvent[] = [];
  #seen = new Set<string>();
  #slots = new Map<string, MastEvent>();
  #generation = 0;
  #queue: Promise<void> = Promise.resolve();

  constructor(storage: CacheStorage, chunkSize = DEFAULT_CHUNK_SIZE) {
    this.#storage = storage;
    this.#chunkSize = Math.max(1, chunkSize);
  }

  /**
   * Loads the sealed event cache for `scope`. Returns `null` (and wipes any
   * stale or corrupt cache entries) if nothing usable is stored.
   */
  async load(scope: CacheScope): Promise<CachedHistory | null> {
    const normalized: CacheScope = {
      account: scope.account,
      client: scope.client,
      streams: [...scope.streams].sort(),
    };
    try {
      const rawMeta = await this.#storage.get(META_KEY);
      if (rawMeta === undefined) {
        // Remove any leftover keys from an older format or interrupted write.
        await this.clear();
        return null;
      }
      const meta = parseMeta(rawMeta);
      if (
        !meta ||
        meta.account !== normalized.account ||
        meta.client !== normalized.client ||
        !sameList(meta.streams, normalized.streams)
      ) {
        await this.clear();
        return null;
      }

      const allowed = new Set(normalized.streams);
      const events: MastEvent[] = [];
      const seen = new Set<string>();
      const slots = new Map<string, MastEvent>();

      const rawSlots = await this.#storage.get(SLOTS_KEY);
      if (rawSlots !== undefined) {
        const parsedSlots = parseEventArray(rawSlots, allowed, meta.cursor);
        if (!parsedSlots) {
          await this.clear();
          return null;
        }
        for (const ev of parsedSlots) {
          if (ev.slot === undefined) {
            await this.clear();
            return null;
          }
          slots.set(slotKey(ev), ev);
          seen.add(ev.id);
          events.push(ev);
        }
      }

      let tail: MastEvent[] = [];
      for (let i = 0; i < meta.chunkCount; i += 1) {
        const rawChunk = await this.#storage.get(chunkKey(i));
        if (rawChunk === undefined) {
          await this.clear();
          return null;
        }
        const chunk = parseEventArray(rawChunk, allowed, meta.cursor);
        if (!chunk) {
          await this.clear();
          return null;
        }
        for (const ev of chunk) {
          seen.add(ev.id);
          events.push(ev);
        }
        if (i === meta.chunkCount - 1) tail = chunk;
      }

      events.sort((a, b) => a.seq - b.seq);
      this.#scope = normalized;
      this.#cursor = meta.cursor;
      this.#chunkCount = meta.chunkCount;
      this.#tail = tail;
      this.#seen = seen;
      this.#slots = slots;
      return { cursor: meta.cursor, events };
    } catch {
      // Decryption failure, corrupt record or storage error: discard and refetch.
      await this.clear();
      return null;
    }
  }

  /** Starts a fresh empty cache for `scope`, wiping any previous cache keys. */
  async reset(scope: CacheScope): Promise<void> {
    await this.clear();
    this.#scope = {
      account: scope.account,
      client: scope.client,
      streams: [...scope.streams].sort(),
    };
    this.#cursor = 0;
    this.#chunkCount = 0;
    this.#tail = [];
    this.#seen = new Set();
    this.#slots = new Map();
  }

  /**
   * Persists newly verified events from the relay and advances the cursor.
   * Writes are serialized; any write queued before `clear()` is dropped.
   */
  append(events: readonly MastEvent[], cursor: number): Promise<void> {
    const gen = this.#generation;
    const batch = [...events];
    this.#queue = this.#queue
      .catch(() => {})
      .then(async () => {
        if (gen !== this.#generation || !this.#scope) return;
        const nextCursor = Math.max(this.#cursor, cursor);
        const dirtyChunks = new Map<number, MastEvent[]>();
        let slotsDirty = false;

        for (const ev of batch) {
          if (this.#seen.has(ev.id)) continue;
          this.#seen.add(ev.id);
          if (ev.slot !== undefined) {
            const k = slotKey(ev);
            const prev = this.#slots.get(k);
            if (!prev || ev.seq >= prev.seq) {
              this.#slots.set(k, ev);
              slotsDirty = true;
            }
          } else {
            if (this.#chunkCount === 0 || this.#tail.length >= this.#chunkSize) {
              this.#chunkCount += 1;
              this.#tail = [];
            }
            this.#tail.push(ev);
            dirtyChunks.set(this.#chunkCount - 1, this.#tail);
          }
        }

        if (dirtyChunks.size === 0 && !slotsDirty && nextCursor === this.#cursor) return;

        // Write chunks and slots before updating meta so an interrupted write
        // never leaves meta pointing at a missing chunk.
        for (const [index, chunk] of dirtyChunks) {
          if (gen !== this.#generation) return;
          await this.#storage.set(chunkKey(index), JSON.stringify(chunk));
        }
        if (slotsDirty) {
          if (gen !== this.#generation) return;
          await this.#storage.set(SLOTS_KEY, JSON.stringify([...this.#slots.values()]));
        }
        if (gen !== this.#generation || !this.#scope) return;
        this.#cursor = nextCursor;
        const meta: CacheMeta = {
          v: VERSION,
          account: this.#scope.account,
          client: this.#scope.client,
          cursor: this.#cursor,
          streams: this.#scope.streams,
          chunkCount: this.#chunkCount,
        };
        await this.#storage.set(META_KEY, JSON.stringify(meta));
      });
    return this.#queue;
  }

  /** Drops every cached event and cursor from storage. Safe to call repeatedly. */
  clear(): Promise<void> {
    this.#generation += 1;
    const prevChunks = this.#chunkCount;
    this.#scope = null;
    this.#cursor = 0;
    this.#chunkCount = 0;
    this.#tail = [];
    this.#seen = new Set();
    this.#slots = new Map();

    this.#queue = this.#queue
      .catch(() => {})
      .then(async () => {
        try {
          if (this.#storage.keys) {
            const keys = await this.#storage.keys(PREFIX);
            for (const key of keys) await this.#storage.remove(key);
          } else {
            await this.#storage.remove(META_KEY);
            await this.#storage.remove(SLOTS_KEY);
            for (let i = 0; i < prevChunks; i += 1) await this.#storage.remove(chunkKey(i));
          }
        } catch {
          // Best effort: storage may already be destroyed or unavailable.
        }
      });
    return this.#queue;
  }

  /** Waits for any in-flight cache writes to settle. */
  flush(): Promise<void> {
    return this.#queue.catch(() => {});
  }
}
