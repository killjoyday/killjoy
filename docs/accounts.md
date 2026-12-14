# Signing in

How a person signs in to Killjoy and how signing in gets their keys onto a device. Decided 2026-12-07; being built. Where this page and the code disagree while it is being built, say so in the commit and change the page.

## Words

- **Account** keeps its meaning from `docs/protocol.md`: `a_…`, a set of streams, grants and roots on a relay.
- **Sign-in**: a record at the accounts service (`u_…`) with one or more ways of proving who you are. A sign-in belongs to one person in one account.
- **Accounts service**: a Worker at `https://accounts.killjoy.day`, in `accounts/`. It is separate from the relay. The relay stays unable to read anything.
- **Keeper**: a device client of the person that exists only as keys in a bundle. Nobody carries it.
- **Bundle**: everything a device needs to admit itself as the keeper would.

## What the person sees

Three ways to get a device into an account, all kept:

1. **Sign in** (the default). Google, GitHub, an email address with a one-time sign-in code, or a passkey. The accounts service keeps the bundle and hands it to a device after sign-in, with no storage-mode question during first sign-in. The service could read the account's data in this mode, and the pages say so plainly.
2. **Passkey lock** (the alternative, offered after signing in on `/account` and the app's Account screen). The bundle is encrypted in the browser under a key that comes from the passkey (WebAuthn PRF), so the service stores it and can't open it. Offered only where the passkey supports PRF; otherwise a passkey is just a way to sign in under 1.
3. **Pairing from another device**, as today, with no sign-in at all. Self-hosters and anyone who wants neither of the above use this.

A person can add or remove ways of signing in, change their email address, see and end sessions, switch between 1 and 2, download nothing (there is nothing of theirs here but the bundle), and delete the sign-in, which revokes the keeper.

### Starting and returning

On Android and in the extension, **Get started** covers both signing in and creating a free account. **Pair with another device** uses direct pairing. **Sign in on another device** opens the accounts service elsewhere and requires a matching check code. A person moving from local use sees that local rules and screen time do not carry over. Active local blocks must retire first.

The accounts page offers configured providers first, then email and passkey. After a successful sign-in, the browser keeps the method and a returning-browser flag in the host-only `__Host-killjoy_method` cookie for 180 days. It contains no address, account ID or credential. It moves the last method to the top and survives sign-out. Switching accounts signs out of this browser session and returns to the same device request.

Email opens a separate verification step. The sixth digit submits the code, including when pasted. The person can correct their address or resend after 30 seconds. Server limits still apply.

## The keeper

The protocol is unchanged. A keeper is an ordinary `device` client with every right and `issue: true`, admitted by a device of the same person under the same-person rule. Its keys are in the bundle instead of on a device. Whoever holds the bundle can admit a new device for that person: issue it a grant, and wrap it the stream keys that were wrapped to the keeper.

Consequences the core has to handle:

- **The keeper never reports.** It sends no heartbeat, usage, `rules` events or prune records — only a per-client `core/directory` entry in `state` when admitting an app or agent so devices show its name. Every place that treats a quiet device as a problem (silence lock-out, missing rules, "hasn't been seen" on Devices) must know a keeper and leave it out. Mark it in the encrypted `core/directory`, not in the grant: the relay must not be able to tell a keeper from a device.
- **Stream keys must reach it.** Devices already wrap keys to every reader on rotation. The keeper can't ask with `wants_keys`, so a device that may issue checks on refresh that the keeper holds a wrap for every epoch and wraps what is missing.
- **Chain length.** Chains are at most 4. A keeper admitted by a root is at depth 2, the devices it admits at 3. A keeper admitted by a device at depth 3 could admit devices that can admit nothing. Make the keeper from the shallowest device of the person that may issue, and refuse at depth 3 or more with a message that says which device to use.
- **Revoking the keeper** is how a sign-in is detached. It takes nothing back, as any revocation.
- **One keeper per person.** Making a second revokes the first.

## Bundle

JSON, version 1:

```jsonc
{
  "v": 1,
  "relay": "https://relay.killjoy.day",
  "account": "a_…",
  "roots": ["b64"],
  "account_secret": "b64",
  "person": "p_…",
  "first_v2": 0,                 // as in a pairing answer; absent if the device holds none
  "keeper": {
    "client": "c_…",
    "sign_key": "b64",           // Ed25519 secret key seed, 32 bytes
    "enc_key": "b64",            // X25519 secret key, 32 bytes, clamped as stream keys are
    "grant": "payload.sig"       // the keeper's own grant
  }
}
```

A device that receives a bundle checks it as it checks a pairing answer (the relay lists the keeper's grant as valid, `first_v2` agrees), makes its own keys, issues and registers its own grant as the keeper, wraps itself the stream keys, joins, and then erases the keeper's keys. It never stores the bundle.

## Linking a device

Every client gets a bundle the same way, through a browser, so a daemon with no screen and a phone behave alike, and a passkey can be used anywhere.

All sealed boxes here are HPKE as in the protocol (base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20-Poly1305, carried as `enc || ciphertext`, then base64). `testdata/vectors/account_link.ts.json` (made by `accounts/`) and `account_link.rs.json` (made by the Rust core) each hold an example of each box, and each side checks both files. The first also holds a signup ticket, which the relay's tests verify; the core signs no tickets, so its file has none.

1. **Ask.** The client makes an X25519 key pair `(d_sk, d_pk)` and a random 16-byte link id, shown as base32. It calls

   `POST /v1/links` with `{ "id", "key": b64(d_pk), "name", "kind": "device" | "app", "purpose": "join" | "attach", "return"?: "…" }`

   and opens, or shows as a QR code and a URL, `https://accounts.killjoy.day/link/{id}`. `join` asks for a bundle. `attach` offers one: this device is already in an account and wants a sign-in for it (or is making a new account; see "A new account").

   `return` is optional and marks a **same-device** sign-in. The service validates it against a strict allowlist (refusing anything else with `400 bad_request`):
   - `https://accounts.killjoy.day/app/return` — the Android app, intercepted via an Android App Link (`/.well-known/assetlinks.json`).
   - `http://127.0.0.1:<port>/<path>` — desktop CLI (`killjoy account sign-in` / `attach`) and the local loopback dashboard (`/account/return`).
   - `https://app.killjoy.day/<path>` — the hosted web app returning to itself.
   - `"tab"` — the browser extension, which reads the final tab URL via its `tabs` permission.

   When `return` is omitted (**other-device** sign-in), the client computes the **check code**: the first 6 characters of `base32(SHA-256("killjoy/account/link/v1\n" + link id bytes + d_pk))`, shown as `ABC-DEF`.
2. **Sign in and approve.** The page has the person sign in, or make a sign-in.
   - **Same-device (`return` present):** No check code is shown on either side (matching OAuth for native apps, RFC 8252). On first sign-in in this browser, if the sign-in has no Killjoy account yet and the device is setting up a new account, the page approves automatically (`Setting up <Device>…`) without an extra confirmation click. If the sign-in already has an account, the page asks once (`Add <Device> to your Killjoy account?`) with a single button.
   - **Whose session it is:** the straight-through set-up of a new account happens only when the browser's session began after the device made the link, which is what happens when the person signs in as part of this flow. A returning browser or a session that was already in the browser gets one button beside "Signed in as …", because a session a person didn't start themselves may belong to someone else, and going straight through would store the new account's keys under that sign-in. A sign-in whose account is locked with a passkey is never replaced from a device's link (`attach`): the page offers no action and the service refuses the attach key and the upload, since the replacement would be stored where the service can read it.
   - **Other-device (`return` absent):** The page shows the client's name and the check code and asks the person to confirm the same code is on the device. This is what stops someone sending a link to a stranger and collecting their bundle: say so on the page.
3. **Answer.** For `join`, the page gets the bundle (from the service, or by decrypting it with the passkey), seals it to `d_pk` with `info = "killjoy/account/link/v1"`, `aad = link id bytes`, and `PUT /v1/links/{id}/answer` with `{ "box" }`. For `attach`, the page makes its own X25519 key pair `(p_sk, p_pk)` and answers with a box, sealed the same way, holding `{ "attach": { "key": b64(p_pk), "signup_ticket": "…" } }`; `signup_ticket` is there only when the sign-in has no account yet.
   - **Same-device return code:** When `return` is set, `PUT /v1/links/{id}/answer` mints a single-use random `code` (192 bits, base64url), stores only its SHA-256 hash on the link row (`code_hash`), and returns `{ "code" }`. The page immediately redirects the browser to `return` with `link={id}&code={code}` in the query string (for URL targets) or to `https://accounts.killjoy.day/link/{id}/done#link={id}&code={code}` (for `"tab"`). For same-device `attach` / new-account links, because initial setup always stores the bundle in service mode, the browser also sends `attach_key` (the ephemeral `p_sk`) in the authenticated `PUT /v1/links/{id}/answer` call; the service encrypts it at rest under `BUNDLE_KEY` (`attach_key_enc`) so the browser can redirect immediately without staying open to poll `GET /v1/links/{id}/bundle`.
4. **Collect.**
   - **Same-device:** `GET /v1/links/{id}/answer?code={code}` releases `{ "box" }` only when `code` matches `code_hash` (constant-time) and has not been used before, marking `code_used_at` atomically. A missing, wrong, or reused `code` returns the same `404 not_found` as an unanswered link, so an attacker who knows `id` (even one who tricked someone into opening their link) cannot read the answer without also receiving the return redirect on that device. On `attach`, once the client uploads `{ "box" }` via `PUT /v1/links/{id}/bundle`, the service checks `code_used_at IS NOT NULL`, decrypts `attach_key_enc`, opens and validates the bundle, clears `attach_key_enc`, and stores the bundle in `service` mode.
   - **Other-device:** The client polls `GET /v1/links/{id}/answer` (`not_found` until written) and opens the box. On `attach`, the client uploads `{ "box" }` via `PUT /v1/links/{id}/bundle`, and the browser page polls `GET /v1/links/{id}/bundle`, opens it with `p_sk`, and stores it via `PUT /api/bundle`.

A link lives 10 minutes from its first write and each side is written once, as a pairing mailbox. The one-time `code` dies with the link. The service serves `/.well-known/assetlinks.json` for Android package `day.killjoy` (release and debug signing fingerprints configured via Worker vars) and `/app/return` (a fallback page whose script removes the query from browser history and offers a button to retry the handoff to the Android package). The service learns the link's timing, and in sign-in mode the bundle; in passkey mode it sees only boxes it can't open.

**Agent links (hosted connector).** A third link kind, `agent`, admits a hosted connector client (`docs/connector.md`, "Connecting / By signing in"). The public `POST /v1/links` refuses `kind: "agent"`; agent links are created only through the Worker's RPC entrypoint `createAgentLink({ id, key, client, sign_key, enc_key, app: { name, host }, return_to })` over a service binding (`ACCOUNTS`), which checks that `client` is derived from `sign_key` and `return_to` is on an origin in `CONNECTOR_ORIGINS` (default `https://mcp.killjoy.day`). `/link/{id}` for an agent link has no check code; after sign-in it shows `app.name`, `app.host`, what the connector's operator can read, the three access choices and the "Let it loosen rules itself" switch, Approve and Cancel. On approval the page script calls `admitWithBundle` in the browser (using the service bundle or unlocking the passkey-locked bundle), seals `{ "admitted": { "relay", "account", "person", "roots", "account_secret", "ext_stream", "first_v2"?, "keepers" } }` to `key` (`info = "killjoy/account/link/v1"`, `aad = link id bytes`), writes it with `PUT /v1/links/{id}/answer` (which also records the connection row below), and sends the browser to `return_to` with `link={id}&result=approved`. Cancel goes to `return_to` with `link={id}&result=denied`. `PUT /v1/links/{id}/bundle` refuses agent links. `testdata/vectors/account_link.ts.json` includes an `admitted` answer vector alongside the `join`, `attach` and `bundle` boxes.

**A box under a passkey** is `nonce (12 bytes) || ChaCha20-Poly1305 ciphertext`, key `HKDF-SHA256(PRF output, info = "killjoy/account/passkey/v1")`, associated data the UTF-8 sign-in id. Only the browser makes or opens these.

## A new account

A device with no account that asks to join (`purpose: "join"`) is answered by what the sign-in holds: the bundle if it has an account, and the `attach` answer with a signup ticket if it has none, so "Get started" on a new device covers both and the person doesn't choose in advance. The page says which it is about to do. A client handles either answer whatever purpose it sent, and the service takes a bundle on any answered link. The web dashboard can create a sign-in before installation. It guides the person to install Killjoy and sign in on their first device, which creates the relay account and its keys. Returning to the dashboard request brings up browser approval once the device has connected. After ten minutes the person needs a new dashboard request, but the session persists. A device with no account, told to make one, runs a link with `purpose: "attach"`. The answer carries a **signup ticket**: `payload_b64 + "." + sig_b64`, Ed25519 by the accounts service over `"killjoy/signup/v1\n" + payload_b64`, payload `{ "v": 1, "sub": "u_…", "relay": "https://relay.killjoy.day", "exp": ms, "jti": "…" }`. The relay accepts `POST /accounts` with `signup_ticket` in place of `signup_token` when the signature verifies under its `SIGNUP_TICKET_KEYS` (public keys, comma separated), `relay` is its own address, `exp` is ahead and `jti` hasn't been used. `SIGNUP_TOKEN` keeps working. A sign-in gets at most 3 tickets a day.

## The accounts service

Storage is one D1 database, `killjoy-accounts`: sign-ins, their identities (provider and subject, unique), passkey credentials, email codes (hashed, 10 minutes, 5 tries), sessions (hashed tokens), bundles, links (device, app, and agent links with connector metadata), connections (sign-in, client id, app name, app host, created time; no expiry, deleted on disconnect or sign-in deletion), and used ticket ids. In sign-in mode a bundle is encrypted at rest under `BUNDLE_KEY`, a Worker secret, so a copy of the database alone opens nothing. OAuth client secrets and the ticket signing key are Worker secrets too. Nothing else is stored: no names, no profile pictures, no access or refresh tokens from Google or GitHub (only the stable subject id and the verified email are kept).

- **Google and GitHub**: authorization code flow with PKCE and `state`, callbacks at `/auth/google/callback` and `/auth/github/callback`. Scopes: `openid email` for Google; `read:user user:email` for GitHub. Configured by `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET`; a provider with no client id is not offered.
- **Email**: a 6-digit code and a link that carries it, sent from `Killjoy <sign-in@killjoy.day>` through the Worker's `send_email` binding (Cloudflare Email Service). Plain and HTML parts. Changing the address means proving the new one before the old one is dropped. The link signs in only the browser that asked for the code: asking sets the cookie `__Host-killjoy_email` (an hour, `SameSite=Lax`) and its hash is kept with the code, so a link opened anywhere else shows "Finish signing in where you started" and is not used up. Otherwise anyone could send someone a link for their own address and leave that person's browser signed in to a sign-in they don't own. The typed code has no such tie, since it is typed into the browser that is signing in.
- **Review sign-in**: the app directories' reviewers have no inbox here, so when the Worker secrets `REVIEW_EMAIL` and `REVIEW_CODE` (six digits) are both set, asking for a code for `REVIEW_EMAIL` stores that fixed code in place of a random one and sends nothing. The code is typed as usual and everything else is unchanged: the per-address limits, five tries a code, ten wrong codes a day, single use and the 10-minute expiry. With either secret unset, or a code that is not six digits, the address is like any other. It is an ordinary account; `docs/plugins.md` says what it holds.
- **Passkeys**: WebAuthn with RP ID `killjoy.day`, discoverable credentials, user verification required, PRF asked for and its availability recorded per credential.
- **Sessions**: a `__Host-` cookie, `HttpOnly`, `Secure`, `SameSite=Lax`, 30 days sliding. State-changing requests check `Origin`.
- **Pages**: `/` (sign in or the account page), `/link/{id}`, `/account` (ways to sign in, email address, how the bundle is kept, Connections with Renew access and Disconnect, sessions, delete). Server-rendered HTML with small scripts, a strict CSP (`connect-src` includes the relay origin on `/account` when connections exist and on agent `/link/{id}` pages so the browser can admit, renew and revoke directly on the relay), no third-party requests, the look of the web app (`web/src/styles.css`) and the one-colour mark (`design/icons/killjoy-line-small.svg`). Every page links `https://killjoy.day/privacy`.
- **Limits**: Workers rate limiting bindings as the relay uses, per network address, on sign-in starts, code checks, link writes and ticket issue. Email codes are also limited per email address, whoever asks: at most 5 emails in 15 minutes and 20 in a day, and after 10 wrong codes in a day typed codes stop working for that address until the day has passed. The link in the email still signs in, so someone guessing codes can't lock the owner out, only make them use the link.
- **Expiry**: once an hour the service deletes expired sessions, links and sign-in state, and email codes and ticket records more than a day old (they are kept that long because the limits count them).

## Clients

- **Core** (`killjoy-node`, `killjoy-api`, `killjoy-cli`, `killjoy-ffi`): make a keeper, build a bundle, admit oneself from a bundle, run a link as a client (same-device return or other-device check code). Local API (`POST /account/link/start`, `POST /account/link/complete`, loopback `GET /account/return`) and CLI: `killjoy account status | sign-in | attach | detach | cancel`. On a desktop with a browser, `killjoy account sign-in` / `attach` binds an ephemeral loopback listener (`http://127.0.0.1:<port>/return`), opens the browser, and completes automatically with no check code; `--no-open` or a headless machine falls back to printing the URL and check code.
- **Dashboard and web app**: the desktop loopback dashboard's Account screen uses `http://127.0.0.1:<port>/account/return` with no check code and offers "Sign in on another device instead". The hosted web app (`app.killjoy.day`) redirects same-tab with `return` set to itself, strips `?link=&code=` on return, and joins as an `app` client.
- **Extension**: in device mode, first-run and Account pass `return: "tab"`; the background script watches for `/link/{id}/done#link=<id>&code=<code>`, calls `POST /v1/account/link/complete`, and closes the tab. First-run setup opens the rule picker after creating an account and Today after joining one. In desktop-service mode, the popup links to the desktop dashboard.
- **Android**: first-run and Settings → Account open a Chrome Custom Tab straight away with `return: "https://accounts.killjoy.day/app/return"` (no check code), receive the return via Android App Link, and show a confirmation. New accounts on first run continue through permissions and always-allowed apps to the rule picker. Joining an existing account opens Today. Switching back early offers "Sign in on another device instead" with a QR code, URL, and check code.

## Not here

The hosted connector for Claude and ChatGPT is its own Worker (`docs/connector.md`); this service's part in it is the agent link and the Connections list described there. Payments are not here.
