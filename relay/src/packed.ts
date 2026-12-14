// A Packed instance belongs to one synchronous transaction. Never retain its
// mutable tail or lookup results after rollback, or across an await.
import type { Envelope } from "./protocol";

type Receipt = { id: string; stream: string; sender: string; seq: number; received: number };
type Live = Envelope & Receipt;
type Entry = Live | Receipt;
type Usage = { bytes: number; events: number };
type Head = { seq: number; last_received: number; usage: Record<string, Usage> };
type Page = { n: number; data: string };
type Ref = [string, number, number, number]; // id, seq, received, stream/sender index
type RecordData = Ref | [...Ref, number, string, string, string | null];
type Segment = { keys: [string, string][]; rows: RecordData[] };

const DAY = 86400000;
// Keep rewrites and peak memory bounded even for a single 256-envelope POST.
const MAX_BYTES = 256 * 1024;
const MAX_ROWS = 1024;
const live = (e: Entry): e is Live => "body" in e;
const idHint = (id: string) => "i" + id.slice(-8);
const slotHint = (slot: string) => "s" + slot.slice(-8);

// The dictionary saves repeating a stream and sender on every receipt.
// Only base64url, ids and numbers occur in a stored envelope, so length
// equals UTF-8 bytes. Preserve the relay's field order on reconstruction.
function encode(entries: Entry[]) {
  const keys: Segment["keys"] = [];
  const indexes = new Map<string, number>();
  const hints: string[] = [];
  const rows = entries.map((e): RecordData => {
    const key = e.stream + "/" + e.sender;
    let i = indexes.get(key);
    if (i === undefined) {
      i = keys.push([e.stream, e.sender]) - 1;
      indexes.set(key, i);
    }
    hints.push(idHint(e.id));
    const ref: Ref = [e.id, e.seq, e.received, i];
    if (!live(e)) return ref;
    if (e.slot) hints.push(slotHint(e.slot));
    return [...ref, e.epoch, e.body, e.sig, e.slot ?? null];
  });
  return { data: JSON.stringify({ keys, rows }), hints: hints.join(" ") };
}

function decode(data: string): Entry[] {
  const { keys, rows } = JSON.parse(data) as Segment;
  return rows.map(row => {
    const [id, seq, received, index] = row;
    const [stream, sender] = keys[index]!;
    if (row.length === 4) return { id, stream, sender, seq, received };
    const [, , , , epoch, body, sig, slot] = row;
    return { id, stream, sender, epoch, body, sig, ...(slot === null ? {} : { slot }), seq, received };
  });
}

export class Packed {
  private readonly sql: SqlStorage;
  readonly head: Head;
  private tail: Entry[];
  private size: number;
  private readonly candidates = new Map<string, number[]>();

  constructor(sql: SqlStorage) {
    this.sql = sql;
    const row = sql.exec<{ head: string; data: string }>("SELECT head, data FROM packed_v1 WHERE n = 0").one();
    this.head = JSON.parse(row.head);
    this.tail = decode(row.data);
    this.size = row.data.length;
  }

  static migrate(sql: SqlStorage, meta: Pick<Head, "seq" | "last_received">) {
    // n=0 is the only open page. Positive keys are immutable upper sequence
    // bounds, even after a partial prune removes the last entry.
    sql.exec(`CREATE TABLE packed_v1 (
      n INTEGER PRIMARY KEY, oldest INTEGER NOT NULL, hints TEXT NOT NULL,
      data TEXT NOT NULL, head TEXT
    )`);
    sql.exec("INSERT INTO packed_v1 VALUES (0,0,'',?,?)", encode([]).data,
      JSON.stringify({ seq: meta.seq, last_received: meta.last_received, usage: {} }));
    const store = new Packed(sql);
    const rows = sql.exec<Receipt & { envelope: string | null }>(
      `SELECT id,stream,sender,seq,received,envelope FROM events
       UNION ALL SELECT id,stream,sender,seq,received,NULL FROM replaced ORDER BY seq`);
    let last = 0;
    for (const { envelope, ...receipt } of rows) {
      if (receipt.seq <= last || receipt.seq > meta.seq) throw new Error("invalid migration sequence");
      last = receipt.seq;
      if (envelope === null) {
        store.add(receipt);
      } else {
        const e: Live = JSON.parse(envelope);
        if (e.seq !== receipt.seq || e.id !== receipt.id || e.received !== receipt.received ||
            e.sender !== receipt.sender || e.stream !== receipt.stream) throw new Error("invalid legacy envelope");
        const usage = store.head.usage[e.sender] ??= { bytes: 0, events: 0 };
        usage.bytes += envelope.length;
        usage.events++;
        store.add(e);
      }
    }
    store.save();
    // Remove the old writable namespace. A pre-migration binary must fail
    // rather than successfully reading or writing a stale parallel history.
    sql.exec("DROP TABLE events");
    sql.exec("DROP TABLE replaced");
    sql.exec("DROP TABLE IF EXISTS client_usage");
    sql.exec("DROP TABLE IF EXISTS quota_state");
  }

