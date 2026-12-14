# Full-history relay review and rollout

2026-12-13. Both allowlists are empty. All evidence comes from synthetic accounts, local workerd and the Rust build VM. No production observations, migration or deployment. The [original study](relay-design.md) remains reproducible. Use the integrated estimates below for this implementation.

## Decision

Review the packed store first. It removes most billable writes even with old clients. Evaluate signed socket calls separately after establishing a stable storage cohort. The base projection just fits a cent at 100k daily syncing devices. It misses at smaller scales including maintenance, and for busier profiles. Keep the existing local-only option. There is no change to what history devices and authorized agents can read, to the timing of contributions, or to offline outboxes.

## What ran

A device produces 468 signed envelopes in 216 immediate appends over eight simulated hours. Every five minutes it sends a heartbeat and two daily totals, with 60 additional contribution updates and 60 switch pairs. The shared case increases contributions to 240 and checks live delivery to another authorized device. Bodies are 256 random opaque bytes. The Rust and SDK flow tests separately exercise actual encryption. Extra switches add 480 events, live or drained in 256 and 224 event batches. The benchmark records workerd SQL cursor rows, including indexes, receipts, directory probes, head, quota and prune bookkeeping. Timing covers signed requests through responses, including sender delivery on sockets. Event construction precedes timing. Local clocks are coarse. These are single runs, with no WAN, paid load or device energy measurements.

| Signed path | Samples | Rows read | Rows written | Median / p95 ms |
|---|---:|---:|---:|---:|
| Fresh legacy HTTP | 216 | 6,385 | 2,595 | 1 / 2 |
| Fresh packed HTTP | 216 | 4,139 | 216 | 1 / 2 |
| Fresh packed socket | 216 | 5,867 | 216 | 1 / 1 |
| Shared packed socket, two listeners | 396 | 13,715 | 396 | 1 / 2 |
| Extra live switches, legacy HTTP | 240 | 5,760 | 2,160 | 1 / 2 |
| Extra live switches, packed socket | 240 | 6,481 | 241 | 1 / 2 |
| Extra offline switches, legacy HTTP | 2 | 1,000 | 1,446 | 21 / 21 |
| Extra offline switches, packed HTTP | 2 | 515 | 3 | 26 / 26 |
| Cold packed HTTP day 91 | 216 | 23,366 | 218 | 2 / 3 |
| Cold packed HTTP day 365 | 216 | 23,798 | 218 | 2 / 2 |

- Fresh HTTP runs have no subscriber. Peer grants and random keys can vary read counts. Offline timings have only two samples. Two socket reconnects replaying one event each took 1 ms each and wrote zero rows. Grant refresh initialized the prune table once (three writes), then took 18 reads and no writes. Stream refresh took 15 reads and no writes. A signed retry after slot replacement returns the old receipt. Idempotent appends do not rewrite the tail.
- After the extra switches, removing 600 details and 344 receipts took 951 legacy writes or seven packed writes including table initialization. With that table already present the packed prune took four. The first cold day-91 prune removed 120 details and 346 receipts with 104 reads and seven writes. Day 365 took 109 reads and four writes. Do not charge setup twice.
- The long run signs 170,820 events. Backfill uses two batches per day except the two timed days. Daily signed pruning starts on day 91. Each timed day starts with eviction. Local SQLite size before pruning was 7,704,576 bytes on day 91 and 8,192,000 on day 365. Retaining a separate page for each old day's totals originally cost 82,550 append reads on day 365. Joining adjacent survivors during pruning cut that to 23,798 at one extra prune write. No compression or background job.
- The year fixture converted to legacy in 163 ms, back to packed in 120 ms, checking a 600-event page and live and spent receipts across restarts. A separate fault after dropping the legacy events table rolled back the transaction. A partial page formerly left SQLite locked until garbage collection. Both readers now drain bounded statements before yielding. Regression coverage includes immediate reverse conversion after a byte-capped page, interleaved senders, exact collisions, stale signatures, rate and quota rejection, selective app clearing and revocation. These fixtures do not establish safe conversion of a maximum-size account.

