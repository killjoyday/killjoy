//! Keeps the dashboard's hand-written API types (`web/src/api/types.ts`) in
//! step with the Rust types.
//!
//! This test serializes a value of every request and response type, filled
//! in as fully as the type allows, and writes them as TypeScript constants
//! annotated with the dashboard's types: `web/src/api/fixtures.gen.ts`. The
//! test fails if the committed file differs from what Rust produces now, and
//! the dashboard's `pnpm typecheck` fails if a fixture doesn't fit its type.
//!
//! To update the file after changing a type, run the ignored test
//! `write_fixtures`, which only writes `target/tmp/api-fixtures.gen.ts`, and
//! copy that over:
//!
//! ```text
//! rcargo --pull tmp/api-fixtures.gen.ts test -p killjoy-api --test web_types -- --ignored write_fixtures
//! cp target/tmp/api-fixtures.gen.ts web/src/api/fixtures.gen.ts
//! ```

use killjoy_api::testing;
use killjoy_api::*;
use killjoy_model::{AddBlockCap, Attestation, ClientKind, Mapping, RuleCaps, StreamClass, TimeMs};
use serde::Serialize;
use serde_json::{json, Value};

const NOW: TimeMs = TimeMs(1_796_500_000_000);

fn parse<T: serde::de::DeserializeOwned + Serialize>(value: Value) -> Value {
    // Through the Rust type and back, so the fixture is what Rust sends.
    let typed: T = serde_json::from_value(value).expect("fixture parses as its Rust type");
    serde_json::to_value(typed).unwrap()
}

/// A rule using every condition, matcher, source, window, action and term.
fn everything_rule() -> Value {
    json!({
        "id": "r_everythingaaaaaaaaaaaaaaaa",
        "kind": "block",
        "owner": testing::PERSON,
        "subject": testing::PERSON,
        "name": "Everything",
        "target": { "all_except": [
            { "category": "essential" }, { "service": "maps" }, { "app": "com.android.dialer" },
            { "domain": "example.org" }, { "section": { "service": "youtube", "section": "shorts" } },
            { "device": testing::DEVICE }, { "local": { "device": testing::OTHER_DEVICE, "token": "opaque" } }
        ] },
        "when": { "all": [
            "always",
            { "any": [
                { "aggregate": { "source": "target_seconds", "window": "day", "scope": "shared", "cmp": "over", "value": 60.0 } },
                { "aggregate": { "source": "target_opens", "window": "week", "scope": "local", "cmp": "at_least", "value": 3.0 } },
                { "aggregate": { "source": "target_items", "window": "hour", "cmp": "under", "value": 15.0 } },
                { "aggregate": { "source": "target_seconds", "target": { "any": [{ "category": "reading" }] }, "window": "session", "cmp": "over", "value": 900.0 } },
                { "aggregate": { "source": { "events": {
                    "type": "app.strava/run", "from": testing::OTHER_DEVICE, "field": "km",
                    "matching": { "kind": "outdoor" }
                } }, "window": { "rolling_ms": 600_000 }, "cmp": "at_least", "value": 5.0 } }
            ] },
            { "not": { "context": { "key": "location", "is": "work" } } },
            { "schedule": { "days": [1, 2, 3], "start": 1320, "end": 390 } },
            { "between": { "from": NOW.0, "to": NOW.0 + 3_600_000 } }
        ] },
        "unless": {
            "when": { "aggregate": { "source": { "events": { "type": "core/attestation", "matching": { "kind": "scan" } } }, "window": "day", "cmp": "at_least", "value": 1.0 } },
            "grants_ms": 1_800_000,
            "label": "Scan tag or pay to unlock",
            "url": "https://pay.example/unlock"
        },
        "action": [
            { "do": "inform" }, { "do": "wait", "seconds": 30 }, { "do": "intent" },
            { "do": "task", "kind": "math" }, { "do": "grayscale" }, { "do": "slow_network", "kbps": 150 },
            { "do": "hide_section" }, { "do": "hold_notifications" }, { "do": "block", "close": true },
            { "do": "lock_out", "allow": [{ "service": "phone" }], "screen_off": true }
        ],
        "time": { "zone": "Europe/Lisbon", "day_resets": 240 },
        "on_silence": { "policy": "count_as_usage", "after_ms": 900_000 },
        "min_version": 2,
        "retire": {
            "delay_ms": 86_400_000,
            "not_before": NOW.0 + 7_200_000,
            "approver": "p_partneraaaaaaaaaaaaaaaaaa",
            "or_event": { "type": "app.pay/buyout", "from": testing::OTHER_DEVICE, "matching": { "rule": "r_everythingaaaaaaaaaaaaaaaa" } }
        }
    })
}

