// Paid plan, USD, 30 days. See docs/relay-cost.md for the workload,
// sources, exclusions and how to replace assumptions with aggregate data.
const million = 1_000_000;
const days = 30;
const pings = 8 * 120;
const refresh = 8 * 4 * 2;
const coordinationRequests = 96 + 60;
const switches = Number(process.env.ONLINE_SWITCHES ?? 60);
const extraSwitches = Number(process.env.OFFLINE_SWITCHES ?? 0);
const traceBytes = Number(process.env.TRACE_BYTES ?? 4096);
const activeMs = Number(process.env.ACTIVE_MS ?? 5);
const pingMs = Number(process.env.PING_MS ?? 1);
const changed = Number(process.env.CHANGED_FRACTION ?? 0.5);
if (![switches, extraSwitches, traceBytes, activeMs, pingMs, changed].every(n => Number.isFinite(n) && n >= 0)
    || !Number.isInteger(switches) || !Number.isInteger(extraSwitches) || changed > 1) throw new Error("Invalid workload");
const drain = Math.ceil(2 * extraSwitches / 256);
const detail = 2 * (switches + extraSwitches);
const replacements = 96 * 3 + 60 - 2; // two new daily totals
const http = coordinationRequests + switches + refresh + 1 + 1 + drain; // upgrade and prune
const reads = 4040 + 16 * switches + 4 * pings + 20 * refresh + 90 * replacements + 2 * detail + 4 * extraSwitches;
const gbSeconds = 0.128 * (http * activeMs + pings * pingMs) / 1000;

function estimate(devices: number, version: "before" | "existing" | "new") {
  const volume = devices * days;
  const paid = (units: number, included: number, price: number) =>
    Number((Math.ceil(Math.max(0, units - included)) * price).toFixed(4));
  // A normal day starts with an existing usage row, heartbeat and
  // contribution. The first two total slots of the day are new.
  const slotCost = version === "before" ? 7 : version === "existing" ? 6 : 5;
  const metadata = version === "before" ? 3 : 2 + changed;
  const online = replacements * slotCost + 2 * 4 + coordinationRequests * metadata + switches * 9;
  const writes = online + extraSwitches * 6 + drain * 3 + detail + replacements + 5;
  const stored = (90 * (detail * 1000 + replacements * (version === "new" ? 160 : 200))
    + 365 * 2 * 1100 + 200_000) / 1e9;
  const traces = http * volume * traceBytes * (version === "before" ? 1 : 0.01) / 1e9;
  const costs = {
    plan: 5,
    writes: paid(writes * volume / million, 50, 1),
    reads: paid(reads * volume / million, 25000, 0.001),
    storage: paid(stored * devices, 5, 0.20),
    requests: paid((http + pings / 20) * volume / million, 1, 0.15),
    duration: paid(gbSeconds * volume / million, 0.4, 12.50),
    worker: paid((http + 1) * volume / million, 10, 0.30)
      + paid((http + 1) * volume / million, 30, 0.02), // 1 ms CPU per request
    tracing: paid(traces, 50, 0.25) + paid(traces * 7 / 30, 10, 0.10),
  };
  const total = Object.values(costs).reduce((a, b) => a + b);
  return { devices, version, ...costs, total: total.toFixed(2), perDevice: (total / devices).toFixed(5) };
}

console.log("Per device-day", { http, pings, reads, gbSeconds, detail, replacements });
console.table([1000, 10000, 100000].flatMap(devices =>
  (["before", "existing", "new"] as const).map(version => estimate(devices, version))));
