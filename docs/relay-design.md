# How close can full sync get to one US cent?

See [the integrated results and rollout procedure](relay-rollout.md) for the implementation following this study.

2026-12-13. Local experiments against `52f580a`. No production data, infrastructure changes or client protocol changes. Costs are monthly USD estimates. The measured results are row counts, byte lengths and local disk timings.

**Recommendation.** Keep free local use. For sync, prototype one durable account update per accepted batch behind the existing HTTP API first. Then negotiate signed socket requests on the same hibernating connection. Preserve the HTTP path. Do not promise one cent. At 100k base devices this combination models at $855 infrastructure or $930 including a small maintenance allowance. The $70 margin disappears with 20% HTTP fallback. A three-replica service has similar modeled cost, more operational risk and unproven capacity. Local-only detail could be a distinct privacy choice for users willing to lose features.

## Audit of the current relay

I reproduced [the original estimate](relay-cost.md) and the signed local workload. The $10,235.23 is internally consistent for **all new tables**, 30 days, an otherwise unused Paid account and the assumed workload. An existing fleet retaining the extra tombstone index costs $11,298.23 by the same model. These are infrastructure costs. Neither is an invoice or a measurement of production traffic.

| 100k new-layout devices | Monthly use before allowances | USD |
|---|---:|---:|
| SQLite writes | 9,417M rows | 9,367.00 |
| SQLite reads | 124,500M rows | 99.50 |
| SQLite stored | 1,678.54 GB-month | 334.80 |
| Account requests | 846M calls + 2,880M incoming messages / 20 | 148.35 |
| Account duration | 910,080 GB-s | 12.50 |
| Worker | 849M requests, assumed 849M CPU ms | 268.08 |
| Traces | 34.65 GB ingested, about 8.1 GB-month retained | 0.00 |
| Subscription | one account | 5.00 |

The write line is 91.5%. Workerd's final [SQL cursor counts](https://developers.cloudflare.com/durable-objects/api/sqlite-storage-api/) are the billing metric. The local build exercises the same API. Index writes are included already. An unslotted insert writes three entries. A replacement updates four entries including indexes and adds one old-id receipt. A delete measured one write. Do not multiply these counts by index count again. In the replay 344 replacements × 5 + four initial slots × 4 + 156 batches × 2 metadata rows + 60 pairs × 9 + one initial sender index + six batches changing usage = 2,595 writes (the pairs already include their usage). Check the residual from actual counters when sizes change. For a mature day use 346 replacements × 5 + two new totals × 4 + 156 × 2.5 + 60 × 9 = 2,668. Add 120 detail deletes, 346 receipt deletes and five bookkeeping writes for 3,139. The first prune in the larger replay wrote 951 including 944 deletions and initial setup. Five on subsequent prunes is a budget. This combination of equal-length synthetic ciphertext and assumed 50% size changes is uncertain by about ±$234/month at 100k.

