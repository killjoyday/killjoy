# Killjoy hosted connector

`killjoy-connector` is the Cloudflare Worker behind `https://mcp.killjoy.day`. It is an OAuth 2.1 authorization server and Streamable HTTP MCP server (`/mcp`) that connects AI apps (Claude, ChatGPT, and other MCP clients) to a person's Killjoy account from anywhere. See [`docs/connector.md`](../docs/connector.md).

## Layout

| Path | What |
|---|---|
| `src/index.ts` | Worker entry point: rate limits, OAuth discovery aliases, `/revoke` handling, and `/mcp` JSON-RPC dispatch. |
| `src/oauth.ts` | `@cloudflare/workers-oauth-provider` setup and the browser-bound `/authorize` flow (sign-in via `ACCOUNTS`, or pairing code on a device). |
| `src/connection.ts` | SQLite-backed Durable Object (`Connection`): one per connected AI app, holding SDK identity, account, cursor, and cached events sealed under `STORE_KEY`, plus the daily housekeeping alarm. |
| `src/sealed-storage.ts` | AES-256-GCM sealing of Durable Object SQLite values under `STORE_KEY` with the connection id and key name as associated data. |
| `src/core.ts` | Static `killjoy-web` WebAssembly core loader (`initSync` from the statically imported `.wasm` module). |
| `src/mcp.ts` | MCP `initialize` (`instructions`), grant-filtered tool list (built from `../testdata/mcp-tools.json` plus connector-only tools), and tool handlers. |
| `src/accounts-binding.ts` | TypeScript contract for the `ACCOUNTS` service binding (`createAgentLink`). |
| `src/limits.ts` | Workers rate limiting: per address on `/register` and `/authorize`, per grant on `/token` and `/revoke` (falling back to the client, then the address), per connection on `/mcp`. |
| `src/pages.ts`, `src/http.ts` | Plain server-rendered `/`, `/authorize`, and pairing pages, security headers, and browser-binding cookie helpers. |
| `scripts/sync-core.mjs` | Copies `../web/src/core/generated/` into `src/core/generated/` (git-ignored). |
| `scripts/review-data.ts`, `scripts/review-seed.ts` | The app directories' reviewers' sample account, and the command that writes it to the review sign-in (`docs/plugins.md`, "Reviewer account"). |
| `test/` | Workers-pool tests (`connection.test.ts`, `tools.test.ts`, `signin.test.ts`, `housekeeping.test.ts`, `plugin.test.ts` for `plugins/killjoy`, and `review-data.test.ts` for the reviewers' sample account) and real `killjoyd` + `killjoy` end-to-end test (`test/e2e/killjoyd.test.ts`). |

## WebAssembly core and shared tool definitions

`killjoy-connector` reuses the `killjoy-web` WebAssembly core built by `scripts/web-build-core.sh` and the tool schemas in `../testdata/mcp-tools.json` generated from `crates/killjoy-cli/src/mcp.rs`.

```sh
# From the repository root:
bash scripts/web-build-core.sh

# Regenerate testdata/mcp-tools.json if tools in crates/killjoy-cli/src/mcp.rs changed:
KILLJOY_UPDATE_MCP_TOOLS=1 cargo test -p killjoy-cli mcp_tools_json_matches_server
```

`pnpm typecheck`, `pnpm test`, and `pnpm test:e2e` run `pnpm sync:core` automatically to copy the generated WebAssembly files into `src/core/generated/`.

## Tests

Install dependencies in `../sdk/ts`, `../relay`, and here first:

```sh
pnpm --dir ../sdk/ts install --frozen-lockfile
pnpm --dir ../relay install --frozen-lockfile
pnpm install --frozen-lockfile
```

Then run:

```sh
pnpm typecheck  # syncs core, checks wrangler types, runs tsc on src and test
pnpm test       # vitest with @cloudflare/vitest-plugin-workers (OAuth, pairing, sign-in stub, tools, housekeeping)
pnpm test:e2e   # real killjoyd + killjoy + local relay + wrangler dev killjoy-connector (requires built target/debug/killjoyd and killjoy)
```

## Run locally

Put a development sealing key in `.dev.vars` (git-ignored):

```sh
STORE_KEY=<32 random bytes base64url without padding>
```

Make sure the WebAssembly core is built and synced (`pnpm sync:core`), then run Wrangler in the `test` environment:

```sh
pnpm exec wrangler dev --env test
```

## Production setup

1. Create the KV namespace `OAUTH_KV` for `@cloudflare/workers-oauth-provider` and replace `REPLACE_WITH_KV_NAMESPACE_ID` in `wrangler.jsonc`.
2. Ensure `killjoy-accounts` is deployed so the `ACCOUNTS` service binding resolves.
3. Set the required Worker secret:
   - `STORE_KEY`: 32 random bytes, base64url without padding (losing it makes existing connections unreadable and they must be reconnected).

   And, when OpenAI's plugin portal asks to verify the domain, the optional secret `OPENAI_APPS_CHALLENGE`: the token it shows, served as plain text at `/.well-known/openai-apps-challenge` (see `docs/plugins.md`). Setting it needs no deploy.
4. Build the WebAssembly core (`bash ../scripts/web-build-core.sh`) and sync it (`pnpm sync:core`).
5. Deploy: `pnpm deploy` (binds custom domain `mcp.killjoy.day`).
