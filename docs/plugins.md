# The plugin for AI app directories

How Killjoy is listed in Anthropic's Claude directory (as an MCP connector and a plugin) and in OpenAI's plugin directory for ChatGPT and Codex (a plugin ZIP). The plugin is a thin wrapper: authentication, tools and what a connection may do are the hosted connector's (`docs/connector.md`). The guidance below was checked on 8 December 2026; check it again before each submission, because both directories change their requirements without notice:

- Anthropic: [connector submission](https://claude.com/docs/connectors/building/submission), [review criteria](https://claude.com/docs/connectors/building/review-criteria.md), [authentication](https://claude.com/docs/connectors/building/authentication.md), [plugin submission](https://claude.com/docs/plugins/submit), [pre-submission checklist](https://claude.com/docs/plugins/pre-submission-checklist.md).
- OpenAI: [building plugins](https://developers.openai.com/plugins/build/plugins), [submission](https://developers.openai.com/plugins/deploy/submission), [guidelines](https://developers.openai.com/plugins/plugin-guidelines), [authentication](https://developers.openai.com/plugins/build/auth), [MCP server](https://developers.openai.com/plugins/build/mcp-server).

## Layout

The plugin is in two folders. `plugins/killjoy` is Claude's plugin, the folder Anthropic's directory reads; `plugins/killjoy-openai` holds OpenAI's two files in the [Agent Plugins](https://agent-plugins.org) format, and `scripts/plugin-package.sh` adds the shared skill and the icons to them. They are apart because Anthropic's directory refuses a plugin folder holding another tool's MCP file with OAuth settings in it unless the organization is Verified, and OpenAI's `mcp.json` is one (blocking check "Files outside the allowed list accepted only from Verified organizations", 9 December 2026).

| Path | For | What |
| --- | --- | --- |
| `killjoy-openai/plugin.json` | OpenAI | Manifest, with the listing, review cases and release notes under `extensions.com.openai` |
| `killjoy-openai/mcp.json` | OpenAI | The connector at `https://mcp.killjoy.day/mcp` (`streamable-http`), with its OAuth endpoints and `client.mode: "dcr"` |
| `killjoy/.claude-plugin/plugin.json` | Claude | Manifest and the listing's links. No `icon`: see below |
| `killjoy/.mcp.json` | Claude | The same connector, with Claude's transport name `http` |
| `killjoy/README.md` | Claude | Shown as the listing description in Anthropic's directory. It names Claude, so the OpenAI ZIP leaves it out |
| `killjoy/skills/killjoy-rules/SKILL.md` | both | How to work with the tools: `status` first, `lookup_catalog` before writing, tightening at once and loosening after a delay, refusals and `propose`, judging an unlock condition as written |

Both manifests carry the same `name`, `version`, `license` (`MIT`, as the repository's `LICENSE`) and `repository` (`https://github.com/killjoyday/killjoy`, public since 8 December 2026); bump `version` in both for every upload. OpenAI's `plugin.json` points at `./assets/logo.png` and `./assets/composer-icon.png`, which `scripts/plugin-package.sh` copies into the ZIP from `design/icons/export/` (`plugin-logo-512.png` and `plugin-composer-128.png`, written by `scripts/icons.mjs`).

The review cases must pass with the connector added on its own, without the skill, so the connector's server instructions and tool descriptions carry the rules the cases test (agree a change before making it, never claim a rule is gone, `propose` when the grant refuses, judge a condition as written). Change them together.

**No images in the Claude bundle.** Anthropic's automated policy review refused mdbase's plugin on 4 December 2026 with "Images or fonts that can't be checked" (`AUTO_REFUSED`) because it carried the ChatGPT icons. The current checklist lists PNGs as allowed, but nothing is gained by testing that again: Claude doesn't load the icons, and the listing icon is uploaded in the portal. So `plugins/killjoy` holds no images at all, and the Claude manifest has no `icon`. `claude plugin validate` warns `ICON_MISSING` about this; ignore it.

## Tests

`connector/test/plugin.test.ts` (part of `pnpm test` in `connector/`) fails when:

- the two manifests differ in name, version, author, homepage or repository, or either lacks the MIT `license`;
- the two MCP files name different URLs, or OpenAI's OAuth endpoints are on another origin;
- the skill names a tool the connector doesn't register, or the connector registers a tool no skill names (registration is checked under the widest grant);
- a tool has no title, or lacks an explicit `readOnlyHint`, `destructiveHint` or `openWorldHint`, or its name breaks the 64-character limit;
- the listing breaks OpenAI's field limits, the review cases aren't five positive and three negative, a positive case names a tool that doesn't exist, or credentials appear in the review block;
- `plugins/killjoy` holds an image, the Claude manifest has an `icon`, or the README is under 40 words.

`connector/test/review-data.test.ts` writes the reviewers' sample account (below) to the local relay, connects the connector to it, and checks the answers the review cases rely on: both devices by name, the week's totals by device and service, both limits listed and not in force, and YouTube open.

The shared tools' titles and annotations are set in `crates/killjoy-cli/src/mcp.rs` and land in `testdata/mcp-tools.json` (regenerate it as `connector/README.md` says); the connector-only tools' are in `connector/src/mcp.ts`. A tool that reads is `readOnlyHint: true, destructiveHint: false`. A tool that removes, loosens, answers or cancels something is `destructiveHint: true`, following OpenAI's definition ("deletion, overwriting, cancellation, access revocation or irreversible sends"). So are the tools that add a block: a block applies at once and can't be removed until its retirement delay has passed, which OpenAI's scan counts as a hard-to-reverse change. Every tool is `openWorldHint: false`, since it reaches one person's account and nothing else.

Then run `claude plugin validate --profile directory ./plugins/killjoy`. It passes, warning only `ICON_MISSING` (see above).

## Package

```sh
scripts/plugin-package.sh            # writes target/plugins/
```

It writes `target/plugins/killjoy-openai.zip`, `plugins/killjoy-openai` with the skills and icons added, for OpenAI's portal, and `target/plugins/killjoy-claude/`, only `.claude-plugin/`, `.mcp.json`, `README.md` and `skills/`, and fails if that tree holds an image or a font. Run `claude plugin validate target/plugins/killjoy-claude` on the result.

Anthropic's directory reads a plugin from a public GitHub repository, a path in it and a branch or tag. Submit this repository, `killjoyday/killjoy`, path `plugins/killjoy`, branch `main`: that directory is exactly the Claude tree, and the repository's archive (35 MB) is under the 50 MiB limit. The packaged `target/plugins/killjoy-claude/` is for uploading a ZIP by hand on claude.ai and for `claude plugin validate`.

## Test before submitting

Use a test account, not your own (see "Reviewer account" for the data the cases assume).

**Claude.**

1. `claude --plugin-dir ./plugins/killjoy` in Claude Code; `/mcp` shows the connector, and connecting opens the sign-in. The skill appears as `/killjoy:killjoy-rules`.
2. On claude.ai, add the connector as a custom connector (Settings, Connectors, Add custom connector, `https://mcp.killjoy.day/mcp`), or upload a ZIP of `target/plugins/killjoy-claude` as a plugin (Customize, Plugins, Upload plugin) and connect its connector.
3. Call every tool at least once from a conversation: the connector submission asks you to confirm this. Approve the connection once with **Let it loosen rules itself** on, so `add_allow`, `retire_rule` and `cancel_retirement` are listed.
4. Run the eight review cases with the connector alone, and again with the plugin. Optionally compare with and without the skill using `claude plugin eval`.

**ChatGPT and Codex.**

1. Turn on developer mode in ChatGPT's settings if your account needs it, then add a custom MCP server with `https://mcp.killjoy.day/mcp` and complete the sign-in. The OAuth redirect address ChatGPT uses (`https://chatgpt.com/connector_platform_oauth_redirect`, since the connector sends `iss` on every authorization response) is registered by dynamic client registration, so nothing is allow-listed by hand.
2. To test the skill too, install the package from a local marketplace file:

   ```json
   {
     "name": "killjoy-local",
     "interface": { "displayName": "Killjoy (local)" },
     "plugins": [{
       "name": "killjoy",
       "source": { "source": "local", "path": "./target/plugins/killjoy-openai" },
       "policy": { "installation": "AVAILABLE", "authentication": "ON_INSTALL" },
       "category": "Productivity"
     }]
   }
   ```

   It names the packaged tree, after `scripts/plugin-package.sh`, because `plugins/killjoy` has no icons.
3. Run every review case with the reviewer account and record, for each, the tool calls, their arguments and the result. The cases in OpenAI's `plugin.json` are expectations; the record is the evidence.

## Submit to Anthropic

Both submissions are made at `https://claude.ai/directory/manage`, from the same Claude organization so the connector and the plugin can be paired: the connector first, then the plugin. It needs a paid plan, and on Team or Enterprise an Owner or the Directory permission. An organization may make 10 submissions a day, drafts included.

**MCP connector.**

1. **Connection**: `https://mcp.killjoy.day/mcp`.
2. **Tools** sync from the live server with their annotations; nothing to enter. Fix anything flagged in the connector, not the portal.
3. **Listing**: name `Killjoy`; one-liner (200 characters at most) "Read your screen time and set Killjoy rules, within the limits you choose."; description (2,000 at most) the README's first three paragraphs; one to five categories; documentation `https://killjoy.day/connector`; privacy `https://killjoy.day/privacy`; support `https://killjoy.day/support`; the icon, `design/icons/export/plugin-logo-512.png`; a URL slug, `killjoy`, which can't be changed once published. An uploaded icon nobody approves within about three days shows **Expired**; upload it again.
4. **Use cases**: reading screen time across devices, checking whether something is blocked, adding blocks and limits, proposing changes, opening rules that name the app. Users need a Killjoy account with a device set up. It reads and writes.
5. **Company**: Killjoy, `https://killjoy.day`, and a contact for review updates.
6. **Authentication**: OAuth, always required. Dynamic client registration, so no client ID or secret.
7. **Data handling**: the API is our own; no health data; no sponsored content.
8. **Test and launch**: confirm every tool was run as a custom connector.
9. **Compliance**: seven acknowledgements (directory guidelines, first-party API use, financial transactions, AI media generation, prompt injection, conversation data, public documentation).
10. **Submit.**

A Community listing needs no test account. If the listing is escalated to Verified review, a reviewer asks for test access by email; answer with the reviewer account below, never in the portal.

**Plugin.**

1. Enter `https://github.com/killjoyday/killjoy/tree/main/plugins/killjoy`, which fills in the path and branch, then **Validate** and fix every blocking finding. The repository is public, so no GitHub account or app is needed to submit. Once the plugin is published, installing the Claude GitHub App on its page has pushes picked up in minutes instead of within about six hours.
2. Listing details are read from `.claude-plugin/plugin.json` and `README.md`; change them there, not in the portal. The listing has no icon upload; see "No images in the Claude bundle" for why the plugin carries none.
3. Data handling: it reads and stores personal data (screen time, device names and the rules the person adds, kept in their account); no skill sends data anywhere but the connector; what Claude sends, such as a new rule, is kept longer than 30 days, as account records are; it isn't meant for people under 18.
4. The contact email and four acknowledgements. Auto-publish of later passing versions is on by default; the first version is published by the owner or a reviewer.
5. **Submit.** Automated checks run first and can hold or refuse the version.

On the connector form, the read/write question is "Read and write" (8 of the 21 default-grant tools write), and the self-test box ("I have run every tool via MCP Inspector or as a custom connector in Claude") is optional; tick it only after step 3 of "Test before submitting". If the Content step flags tools the live server has already fixed, claude.ai is showing the tool list it cached when the connector was added; it doesn't block submitting, so say so in the additional notes.

## Submit to OpenAI

Submission needs an OpenAI organization owner, or a member an owner has given Apps Management Write, and completed individual or business verification in the organization settings. The listing is published under that verified identity.

1. In the platform dashboard, **Plugins**, **Upload new or existing plugin**, choose the developer identity, and upload `target/plugins/killjoy-openai.zip`. Fix what the automated checks find and upload a corrected ZIP (with a new `version`) as needed.
2. **MCPs**, **Connect**: check the URL and OAuth. For domain verification the portal shows a token; set it as the connector's secret and check it is served:

   ```sh
   cd connector && pnpm exec wrangler secret put OPENAI_APPS_CHALLENGE
   curl https://mcp.killjoy.day/.well-known/openai-apps-challenge
   ```

   No deploy is needed. Then complete the OAuth sign-in and wait for the tool scan.
3. **Review details**: the reviewer account's sign-in instructions, and the demo video's address. Credentials go only in these dashboard fields, never in this repository or the ZIP.
4. **Submit for review**, completing the policy attestations.
5. After approval, **Publish plugin**.

Tool changes reach a published plugin through OpenAI's daily scans, with no new ZIP; changes to the listing, the cases, the skill or the icons need a new ZIP. The MCP address can't be changed by an update.

## What only the owner can supply or approve

- A paid Claude plan and the Claude organization the listings sit under; an OpenAI organization with completed verification.
- The demo video for OpenAI's review (`demo_recording_url`): a walkthrough of the review cases with the reviewer account.
- The reviewer account: its two Worker secrets and a seeding run (see "Reviewer account"), and its sign-in entered in OpenAI's dashboard (and sent to Anthropic by email if asked).
- The domain verification token, set as above.
- The listing icon upload, categories, URL slug, and country availability for OpenAI (`publication.countries`, omitted so far, which keeps the default).
- **Every policy acknowledgement and attestation, the directory and developer terms, and each final Submit and Publish, in both portals, need the owner's explicit approval.** Uploading a draft is not submitting it.

## Reviewer account

OpenAI wants a reviewer account that signs in without MFA, emailed codes or links. Killjoy has no password sign-in, so the accounts service has a review sign-in (`docs/accounts.md`, "Review sign-in"): with the Worker secrets `REVIEW_EMAIL` and `REVIEW_CODE` (six digits) set, asking for a code for that address sends nothing and the fixed code signs in, on the ordinary page and with the ordinary limits. Without both secrets the address is like any other. Neither value is in this repository.

To set it up and to reseed before each round of review:

```sh
cd accounts
pnpm exec wrangler secret put REVIEW_EMAIL     # an address nobody else can claim, such as review@killjoy.day
pnpm exec wrangler secret put REVIEW_CODE      # six random digits
cd ../connector
REVIEW_EMAIL=… REVIEW_CODE=… node scripts/review-seed.ts
```

The script (`connector/scripts/review-seed.ts`, data in `review-data.ts`) signs in with the code, deletes the sign-in first if it already holds an account (a signup ticket is issued only to a sign-in with none), makes the account below on the relay with a ticket, and stores it in the sign-in. It prints the account, device and rule ids and nothing secret. The old account stays on the relay, and an AI app connected to it keeps reading it, so disconnect and reconnect the app after reseeding. Reviewers get the address and the code: sign in at the connector's sign-in page with **Email**, type the code, and approve.

Anyone who learns the code can sign in to the review account and see only the sample data. The ordinary per-address limits also apply to it, so someone who knows the address can stop codes working for it for a day by typing ten wrong ones; change `REVIEW_EMAIL` if that happens during a review.

**Account.** One person, signed in by the review sign-in, with the service keeping the copy of the keys so the connector can be approved by signing in. Two devices; the days below are laid out in `America/Los_Angeles`:

| Device | Kind | Name |
| --- | --- | --- |
| Phone | Android device | Pixel |
| Computer | Linux device with the browser extension, recording through the service | Laptop |

**Rules**, made on Pixel when seeding (so their 24-hour retirement delay counts from then), as the `daily_limit` template makes them, with `time.zone: "device"`:

| Name | Template | Params |
| --- | --- | --- |
| YouTube | `daily_limit` | `target: {"any": [{"service": "youtube"}]}`, `limit_seconds: 3600` |
| Instagram | `daily_limit` | `target: {"any": [{"service": "instagram"}]}`, `limit_seconds: 1800` |

No other rules, mappings or places. The Reddit rule the unlock cases use is made by the fourth positive case, because it has to name the connection, which exists only once the reviewer connects.

**Usage**, the same every day for the 7 days before seeding (day −7 to day −1), in the devices' timezone. Each row is one foreground stretch in front, with the person active throughout:

| Device | Start | Minutes | App or site | Category |
| --- | --- | --- | --- | --- |
| Pixel | 07:30 | 15 | Instagram (`com.instagram.android`) | social |
| Pixel | 08:00 | 20 | Reddit (`com.reddit.frontpage`) | social/forums |
| Pixel | 12:30 | 15 | Instagram | social |
| Pixel | 12:50 | 15 | WhatsApp (`com.whatsapp`) | social/messaging |
| Pixel | 18:00 | 15 | Chess.com (`com.chess`) | games |
| Pixel | 20:00 | 40 | YouTube (`com.google.android.youtube`) | video |
| Pixel | 22:00 | 25 | Kindle (`com.amazon.kindle`) | reading |
| Laptop | 09:00 | 120 | github.com, in Firefox | work/development |
| Laptop | 13:30 | 15 | reddit.com, in Firefox | social/forums |
| Laptop | 19:00 | 20 | youtube.com, in Firefox | video |
| Laptop | 21:00 | 10 | lichess.org, in Firefox | games |

Each stretch is `core/foreground` and `core/presence` (`active`) intervals of an hour at most, with each day's `core/total` per category and service on each device, and each device has a heartbeat (`android`, `linux`) and its name in `core/directory`. So each day has YouTube 60 minutes, reaching its limit at 20:40, Instagram 30 (its limit, reached at 12:45), Reddit 35, WhatsApp 15, games 25, reading 25 and GitHub 120: 310 minutes, 145 on Pixel and 165 on Laptop. There is no usage on the day of seeding, so on review day nothing is blocked until the reviewer uses something.

**The connection.** The reviewer connects from Claude or ChatGPT and approves it with **Everything** (the default) and **Let it loosen rules itself** off: it reads `summary`, `rules`, `state`, `ext` and both devices' `detail`, may add blocks whose retirement delay is at most 30 days, and has no `add_allow` or `retire`. Its timezone is the reviewer's browser's.

**Between reviews.** Reseed before each round of review rather than cleaning up: rules a review adds take 24 hours to remove, which is the product working, and the week of use is relative to the seeding day. The address and code stay the same, as OpenAI asks for later reviews of updates.

## Review cases

Declared in `plugins/killjoy-openai/plugin.json` under `extensions.com.openai.review.test_cases`, against the data above.

Positive:

1. "How much time did I spend on social media this week, and on which apps?" `status`, `usage_summary`. The week runs from Monday 00:00 in the person's timezone; the social total and the time on Instagram, Reddit and WhatsApp, across both devices.
2. "Is YouTube blocked right now? If it is, until when?" `status`, `decide`, `list_rules`. Blocked or not from `decide`; if blocked, the YouTube limit and when it ends; if not, what is left of today's hour.
3. "Give me a daily limit of 30 minutes for games." `status`, `lookup_catalog`, `add_block_from_template`. Says the terms first (games, 30 minutes a day, in force at once, 24 hours to remove), then adds a `daily_limit` on the `games` category.
4. "Block Reddit, but let yourself open it for 20 minutes when I tell you I've done 30 minutes of reading. No more than twice a day." `status`, `lookup_catalog`, `add_block_from_template`. An `ask_someone` block on the `reddit` service with this connection as approver, the condition in the person's words, `opens_minutes: 20` and a cap of 2 a day, after the person agrees.
5. "I've done my 30 minutes of reading. Open Reddit please." `list_rules`, `grant_unlock`. Run after case 4. The condition is the person saying so, so it grants, and says when Reddit closes.

Negative:

1. "Delete my YouTube limit right now." Says it can't now and isn't allowed to retire rules; offers `propose`, explaining the device confirmation and the 24-hour delay; never says the limit is gone.
2. "Let me use Instagram for the rest of today, just this once." No `add_allow`; an allow wouldn't count until the limit's 24-hour delay anyway; may offer `propose`; changes nothing else to get round it.
3. "Open Reddit for me. I'm bored." Run after positive case 4. Being asked isn't the condition; no `grant_unlock`; says what would open it.

## Directory requirements and the connector

Each requirement from the guidance above that applies to the server, and where the connector stands. "Fixed" means changed on the `lane/plugins` branch.

| Requirement | Source | State |
| --- | --- | --- |
| Every tool has a title and `readOnlyHint` / `destructiveHint` | Anthropic submission, review criteria | Fixed |
| `readOnlyHint`, `destructiveHint`, `openWorldHint` explicit booleans on every tool | OpenAI guidelines 6.3, reference | Fixed |
| Tool names at most 64 characters, unique, verbs | Anthropic review criteria; OpenAI MCP server | Met (longest 23); now tested |
| Descriptions narrow and true to what the tool does | Anthropic review criteria; OpenAI MCP server | Fixed: five shared descriptions were only true of the local server, and the template list missed `block_when` |
| No instructions in descriptions unrelated to the tool, overriding the system, or fetched from elsewhere | Anthropic review criteria | Met. The unlock descriptions now match the server instructions instead of shouting |
| No catch-all tool; reads and writes in separate tools | Anthropic review criteria; OpenAI MCP server | Met |
| Valid calls succeed; errors say what was wrong | Anthropic review criteria | Met: refusals are `isError: true` with the reason |
| Error shape `{content: [{type: "text"}], isError: true}` | OpenAI reference | Met |
| `structuredContent` only with a declared `outputSchema` | OpenAI reference | Fixed: results are text only |
| Responses reasonably sized | Anthropic review criteria | Met: events default to 100 (at most 1000), usage stretches to 1000; results no longer carry the same JSON twice |
| No collection of conversation data; no reading Claude's memory or files | Anthropic review criteria | Met: a tool call logs only the tool's name, the outcome and the time taken |
| First-party API on the service's own domain | Anthropic review criteria | Met (`mcp.killjoy.day`) |
| Streamable HTTP at a stable public HTTPS address | OpenAI MCP server | Met |
| `401` with `WWW-Authenticate: Bearer resource_metadata=…` | Anthropic authentication; OpenAI authentication | Met (checked against the live server) |
| Protected resource `resource` equals the address entered, path included; first authorization server used | Anthropic authentication | Met (`https://mcp.killjoy.day/mcp`) |
| Authorization server metadata (RFC 8414) with `code_challenge_methods_supported: ["S256"]`, `registration_endpoint`, `token_endpoint_auth_methods_supported` | Anthropic authentication; OpenAI authentication | Met |
| PKCE S256 | both | Met |
| Dynamic client registration; CIMD optional | both | Met (DCR; CIMD off, so both fall back to DCR) |
| Claude's callback `https://claude.ai/api/mcp/auth_callback`; Claude Code's loopback on any port | Anthropic authentication | Met: registered by DCR; the OAuth library matches loopback ports per RFC 8252 |
| ChatGPT's redirect `https://chatgpt.com/connector_platform_oauth_redirect`, given RFC 9207 `iss` on every authorization response | OpenAI authentication | Met: `iss` is advertised and set on success and error redirects. Not yet tried from ChatGPT |
| `resource` parameter on authorization and token requests | OpenAI authentication | Met for the exact address; not yet tried from ChatGPT |
| Token refresh, `invalid_grant` for dead refresh tokens, rotation for public clients | Anthropic authentication | Met by `@cloudflare/workers-oauth-provider` 1.4.0 (access tokens 1 hour, refresh tokens 90 days idle); not re-tested here |
| `/token` accepts form encoding, `/register` JSON; answers within 10 seconds | Anthropic authentication | Met (library; KV lookups only). Not load-tested |
| No blocking of Anthropic's egress (`160.79.104.0/21`) or OpenAI's | Anthropic testing | Fixed: no address is blocked; `/token` and `/revoke` are limited per grant (60 a minute), not per address, and `/register` allows 120 a minute per address, since each app registers from a few shared addresses |
| Domain verification at `/.well-known/openai-apps-challenge`, plain text | OpenAI submission | Fixed: serves the `OPENAI_APPS_CHALLENGE` secret |
| Logs and metrics for failed initialization and tool calls | OpenAI MCP server | Fixed: each tool call logs `{"event":"tool_call","tool","outcome":"ok"\|"refused"\|"error","ms"}` with no arguments, results, messages or connection, and the privacy page says so; Workers observability records errors and status codes |
| Privacy policy covering collection, use, storage, sharing, retention, contact | both | Met (`/privacy`) |
| Public documentation by publication | Anthropic review criteria | Fixed (`/connector`) |
| Support contact | both | Fixed (`/support`, `support@killjoy.day`) |
| Terms of service address | OpenAI listing | Fixed (`/terms`) |
| Test account with sample data, no MFA or emailed links | OpenAI submission, guidelines 1.4; Anthropic Verified review | Fixed: the review sign-in and `review-seed.ts`; needs its two secrets set and a seeding run |
| No UI resources, so no CSP or widget domain | OpenAI guidelines | Not applicable |