[Durable Objects pricing](https://developers.cloudflare.com/durable-objects/platform/pricing/) includes 50M writes, 25B reads, 5 GB-month, 1M requests and 400k GB-s. Excess costs $1/M writes, $0.001/M reads, $0.20/GB-month, $0.15/M requests and $12.50/M GB-s. Excess rounds up by billing unit. 510,080 excess GB-s thus costs $12.50. Cloudflare uses 0.128 GB per active object, shared across concurrent calls. The model assumes 5 ms/call plus 1 ms/application ping. It charges no idle tail while eligible for hibernation. Socket upgrades count once, outgoing messages are free. Incoming JSON pings do count. Control pings and static auto-replies cannot supply fresh time and check the current grant. Keep 30 s ping and 10 s failure detection. Accidental continuous billing for eight hours per day on 100k separate objects would cost about **$138k/month in duration alone**. Watch timers, pending work and socket acceptance mode.

[Workers](https://developers.cloudflare.com/workers/platform/pricing/) includes 10M requests and 30M CPU ms for $5, then $0.30/M and $0.02/M respectively, no egress charge. Includes one time check per device-day. [Traces](https://developers.cloudflare.com/workers/observability/traces/) at 1% assume 4 KiB per HTTP-equivalent call. [Observability](https://developers.cloudflare.com/observability/pricing/) allows 50 GB ingestion and 10 GB-month, then $0.25/GB and $0.10/GB-month over seven days. The previous 100% setting adds about $934 at 100k. WebSocket spans, cold starts, logs, multiple spans per call, account sharing, CPU and retained pages need real aggregate measurements. Worker and observability rounding in the calculator is a whole-unit planning convention. DO and R2 explicitly document rounding. Using fractional units for Workers and traces leaves this base audit unchanged.

## Comparable estimates

Each cell gives **total / per daily syncing device**, including routine labor. Budget one hour/month for Cloudflare and four hours for servers at $75/hour. These are explicit low allowances, excluding implementation, migration, staffed on-call, taxes and support. Subtract $75 or $300 to compare infrastructure only. A cent gives total budgets of $10, $100 and $1,000. Allowances are applied once to each alternative. Decimal GB unless marked GiB.

| Architecture | 1k | 10k | 100k |
|---|---:|---:|---:|
| Current new layout | 128.75 / .12875 | 1,042.90 / .10429 | 10,310.23 / .10310 |
| Local detail, current SQL¹ | 89.20 / .08920 | 639.44 / .06394 | 6,242.98 / .06243 |
| Packed storage, HTTP | 81.75 / .08175 | 147.70 / .01477 | 1,317.33 / .01317 |
| Packed storage, socket | 80.55 / .08055 | 112.25 / .01123 | 929.55 / .00930 |
| Local detail, packed socket¹ | 80.15 / .08015 | 84.10 / .00841 | 629.00 / .00629 |
| Replicated servers | 439.79 / .43979 | 536.91 / .05369 | 910.60 / .00911 |

¹ Changes the feature set. Full designs aim at equivalent semantics. None of the prototypes implements a complete replacement.

A device using only local enforcement needs zero relay calls. A standalone device opting into network time still uses the time endpoint. Daily syncing devices here are stable participants for the whole month. A family with three syncing devices is one account and three devices. At 100k devices in triples there are about 33,333 account objects, sharing storage and some simultaneous duration. The model charges each sender its own appends, refreshes and prune. It adds fanout and tombstone scan work and ignores overlap savings. Dormant accounts still retain data. A rotating population with the same DAU can have a much larger storage bill. Excludes signups, pairing, app/agent polling, billing, customer service and unrelated products.

| 100k devices, including labor | Current | Packed socket | Local detail + packed socket | Servers |
|---|---:|---:|---:|---:|
| Connected idle, 8 h | 2,812 | 418 | 418 | 655 |
| Light, 2 h, 12 switches, no contributions | 2,077 | 207 | 145 | 715 |
| Base, 8 h, 60 switches, 60 contributions | 10,310 | 930 | 629 | 911 |
| Heavy, 300 switches | 19,451 | 2,100 | 629 | 1,682 |
| Base per sender, three devices/account | 10,507 | 940 | 636 | 911 |
| Base plus 240 switches draining offline | 16,961 | 1,287 | 629 | 1,673 |
| Two devices, 240 contributions each | 15,408 | 1,555 | 1,251 | 934 |

Base matches the earlier eight-hour day. 96 batches of heartbeat and two changed daily totals, 60 foreground/open pairs and 60 contributions. Two refresh calls every 15 minutes, one subscription and prune. Shared means a contribution per minute for four hours. Near thresholds, stopping and crossing can generate more. Offline adds two batches of 256 and 224 detail records. It models one resumption and no reconnect storm. Persistent heavy traffic approaches the 64 MiB live envelope quota at 90 days. A long rule window can hit the quota sooner. No estimate assumes the relay drops data to keep the price down.

## What can stay local?

Raw samples already merge into foreground and presence intervals on the device. Leave enforcement, the outbox and local history there. An explicitly chosen summary mode could skip detail uploads and send one independently encrypted daily summary snapshot per five minutes when changed. Use an absolute versioned snapshot, so a lost delta doesn't corrupt the view. The experiment substitutes one 320-byte opaque body for two 256-byte totals. It keeps the separate state heartbeat, rules-log evidence, key requests, contributions, grants, approvals, revocations and receipts that affect enforcement immediate. Unmodeled rule changes and exits always take priority. Never infer that a stream is disposable from its rate or slot.

This loses exact remote history, interval overlap queries, new-device restoration of raw usage and detail-granted agents' existing feeds. A category total cannot reconstruct an arbitrary target or a new rule's historical window. Keep full sync by default. Require full history wherever a policy, reader or agent needs it, or fail closed until a verified backfill. A legacy device can ignore a new summary format. Dual publishing during transition costs more. Smaller uploads save radio traffic but keep the ping and contribution wakeups. Suppressing heartbeats also suppresses missing-rule detection and key recovery. No such saving is counted.

## Full history on Cloudflare

1. Keep the same account single writer. Verify signed requests and envelopes, authorization at commit, stream epochs, exact id conflicts, rate and byte limits. Reserve contiguous sequences and monotonic received times. Atomically replace one unindexed tail row with the batch, head, last stamp, current slot references and usage deltas. Ack and broadcast only after durable commit. Count original envelope bytes, even when compacted. No timer, batching delay, speculative broadcast or durability gap.
2. Seal immutable bounded segments during a subsequent operation. The experiment concatenates complete frames and seals once. A production version must omit superseded bodies on replacement, keeping the original id, sender, stream, sequence and stamp. Separate mutable latest slots from history when sealing. Keep receipt references across day boundaries, even when a slot is replaced months later. Never replay a shadowed body. Use transactional copy-on-write for checkpoint, prune and clearing. Preserve the head and holes. Delete only after authorized signed pruning and the applicable age floor. A partial segment may need rewriting, particularly for different senders' watermarks. Retain rules, totals and unpruned history indefinitely. An append may be 256 × 64 KiB, larger than the [8 MB SQL row limit](https://developers.cloudflare.com/durable-objects/platform/limits/). Split oversized batches atomically. A single row is a common-case goal.
3. On cold start read the head and daily id fingerprints. A candidate needs a full id, sender and stream comparison and original receipt lookup. Resolve collisions, never assume a hash match means duplicate. Keep exact lookup for permanent history too. Fail closed for missing or inconsistent indexes. Filter every backlog page and live delivery against the current grant. Revalidate after awaits. The current lazy grant, epoch and quota backfills need versioned equivalents.
4. Retain HTTP for every existing client. Negotiate a new socket capability for signed append and refresh frames, preserving request identity, freshness and all normal route checks. Bind each request to its own account and caller. Carry rate limits and bounded backpressure across transports. Maintain revocation close, expiry checks, backlog cap, order and original retry response when a socket drops after commit. No signature in new logs. Avoid large catch-up frames blocking control traffic, keep the HTTP fallback. Do not put a second sequential write queue ahead of urgent rule or contribution delivery. The current Worker does not accept these frames.

**Local results.** The SQL prototype runs in workerd over generated signed envelopes, using random ciphertext-sized bodies. It bypasses normal HTTP, grants and quota work to isolate storage. It verifies restored signatures, exact receipts, slot scoping, order and interrupted checkpoint rollback. The separate eviction test pads a real three-event segment to 90 days of 468 fingerprints, forces a collision, compares a retry with the existing API and applies two known holes after a real signed test prune. This measures 90 index rows and 168,480 bytes per cold base lookup. At 216 cold lookups/day that is 36 MB/device-day of local index reads. Full day payloads are not decoded for every lookup. Generation and validation of a production multi-day index, concurrent pruning and cross-day replacement remain unproven.

| Per account | Appends | SQL writes incl. seal/reset | Logical tail bytes rewritten | Packed JSON bytes | gzip bytes |
|---|---:|---:|---:|---:|---:|
| Idle | 96 | 98 | 2,983,668 | 4,571 | 2,033 |
| Light | 36 | 38 | 1,121,675 | 16,111 | 10,715 |
| Base | 216 | 218 | 28,018,628 | 74,399 | 48,799 |
| Heavy | 456 | 458 | 126,767,386 | 306,053 | 214,111 |
| Three senders | 648 | 650 | 251,365,834 | 223,083 | 146,764 |
| Catch-up | 218 | 220 | 29,058,130 | 306,239 | 212,339 |
| Two shared-limit senders | 792 | 794 | 289,340,450 | 163,647 | 104,181 |

The base day shrinks from 295,573 wire JSON bytes to 124 live events plus 344 receipts. A local-detail snapshot day gives 156 requests, 252 events, 169,333 bytes and 5,279 compressed bytes. Savings come from removing stale bodies, dictionaries and binary-like packing of base64 strings. Encrypted bodies remain opaque. Gzip was measured in Node after sealing. IDs generated rapidly share more prefix bytes than real IDs. The SQL test records logical updated value lengths, not disk writes or billed GB-s. Repeated large rewrites can dominate latency and storage churn. Bound the open tail and measure extra seals. One immutable row per append followed by 216 separate deletes/day costs another $648/month at 100k.

**Price bridge.** Assume 216 single-row commits plus eight writes/day (seal, reset, index, manifest and four prune/maintenance writes), 90 fingerprint rows per append and baseline control reads. Actual compaction may cost much more. Budget 90 days at 50 KB/day plus 15% for index and size variability, one uncompressed open day, 200 KB metadata and 365 days of two totals at 650 bytes each. About 6.15 MB/device. At 100k, packed socket costs $622 writes, $64.40 reads, $122 storage, $28.65 requests, $12.50 duration and $5 plan. Assume 10 ms active per append including amortized compaction, 5 ms other calls, 1 ms ping. Three Worker requests/day (time, upgrade, prune) fit included usage. 1,240 incoming messages/day count as 62 DO requests plus two HTTP calls. Equivalent trace volume is assumed for comparison. Removing HTTP calls saves $388/month versus packed HTTP at this scale. Native replication and [30-day point-in-time recovery](https://developers.cloudflare.com/durable-objects/api/sqlite-storage-api/) are the only Cloudflare backup provision. No independent export is included.

**R2 variation.** A daily immutable object per device costs $9 in Class A overage at 100k before manifests, retries or partial rewrites. At 50 KB/day for 90 days, about $6.60 storage. One GET/device-day fits the allowance. Fetching history on every append instead would cost about $230 for one GET each, plus time waiting. At most about $100/month of SQLite storage is removable here. Keep the authoritative tail, receipt lookup and grant checks in the object. Only publish an archive pointer after a verified upload. Delay orphan cleanup until recovery is proven. Avoid a PUT per event ($6,313.50/month for 468/day). Retain this as a cold-history option if storage grows.

## Shared socket service and replicated log

Shard by account, with three replicas across independent regions. Terminate TLS at the service. Use a mature consensus implementation with fenced leaders, quorum durability and linearizable reads. Serialize all account mutations including grants, revocations and prunes in that log. Disconnect on loss of authority. Group independent accounts' records into one flush with a short deadline, never wait indefinitely to fill a group. Keep the same envelope and HTTP/socket contracts. No weaker asynchronous acknowledgment. Index recent slots and receipt locations, compact cold data as above, stream authorized catch-up from a pinned committed prefix. Replicate exact stamps, counters and pruning records. A backup alone cannot elect a safe new head.

The Node experiment frames each group with length and SHA-256, writes and fdatasyncs three local files concurrently, closes and reopens them and checks complete, torn-tail and corrupted recovery. The same 1,728 appends per run duplicate a prefix of the base workload across 32 account labels. The flush benchmark does not validate those synthetic identities. One local ext4 disk, no network, consensus, TLS, sockets or leader changes. Peak process RSS was 141,328 KiB including fixture generation and recovery.

| Group width | Flush samples | Median / p95 ms | Appends/s |
|---|---:|---:|---:|
| 1 | 1,728 | 17.655 / 32.698 | 55 |
| 8 | 216 | 8.845 / 34.751 | 645 |
| 32 | 54 | 26.449 / 35.541 | 1,235 |

A prior width-eight trial with eight labels reached only 172/s. These are noisy observations. Base at 100k requires 250 appends/s averaged across 24 hours, 750/s if active hours coincide, plus around 3,333 pings/s in that window. A 32-wide group at 250/s takes roughly 124 ms after the first arrival to fill. A short deadline means smaller groups. Add quorum RTT, queueing and verification. The experiment does not demonstrate target capacity or an enforcement latency bound.

### Server bill assumptions

- Three [DigitalOcean Droplets](https://www.digitalocean.com/pricing/droplets) at $24/48/84 each for 1k/10k/100k respectively. At 100k each has four dedicated vCPUs, 8 GiB RAM and 5,000 GiB transfer. Three [standard volumes](https://docs.digitalocean.com/products/volumes/details/pricing/) at $0.10/GiB with 50% space for WAL, indexes and compaction. At 100k base that is $252 compute and $257.70 disks. Storing all 4.2 billion receipt keys in memory is infeasible here. Indexed cold lookups and actual IOPS need testing.
- [Regional network balancers](https://docs.digitalocean.com/products/networking/load-balancers/details/pricing/) at $15 per 50 Mbps ingress node, one per region minimum ($45). Budget four times mean ingress across two surviving regions. Requires working regional routing, failover and abuse controls. Reserve $20 for monitoring and routing. No managed global HTTP proxy. [Transfer](https://docs.digitalocean.com/products/billing/bandwidth/) at $0.01/GiB beyond pooled allowances. Estimate one outbound copy per reader including origin, two replication copies, one backup, 512 bytes per control reply, 128 per ping and 30% protocol margin. About 5.2k GiB/month base, zero overage. Reconnects, cross-region forwarding and remote readers can exceed that.
- [R2 Standard](https://developers.cloudflare.com/r2/pricing/) offsite encrypted backup of compact data plus 30 days of incremental raw log. Assume one daily object/device and a five-minute log per cluster, one restore GET/device. About $35.90/month base. Use $0.015/GB-month as of December 2026, $4.50/M Class A and $0.36/M B after 10 GB, 1M and 10M respectively. Free egress. The published $0.0185 storage rate rolls in during 2027. Restrict recovery access, cap backup retention and reapply all prunes and revocations before serving a restore. Never resume from a five-minute-old backup as though no later commit existed.
- Costs assume capacity on one cluster. 100k concurrent sockets at 64 KiB each alone consume 6.1 GiB across hosts before TLS buffers and caches. Regional availability, latency, memory, key management, patching, DDoS protection, restore exercises and incident staffing are unpriced beyond the explicit reserves. Two clusters cost $1,208 including labor. Four hours of administration is optimistic.

## Where the target breaks

Change one input at a time from the base case. Totals include labor at 100k.

| Assumption | Packed socket | Servers |
|---|---:|---:|
| Base | $930 | $911 |
| 2 ms append and 0.2 ms ping | $917 | unchanged |
| 50 ms append and 10 ms ping | $1,017 | unmeasured |
| One more durable row per append | $1,578 | unmeasured |
| 20% of socket operations fall back to HTTP | $1,007 | same wire protocol |
| 180 days retained | $1,091 | $1,135 |
| Double stored footprint | $1,053 | $1,178 |
| Another 16 h connected idle | $1,673 | $921 assuming capacity |
| 4 h Cloudflare or 12 h server maintenance | $1,155 | $1,511 |

The marginal write budget is about 333 rows/device-day before anything else. Even a single write per batch for 456 heavy or 396 shared appends/day exceeds that before reads, duration or operations. At 100k the base packed design can tolerate only ~23 additional writes/day at unchanged other costs. About 6% heavy users among base users consumes the margin by linear interpolation. Model a real fleet by summing usage before applying allowances and rounding. A high volume of idle accounts with retained history can break this separately. Delaying shared contributions or rule delivery to save money is unacceptable. If these profiles dominate, consider charging for full history or higher usage, funded by pricing per syncing account with a device allowance. Keep local-only use free.

## Reproduce and choose a rollout gate

From `relay/`, Node 22.22, locked dependencies. Local disk test files live under this directory and are removed on completion. Ciphertext, ids and host contention vary.

```sh
pnpm install --frozen-lockfile
pnpm bench:cost
pnpm estimate:cost
pnpm bench:segments
pnpm estimate:designs
DETAIL=1 node scripts/lab/prices.ts
HTTP_SHARE=0.2 node scripts/lab/prices.ts
EXTRA_WRITES=1 node scripts/lab/prices.ts
APPEND_MS=50 PING_MS=10 node scripts/lab/prices.ts
RETENTION=180 node scripts/lab/prices.ts
SIZE_FACTOR=2 node scripts/lab/prices.ts
IDLE_HOURS=16 node scripts/lab/prices.ts
CF_HOURS=4 HOST_HOURS=12 node scripts/lab/prices.ts
CLUSTERS=2 node scripts/lab/prices.ts
pnpm typecheck
VITE_COST_DAY=1 VITE_SEGMENTS=1 pnpm test
```

[Calculator](../relay/scripts/lab/prices.ts) prints all 126 scale, workload and design combinations. Also accepts USD_HOUR, TRACE_BYTES and FANOUT. [Workload generator](../relay/scripts/lab/workloads.ts), [codec](../relay/scripts/lab/segment.ts), [workerd test](../relay/test/segment.test.ts) and [disk experiment](../relay/scripts/lab/disk.ts) are test-only. No live clients, release artifacts or production credentials are involved.

1. Build a local differential harness before considering rollout. Replay multi-day concurrent devices, old and new clients, grant expiry and key rotation, loss of acknowledgment, same-slot races, duplicate ids, quota rollback, partial prune and revoked-agent clearing. Require identical status, grant-filtered order, receipts, quota totals and enforcement. Include 90-day data and worst-size batches. Measure cold p95/p99, backlog lag, threshold crossings, bytes and radio wakeups. The prototypes do not prove those invariants.
2. If authorized later, validate the billing model with aggregate namespace reads, writes, duration, ingress, egress, CPU, trace bytes, concurrent devices and retained history. Compare matched windows by device-day and account size. Track latency from contribution to peer enforcement, reconnects, denied operations and battery impact. No event bodies, account identifiers or signed URLs in telemetry.
3. Shadow compact snapshots from the authoritative log under a per-account generation. Verify exact contents and high-water marks, catch up deltas and fence the old writer before a cutover. Do not acknowledge a second independent order. Keep a reversible journal including grants, prunes, quotas and tombstones. If rollback is needed, stop new writes, replay through the last committed generation into the old shape, validate and only then switch back. Fail closed on uncertain state. Dual storage and traffic cost extra during migration.
4. Negotiate the socket extension separately with protocol, model, relay and client changes together. Fall back to HTTP on capability failure with the same event ids. No migration for the local-detail variant without explicit informed choice and verified compatibility. The server option needs partition, failover, restore and capacity tests before a real account moves.
