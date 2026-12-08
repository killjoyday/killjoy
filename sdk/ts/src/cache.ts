// Sealed event cache and core-sync helpers shared by the web app and the hosted connector.
//
// Events are stored through the same Storage adapter that holds the client's
// identity (SealedIndexedDbStorage in browsers, sealed SQLite in the connector's
// Durable Object). Immutable events are kept in fixed-size chunks so updates only
// rewrite the tail chunk; replaceable (slotted) events are kept in one map keyed
// by (stream, sender, slot) so repeated heartbeats and contributions don't grow
// storage.
//
// Any corruption, decryption failure, format mismatch, or change in the client's
// readable stream set discards the cache and falls back to a full fetch from the
// relay. Revocation and forgetting clear it at once.

import type { KilljoyClient, KilljoyEvent } from "./client.ts";
import type { Storage } from "./storage.ts";

export interface CacheStorage extends Storage {
  keys?(prefix?: string): Promise<string[]>;
}

export interface CacheScope {
  account: string;
  client: string;
  /** Sorted ids of streams this client's grant lets it read. */
  streams: string[];
}

export interface CachedHistory {
  cursor: number;
  events: KilljoyEvent[];
}

/**
 * A listing of the relay's that contradicted the order in which this client
 * saw devices and apps let in on an earlier visit (crates/killjoy-web, `Dispute`).
 */
export interface GrantOrderDispute {
  kind: "earlier_version2" | "late_version1";
  client: string;
  listed_at: number;
  cut_off: number;
}

/** Minimal face of the `killjoy-web` WebAssembly `Account` core needed to sync it. */
export interface CoreAccount {
  set_grants(listed: string, now: number): boolean;
  ingest(events: string): string;
  cursor(): number;
  disputes(): string;
}

export interface IngestResult {
  stored: number;
  dropped: { id: string; reason: string }[];
  rules_changed: boolean;
}

interface CacheMeta {
  v: 1;
  account: string;
  client: string;
  cursor: number;
  streams: string[];
  chunkCount: number;
}

const PREFIX = "killjoy/cache/";
const VERSION = 1;
const META_KEY = `${PREFIX}v${VERSION}/meta`;
const SLOTS_KEY = `${PREFIX}v${VERSION}/slots`;
const CHUNK_PREFIX = `${PREFIX}v${VERSION}/chunk/`;
const DEFAULT_CHUNK_SIZE = 500;

const STREAM_CLASSES = new Set(["summary", "rules", "state", "detail", "ext"]);
const CLIENT_KINDS = new Set(["device", "app", "agent"]);

function chunkKey(index: number): string {
  return `${CHUNK_PREFIX}${index}`;
}

function slotKey(event: KilljoyEvent): string {
  return `${event.stream}\0${event.sender}\0${event.slot}`;
}

function sameList(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

function isNonNegInt(v: unknown): v is number {
  return typeof v === "number" && Number.isInteger(v) && v >= 0 && Number.isSafeInteger(v);
}

function parseMeta(raw: string): CacheMeta | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object") return null;
  const m = parsed as Record<string, unknown>;
  if (m.v !== VERSION) return null;
  if (typeof m.account !== "string" || typeof m.client !== "string") return null;
  if (!isNonNegInt(m.cursor) || !isNonNegInt(m.chunkCount)) return null;
  if (!Array.isArray(m.streams) || !m.streams.every((s) => typeof s === "string")) return null;
  return {
    v: VERSION,
    account: m.account,
    client: m.client,
    cursor: m.cursor,
    streams: m.streams,
    chunkCount: m.chunkCount,
  };
}

function isValidEvent(value: unknown, allowedStreams: ReadonlySet<string>, maxSeq: number): value is KilljoyEvent {
  if (!value || typeof value !== "object") return false;
  const e = value as Record<string, unknown>;
  if (typeof e.id !== "string" || !e.id) return false;
  if (typeof e.stream !== "string" || !allowedStreams.has(e.stream)) return false;
  if (typeof e.streamClass !== "string" || !STREAM_CLASSES.has(e.streamClass)) return false;
  if (typeof e.sender !== "string" || !e.sender) return false;
  if (typeof e.senderKind !== "string" || !CLIENT_KINDS.has(e.senderKind)) return false;
  if (typeof e.senderPerson !== "string") return false;
  if (!isNonNegInt(e.seq) || e.seq < 1 || e.seq > maxSeq) return false;
  if (!isNonNegInt(e.received)) return false;
  if (e.slot !== undefined && typeof e.slot !== "string") return false;
  if (typeof e.type !== "string" || !e.type) return false;
  if (typeof e.time !== "number" || !Number.isFinite(e.time)) return false;
  return "data" in e;
}

function parseEventArray(raw: string, allowedStreams: ReadonlySet<string>, maxSeq: number): KilljoyEvent[] | null {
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
  return parsed as KilljoyEvent[];
}

export class EventCache {
  readonly #storage: CacheStorage;
  readonly #chunkSize: number;
  #scope: CacheScope | null = null;
  #cursor = 0;
  #chunkCount = 0;
  #tail: KilljoyEvent[] = [];
  #seen = new Set<string>();
  #slots = new Map<string, KilljoyEvent>();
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
      const events: KilljoyEvent[] = [];
      const seen = new Set<string>();
      const slots = new Map<string, KilljoyEvent>();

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

