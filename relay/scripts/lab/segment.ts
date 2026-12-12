// Storage codec only. Input is an already validated and sequenced contiguous
// range for ONE account. Exact strings survive, including the signature.
// A null hole can stand for a receipt removed by an authorized prune.
import type { Stamped } from "./workloads.ts";

type Receipt = Pick<Stamped, "id" | "stream" | "sender" | "received" | "seq">;
type Entry = [string, number, number] | [string, number, number, number, string | null, string, string];
type Segment = {
  first: number; start: number; streams: [string, string][]; entries: (Entry | null)[];
};

export function compact(events: Stamped[]): Segment {
  const first = events[0]!;
  const latest = new Map<string, number>();
  const slotKey = (e: Stamped) => JSON.stringify([e.sender, e.stream, e.slot]);
  for (const e of events) if (e.slot) latest.set(slotKey(e), e.seq);
  const streams: Segment["streams"] = [];
  const entries = events.map((e, i): Entry => {
    if (e.seq !== first.seq + i) throw new Error("sequence gap");
    let stream = streams.findIndex(([s, c]) => s === e.stream && c === e.sender);
    if (stream < 0) stream = streams.push([e.stream, e.sender]) - 1;
    const ref: [string, number, number] = [e.id, stream, e.received - first.received];
    if (e.slot && latest.get(slotKey(e)) !== e.seq) return ref;
    return [...ref, e.epoch, e.slot ?? null, e.body, e.sig];
  });
  return { first: first.seq, start: first.received, streams, entries };
}

export function restore(segment: Segment) {
  const receipts = new Map<string, Receipt>();
  const live: Stamped[] = [];
  segment.entries.forEach((row, i) => {
    if (!row) return;
    const [id, key, offset] = row;
    const [stream, sender] = segment.streams[key]!;
    const receipt = { id, sender, stream, seq: segment.first + i, received: segment.start + offset };
    if (receipts.has(id)) throw new Error("duplicate id");
    receipts.set(id, receipt);
    if (row.length === 7) {
      const [, , , epoch, slot, body, sig] = row;
      live.push({ ...receipt, epoch, ...(slot === null ? {} : { slot }), body, sig });
    }
  });
  return { live, receipts, head: segment.first + segment.entries.length - 1 };
}