fn usage_event() -> Value {
    json!({
        "id": "01JDEMAAAAAAAAAAAAAAAAAAAA", "stream": "s_aaaaaaaaaaaaaaaaaaaaaaaaaa",
        "stream_class": "detail", "sender": testing::DEVICE, "seq": 42, "received": NOW.0,
        "type": "core/usage", "time": NOW.0 - 300_000,
        "data": { "seconds": 300, "app": "firefox", "domain": "youtube.com" },
        "trusted": true
    })
}

fn activity() -> Value {
    json!({ "app": "firefox", "domain": "youtube.com", "service": "youtube", "category": "video", "section": null, "local": null })
}

fn fixtures() -> Vec<(&'static str, &'static str, Value)> {
    let demo = killjoy_api::demo::fortnight(NOW);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let demo_rules = runtime.block_on(async { demo.rules().await.unwrap() });
    let demo_devices = runtime.block_on(async { demo.devices().await.unwrap() });
    let demo_proposals = runtime.block_on(async { demo.proposals().await.unwrap() });

    let mut rules = serde_json::to_value(&demo_rules).unwrap();
    rules["rules"].as_array_mut().unwrap().push(json!({
        "rule": everything_rule(), "event": "01JDEMAAAAAAAAAAAAAAAAAAAB", "sender": testing::DEVICE,
        "received": NOW.0, "in_force": true, "in_force_until": NOW.0 + 3_600_000,
        "next_start": NOW.0 + 7_200_000,
        "progress": {
            "value": 1200.0, "limit": 2700.0, "shared": true,
            "by_device": [
                { "device": testing::DEVICE, "name": "laptop", "this_device": true, "value": 900.0 },
                { "device": testing::OTHER_DEVICE, "name": "phone", "this_device": false, "value": 300.0 }
            ]
        },
        "lifted": true, "lifted_until": NOW.0 + 60_000,
        "retiring": [{ "event": "01JDEMAAAAAAAAAAAAAAAAAAAC", "requested": NOW.0, "at": NOW.0 + 86_400_000, "needs_approval": true }],
        "retired": NOW.0 + 90_000_000, "wins_against": ["r_otheraaaaaaaaaaaaaaaaaaaaa"], "unreadable": true,
        "awaiting_acceptance": true, "accepted": NOW.0
    }));

    let template = |name: &str, params: Value| json!({ "template": name, "params": params });
    let terms = json!({ "time": { "zone": "device", "day_resets": 0 }, "retire": { "delay_ms": 86_400_000, "not_before": NOW.0, "approver": "p_partneraaaaaaaaaaaaaaaaaa" } });
    let with_terms = |mut params: Value| {
        params["time"] = terms["time"].clone();
        params["retire"] = terms["retire"].clone();
        params
    };
    let video = json!({ "any": [{ "category": "video" }] });

    vec![
        (
            "status",
            "Status",
            parse::<Status>(json!({
                "version": "0.1.0", "model_version": 1, "device": testing::DEVICE, "device_name": "laptop",
                "person": testing::PERSON,
                "capabilities": { "platform": "linux", "observe": ["foreground"], "enforce": ["block", "lock_out"] },
                "zone": "Australia/Melbourne", "now": NOW.0, "clock_offset_ms": -12,
                "account": { "account": "a_aaaaaaaaaaaaaaaaaaaaaaaaaa", "relay": "https://relay.example", "connected": true, "last_heard": NOW.0 },
                "outbox": 3, "rejected": 1, "dropped": 2, "relay_error": "connection timed out",
                "clock": { "ahead_ms": 12, "corrected": true, "measured_at": NOW.0 - 60_000 }
            })),
        ),
        (
            "statusStandaloneBehind",
            "Status",
            parse::<Status>(json!({
                "version": "0.1.0", "model_version": 1, "device": testing::DEVICE, "device_name": "phone",
                "person": testing::PERSON,
                "capabilities": { "platform": "android", "observe": ["foreground"], "enforce": ["block"] },
                "zone": "Australia/Melbourne", "now": NOW.0, "clock_offset_ms": -4_500_000,
                "outbox": 0, "rejected": 0, "dropped": 0,
                "clock": { "ahead_ms": 4_500_000, "corrected": false }
            })),
        ),
        (
            "clockKeptByRelay",
            "ClockStatus",
            parse::<ClockStatus>(json!({
                "ahead_ms": 0, "corrected": true, "measured_at": NOW.0, "time_relay": "https://relay.example"
            })),
        ),
        (
            "setTimeRelay",
            "SetTimeRelay",
            parse::<SetTimeRelay>(json!({ "relay": "https://relay.example" })),
        ),
        (
            "statusRevoked",
            "Status",
            parse::<Status>(json!({
                "version": "0.1.0", "model_version": 1, "device": testing::DEVICE, "device_name": "laptop",
                "person": testing::PERSON,
                "capabilities": { "platform": "linux", "observe": ["foreground"], "enforce": ["block", "lock_out"] },
                "zone": "Australia/Melbourne", "now": NOW.0, "clock_offset_ms": 0,
                "account": { "account": "a_aaaaaaaaaaaaaaaaaaaaaaaaaa", "relay": "https://relay.example", "connected": false, "last_heard": NOW.0 - 600_000, "revoked": true },
                "outbox": 0, "rejected": 0, "dropped": 0,
                "relay_error": "this device was removed from the account"
            })),
        ),
        (
            "createAccount",
            "CreateAccount",
            parse::<CreateAccount>(
                json!({ "relay": "https://relay.example", "signup_token": "t", "device_name": "laptop" }),
            ),
        ),
        (
            "accountCreated",
            "AccountCreated",
            parse::<AccountCreated>(
                json!({ "account": "a_aaaaaaaaaaaaaaaaaaaaaaaaaa", "person": testing::PERSON, "device": testing::DEVICE }),
            ),
        ),
        (
            "accountSignInStatus",
            "AccountSignInStatus",
            parse::<AccountSignInStatus>(json!({
                "has_account": true,
                "signed_in": true,
                "keeper": testing::KEEPER,
                "can_attach": true,
                "accounts_url": testing::DEFAULT_ACCOUNTS_URL,
                "link": {
                    "state": "done",
                    "purpose": "attach",
                    "account": testing::ACCOUNT,
                    "person": testing::PERSON,
                    "keeper": testing::KEEPER
                }
            })),
        ),
        (
            "accountSignInStatusBlocked",
            "AccountSignInStatus",
            parse::<AccountSignInStatus>(json!({
                "has_account": true,
                "signed_in": false,
                "can_attach": false,
                "attach_blocked_reason": "this device is at grant chain depth 3 and cannot create a sign-in; attach from laptop instead",
                "accounts_url": testing::DEFAULT_ACCOUNTS_URL
            })),
        ),
        (
            "startAccountLink",
            "StartAccountLink",
            parse::<StartAccountLink>(json!({
                "purpose": "join",
                "accounts_url": testing::DEFAULT_ACCOUNTS_URL,
                "device_name": "laptop",
                "return": "http://127.0.0.1:47310/account/return"
            })),
        ),
        (
            "completeAccountLink",
            "CompleteAccountLink",
            parse::<CompleteAccountLink>(json!({
                "id": testing::ACCOUNT_LINK_ID,
                "code": "one-time-return-code"
            })),
        ),
        (
            "accountLinkStarted",
            "AccountLinkStarted",
            parse::<AccountLinkStarted>(json!({
                "id": testing::ACCOUNT_LINK_ID,
                "url": format!("{}/link/{}", testing::DEFAULT_ACCOUNTS_URL, testing::ACCOUNT_LINK_ID),
                "check_code": testing::ACCOUNT_LINK_CHECK_CODE,
                "purpose": "attach",
                "expires_at": NOW.0 + 10 * TimeMs::MINUTE
            })),
        ),
        (
            "accountLinkWaiting",
            "AccountLinkState",
            parse::<AccountLinkState>(json!({
                "state": "waiting",
                "id": testing::ACCOUNT_LINK_ID,
                "url": format!("{}/link/{}", testing::DEFAULT_ACCOUNTS_URL, testing::ACCOUNT_LINK_ID),
                "check_code": testing::ACCOUNT_LINK_CHECK_CODE,
                "purpose": "join",
                "expires_at": NOW.0 + 10 * TimeMs::MINUTE
            })),
        ),
        (
            "accountLinkDone",
            "AccountLinkState",
            parse::<AccountLinkState>(json!({
                "state": "done",
                "purpose": "attach",
                "account": testing::ACCOUNT,
                "person": testing::PERSON,
                "keeper": testing::KEEPER
            })),
        ),
        (
            "accountLinkFailed",
            "AccountLinkState",
            parse::<AccountLinkState>(json!({
                "state": "failed",
                "reason": "sign-in link timed out before the browser confirmed it"
            })),
        ),
        (
            "accountLinkCancelledState",
            "AccountLinkState",
            parse::<AccountLinkState>(json!({ "state": "cancelled" })),
        ),
        (
            "accountLinkCancelled",
            "AccountLinkCancelled",
            parse::<AccountLinkCancelled>(json!({ "id": testing::ACCOUNT_LINK_ID })),
        ),
        (
            "accountDetached",
            "AccountDetached",
            parse::<AccountDetached>(json!({ "revoked": [testing::KEEPER] })),
        ),
        (
            "startPairing",
            "StartPairing",
            parse::<StartPairing>(
                json!({ "relay": "https://relay.example", "device_name": "phone" }),
            ),
        ),
        (
            "pairingStarted",
            "PairingStarted",
            parse::<PairingStarted>(json!({ "code": "WXYZ-2345", "expires_at": NOW.0 })),
        ),
        (
            "pairingWaiting",
            "PairingState",
            parse::<PairingState>(
                json!({ "state": "waiting", "code": "WXYZ-2345", "expires_at": NOW.0 }),
            ),
        ),
        (
            "pairingDone",
            "PairingState",
            parse::<PairingState>(
                json!({ "state": "done", "account": "a_aaaaaaaaaaaaaaaaaaaaaaaaaa", "person": testing::PERSON }),
            ),
        ),
        (
            "pairingFailed",
            "PairingState",
            parse::<PairingState>(json!({ "state": "failed", "reason": "expired" })),
        ),
        (
            "pairingCancelled",
            "PairingCancelled",
            parse::<PairingCancelled>(json!({ "code": "WXYZ-2345", "withdrawn": true })),
        ),
        (
            "inspectPairing",
            "InspectPairing",
            parse::<InspectPairing>(json!({ "code": "AGNT-5678" })),
        ),
        (
            "pairingPreview",
            "PairingPreview",
            parse::<PairingPreview>(
                json!({ "client": testing::AGENT_CLIENT, "name": "coach", "kind": "agent" }),
            ),
        ),
        (
            "grantSpec",
            "GrantSpec",
            parse::<GrantSpec>(json!({
                "read": ["summary", "rules"],
                "write": ["ext", "rules"],
                "rules": { "add_block": { "max_retire_ms": 86_400_000 }, "add_allow": false, "retire": false },
                "expires_at": NOW.0 + 30 * TimeMs::DAY
            })),
        ),
        (
            "acceptPairing",
            "AcceptPairing",
            parse::<AcceptPairing>(json!({ "code": "WXYZ-2345" })),
        ),
        (
            "acceptPairingAgent",
            "AcceptPairing",
            parse::<AcceptPairing>(json!({
                "code": "AGNT-5678",
                "kind": "agent",
                "grant": {
                    "read": ["summary", "rules"],
                    "write": ["ext", "rules"],
                    "rules": { "add_block": { "max_retire_ms": 86_400_000 }, "add_allow": false, "retire": false },
                    "expires_at": NOW.0 + 30 * TimeMs::DAY
                }
            })),
        ),
        (
            "pairingAccepted",
            "PairingAccepted",
            parse::<PairingAccepted>(json!({ "device": testing::OTHER_DEVICE, "name": "phone" })),
        ),
        (
            "pairingAcceptedAgent",
            "PairingAccepted",
            parse::<PairingAccepted>(json!({
                "device": testing::AGENT_CLIENT,
                "name": "coach",
                "kind": "agent",
                "grant": {
                    "read": ["summary", "rules"],
                    "write": ["rules", "ext"],
                    "rules": { "add_block": { "max_retire_ms": 86_400_000 }, "add_allow": false, "retire": false },
                    "expires_at": NOW.0 + 30 * TimeMs::DAY
                }
            })),
        ),
        (
            "devices",
            "Devices",
            serde_json::to_value(&demo_devices).unwrap(),
        ),
        (
            "deviceRevoked",
            "DeviceRevoked",
            parse::<DeviceRevoked>(json!({ "device": testing::OTHER_DEVICE, "revoked_at": NOW.0 })),
        ),
        (
            "releases",
            "Releases",
            parse::<Releases>(json!({
                "missing": [
                    {
                        "device": testing::OTHER_DEVICE, "name": "Pixel 8", "person": testing::PERSON,
                        "revoked": true, "pruned": true, "blocking": true, "released_at": NOW.0 + 604_800_000
                    },
                    {
                        "device": "c_tabletaaaaaaaaaaaaaaaaaaa", "name": "", "person": testing::PERSON,
                        "revoked": false, "unreadable": true, "blocking": false
                    }
                ],
                "releases": [
                    {
                        "event": "01JDEMAAAAAAAAAAAAAAAAAAAR", "device": testing::OTHER_DEVICE,
                        "device_name": "Pixel 8", "by": testing::DEVICE, "by_name": "laptop",
                        "requested": NOW.0, "at": NOW.0 + 604_800_000, "counts_here": true,
                        "cancelled": true, "can_cancel": true
                    },
                    {
                        "event": "01JDEMAAAAAAAAAAAAAAAAAAAS", "device": testing::OTHER_DEVICE,
                        "device_name": "", "by": testing::DEVICE, "by_name": "", "counts_here": false
                    }
                ]
            })),
        ),
        (
            "releaseStarted",
            "ReleaseStarted",
            parse::<ReleaseStarted>(json!({
                "event": "01JDEMAAAAAAAAAAAAAAAAAAAR", "device": testing::OTHER_DEVICE,
                "revoked_at": NOW.0, "at": NOW.0 + 604_800_000
            })),
        ),
        (
            "usageSummary",
            "UsageSummary",
            parse::<UsageSummary>(json!({
                "from": NOW.0 - 86_400_000, "to": NOW.0, "group_by": "device",
                "groups": [{ "key": testing::DEVICE, "name": "laptop", "seconds": 600 }, { "key": null, "seconds": 30 }],
                "total_seconds": 630
            })),
        ),
        (
            "usageDetail",
            "UsageDetail",
            parse::<UsageDetail>(json!({ "intervals": [{
            "event": "01JDEMAAAAAAAAAAAAAAAAAAAD", "device": testing::OTHER_DEVICE, "start": NOW.0,
            "end": NOW.0 + 300_000, "basis": "audible", "seconds": 300, "app": "com.instagram.android", "domain": "instagram.com", "service": "instagram",
            "category": "social", "section": "reels", "title": "Reels", "items": 31, "typing": false, "media": true
        }] })),
        ),
        (
            "ruleExplanation",
            "RuleExplanation",
            parse::<RuleExplanation>(json!({
                "rule": "r_everythingaaaaaaaaaaaaaaaa", "at": NOW.0,
                "aggregates": [{
                    "index": 0, "source": "target_seconds", "limit": 2700.0,
                    "window_start": NOW.0 - 3_600_000, "window_end": NOW.0 + 82_800_000,
                    "value": 1200.0, "own": 900.0,
                    "contributions": [{ "device": testing::OTHER_DEVICE, "name": "phone", "this_device": false, "value": 300.0 }],
                    "counted": [
                        { "event": "01JDEMAAAAAAAAAAAAAAAAAAAD", "start": NOW.0 - 900_000, "end": NOW.0,
                          "items": 4, "basis": "active", "app": "org.mozilla.firefox", "domain": "youtube.com",
                          "service": "youtube", "category": "video", "section": "shorts" },
                        { "event": "01JDEMAAAAAAAAAAAAAAAAAAAE", "start": NOW.0, "end": NOW.0 }
                    ],
                    "other_counted": [
                        { "event": "01JDEMAAAAAAAAAAAAAAAAAAAF", "device": testing::OTHER_DEVICE,
                          "start": NOW.0 - 300_000, "end": NOW.0, "basis": "audible",
                          "app": "com.google.android.youtube", "service": "youtube", "category": "video" }
                    ]
                }, {
                    "index": 3, "source": "target_seconds", "limit": 900.0,
                    "window_start": NOW.0 - 600_000, "value": 0.0, "own": 0.0, "counted": []
                }]
            })),
        ),
        (
            "events",
            "Events",
            parse::<Events>(json!({ "events": [usage_event(), {
            "id": "01JDEMAAAAAAAAAAAAAAAAAAAE", "stream": "s_aaaaaaaaaaaaaaaaaaaaaaaaaa", "stream_class": "ext",
            "sender": testing::OTHER_DEVICE, "type": "app.focus/session", "time": NOW.0,
            "data": { "minutes": 25 }, "trusted": false
        }] })),
        ),
        (
            "newEvent",
            "{ type: string; time?: TimeMs; data: unknown }",
            parse::<NewEvent>(
                json!({ "type": "app.focus/session", "time": NOW.0, "data": { "minutes": 25 } }),
            ),
        ),
        (
            "recorded",
            "Recorded",
            parse::<Recorded>(json!({ "event": "01JDEMAAAAAAAAAAAAAAAAAAAF" })),
        ),
        (
            "watchEvent",
            "WatchMessage",
            parse::<WatchMessage>(json!({ "kind": "event", "event": usage_event() })),
        ),
        (
            "watchDecision",
            "WatchMessage",
            parse::<WatchMessage>(json!({
                "kind": "decision", "activity": activity(),
                "decision": { "allowed": false, "activity": activity(), "restrictions": [{ "rule": "r_videobudgetaaaaaaaaaaaaaaa", "action": [{ "do": "block", "close": false }] }] }
            })),
        ),
        (
            "watchRules",
            "WatchMessage",
            parse::<WatchMessage>(json!({ "kind": "rules" })),
        ),
        ("rules", "Rules", parse::<Rules>(rules)),
        (
            "ruleAdded",
            "RuleAdded",
            parse::<RuleAdded>(
                json!({ "rule": everything_rule(), "event": "01JDEMAAAAAAAAAAAAAAAAAAAG" }),
            ),
        ),
        (
            "ruleAccepted",
            "RuleAccepted",
            parse::<RuleAccepted>(
                json!({ "event": "01JDEMAAAAAAAAAAAAAAAAAAAJ", "rule_event": "01JDEMAAAAAAAAAAAAAAAAAAAG" }),
            ),
        ),
        (
            "retireStarted",
            "RetireStarted",
            parse::<RetireStarted>(
                json!({ "event": "01JDEMAAAAAAAAAAAAAAAAAAAH", "at": NOW.0, "needs_approval": false }),
            ),
        ),
        (
            "proposals",
            "Proposals",
            serde_json::to_value(&demo_proposals).unwrap(),
        ),
        (
            "proposalAccepted",
            "ProposalAccepted",
            parse::<ProposalAccepted>(json!({
                "proposal": "01JDEMAAAAAAAAAAAAAAAAAAAI",
                "event": "01JDEMAAAAAAAAAAAAAAAAAAAJ",
                "added": { "rule": everything_rule(), "event": "01JDEMAAAAAAAAAAAAAAAAAAAG" },
                "retired": { "event": "01JDEMAAAAAAAAAAAAAAAAAAAH", "at": NOW.0 + 86_400_000, "needs_approval": false },
                "mapped": { "event": "01JDEMAAAAAAAAAAAAAAAAAAAK" }
            })),
        ),
        (
            "declineProposal",
            "DeclineProposal",
            parse::<DeclineProposal>(json!({ "reason": "Keep the limit for now" })),
        ),
        (
            "decision",
            "Decision",
            parse::<Decision>(
                json!({ "allowed": true, "activity": activity(), "restrictions": [] }),
            ),
        ),
        (
            "mapping",
            "Mapping",
            parse::<Mapping>(
                json!({ "op": "remove", "member": { "domain": "nebula.tv" }, "label": { "service": "youtube" } }),
            ),
        ),
        (
            "attestation",
            "Attestation",
            parse::<Attestation>(
                json!({ "kind": "scan", "subject": "desk-tag", "value": 1.0, "detail": "NFC" }),
            ),
        ),
        (
            "errorBody",
            "ErrorBody",
            parse::<ErrorBody>(
                json!({ "error": { "code": "bad_request", "message": "a block needs at least one action" } }),
            ),
        ),
        (
            "dailyLimit",
            "Template",
            parse::<Template>(template(
                "daily_limit",
                with_terms(
                    json!({ "target": video, "limit_seconds": 2700, "action": [{ "do": "block" }] }),
                ),
            )),
        ),
        (
            "bedtime",
            "Template",
            parse::<Template>(template(
                "bedtime",
                with_terms(
                    json!({ "days": [1, 2], "start": 1380, "end": 390, "allow": [{ "service": "phone" }] }),
                ),
            )),
        ),
        (
            "focusSession",
            "Template",
            parse::<Template>(template(
                "focus_session",
                with_terms(json!({ "target": video, "from": NOW.0, "duration_ms": 3_000_000 })),
            )),
        ),
        (
            "breakTheLoop",
            "Template",
            parse::<Template>(template(
                "break_the_loop",
                with_terms(
                    json!({ "target": video, "opens": 4, "within_ms": 600_000, "action": [{ "do": "wait", "seconds": 30 }] }),
                ),
            )),
        ),
        (
            "earnIt",
            "Template",
            parse::<Template>(template(
                "earn_it",
                with_terms(
                    json!({ "target": video, "limit_seconds": 1800, "earned": { "events": { "type": "app.focus/session", "field": "minutes" } }, "at_least": 50.0, "grants_ms": 1_800_000 }),
                ),
            )),
        ),
        (
            "lockNow",
            "Template",
            parse::<Template>(template(
                "lock_now",
                with_terms(
                    json!({ "duration_ms": 7_200_000, "allow": [{ "category": "essential" }] }),
                ),
            )),
        ),
        (
            "askSomeone",
            "Template",
            parse::<Template>(template(
                "ask_someone",
                with_terms(json!({
                    "target": video,
                    "approver": { "kind": "client", "client": testing::AGENT_CLIENT },
                    "condition": "Show 500 words written today",
                    "opens_minutes": 15,
                    "cap": { "count": 2, "per": "day" },
                    "action": [{ "do": "block", "close": true }]
                })),
            )),
        ),
        (
            "requestUnlock",
            "RequestUnlock",
            parse::<RequestUnlock>(json!({ "note": "Draft done", "expires_in_ms": 1_800_000 })),
        ),
        (
            "answerUnlock",
            "AnswerUnlock",
            parse::<AnswerUnlock>(json!({ "decision": "grant", "note": "Verified" })),
        ),
        (
            "unlockAnswered",
            "UnlockAnswered",
            parse::<UnlockAnswered>(json!({
                "event": "e_01ARZ3NDEKTSV4RRFFQ69G5FAV",
                "request": "e_01ARZ3NDEKTSV4RRFFQ69G5FAW",
                "decision": "grant",
                "lifted_until": NOW.0 + 900_000
            })),
        ),
        (
            "unlockRequests",
            "UnlockRequests",
            parse::<UnlockRequests>(json!({
                "requests": [{
                    "event": "e_01ARZ3NDEKTSV4RRFFQ69G5FAW",
                    "rule": "r_templateaaaaaaaaaaaaaaaaaa",
                    "rule_name": "Ask someone first",
                    "target_summary": "video",
                    "requester": testing::PERSON,
                    "requester_device": testing::DEVICE,
                    "requester_device_name": "laptop",
                    "approver": { "kind": "client", "client": testing::AGENT_CLIENT },
                    "approver_name": "Coach",
                    "approver_valid": true,
                    "condition": "Show 500 words written today",
                    "opens_minutes": 15,
                    "cap": { "count": 2, "per": "day" },
                    "used": 0,
                    "note": "Draft done",
                    "requested_at": NOW.0,
                    "received": NOW.0,
                    "expires_at": NOW.0 + 3_600_000,
                    "status": "open",
                    "can_answer": true
                }]
            })),
        ),
    ]
}