  restoreLegacy() {
    const restore = (e: Entry) => {
      if (live(e)) {
        this.sql.exec("INSERT INTO events VALUES (?,?,?,?,?,?,?)",
          e.seq, e.id, e.stream, e.sender, e.slot ?? null, e.received, JSON.stringify(e));
      } else {
        this.sql.exec("INSERT INTO replaced VALUES (?,?,?,?,?)", e.id, e.stream, e.sender, e.seq, e.received);
      }
    };
    for (const page of this.sql.exec<Page>("SELECT n,data FROM packed_v1 WHERE n>0 ORDER BY n")) {
      for (const e of decode(page.data)) restore(e);
    }
    for (const e of this.tail) restore(e);
    this.sql.exec("UPDATE meta SET seq=?, last_received=?", this.head.seq, this.head.last_received);
    this.sql.exec("DROP TABLE packed_v1");
  }

  total(limited?: (client: string) => boolean) {
    let bytes = 0;
    for (const [sender, usage] of Object.entries(this.head.usage)) {
      if (!limited || limited(sender)) bytes += usage.bytes;
    }
    return bytes;
  }

  // Project only the compact directory once per batch, even on cold starts.
  // Hints can collide. An exact match on the decoded page is mandatory.
  prepare(events: Envelope[]) {
    for (const e of events) {
      this.candidates.set(idHint(e.id), []);
      if (e.slot) this.candidates.set(slotHint(e.slot), []);
    }
    for (const { n, hints } of this.sql.exec<{ n: number; hints: string }>("SELECT n,hints FROM packed_v1 WHERE n>0")) {
      this.index(n, hints);
    }
  }

  private index(n: number, hints: string) {
    // Most online batches need only a handful of probes. Avoid allocating
    // one string per historical event on each wake. Substring false hits
    // are harmless as find checks the full key.
    if (this.candidates.size <= 16) {
      for (const [hint, pages] of this.candidates) {
        if (hints.includes(hint) && pages.at(-1) !== n) pages.push(n);
      }
      return;
    }
    for (const hint of hints.split(" ")) {
      const pages = this.candidates.get(hint);
      if (pages && pages.at(-1) !== n) pages.push(n);
    }
  }

  private find(hint: string, matches: (e: Entry) => boolean) {
    const current = this.tail.find(matches);
    if (current) return { entry: current, n: 0, entries: this.tail };
    for (const n of this.candidates.get(hint)!) {
      const entries = decode(this.sql.exec<Page>("SELECT n,data FROM packed_v1 WHERE n=?", n).one().data);
      const entry = entries.find(matches);
      if (entry) return { entry, n, entries };
    }
    return undefined;
  }

  prior(id: string) {
    return this.find(idHint(id), e => e.id === id)?.entry;
  }

  slot(e: Envelope) {
    const match = this.find(slotHint(e.slot!), old =>
      live(old) && old.stream === e.stream && old.sender === e.sender && old.slot === e.slot);
    if (!match) return undefined;
    const { entry, n, entries } = match;
    const { id, stream, sender, seq, received } = entry;
    return { id, seq, received, bytes: JSON.stringify(entry).length, replace: () => {
      entries[entries.indexOf(entry)] = { id, stream, sender, seq, received };
      if (n) this.write(n, entries);
    } };
  }