## Estimated monthly USD

Cells include one hour of routine operations at $75/month and show total / daily syncing device. Same stable population for 30 days, one otherwise unused paid account. Excludes support, implementation, migration, staffed on-call and tax. Fully local devices incur no sync operations. The default is one active account per device, with triples in multi and pairs in shared. Dormant accounts still occupy storage.

| Base | 1k | 10k | 100k |
|---|---:|---:|---:|
| Legacy new tables | 128.75 / .12875 | 1,042.90 / .10429 | 10,310.23 / .10310 |
| Packed HTTP | 82.15 / .08215 | 150.70 / .01507 | 1,355.76 / .01356 |
| Packed socket | 80.95 / .08095 | 115.25 / .01153 | 967.98 / .00968 |

| Both gates, full adoption | 1k | 10k | 100k |
|---|---:|---:|---:|
| Connected idle | 80.15 / .08015 | 83.75 / .00838 | 420.44 / .00420 |
| Light | 80.00 / .08000 | 84.40 / .00844 | 210.35 / .00210 |
| Three devices per account | 80.95 / .08095 | 115.25 / .01153 | 1,103.48 / .01103 |
| Shared | 81.30 / .08130 | 174.85 / .01749 | 1,736.85 / .01737 |
| Heavy | 85.50 / .08550 | 238.14 / .02381 | 2,374.27 / .02374 |
| Daily offline catch-up | 85.35 / .08535 | 161.25 / .01613 | 1,489.05 / .01489 |