/// The rule each template fixture builds, so the dashboard's preview of a
/// template can be checked against `killjoy_engine::templates`.
fn template_rules() -> Vec<(String, Value)> {
    fixtures()
        .into_iter()
        .filter(|(_, ty, _)| *ty == "Template")
        .map(|(name, _, value)| {
            let template: Template = serde_json::from_value(value).unwrap();
            let rule = template
                .into_rule(
                    killjoy_model::RuleId::new_unchecked("r_templateaaaaaaaaaaaaaaaaaa"),
                    killjoy_model::PersonId::new_unchecked(testing::PERSON),
                    NOW,
                )
                .expect("template fixtures build rules");
            (format!("{name}Rule"), serde_json::to_value(rule).unwrap())
        })
        .collect()
}

/// Grant readings generated by Rust so the dashboard's live preview and client
/// list match the service's wording across every grant shape.
fn grant_descriptions() -> Vec<Value> {
    let cases: Vec<(ClientKind, GrantSummary)> = vec![
        (
            ClientKind::Device,
            GrantSummary {
                read: vec![
                    StreamClass::Summary,
                    StreamClass::Rules,
                    StreamClass::State,
                    StreamClass::Detail,
                    StreamClass::Ext,
                ],
                write: vec![
                    StreamClass::Summary,
                    StreamClass::Rules,
                    StreamClass::State,
                    StreamClass::Detail,
                    StreamClass::Ext,
                ],
                rules: Some(RuleCaps {
                    add_block: Some(AddBlockCap {
                        max_retire_ms: None,
                    }),
                    add_allow: true,
                    retire: true,
                }),
                issue: true,
                expires_at: None,
            },
        ),
        (
            ClientKind::App,
            GrantSummary::from_spec(&GrantSpec::default()),
        ),
        (
            ClientKind::App,
            GrantSummary::from_spec(&GrantSpec {
                read: vec![StreamClass::Summary],
                ..GrantSpec::default()
            }),
        ),
        (
            ClientKind::Agent,
            GrantSummary::from_spec(&GrantSpec {
                read: vec![StreamClass::Summary, StreamClass::Rules],
                ..GrantSpec::default()
            }),
        ),
        (
            ClientKind::Agent,
            GrantSummary::from_spec(&GrantSpec {
                read: vec![StreamClass::Summary, StreamClass::Rules],
                write: vec![StreamClass::Rules, StreamClass::Ext],
                rules: Some(RuleCaps {
                    add_block: Some(AddBlockCap {
                        max_retire_ms: Some(86_400_000),
                    }),
                    add_allow: false,
                    retire: false,
                }),
                expires_at: Some(TimeMs(NOW.0 + 30 * TimeMs::DAY)),
            }),
        ),
        (
            ClientKind::Agent,
            GrantSummary::from_spec(&GrantSpec {
                read: vec![StreamClass::Summary, StreamClass::Rules],
                write: vec![StreamClass::Rules],
                rules: Some(RuleCaps {
                    add_block: Some(AddBlockCap {
                        max_retire_ms: Some(0),
                    }),
                    add_allow: false,
                    retire: false,
                }),
                expires_at: None,
            }),
        ),
        (
            ClientKind::Agent,
            GrantSummary::from_spec(&GrantSpec {
                read: vec![
                    StreamClass::Summary,
                    StreamClass::Rules,
                    StreamClass::Detail,
                ],
                write: vec![StreamClass::Rules, StreamClass::Ext],
                rules: Some(RuleCaps {
                    add_block: Some(AddBlockCap {
                        max_retire_ms: None,
                    }),
                    add_allow: false,
                    retire: true,
                }),
                expires_at: None,
            }),
        ),
        (
            ClientKind::Agent,
            GrantSummary::from_spec(&GrantSpec {
                read: vec![StreamClass::Rules],
                write: vec![],
                rules: Some(RuleCaps {
                    add_block: None,
                    add_allow: false,
                    retire: true,
                }),
                expires_at: None,
            }),
        ),
        (
            ClientKind::Agent,
            GrantSummary::from_spec(&GrantSpec {
                read: vec![
                    StreamClass::Summary,
                    StreamClass::Rules,
                    StreamClass::Detail,
                    StreamClass::State,
                    StreamClass::Ext,
                ],
                write: vec![StreamClass::Rules, StreamClass::Ext],
                rules: Some(RuleCaps {
                    add_block: Some(AddBlockCap {
                        max_retire_ms: None,
                    }),
                    add_allow: true,
                    retire: true,
                }),
                expires_at: None,
            }),
        ),
    ];
    cases
        .into_iter()
        .map(|(kind, grant)| {
            let text = grant.describe_capabilities(kind);
            json!({ "kind": kind, "grant": grant, "text": text })
        })
        .collect()
}

