# Killjoy accounts service

`killjoy-accounts` is the Cloudflare Worker behind `https://accounts.killjoy.day`. It handles sign-in (Google, GitHub, email code and passkeys), session management, device linking (`/v1/links`, `/link/{id}`), recovery bundle storage (sign-in mode encrypted at rest under `BUNDLE_KEY`, or passkey lock encrypted in the browser under WebAuthn PRF) and signup ticket issuance for the relay. See [`docs/accounts.md`](../docs/accounts.md).

## Layout

| Path | What |
|---|---|
| `migrations/0001_initial.sql` | D1 schema (`users`, `identities`, `passkeys`, `email_codes`, `sessions`, `bundles`, `links`, `signup_tickets`, `oauth_states`, `webauthn_challenges`, `dev_outbox`). |
| `src/index.ts` | Worker routing, strict CSP, CORS for public `/v1/links` endpoints, Origin CSRF checks. |
| `src/crypto.ts` | Check codes, AES-256-GCM at-rest bundle encryption, Ed25519 signup tickets, constant-time comparisons. |
| `src/session.ts` | `__Host-killjoy_session` cookies (HttpOnly, Secure, SameSite=Lax, 30 days sliding). |
| `src/email.ts`, `src/email-auth.ts` | Cloudflare `send_email` binding, dev/test outbox, 6-digit codes + single-use links, no user enumeration, verified email changes. |
| `src/oauth.ts` | Google and GitHub OAuth 2.0 with PKCE (S256) and cookie-bound `state`. |
| `src/webauthn.ts` | Pure WebCrypto WebAuthn registration & authentication (ES256, EdDSA, RS256), UV required, PRF tracking. |
| `src/links.ts`, `src/tickets.ts`, `src/bundles.ts` | Device link mailboxes, 3/day signup tickets, sign-in/passkey bundle storage, keeper self-revocation on delete. |
| `src/pages.ts`, `src/styles.ts` | Server-rendered HTML and restrained light/dark CSS matching `web/src/styles.css`. |
| `client/` | Browser TypeScript bundled by `scripts/build-client.mjs` into `src/client-bundle.gen.ts`. Reuses `sdk/ts/src/hpke.ts` and `sdk/ts/src/encoding.ts`. |
| `test/` | Workers-pool unit tests, cross-language vector checks (`testdata/vectors/account_link*.json`), and Playwright browser tests (`test/browser/`). |

## Tests

```sh
pnpm install
pnpm typecheck     # builds client, checks wrangler types, tsc for src, client, test
pnpm test          # vitest with @cloudflare/vitest-plugin
pnpm test:browser  # Playwright Chromium tests (including CDP virtual authenticator)
```

To regenerate the TypeScript-produced test vector (`../testdata/vectors/account_link.ts.json`):

```sh
pnpm vectors
```

## Run locally

Put development keys in `.dev.vars` (git-ignored):

```sh
BUNDLE_KEY=<32 random bytes base64url>
TICKET_SIGNING_KEY=<32 random bytes base64url>
```

Apply the D1 migration locally and start Wrangler in the `test` environment (which uses the dev-only email outbox at `GET /__dev/outbox` and sets `WEBAUTHN_RP_ID` to the request hostname):

```sh
pnpm exec wrangler d1 migrations apply killjoy-accounts --local --env test
pnpm build:client
pnpm exec wrangler dev --env test
```

Without `GOOGLE_CLIENT_ID` or `GITHUB_CLIENT_ID`, only email codes and passkeys are offered.

## Production setup

1. Create the D1 database `killjoy-accounts` and replace `REPLACE_WITH_D1_ID` in `wrangler.jsonc`.
2. Apply migrations: `pnpm exec wrangler d1 migrations apply killjoy-accounts --remote`.
3. Enable Cloudflare Email Sending on `killjoy.day` (so `EMAIL` can send from `Killjoy <sign-in@killjoy.day>`).
4. Set Worker secrets:
   - `BUNDLE_KEY`: 32 random bytes, base64url without padding.
   - `TICKET_SIGNING_KEY`: 32-byte Ed25519 seed, base64url without padding.
   - `GOOGLE_CLIENT_SECRET` (if `GOOGLE_CLIENT_ID` is set).
   - `GITHUB_CLIENT_SECRET` (if `GITHUB_CLIENT_ID` is set).
5. Put the Ed25519 public key derived from `TICKET_SIGNING_KEY` in the relay's `SIGNUP_TICKET_KEYS`.
6. Configure OAuth redirect URIs (if enabled):
   - Google: `https://accounts.killjoy.day/auth/google/callback`
   - GitHub: `https://accounts.killjoy.day/auth/github/callback`
7. Deploy: `pnpm deploy` (binds custom domain `accounts.killjoy.day`).
