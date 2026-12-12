# Relay cost per syncing device

2026-12-13. This is a capacity estimate for the sync relay alone. No attributable production series was available here. All requests ran locally with generated keys and synthetic opaque bodies. There is no deployment or account migration.

## Reproduce

From `relay/` with Node 22.22 and the locked pnpm dependencies:

```sh
pnpm install --frozen-lockfile
pnpm bench:cost
pnpm estimate:cost
ONLINE_SWITCHES=300 pnpm estimate:cost
OFFLINE_SWITCHES=240 pnpm estimate:cost
TRACE_BYTES=0 ACTIVE_MS=20 PING_MS=10 CHANGED_FRACTION=1 pnpm estimate:cost
```

For the original single-request benchmark use commit `80514d4` and run `pnpm bench:cost`. To compare the longer replay with the original relay, in a disposable copy of this revision replace only `relay/src/account.ts` with the file from `49cc832`. From `relay/` run `VITE_COST_DAY=1 pnpm exec vitest run test/cost.test.ts -t replays --reporter verbose --silent=false`. The short tests assert the optimized write counts and should fail against the original implementation.

## Local measurements

The Vitest Workers pool runs signed requests through the Worker and real Account code. The test sums workerd SQL cursor counters after consumption. It omits account setup, the constructor and stream registration. These counts are a proxy for billable rows. Random ids can move reads slightly. The short run has a live subscriber. Each replacement here keeps the same byte count. A size change adds one write per affected optimized batch.

| Operation | Original writes | Existing account after | New account after |
|---|---:|---:|---:|
| Subscribe, then application ping | 0 | 0 | 0 |
| Idle heartbeat or one shared contribution | 10 | 8 | 7 |
| Heartbeat and two changed totals together | 24 | 20 | 17 |
| Detail event | 6 | 6 | 6 |
| Foreground and open together | 9 | 9 | 9 |
| Retry of current id | 1 | 0 | 0 |
| 256 queued detail events | 771 | 771 | 771 |

An unslotted insert costs three writes (row, unique id, stream/seq index). The partial slot index adds one for slotted rows. A replacement used to delete one row, insert four entries and write a tombstone plus its id index. Updating the row including its sequence costs four, and the tombstone costs two on existing accounts or one with `WITHOUT ROWID` on new accounts. The measured delete counts once, so the estimate adds no further index charge. Each fresh batch updates meta and quota sequence together, plus sender usage when counts or bytes change. The first sender insertion also creates an index entry. Replays keep their receipt without advancing either watermark.

The longer replay compresses eight hours into local requests. It uses 256-byte bodies, one sender, no live subscriber, 96 heartbeat/total triples, 60 foreground/open pairs and 60 contribution sends. These follow [node cadences](node.md), assuming one active service and category, an hour under a shared limit away from its threshold, and a separate request for each contribution. It starts with empty slots. The two variants then replay the same additional 240 switches. Read and prune run once per variant.

| Stage | Requests | Original reads / writes | New reads / writes |
|---|---:|---:|---:|
| First 468 events | 216 | 4,463 / 3,433 | 4,657 / 2,595 |
| Extra 480 events live | 240 | 3,840 / 2,160 | 3,840 / 2,160 |
| Extra 480 queued instead | 2 | 984 / 1,446 | 984 / 1,446 |
| Read 604 surviving events | 1 | 608 / 0 | 608 / 0 |
| First prune of 600 details and 344 old ids | 1 | ~1,556 / 951 | ~1,556 / 951 |

The test shortens the age floor only on its own object for pruning. The standard suite checks the 90-day guard. In one run SQLite grew from 94,208 to 835,584 bytes before and 90,112 to 819,200 after, including indexes. The 600 deleted envelopes accounted for 364,184 bytes. Page allocation and id distribution vary. These are short-run sizes, not steady-state GB-month measurements.

## Estimated monthly USD

30 days at constant daily devices. Each column gets the full Paid plan allowances once. Existing and new columns show separate fleet scenarios. Mixed fleets share allowances. The $5 base and separate trace assumption are included.

| Devices | Original | Existing after | New after | New per device |
|---:|---:|---:|---:|---:|
| 1,000 | $77.15 | $64.15 | $53.75 | $0.0538 |
| 10,000 | $1,282.85 | $1,074.50 | $967.90 | $0.0968 |
| 100,000 | $13,504.13 | $11,298.23 | $10,235.23 | $0.1024 |

At 100k the original and new write charges alone are $11,677 and $9,367. The new estimate also includes $334.80 SQLite storage, $99.50 reads, $148.35 DO requests, $12.50 duration, $268.08 Worker requests and CPU, and the plan. At 300 live switches/day the new total rises to $19,376.28. If 240 of those switches drain offline it is $16,885.81. These scenarios assume successful sync. Larger envelopes, longer rule windows or more switches can hit the 64 MiB device quota before pruning catches up.