fn render() -> String {
    let mut out = String::from(
        "// Generated by crates/killjoy-api/tests/web_types.rs. Do not edit.\n\
         // Every value is what the Rust API sends or accepts; `pnpm typecheck`\n\
         // checks each against the dashboard's hand-written type.\n\n\
         import type * as T from './types';\n\
         import type { TimeMs } from './types';\n\n",
    );
    for (name, ty, value) in fixtures() {
        let ty = if ty.starts_with('{') {
            ty.to_owned()
        } else {
            format!("T.{ty}")
        };
        let json = serde_json::to_string_pretty(&value).unwrap();
        out.push_str(&format!("export const {name}: {ty} = {json};\n\n"));
    }
    out.push_str(&format!(
        "/** `now` for the template rules below. */\nexport const templateNow: TimeMs = {};\n\n",
        NOW.0
    ));
    for (name, value) in template_rules() {
        let json = serde_json::to_string_pretty(&value).unwrap();
        out.push_str(&format!("export const {name}: T.Rule = {json};\n\n"));
    }
    let grant_json = serde_json::to_string_pretty(&grant_descriptions()).unwrap();
    out.push_str(&format!(
        "/** Plain-language grant readings from Rust, for parity tests. */\nexport const grantDescriptions: {{ kind: T.ClientKind; grant: T.GrantSummary; text: string }}[] = {grant_json};\n"
    ));
    out
}

fn fresh_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("api-fixtures.gen.ts")
}

/// Writes the fresh file for copying over the committed one.
#[test]
#[ignore = "run by hand to regenerate the fixtures"]
fn write_fixtures() {
    std::fs::write(fresh_path(), render()).unwrap();
}

#[test]
fn dashboard_types_match_the_rust_types() {
    let rendered = render();
    let committed_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../web/src/api/fixtures.gen.ts"
    );
    let fresh = fresh_path();
    std::fs::write(&fresh, &rendered).unwrap();
    let committed = std::fs::read_to_string(committed_path).unwrap_or_default();
    assert!(
        committed == rendered,
        "web/src/api/fixtures.gen.ts is out of date. Regenerate it as the comment at the top of \
         crates/killjoy-api/tests/web_types.rs says (a fresh copy is at {}), update \
         web/src/api/types.ts to match, and run `pnpm typecheck` in web/.",
        fresh.display()
    );
}
