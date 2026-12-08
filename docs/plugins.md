# The plugin for AI app directories

How Killjoy is listed in Anthropic's Claude directory (as an MCP connector and a plugin) and in OpenAI's plugin directory for ChatGPT and Codex (a plugin ZIP). The plugin is a thin wrapper: authentication, tools and what a connection may do are the hosted connector's (`docs/connector.md`). The guidance below was checked on 8 December 2026; check it again before each submission, because both directories change their requirements without notice:

- Anthropic: [connector submission](https://claude.com/docs/connectors/building/submission), [review criteria](https://claude.com/docs/connectors/building/review-criteria.md), [authentication](https://claude.com/docs/connectors/building/authentication.md), [plugin submission](https://claude.com/docs/plugins/submit), [pre-submission checklist](https://claude.com/docs/plugins/pre-submission-checklist.md).
- OpenAI: [building plugins](https://developers.openai.com/plugins/build/plugins), [submission](https://developers.openai.com/plugins/deploy/submission), [guidelines](https://developers.openai.com/plugins/plugin-guidelines), [authentication](https://developers.openai.com/plugins/build/auth), [MCP server](https://developers.openai.com/plugins/build/mcp-server).

## Layout

`plugins/killjoy` uses the [Agent Plugins](https://agent-plugins.org) layout, with Claude's files beside OpenAI's:

| Path | For | What |
| --- | --- | --- |
| `plugin.json` | OpenAI | Manifest, with the listing, review cases and release notes under `extensions.com.openai` |
| `mcp.json` | OpenAI | The connector at `https://mcp.killjoy.day/mcp` (`streamable-http`), with its OAuth endpoints and `client.mode: "dcr"` |
| `assets/` | OpenAI | `logo.png` (512) and `composer-icon.png` (128), written by `scripts/icons.mjs` |
| `.claude-plugin/plugin.json` | Claude | Manifest and the listing's links. No `icon`: see below |
| `.mcp.json` | Claude | The same connector, with Claude's transport name `http` |
| `README.md` | Claude | Shown as the listing description in Anthropic's directory. It names Claude, so the OpenAI ZIP leaves it out |
| `skills/killjoy-rules/SKILL.md` | both | How to work with the tools: `status` first, `lookup_catalog` before writing, tightening at once and loosening after a delay, refusals and `propose`, judging an unlock condition as written |

Both manifests carry the same `name` and `version`; bump `version` in both for every upload. There is no `license` and no `repository`: the repository is private and has no licence. Anthropic's directory refuses a plugin without a licence (see "Open items").

The review cases must pass with the connector added on its own, without the skill, so the connector's server instructions and tool descriptions carry the rules the cases test (agree a change before making it, never claim a rule is gone, `propose` when the grant refuses, judge a condition as written). Change them together.

**No images in the Claude bundle.** Anthropic's automated policy review refused mdbase's plugin on 4 December 2026 with "Images or fonts that can't be checked" (`AUTO_REFUSED`) because it carried the ChatGPT icons. The current checklist lists PNGs as allowed, but nothing is gained by testing that again: Claude doesn't load the icons, and the listing icon is uploaded in the portal. So the Claude tree has no `assets/`, and its manifest has no `icon`. `claude plugin validate` warns `ICON_MISSING` about this; ignore it.

## Tests

`connector/test/plugin.test.ts` (part of `pnpm test` in `connector/`) fails when:

- the two manifests differ in name, version, author or homepage;
- the two MCP files name different URLs, or OpenAI's OAuth endpoints are on another origin;
- the skill names a tool the connector doesn't register, or the connector registers a tool no skill names (registration is checked under the widest grant);
- a tool has no title, or lacks an explicit `readOnlyHint`, `destructiveHint` or `openWorldHint`, or its name breaks the 64-character limit;
- the listing breaks OpenAI's field limits, the review cases aren't five positive and three negative, a positive case names a tool that doesn't exist, or credentials appear in the review block;
- the Claude manifest has an `icon`, or the README is under 40 words.

The shared tools' titles and annotations are set in `crates/killjoy-cli/src/mcp.rs` and land in `testdata/mcp-tools.json` (regenerate it as `connector/README.md` says); the connector-only tools' are in `connector/src/mcp.ts`. A tool that reads is `readOnlyHint: true, destructiveHint: false`. A tool that removes, loosens, answers or cancels something is `destructiveHint: true`, following OpenAI's definition ("deletion, overwriting, cancellation, access revocation or irreversible sends"). Every tool is `openWorldHint: false`, since it reaches one person's account and nothing else.

Then run `claude plugin validate ./plugins/killjoy`. It passes, with one finding the directory blocks on (`LICENSE_MISSING`) until a licence is chosen.

## Package

```sh
scripts/plugin-package.sh            # writes target/plugins/
```

It writes `target/plugins/killjoy-openai.zip`, everything but dotfiles and the README, for OpenAI's portal, and `target/plugins/killjoy-claude/`, only `.claude-plugin/`, `.mcp.json`, `README.md` and `skills/`, and fails if that tree holds an image or a font. Run `claude plugin validate target/plugins/killjoy-claude` on the result.

Anthropic's directory reads a plugin from a GitHub repository (a path and a branch or tag in it), and the repository must be public before the listing is published. This repository is private, so publish the Claude tree as the whole of a public repository or of a branch of one, at its root, and update it from this script, never by hand.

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
       "source": { "source": "local", "path": "./plugins/killjoy" },
       "policy": { "installation": "AVAILABLE", "authentication": "ON_INSTALL" },
       "category": "Productivity"
     }]
   }
   ```

3. Run every review case with the reviewer account and record, for each, the tool calls, their arguments and the result. The cases in `plugin.json` are expectations; the record is the evidence.

## Submit to Anthropic

Both submissions are made at `https://claude.ai/directory/manage`, from the same Claude organization so the connector and the plugin can be paired: the connector first, then the plugin. It needs a paid plan, and on Team or Enterprise an Owner or the Directory permission. An organization may make 10 submissions a day, drafts included.