At 100k, both gates model $616 writes, $67.83 reads, $163 storage, $28.65 requests, $12.50 duration, $5 plan and zero incremental Worker and tracing charges. Infrastructure totals $892.98 versus $1,280.76 for packed HTTP and $10,235.23 for the archived legacy baseline. See [Durable Objects](https://developers.cloudflare.com/durable-objects/platform/pricing/), [Workers](https://developers.cloudflare.com/workers/platform/pricing/) and [observability](https://developers.cloudflare.com/observability/pricing/) and the [billing audit](relay-design.md). No separate egress charge or additional backup service is modeled.

The model uses 222 writes per mature base day and budgets 119 reads per append including directory and authorization, 20 per refresh, four per ping, 109 per prune and ten per upgrade. One upgrade and one prune stay HTTP, plus one Worker time check. 216 appends, 64 refresh calls and 960 application pings count at 20 incoming messages per DO request. Duration assumes 0.128 GB active for 10 ms per packed append, 5 ms per other call and 1 ms per ping with hibernation between calls. Worker CPU assumes 1 ms per request. Traces assume 1% of call equivalents at 4 KiB, seven days. SQL file size approximates billable storage. Other profiles extrapolate from the year run and fresh growth, with estimated 1.1 MB idle and 2.4 MB light. Extra switch history adds 249,856 bytes/day and shared contributes 12,288 more per day. Multiple writers may share pages or cause more frequent seals and cross-page slot changes. Read and write estimates do not capture every interleaving. Recompute from aggregate counters before expanding.

At 100k including labor, 8% HTTP fallback costs $998.62, 9% $1,002.38 and 20% $1,045.02. Eight extra reconnects per day with a clock check and two refreshes each cost $987.87 total. A 50 ms active append costs $1,017.98, doubling persisted bytes gives $1,131.78 and 0.1 extra writes per append gives $1,032.98. These are separate sensitivities. Fallback here substitutes HTTP for socket calls. Lost replies can charge both and retries consume rate budget. Real duration, trace volume, directory scans, large ciphertext, upstream batching and hibernation behavior remain unmeasured on Cloudflare. Reusing a socket may reduce radio work, while 30-second pings still wake the client. An unanswered call can add up to three seconds before HTTP retry. No batching delay was introduced.

## Staging and rollback

1. Keep both gates empty for initial review. Before a live canary, validate platform CPU, memory, transaction size and spare disk for **both** conversions on representative synthetic sizes. Gate by exact ids and leave oversized accounts on legacy. The single-transaction approach trades a bounded pause for one authoritative order. There is no online dual writer. Protect internal binding access. Do not expose an administration endpoint.
2. Follow [storage instructions](relay.md#packed-event-storage-off-by-default). For an existing selected account call the matching named binding's `changeEventStore(account, true)` once. Compare filtered cursors, receipt retries, sequence and clock watermarks, quota totals and signed prune history. New listed signups select packed immediately. Never infer storage format from the allowlist after creation.
3. Independently enable `SOCKET_ACCOUNTS` for a small cohort, including mixed versions. The comma-separated list accepts exact ids. Only a newly negotiated connection can use [signed calls](protocol.md#optional-signed-calls-on-a-subscription). Check fallback rates, event-to-peer lag, outbox age, reconnects, 429/507, cold reads, bytes, duration and billed writes against controls. Use aggregate counters only. Avoid logging frames, account ids or signed URLs. Watch missed enforcement, receipt discrepancies or ordering errors as immediate stop conditions.
4. Remove socket names first to stop offers and force HTTP fallback. Old sockets can reconnect without changing their cursor. For storage rollback keep the packed-aware binary and the id allowed, invoke `changeEventStore(account, false)`, verify the same invariants after eviction and only then remove the name. If interrupted, check the durable schema and verify before retrying. A failed conversion leaves the previous store authoritative. Never deploy a legacy-only binary while any packed account remains. No live operation has been run.

## Reproduction

From `relay/` with dependencies installed, use synthetic test bindings only.

```sh
pnpm typecheck
VITE_COST_YEAR=1 VITE_COST_COLD=1 VITE_COST_DAY=1 VITE_SEGMENTS=1 pnpm test
VITE_COST_YEAR=1 VITE_COST_COLD=1 pnpm bench:cost
INTEGRATED=1 DETAIL=1 pnpm estimate:designs
INTEGRATED=1 HTTP_SHARE=0.2 pnpm estimate:designs
INTEGRATED=1 RECONNECTS=8 pnpm estimate:designs
```

Run `rcargo test -p killjoy-model -p killjoy-crypto -p killjoy-sync -p killjoy-node` and `rcargo --pull killjoy-interop build -p killjoy-interop` from the root. From `sdk/ts` run `pnpm typecheck` and `pnpm test:all`. For gated interop start a fresh local test relay in `relay/` with an unused local persistence directory.

```sh
ids=a_aaaaaaaaaaaaaaaaaaaaaaaaaa,a_bbbbbbbbbbbbbbbbbbbbbbbbbb
WRANGLER_SEND_METRICS=false pnpm exec wrangler dev --local --env test --ip 127.0.0.1 --port 18794 \
  --persist-to .wrangler/interop-fresh --var SIGNUP_TOKEN:test \
  --var PACKED_ACCOUNTS:$ids --var SOCKET_ACCOUNTS:$ids
```

In another terminal from the repository root, use distinct signups. The random signup exercises default legacy behavior. Stop the local process afterwards.

```sh
KILLJOY_INTEROP_ACCOUNT=a_bbbbbbbbbbbbbbbbbbbbbbbbbb target/debug/killjoy-interop http://127.0.0.1:18794 test
target/debug/killjoy-interop http://127.0.0.1:18794 test
cd sdk/ts
KILLJOY_TEST_ACCOUNT=a_aaaaaaaaaaaaaaaaaaaaaaaaaa KILLJOY_TEST_RELAY=http://127.0.0.1:18794 \
  pnpm exec vitest run --config vitest.live.config.ts --project live-node test/flow/relay.test.ts
```
