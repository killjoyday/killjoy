# Killjoy relay

The relay stores and forwards encrypted events between a person's devices, apps and agents. It authenticates requests, checks grants and signatures, assigns `seq` and `received`, and keeps time. It never sees an event body, the account secret or a private key. The API it implements is "Relay API" in [`docs/protocol.md`](../docs/protocol.md).

It is a Cloudflare Worker with two SQLite-backed Durable Object classes:

| Path | What |
|---|---|
| `src/index.ts` | The Worker: routing, CORS, per-address edge rate limits, `GET /v1/time`, the pairing routes. |
| `src/account.ts` | `Account`, one object per account id. Grants, revocations, stream keys, wrapped keys, events, per-client append rate and storage byte quotas, request authentication and the subscribe WebSocket (hibernating). |
| `src/limits.ts` | Rate limit and storage quota configuration, defaults, edge limiter helper and per-client append window limiter. |
| `src/pairing.ts` | `Pairing`, one object per pairing id. Two write-once boxes, deleted by an alarm after 10 minutes. |
| `src/protocol.ts` | Ids, signing inputs, parsing and verifying grants, revocations, stream key records and envelopes. |
| `test/client.ts` | A reference client that signs requests, events, grants, revocations and stream key records. It shares no code with the relay. |
| `test/*.test.ts` | Tests, run inside workerd against real Durable Objects. |
| `scripts/smoke.ts` | A smoke test for a deployed relay. |

## How validity works

Signatures are checked when a grant, revocation or stream key record is registered, and only checked values are stored. Whether a grant is valid is worked out again from stored data on every request, because it changes with time and revocations: a grant is valid if its client isn't revoked, it hasn't expired, and it is either a root grant for one of the account's root keys or its issuer held a valid `issue: true` device grant when the relay registered it. A grant may have `issue` only if it is a device grant with every right. A grant names a person and is valid only if its issuer's grant names the same person and person key, or it carries the person's signature and is a root grant or issued by one; a root grant always needs it. The relay registers only version 2 grants, which carry no name, and counts a version 1 grant (from an account made before) only if it was registered before the account's first version 2 grant. A root has only its root grant, and only a root may revoke a root. Chains are at most 4 grants long. A revocation counts from the time the relay registered it; the `revoked_at` inside it is ignored. See "Grants" in the protocol.

## Tests

```sh
pnpm install
pnpm test        # vitest with @cloudflare/vitest-plugin
pnpm typecheck   # wrangler types --check, then tsc for src, test and scripts
```

The tests run with `SIGNUP_TOKEN=test-signup-token` (set in `vitest.config.ts`). The warning `Missing required secrets: SIGNUP_TOKEN` comes from reading `wrangler.jsonc` and is harmless.

`test/upgrade.test.ts` seeds an account with version 1 grants in their old stored form and checks they stay valid while only version 2 grants are taken. `test/vectors.test.ts` verifies the shared Rust test vectors in `../testdata/vectors/*.json` (client ids, header and WebSocket request signatures, event signatures, grants with person signatures, revocations, grant chains for a version 2 account and an upgraded version 1 one, stream key records and pairing boxes) and fails if any expected file is missing.

After changing `wrangler.jsonc`, run `pnpm types` to regenerate `worker-configuration.d.ts`.

## Run locally

```sh
pnpm dev                     # wrangler dev on http://localhost:8787
pnpm exec wrangler dev --env test   # high rate limits for local integration tests
```

Signup is open locally unless you put `SIGNUP_TOKEN=...` in `.dev.vars` (ignored by git).

## Deploy

The deployment is the Worker `killjoy-relay` on the Cloudflare account starting `a738`, at https://relay.killjoy.day (a custom domain in the `killjoy.day` zone, set in `wrangler.jsonc`). It also still answers at its first address, https://killjoy-relay.callumalpass.workers.dev, which devices that joined through it keep as their relay; don't turn `workers_dev` off while any such device exists. Its URL and signup token are in `~/.config/killjoy/relay.env` (mode 600) as `KILLJOY_RELAY_URL` and `KILLJOY_SIGNUP_TOKEN`.

```sh
export CLOUDFLARE_ACCOUNT_ID=a738af70299a1b59abd43fe1275f5892
pnpm exec wrangler deploy                    # deploy the current code; secrets are kept
set -a; . ~/.config/killjoy/relay.env; set +a
node scripts/smoke.ts                        # check the deployment
```

The first deploy uploaded the token with the version, so signup was never open:

```sh
pnpm exec wrangler deploy --secrets-file <file with {"SIGNUP_TOKEN": "..."}>
```

To change the token, run `pnpm exec wrangler secret put SIGNUP_TOKEN` (it prompts for the value and deploys at once) and update `~/.config/killjoy/relay.env`. Deleting the secret opens signup to anyone.

## Roll back or delete

```sh
pnpm exec wrangler deployments list          # recent versions
pnpm exec wrangler rollback [<version-id>]   # back to an earlier version
pnpm exec wrangler delete --name killjoy-relay  # remove the Worker
```

A rollback changes code only; Durable Object data stays as it is, so don't roll back across a schema change. Deleting the Worker removes it and its URL; delete its Durable Object namespaces too (`Account`, `Pairing`, under Workers & Pages → Durable Objects in the dashboard, or by marking them `"state": "deleted"` in `exports` and deploying first) to remove the stored data.

## Limits and what isn't done

- Rate limits, storage byte quotas, defaults, operator configuration, retention design and rollback notes are in [`docs/relay.md`](../docs/relay.md). Structural limits are in "Limits" in [`docs/protocol.md`](../docs/protocol.md).
- Read responses stop at about 4 MiB and set `more`. A subscription sends at most about 8 MiB of backlog, then closes with code 4008 so the client resumes from where it got to; the backlog is held in memory while it is sent, so it has to be bounded.
- Events are kept until replaced through their slot. Automatic relay-side retention/deletion is intentionally not built yet (protocol v1 does not tell the relay which stream is `rules`, so deleting on its own would risk weakening blocks or tripping Decision D's rules log); per-client and per-account byte quotas refuse further growth with `507 quota_exceeded`. See [`docs/relay.md`](../docs/relay.md).