**MCP connector.**

1. **Connection**: `https://mcp.killjoy.day/mcp`.
2. **Tools** sync from the live server with their annotations; nothing to enter. Fix anything flagged in the connector, not the portal.
3. **Listing**: name `Killjoy`; one-liner (200 characters at most) "Read your screen time and set Killjoy rules, within the limits you choose."; description (2,000 at most) the README's first three paragraphs; one to five categories; documentation `https://killjoy.day/connector`; privacy `https://killjoy.day/privacy`; support `https://killjoy.day/support`; the icon, `plugins/killjoy/assets/logo.png`; a URL slug, `killjoy`, which can't be changed once published. An uploaded icon nobody approves within about three days shows **Expired**; upload it again.
4. **Use cases**: reading screen time across devices, checking whether something is blocked, adding blocks and limits, proposing changes, opening rules that name the app. Users need a Killjoy account with a device set up. It reads and writes.
5. **Company**: Killjoy, `https://killjoy.day`, and a contact for review updates.
6. **Authentication**: OAuth, always required. Dynamic client registration, so no client ID or secret.
7. **Data handling**: the API is our own; no health data; no sponsored content.
8. **Test and launch**: confirm every tool was run as a custom connector.
9. **Compliance**: seven acknowledgements (directory guidelines, first-party API use, financial transactions, AI media generation, prompt injection, conversation data, public documentation).
10. **Submit.**

A Community listing needs no test account. If the listing is escalated to Verified review, a reviewer asks for test access by email; answer with the reviewer account below, never in the portal.

**Plugin.**

1. Connect a GitHub account with push access to the repository holding the Claude tree, and install the Claude GitHub App on it.
2. Enter that repository, the plugin path (empty if the tree is at its root) and the branch, then **Validate** and fix every blocking finding.
3. Listing details are read from `.claude-plugin/plugin.json` and `README.md`; change them there, not in the portal.
4. Data handling, from the README's Data section: it reads personal data (screen time and rules) through its connector only, sends nothing elsewhere, keeps nothing itself, and isn't meant for people under 18.
5. Contact email and the four acknowledgements; update channel (the default GitHub push webhook).
6. **Submit.** By default a reviewer publishes each version.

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

