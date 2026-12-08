# The hosted connector

How an AI app a person already uses (Claude, ChatGPT, anything that speaks MCP) reaches their Killjoy account from anywhere, with no computer of theirs switched on. Decided 2026-12-08; being built. Where this page and the code disagree while it is being built, say so in the commit and change the page.

Killjoy has no AI of its own (`docs/spec.md`). That is a statement about where the model runs. It is not a limit on what a connected agent may do: the connector is meant to be as capable as the account's rules allow.

## Words

- **Connector**: a Worker at `https://mcp.killjoy.day`, in `connector/`. It is an MCP server (Streamable HTTP at `/mcp`) and the OAuth authorization server for it. It is separate from the relay and from the accounts service.
- **Connection**: one AI app connected to one person's account. Each connection is its own `agent` client (`c_…`) with its own keys and grant, held in its own Durable Object. Connecting Claude and ChatGPT makes two connections, which are named, limited and removed separately.
- **AI app**: the OAuth client (Claude, ChatGPT). The connector never calls a model.

`killjoy mcp` (a device's local API) and `killjoy mcp --agent` (a paired identity on one machine) stay as they are. The connector is the same surface, hosted.

## What a connection is, in the protocol

Nothing new. A connection is an `agent` client as `docs/sdk.md` describes: it reads the streams its grant names with keys wrapped to it, appends to its own `ext` stream (events, proposals, unlock answers) and, if the grant says so, to `rules`. The relay enforces the stream part, devices enforce the rule part. A device can remove it like any client, and its keys are then rotated away from it.

Inside the Worker a connection is the web app without a page: the TypeScript SDK (`sdk/ts`) pairs, verifies and decrypts, and the same WebAssembly core (`crates/killjoy-web`) answers the local API's questions (`docs/web-app.md`, "How it is built"). No rule evaluation or usage arithmetic is written again.

## What the connector's operator can read

A connection's keys live in the connector, so whoever runs the connector can read what that connection's grant lets it read, for as long as the grant lasts. With the widest access below that is the account's rules, usage on every device, and other apps' events. This is the same trust ordinary sign-in already asks of the accounts service, and it applies to passkey-locked accounts too once they connect an AI app: the bundle stays locked, the connection's own grant does not. The consent page and the privacy page say so in plain words.

What limits it:

- the grant, which a person chooses and can narrow;
- removal from any device or from the account page, after which devices rotate the keys;
- storage: the identity, the account details and the cached events are sealed with AES-256-GCM under `STORE_KEY`, a Worker secret, with the connection id as associated data, so a copy of the Durable Object storage alone opens nothing;
- no content in logs: no event bodies, rule text, tool arguments, tool results or error messages are logged. Each tool call writes one line, `{"event":"tool_call","tool":…,"outcome":"ok"|"refused"|"error","ms":…}`, with no connection or account id, so Workers Logs show how often each tool is used and where calls fail.

## Connecting

The AI app starts an OAuth authorization code flow with PKCE against the connector (`/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server`, `/register` for dynamic client registration, `/authorize`, `/token`, `/revoke`). At `/authorize` the connector makes a new connection (keys made in its Durable Object) and has it admitted to the person's account in one of two ways. Then it finishes the OAuth request, and the token the AI app gets names that connection and nothing else.

A cookie set at `/authorize` and checked on return binds the start and the end to one browser.

### By signing in (the default)

The link flow of `docs/accounts.md`, with a third client kind.

1. **Ask.** The connector calls the accounts service over a service binding (`ACCOUNTS`) via its `WorkerEntrypoint` RPC method, not its public address: `createAgentLink({ id, key, client, sign_key, enc_key, app: { name, host }, return_to })`, which returns `{ id, expires_at }`. `key` is the link's X25519 public key as for other links; `client`, `sign_key` and `enc_key` are the connection's public identity (`client` must match `sign_key`); `app.name` is the AI app's registered name and `app.host` the host of the redirect address the OAuth code will go to; `return_to` must be on an origin listed in `CONNECTOR_ORIGINS` (default `https://mcp.killjoy.day`). The public `POST /v1/links` refuses `kind: "agent"`.
2. **Sign in and choose.** The connector sends the browser to `https://accounts.killjoy.day/link/{id}`. The page has the person sign in, then shows the app's name, the host they will be sent back to, what the connector's operator will be able to read, and the access choices below. A sign-in with no account is told to set Killjoy up on a device first.
3. **Admit, in the browser.** On approval the page script takes the bundle (from the service, or unlocked with the passkey) and admits the connection as the keeper would: it signs an `agent` grant for the connection's keys with the chosen access, makes its derived `ext` stream, wraps it the keys of the streams it may read, and appends a `core/directory` entry in `state` (slot `directory:<client>`) naming the connection so devices display its name. This is `joinFromBundle` (`sdk/ts/src/client.ts`) with the client being someone else, factored out as `admitWithBundle`. The connector never sees the bundle.
4. **Answer.** The page seals `{ "admitted": { "relay", "account", "person", "roots", "account_secret", "ext_stream", "first_v2"?, "keepers" } }` to the link key (`info = "killjoy/account/link/v1"`, `aad` the link id bytes), writes it with `PUT /v1/links/{id}/answer` (which records the connection row below) and sends the browser to `return_to` with `link={id}&result=approved`. Cancel goes to `return_to` with `link={id}&result=denied`.
5. **Collect.** The connector opens the answer (`openLinkAnswer`), passes the `admitted` record to `KilljoyClient.joinFromAdmission` (which checks it as a pairing answer is checked: the relay lists the grant as valid for this client, `first_v2` agrees or it fails with `cut_off_disputed`), stores the account and completes the OAuth request.

**Why there is no check code here.** A device link shows a code on the device so that a link sent to a stranger collects nothing. An agent link has no second screen. What does the same job: only the connector can make an agent link, so only the connector holds its key; the admission is usable only through the OAuth code; and the code goes to the redirect address in the approving person's own browser, bound by PKCE to the AI app that started. Someone who sends a stranger an authorize address gets nothing back. The page shows the redirect host prominently because an AI app's name is whatever it registered.

### By a code on a device

For accounts with no sign-in, other relays, and grants set by hand. The `/authorize` page offers "Approve on a device instead": the connection starts an ordinary pairing (`startPairing`, kind `agent`) with the relay the person names (default `https://relay.killjoy.day`), the page shows the code, and the person admits it on a device with whatever grant they choose (`killjoy pair accept <code> --kind agent …`, or the admit screens). The page waits and then completes the OAuth request.

## Access

The consent page offers three choices and one switch. Custom grants are made on a device with a code.

| Choice | Reads | Rules |
|---|---|---|
| **Everything** (default) | `summary`, `rules`, `state`, `ext`, and `detail` of each of the person's devices | `add_block` for blocks that can be retired within 30 days |
| **Coach** | the same | `add_block` within 1 day |
| **Read and ask** | the same | none; it can only propose |

**"Let it loosen rules itself"** (off by default) adds `add_allow` and `retire`. Each still waits out the rule's own terms, exactly as when the person does it on a device: an allow counts against a block only after that block's delay, and a retirement takes the rule's full delay and can be cancelled from a device. Without the switch the agent asks with a proposal, which the person confirms on a device.

Every choice lets the connection append to its own `ext` stream, so it can record events a rule counts, file proposals, and answer unlock requests on rules that name it.

The 30-day cap on the widest choice bounds what a confused or misled agent can do to the person: nothing it adds can hold longer than 30 days after a retirement starts. A person who wants more admits it with a code.

A grant names `detail` streams device by device, so a device added later isn't readable until access is renewed ("Renew access" on the account page; the `status` tool says which devices are missing). Grants have no expiry unless the person sets one.

## Loosening, and the agent as approver

An agent must not become a way round a rule that the bound person couldn't take themselves. Two things keep that true and are not relaxed:

- what the grant allows is enforced by devices on the rule's own terms (`docs/engine.md`, "Which events count");
- only a device admits or removes clients.

Within that, the powerful case is the **unlock grant** (`docs/protocol.md`, "Unlock grants"): a block whose way through names the connection as approver, with a condition the person wrote. The agent can then open that one rule for its fixed time, as often as the rule's cap allows, when it judges the condition met, using whatever it can see through its other connectors. The person chooses this rule by rule, when the rule is made. The agent can also add such a block naming itself, which only tightens.

An AI app acts only when the person is talking to it, so the usual course is that the person asks in the chat. The tools cover both forms: answering a request filed from a device, and granting directly with no request.

## Tools

The names, descriptions and argument schemas of the tools `killjoy mcp` has are the connector's too. They are written once: a test in `crates/killjoy-cli` writes `testdata/mcp-tools.json` from the server's own definitions and fails when the file is stale, and the connector builds its tool list from that file. Tools only the connector has are defined in `connector/`.

Which tools a connection lists depends on its grant, so the list is honest about what will work.

Each tool also carries a `title` and the hints AI apps use to decide what to confirm with the person (`readOnlyHint`, `destructiveHint`, `openWorldHint`, and `idempotentHint` on tools that write), set beside its definition: the shared tools' in `crates/killjoy-cli/src/mcp.rs`, the connector's own in `connector/src/mcp.ts`. Results are one text block of JSON, with no `structuredContent`. `docs/plugins.md` says how the hints are chosen and what the AI app directories require of the server.

| Tool | What | Needs |
|---|---|---|
| `status` | The time on the relay's clock, the person, this connection's access in words, which devices it can't read, and any dispute with the relay's listing | joined |
| `usage_summary`, `usage_detail` | Screen time between two times, grouped or piece by piece, across devices | `summary` / `detail` |
| `list_events`, `add_event` | Stored events; add an `app.<name>/<event>` to its own stream | read / own `ext` |
| `list_rules`, `explain_rule`, `decide` | Every rule with its state; what counted; whether something is restricted now | `rules`, `state` |
| `lookup_catalog` | Category paths, services, domains, sections | none |
| `list_devices` | Devices, apps and agents with their access and when each was last heard from | grants (always) |
| `list_places`, `change_place`, `get_context` | Places and context values | as `killjoy mcp` |
| `add_block`, `add_block_from_template` | A block, applied at once, within the grant's cap | `rules.add_block` |
| `change_mapping` | Put an app or site under a category or service; taking one out needs `add_allow` | `rules.add_block` / `add_allow` |
| `propose`, `list_proposals` | Ask the person to confirm a change on a device; see what became of earlier ones | own `ext` |
| `list_unlock_requests`, `answer_unlock_request` | Requests on rules naming this connection, each with its written condition | `rules` |
| `grant_unlock` | Open a rule that names this connection, with no request, giving a reason | `rules` |
| `add_allow`, `retire_rule`, `cancel_retirement` | Only with "Let it loosen rules itself" | `rules.add_allow` / `retire` |

The server's `instructions` tell the agent what it needs to act well: times are the relay's clock in Unix ms and the person's zone is in `status`; tightening applies at once and loosening waits; a change is described to the person and agreed before it is made, and a rule is never said to be gone or loosened when it isn't; a written condition on an unlock grant is the person's instruction to it and is applied as written; and what a refused call means. They and the tool descriptions carry these rules on their own, without the plugin's skill, because the directories review the connector on its own.

Reads come from the events devices have synced, with the limits `docs/web-app.md` lists for the web app (no interval a device is still recording, no device-local state).

## State and cost

A connection's Durable Object keeps, sealed: the SDK's stored identity and account, the relay cursor, and the verified events it has read, in chunks as the web app's cache does. A tool call loads the core, fetches what is new since the cursor, answers, and saves. Nothing stays subscribed between calls.

A daily alarm refreshes the grant. A connection that finds itself revoked, or whose OAuth grant was revoked by the AI app, deletes everything it holds. One unused for 90 days does the same and has to be connected again. A connection can't revoke its own grant, so after the AI app disconnects, it still shows on devices until removed there or on the account page.

## The account page

`/account` on the accounts service gains **Connections**: each AI app connected through sign-in, when, with **Renew access** (a new grant for the same client, so it can read devices added since) and **Disconnect** (the keeper revokes it, in the browser). For this the service keeps one row per connection: the sign-in, the client id, the app's name and host, and when. Connections made with a code on a device show on devices only.

Devices list a connection under its app's name, with its access in words, like any agent, and offer it as an approver when a block is made.

## Limits

Workers rate limiting per network address on `/register`, `/authorize` and `/token`, and per connection on `/mcp`. The relay's quotas for apps and agents apply to what a connection writes (`docs/relay.md`).

Disconnecting takes effect at the relay at once: the connection's next call is refused. A device re-reads the account's clients every 15 minutes, so it can go on listing the connection for that long.

The pages that post a form (`/authorize`, `/authorize/pair`) send a `form-action` that names the accounts service and the AI app's redirect address as well as the connector, because Chromium applies `form-action` to the redirect that follows a form post.

## Tests

- `connector/test`: the OAuth flow with a scripted AI app; each tool against a local relay and a real `killjoyd` (as `web/e2e-app` does), comparing answers with `killjoy` on the device; the grant's limits shown in the tool list and enforced by the device; a revoked connection deleting itself; sealed storage unreadable without the key.
- `accounts/test`: an agent link refused on the public route; the consent page's choices producing exactly the grants above; admission in the browser with a real relay; Connections, renew and disconnect.
- One end-to-end pass over all three Workers and a device: connect by signing in, add a block naming the connection as approver, ask on the device, grant from the tool, and see the device open.

## Not here

Waking an agent when an unlock request arrives (push, webhooks, MCP events). Payments. A partner approving from a web page.
