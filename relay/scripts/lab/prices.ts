// USD per 30 days, decimal GB except DigitalOcean GiB. See docs/relay-design.md.
// Keep the archived estimate:cost intact for a direct comparison.
import { cases, type Scenario } from "./workloads.ts";

function input(name: string, fallback: number) {
  const value = Number(process.env[name] ?? fallback);
  if (!Number.isFinite(value) || value < 0) throw new Error(name);
  return value;
}
const ops = input("USD_HOUR", 75);
const cfHours = input("CF_HOURS", 1);
const hostHours = input("HOST_HOURS", 4);
const tailCost = input("APPEND_MS", 10);
const pingCost = input("PING_MS", 1);
const trace = input("TRACE_BYTES", 4096);
const hold = input("RETENTION", 90);
const fallback = input("HTTP_SHARE", 0);
const idle = input("IDLE_HOURS", 0);
if (fallback > 1 || idle > 16) throw new Error("Invalid HTTP share or idle time");
const overhead = input("EXTRA_WRITES", 0);
const storageFactor = input("SIZE_FACTOR", 1);
const fanout = input("FANOUT", 1);
const copies = input("CLUSTERS", 1);
if (hold < 90 || !Number.isInteger(copies) || copies < 1) throw new Error("Retention or cluster count");
const M = 1e6, GB = 1e9, GiB = 2 ** 30;
const bill = (n: number, included: number, rate: number) => Math.ceil(Math.max(0, n - included)) * rate;
// Rounded up gzip observations per DEVICE-day, plus slack below for id
// distribution, the lookup filter, the open tail, keys and long-lived totals.
const bytes: Record<Scenario, [number, number]> = {
  idle: [2200, 2200], light: [11000, 1900], base: [50000, 5500], heavy: [216000, 5500],
  multi: [50000, 5500], catchup: [214000, 5500], shared: [53000, 8500],
};
const designs = ["current", "summary", "packedHTTP", "packedWS", "summaryWS", "servers"] as const;
type Design = typeof designs[number];

function estimate(name: Scenario, devices: number, design: Design) {
  const c = cases[name];
  const local = design === "summary" || design === "summaryWS";
  const socket = design === "packedWS" || design === "summaryWS";
  const packed = socket || design === "packedHTTP";
  const volume = devices * 30;
  const beats = (c.hours + idle) * 12;
  const totals = c.active ? (local ? 1 : 2) : 0;
  const pairs = local ? 0 : c.switches;
  const offline = local ? 0 : c.offline;
  const details = 2 * (pairs + offline);
  const drain = Math.ceil(offline * 2 / 256);
  const coordination = beats + c.contributions;
  const replaced = coordination + totals * (c.hours * 12 - 1);
  const appends = coordination + pairs + drain;
  const pings = (c.hours + idle) * 120;
  const refresh = (c.hours + idle) * 8;
  const calls = appends + refresh + 2;
  const http = socket ? 2 + fallback * (calls - 2) : calls; // upgrade and signed prune
  const incoming = pings + calls - http;
  const wire = details * 610 + (replaced + totals) * (local ? 685 : 640);
  const compact = (hold * bytes[name][local ? 1 : 0] * 1.15 + wire + 200000 + totals * 365 * 650) * storageFactor;
  if (design === "servers") {
    // Three synchronous replicas per cluster. Round EACH disk up in GiB.
    const tier = devices / copies <= 1000 ? [24, 4000] as const
      : devices / copies <= 10000 ? [48, 5000] as const : [84, 5000] as const;
    const nodes = 3 * copies;
    const compute = nodes * tier[0];
    const disks = nodes * Math.ceil(compact * devices * 1.5 / copies / GiB) * 0.10;
    // One ingress in each region. Allow two regions to carry four times
    // mean ingress while one is down. Nodes provide 50 Mbps each.
    const ingressMbps = devices * (wire + 512 * calls + 128 * pings) * 1.3 * 8 / 86400 / M;
    const balancer = 3 * 15 * Math.max(copies, Math.ceil(4 * ingressMbps / (2 * 50)));
    // Account fanout, control replies, two replication streams and offsite log.
    const transfer = volume * (wire * (fanout * c.devices + 3) + 512 * calls + 128 * pings) * 1.3;
    const egress = Math.max(0, transfer / GiB - nodes * tier[1]) * 0.01;
    const backupGB = (compact * devices + wire * volume) / GB;
    const backup = bill(backupGB, 10, 0.015) + bill((8640 * copies + devices * 30) / M, 1, 4.50)
      + bill(devices / M, 10, 0.36);
    return { compute, disks, balancer, egress, backup, monitoring: 20, labor: ops * hostHours };
  }
  const writes = packed ? appends * (1 + overhead) + 8
    : replaced * 5 + totals * 4 + coordination * 2.5 + pairs * 9 + offline * 6 + drain * 3
      + details + replaced + 5;
  const stored = packed ? compact :
    (hold * (details * 1000 + replaced * 160) + 365 * totals * 1100 + 200000) * storageFactor;
  const reads = 4 * pings + 20 * refresh + 4040 + 16 * pairs + 2 * details + 4 * offline
    + (packed ? hold * appends : hold * replaced * c.devices) + appends * (c.devices - 1) * 8;
  const seconds = 0.128 * ((packed ? tailCost : 5) * appends + 5 * (calls - appends) + pingCost * pings) / 1000;
  const ingested = calls * trace * 0.01 * volume / GB;
  return {
    plan: 5, writes: bill(writes * volume / M, 50, 1), reads: bill(reads * volume / M, 25000, 0.001),
    storage: bill(stored * devices / GB, 5, 0.20),
    requests: bill((http + incoming / 20) * volume / M, 1, 0.15),
    duration: bill(seconds * volume / M, 0.4, 12.50),
    worker: bill((http + 1) * volume / M, 10, 0.30) + bill((http + 1) * volume / M, 30, 0.02),
    tracing: bill(ingested, 50, 0.25) + bill(ingested * 7 / 30, 10, 0.10), labor: ops * cfHours,
  };
}

console.log("scenario,devices,design,infra,withLabor,perDevice");
for (const name of Object.keys(cases) as Scenario[]) {
  for (const devices of [1000, 10000, 100000]) {
    for (const design of designs) {
      const items = estimate(name, devices, design);
      const total = Object.values(items).reduce((a, b) => a + b, 0);
      console.log([name, devices, design, (total - items.labor).toFixed(2), total.toFixed(2),
        (total / devices).toFixed(5)].join(","));
      if (process.env.DETAIL && name === "base" && devices === 100000) console.error(design, items);
    }
  }
}