### Inputs and uncertainty

- The base case uses the first 468 events daily. Two daily totals are fresh slots, 346 are replacements, 120 are detail. Assume half of coordination batches change net bytes. One daily prune eventually deletes 120 details and 346 tombstones, plus a five-write allowance for bookkeeping. That gives 3,909 / 3,485 / 3,139 writes per device-day. At $1 per million the one-cent goal allows about 333 writes/day before other charges at scale. Even eight hours of idle five-minute heartbeats alone cost at least 96 × (7 + 1 eventual delete) × 30 / 1M = $0.023 per month at marginal rates.
- Model 90 days of detail at 1,000 bytes each and tombstones at 200 bytes each (160 new), a year of two daily totals at 1,100 bytes each and 200 KB other storage per device. These rounded allowances include indexes. Totals persist beyond a year. The relay cannot infer retention from ciphertext. Inactive accounts, late prunes and longer retention add storage. Allow 41,500 reads/day including a daily tombstone scan, 20 per refresh request, four per ping and rounded append and prune work. Multi-device accounts scan more tombstones and check more grants during broadcasts.
- 216 append calls, 32 grant/stream refresh pairs, one upgrade and one prune give 282 DO calls/day. Add one Worker-only time check. Assume one stable eight-hour connection, 960 incoming JSON pings billed at 20:1, free outbound events, 1 ms Worker CPU per HTTP request, 5 ms active DO time per call and 1 ms per ping. This gives 0.30336 GB-s/day at 0.128 GB. At 20 ms and 10 ms respectively the 100k duration line becomes $75. No ten-second idle tail is charged while eligible for hibernation. Cold starts, overlap, retries, extra key fetches, reconnect storms, signups, pairing, unrelated services and non-trace logs are outside this model.
- Trace volume is particularly uncertain. Assume 4 KiB enriched trace data per DO HTTP call, seven days stored, 100% before and 1% after. At 100k this contributes $933.90 before and $0 after allowances. Set TRACE_BYTES=0 to isolate core sync. Actual spans, WebSocket traces and shared account usage could materially change this. Sampling can miss rare failures. Invocation logging stays off and query redaction and error logging stay unchanged.
- [DO pricing](https://developers.cloudflare.com/durable-objects/platform/pricing/) includes 50M writes, 25B reads, 5 GB-month, 1M requests and 400k GB-s. Overage rates are $1/M, $0.001/M, $0.20/GB-month, $0.15/M and $12.50/M GB-s. See also [SQLite index accounting](https://developers.cloudflare.com/d1/platform/pricing/). [Workers](https://developers.cloudflare.com/workers/platform/pricing/) includes 10M requests and 30M CPU ms, then $0.30/M and $0.02/M. [Observability](https://developers.cloudflare.com/observability/pricing/) includes 50 GB ingestion and 10 GB-month storage, then $0.25/GB and $0.10/GB-month. The calculator rounds excess up to whole pricing units as a budgeting approximation. Verify plan, [trace settings](https://developers.cloudflare.com/workers/observability/traces/) and shared allowances before forecasting.

## Decisions and rollout

Keep the 30-second ping and ten-second failure deadline. The relay already uses hibernating sockets. A ping measured four reads and zero writes. A [static auto-response](https://developers.cloudflare.com/durable-objects/api/state/#setwebsocketautoresponse) cannot check grant expiry or supply fresh server time. Even removing all ping request units would save just $21.60/month at 100k before rounding. A negotiated separate keepalive needs client support and a way to retain expiry checks.

The outbox already drains 256 at a time. Delaying live events to fill batches would affect shared enforcement. The next large saving would require fewer coordination writes, for example a reviewed protocol for packing related totals while retaining independent access, replay and replacement. Dropping the stream index would penalize filtered reads and pruning. [R2](https://developers.cloudflare.com/r2/pricing/) at $4.50/M Class A operations costs $0.0162 per device-month for just 120 detail PUTs/day, before retaining SQL ordering, quotas and deduplication. Even free storage would save only $334.80 at 100k in the new scenario. Revisit packed cold history only if measured storage dominates.

Roll out the relay and trace setting separately to distinguish effects. First compare matched traffic windows using aggregate Account namespace rows, requests, GB-s, database size and Worker trace bytes per syncing device. Check retry receipts, cursor recovery, quota refusals, prune counts, delivery lag and disconnects. No event content or signed URLs are needed. Existing tables stay in place. Rolling back uses the same columns and queries on both layouts. Restore trace sampling independently if diagnostics suffer.