  private write(n: number, entries: Entry[]) {
    if (n && entries.length === 0) {
      this.sql.exec("DELETE FROM packed_v1 WHERE n=?", n);
      return;
    }
    const { data, hints } = encode(entries);
    this.sql.exec(`INSERT INTO packed_v1 VALUES (?,?,?,?,?)
      ON CONFLICT(n) DO UPDATE SET oldest=excluded.oldest,hints=excluded.hints,data=excluded.data,head=excluded.head`,
      n, entries[0]?.received ?? 0, hints, data, n ? null : JSON.stringify(this.head));
    if (n) this.index(n, hints);
  }

  add(e: Entry) {
    const size = JSON.stringify(e).length;
    if (this.tail.length && (this.tail.length >= MAX_ROWS || this.size + size > MAX_BYTES ||
        Math.floor(this.tail[0]!.received / DAY) !== Math.floor(e.received / DAY))) {
      this.write(this.tail.at(-1)!.seq, this.tail);
      this.tail = [];
      this.size = 0;
    }
    this.tail.push(e);
    this.size += size;
  }

  save() {
    this.write(0, this.tail);
  }

  private *pagesAfter(after: number) {
    // Finish the SQLite cursor before yielding. A reader can stop at a
    // byte or row boundary and leave a table lock until garbage collection.
    for (;;) {
      const [page] = this.sql.exec<Page>(
        "SELECT n,data FROM packed_v1 WHERE n>? ORDER BY n LIMIT 1", after,
      ).toArray();
      if (!page) break;
      after = page.n;
      yield decode(page.data);
    }
    yield this.tail;
  }

  *after(after: number, streams: "*" | string[], limit: number) {
    for (const page of this.pagesAfter(after)) {
      for (const e of page) {
        if (live(e) && e.seq > after && (streams === "*" || streams.includes(e.stream))) {
          yield { seq: e.seq, envelope: JSON.stringify(e) };
          if (--limit === 0) return;
        }
      }
    }
  }

  prune(client: string, stream: string, before: number, cutoff: number, clearing: boolean) {
    let bytes = 0, events = 0, tombstones = 0;
    const keep = (e: Entry) => {
      if (e.sender !== client || e.received > cutoff) return true;
      if (!live(e)) {
        if (clearing && stream !== e.stream) return true;
        tombstones++;
      } else {
        if (e.stream !== stream || e.seq >= before) return true;
        bytes += JSON.stringify(e).length;
        events++;
      }
      return false;
    };
    // Received times never decrease, so eligible sealed pages form a prefix.
    // Keep adjacent survivors together under the later upper bound. Otherwise
    // a few daily totals leave a page probe per day for the account's lifetime.
    const pages = this.sql.exec<{ n: number }>(
      "SELECT n FROM packed_v1 WHERE n>0 AND oldest<=? ORDER BY n", cutoff,
    ).toArray();
    let pending: { n: number; entries: Entry[]; size: number; changed: boolean } | undefined;
    for (const { n } of pages) {
      const { data } = this.sql.exec<Page>("SELECT n,data FROM packed_v1 WHERE n=?", n).one();
      const entries = decode(data);
      const retained = entries.filter(keep);
      if (!retained.length) {
        this.write(n, []);
        continue;
      }
      const changed = entries.length !== retained.length;
      const size = changed ? encode(retained).data.length : data.length;
      // The dictionary index can gain up to three digits after a merge.
      const count = (pending?.entries.length ?? 0) + retained.length;
      if (pending && count <= MAX_ROWS && pending.size + size + 3 * count <= MAX_BYTES) {
        this.write(pending.n, []);
        pending.entries.push(...retained);
        pending.n = n;
        pending.size += size;
        pending.changed = true;
      } else {
        if (pending?.changed) this.write(pending.n, pending.entries);
        pending = { n, entries: retained, size, changed };
      }
    }
    if (pending?.changed) this.write(pending.n, pending.entries);
    const count = this.tail.length;
    this.tail = this.tail.filter(keep);
    if (events) {
      const usage = this.head.usage[client]!;
      usage.bytes -= bytes;
      usage.events -= events;
      if (!usage.events) delete this.head.usage[client];
    }
    if (events || count !== this.tail.length) this.save();
    return { events, bytes, tombstones, client_bytes: this.head.usage[client]?.bytes ?? 0, account_bytes: this.total() };
  }
}
