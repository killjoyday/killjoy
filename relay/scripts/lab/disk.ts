// Local storage experiment. Three files on ONE disk exercise framing and
// group flushes. They have no independent failure domains or leader election.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, open, readFile, rm } from "node:fs/promises";
import { gzipSync, gunzipSync } from "node:zlib";
import { compact, restore } from "./segment.ts";
import { cases, replay, type Scenario, type Stamped } from "./workloads.ts";

function frame(data: Buffer) {
  const size = Buffer.alloc(4);
  size.writeUInt32BE(data.length);
  return Buffer.concat([size, createHash("sha256").update(data).digest(), data]);
}

// A torn tail isn't a committed record. Never skip past a corrupt frame.
function recover(log: Buffer) {
  const groups: Buffer[] = [];
  let pos = 0;
  while (pos + 36 <= log.length) {
    const end = pos + 36 + log.readUInt32BE(pos);
    if (end > log.length) break;
    const data = log.subarray(pos + 36, end);
    assert(createHash("sha256").update(data).digest().equals(log.subarray(pos + 4, pos + 36)));
    groups.push(data);
    pos = end;
  }
  return groups;
}

async function flush(batches: Stamped[][], width: number) {
  const dir = await mkdtemp(".relay-disk-");
  try {
    const paths = [0, 1, 2].map(n => dir + "/" + n);
    const files = await Promise.all(paths.map(p => open(p, "wx")));
    const times: number[] = [];
    const groups: Buffer[] = [];
    try {
      // Interleave independent synthetic accounts, never wait for future
      // appends from the same account just to fill a group.
      const records = batches.flatMap(batch => Array.from({ length: 32 }, (_, account) => ({ account, batch }))).slice(0, 1728);
      const start = performance.now();
      for (let i = 0; i < records.length; i += width) {
        const bytes = Buffer.from(JSON.stringify(records.slice(i, i + width)));
        groups.push(bytes);
        const framed = frame(bytes);
        const before = performance.now();
        await Promise.all(files.map(async file => {
          await file.writeFile(framed);
          await file.datasync();
        }));
        times.push(performance.now() - before);
      }
      const elapsed = performance.now() - start;
      times.sort((a, b) => a - b);
      console.log({ width, samples: times.length, appends: records.length,
        medianMs: times[Math.floor(times.length / 2)]!.toFixed(3),
        p95Ms: times[Math.floor(times.length * 0.95)]!.toFixed(3),
        appendsPerSecond: Math.round(records.length * 1000 / elapsed) });
    } finally {
      await Promise.all(files.map(file => file.close()));
    }
    for (const p of paths) {
      const log = await readFile(p);
      assert.deepEqual(recover(log), groups);
      assert.deepEqual(recover(log.subarray(0, -1)), groups.slice(0, -1));
      log[36] = log[36]! ^ 1;
      assert.throws(() => recover(log));
    }
  } finally {
    await rm(dir, { force: true, recursive: true });
  }
}

for (const name of Object.keys(cases) as Scenario[]) {
  for (const local of [false, true]) {
    const { batches } = await replay(name, local);
    const events = batches.flat();
    const segment = compact(events);
    const packed = gzipSync(JSON.stringify(segment));
    const loaded = restore(JSON.parse(gunzipSync(packed).toString()));
    assert.equal(loaded.receipts.size, events.length);
    assert.deepEqual(loaded.live, restore(segment).live);
    console.log(name, local ? "summary" : "full", {
      requests: batches.length, events: events.length, bytes: JSON.stringify(events).length,
      sealed: JSON.stringify(segment).length, gzip: packed.length,
    });
    if (name === "base" && !local) {
      await flush(batches, 1);
      await flush(batches, 8);
      await flush(batches, 32);
    }
  }
}
console.log("Process peak RSS KiB", process.resourceUsage().maxRSS);