- A licence for the plugin, or a decision not to list it in Anthropic's plugin directory until there is one.
- Where the Claude tree is published (a public repository or branch), and the GitHub account and Claude GitHub App that give the directory access.
- A paid Claude plan and the Claude organization the listings sit under; an OpenAI organization with completed verification.
- The demo video for OpenAI's review (`demo_recording_url`): a walkthrough of the review cases with the reviewer account.
- The reviewer account's sign-in, once it exists, entered in OpenAI's dashboard (and sent to Anthropic by email if asked).
- The domain verification token, set as above.
- The listing icon upload, categories, URL slug, and country availability for OpenAI (`publication.countries`, omitted so far, which keeps the default).
- That `support@killjoy.day` receives mail before the support page is published.
- **Every policy acknowledgement and attestation, the directory and developer terms, and each final Submit and Publish, in both portals, need the owner's explicit approval.** Uploading a draft is not submitting it.

## Reviewer account

OpenAI wants a reviewer account that signs in without MFA, emailed codes or links. Killjoy has no password sign-in, so the accounts service will gain a review-only sign-in (not yet built). The account and its data are specified here so a seeding script can make them.

**Account.** One person, signed in the ordinary way (the service keeps the copy of the keys, so the connector can be approved by signing in). Two devices, both in the timezone `America/Los_Angeles`:

| Device | Kind | Name |
| --- | --- | --- |
| Phone | Android device | Pixel |
| Computer | Linux device with the browser extension, recording through the service | Laptop |

**Rules**, made on Pixel 7 days before the review data's last day, with `time.zone: "device"` and the template's default 24-hour retirement delay:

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
| Laptop | 09:00 | 120 | github.com, in Chrome | (as the catalogue has it) |
| Laptop | 13:30 | 15 | reddit.com, in Chrome | social/forums |
| Laptop | 19:00 | 20 | youtube.com, in Chrome | video |
| Laptop | 21:00 | 10 | lichess.org, in Chrome | games |

So each day has YouTube 60 minutes, which uses up its limit at 20:40, Instagram 30 (its limit, used up at 12:45), Reddit 35, WhatsApp 15, games 25 and reading 25. There is no usage on the day of seeding, so on review day nothing is blocked until the reviewer uses something.

**The connection.** The reviewer connects from Claude or ChatGPT and approves it with **Everything** (the default) and **Let it loosen rules itself** off: it reads `summary`, `rules`, `state`, `ext` and both devices' `detail`, may add blocks whose retirement delay is at most 30 days, and has no `add_allow` or `retire`. Its timezone is the reviewer's browser's.

**Between reviews.** Reseed before each round of review, keeping the same review sign-in and replacing the account behind it, rather than cleaning up: rules a review adds take 24 hours to remove, which is the product working. OpenAI asks for the sign-in to keep working for later reviews of updates.

## Review cases

Declared in `plugin.json` under `extensions.com.openai.review.test_cases`, against the data above.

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
| No collection of conversation data; no reading Claude's memory or files | Anthropic review criteria | Met: nothing from tool calls is logged |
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
| No blocking of Anthropic's egress (`160.79.104.0/21`) or OpenAI's | Anthropic testing | Open: no address is blocked, but `/register` (20 a minute) and `/token` (60 a minute) are limited per address, and every Claude or ChatGPT user's registrations and refreshes come from that app's few addresses. Fine at launch; raise them or key `/token` on the client before the listings bring many users |
| Domain verification at `/.well-known/openai-apps-challenge`, plain text | OpenAI submission | Fixed: serves the `OPENAI_APPS_CHALLENGE` secret |
| Logs and metrics for failed initialization and tool calls | OpenAI MCP server | Open: Workers observability records errors and status codes, but the connector deliberately logs nothing about tool calls (the privacy page says so). Adding failure counts by tool name without content is the owner's call |
| Privacy policy covering collection, use, storage, sharing, retention, contact | both | Met (`/privacy`) |
| Public documentation by publication | Anthropic review criteria | Fixed (`/connector`) |
| Support contact | both | Fixed (`/support`, `support@killjoy.day`) |
| Terms of service address | OpenAI listing | Fixed (`/terms`) |
| Test account with sample data, no MFA or emailed links | OpenAI submission, guidelines 1.4; Anthropic Verified review | Open: specified above; needs the review-only sign-in |
| No UI resources, so no CSP or widget domain | OpenAI guidelines | Not applicable |