      let tail: KilljoyEvent[] = [];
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
  append(events: readonly KilljoyEvent[], cursor: number): Promise<void> {
    const gen = this.#generation;
    const batch = [...events];
    this.#queue = this.#queue
      .catch(() => {})
      .then(async () => {
        if (gen !== this.#generation || !this.#scope) return;
        const nextCursor = Math.max(this.#cursor, cursor);
        const dirtyChunks = new Map<number, KilljoyEvent[]>();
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

/** An event in the shape `killjoy-web`'s `Account.ingest` accepts. */
export function verifiedCoreEvent(event: KilljoyEvent) {
  return {
    id: event.id,
    stream: event.stream,
    sender: event.sender,
    seq: event.seq,
    received: event.received,
    slot: event.slot,
    type: event.type,
    time: event.time,
    data: event.data,
  };
}

/** Sorted stream ids this client's grant currently lets it read. */
export function readableStreamIds(client: KilljoyClient): string[] {
  return client
    .access()
    .streams.filter((s) => s.read)
    .map((s) => s.stream)
    .sort();
}

/** Builds the JSON setup payload for `new Account(setup)` in `killjoy-web`. */
export function buildCoreSetup(client: KilljoyClient, options: { zone: string; name?: string }): string {
  const access = client.access();
  const records = client.accountRecords();
  return JSON.stringify({
    account: records.account,
    me: client.clientId,
    person: records.person,
    roots: records.roots,
    secret: records.accountSecret,
    own_ext: records.ownStream ?? undefined,
    name: options.name ?? access.name,
    zone: options.zone,
    first_v2: records.firstV2 ?? undefined,
    keepers: records.keepers,
  });
}

/**
 * Persists a batch of verified events safely up to the earliest skipped sequence
 * number, so events skipped because of a missing key or grant are retried next time.
 */
export async function persistVerifiedBatch(
  cache: EventCache,
  events: readonly KilljoyEvent[],
  maxSeq: number,
  skippedAt: number,
): Promise<void> {
  if (skippedAt < Infinity) {
    const safe = events.filter((e) => e.seq < skippedAt);
    const safeCursor = Math.min(maxSeq, Math.max(0, skippedAt - 1));
    if (safe.length > 0 || safeCursor > 0) {
      await cache.append(safe, safeCursor);
    }
    return;
  }
  await cache.append(events, maxSeq);
}

/**
 * Loads cached verified events into `core`, fetches anything new from the relay
 * since the cached cursor, ingests it into `core`, and saves it back to `cache`.
 */
export async function syncAccountCore(options: {
  client: KilljoyClient;
  core: CoreAccount;
  cache: EventCache;
  batchSize?: number;
  onGrants?: (disputes: GrantOrderDispute[]) => void;
}): Promise<{ after: number; streams: string[]; disputes: GrantOrderDispute[] }> {
  const { client, core, cache } = options;
  const batchSize = options.batchSize ?? DEFAULT_CHUNK_SIZE;
  const records = client.accountRecords();
  let grantsSeen = JSON.stringify(records.grants);
  core.set_grants(grantsSeen, client.relayNow());
  let disputes = JSON.parse(core.disputes()) as GrantOrderDispute[];
  options.onGrants?.(disputes);

  const noteGrants = () => {
    const next = JSON.stringify(client.accountRecords().grants);
    if (next === grantsSeen) return;
    grantsSeen = next;
    core.set_grants(next, client.relayNow());
    disputes = JSON.parse(core.disputes()) as GrantOrderDispute[];
    options.onGrants?.(disputes);
  };

  const streams = readableStreamIds(client);
  const scope: CacheScope = { account: records.account, client: client.clientId, streams };
  const cached = await cache.load(scope);
  let after = 0;
  if (cached) {
    for (let i = 0; i < cached.events.length; i += batchSize) {
      noteGrants();
      core.ingest(JSON.stringify(cached.events.slice(i, i + batchSize).map(verifiedCoreEvent)));
    }
    after = cached.cursor;
  } else {
    await cache.reset(scope);
  }

  let skippedAt = Infinity;
  let maxSeq = after;
  let batch: KilljoyEvent[] = [];
  if (streams.length > 0) {
    for await (const event of client.events({
      after,
      onSkip: (skipped) => {
        if ((skipped.reason === "no_key" || skipped.reason === "not_authorized") && skipped.seq !== undefined) {
          skippedAt = Math.min(skippedAt, skipped.seq);
        }
      },
    })) {
      maxSeq = Math.max(maxSeq, event.seq);
      batch.push(event);
      if (batch.length >= batchSize) {
        noteGrants();
        core.ingest(JSON.stringify(batch.map(verifiedCoreEvent)));
        await persistVerifiedBatch(cache, batch, maxSeq, skippedAt);
        batch = [];
      }
    }
    if (batch.length > 0) {
      noteGrants();
      core.ingest(JSON.stringify(batch.map(verifiedCoreEvent)));
      await persistVerifiedBatch(cache, batch, maxSeq, skippedAt);
    }
  }
  await cache.flush();
  return { after: Math.max(core.cursor(), after), streams, disputes };
}
