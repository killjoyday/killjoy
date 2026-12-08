//! Property tests: random histories, checked four ways.
//!
//! 1. The engine and `killjoy_engine::reference` (the slow engine it replaced)
//!    give the same answers to every `evaluate`, `decide` and `rules`.
//! 2. Arrival order and duplicates never change an answer.
//! 3. Pruning never changes an answer.
//! 4. No answer changes before the `next_change` an evaluation reported.
//!
//! A history is a list of small steps ([`Op`]) played against a clock that
//! only moves forward. Cases shrink by dropping steps.
//!
//! The default number of cases keeps the suite quick. Set
//! `KILLJOY_PROPTEST_CASES` for a long run.

mod common;

use std::collections::BTreeMap;

use common::*;
use killjoy_engine::reference::Engine as Reference;
use killjoy_engine::{
    Activity, ClientFacts, Decision, Engine, Evaluation, Facts, Now, Retention, RulesFrom,
    StreamFacts,
};
use killjoy_model::*;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;
use serde_json::json;

// ---- the cast ----

fn tablet() -> ClientId {
    client("tablet")
}
/// A client no facts mention.
fn ghost() -> ClientId {
    client("ghost")
}

const SENDERS: usize = 7;
fn sender(i: u8) -> ClientId {
    match i as usize % SENDERS {
        0 => phone(),
        1 => laptop(),
        2 => tablet(),
        3 => partner_phone(),
        4 => agent(),
        5 => focus_app(),
        _ => ghost(),
    }
}

/// Mostly this device, then its person's other devices.
fn device(i: u8) -> ClientId {
    match i % 6 {
        0..=2 => phone(),
        3 => laptop(),
        4 => tablet(),
        _ => partner_phone(),
    }
}

const ZONES: [&str; 6] = [
    "Etc/UTC",
    "Europe/London",
    "America/New_York",
    "Australia/Lord_Howe",
    "Asia/Kolkata",
    "Mars/Olympus",
];

/// Where a history starts: just before a daylight-saving change in one of
/// the zones, or on a Sunday evening before the week turns.
const STARTS: [&str; 4] = [
    "2026-03-28T22:00:00Z",
    "2026-10-31T20:00:00Z",
    "2026-04-04T09:00:00Z",
    "2026-12-06T21:00:00Z",
];

fn facts(variant: u8, start: TimeMs) -> Facts {
    let mut facts = World::new().facts;
    // From when rules about someone else need their subject's acceptance:
    // always, never, or from an hour in, as in an account upgraded then.
    facts.consent_from = match variant / 7 % 3 {
        0 => TimeMs(i64::MIN),
        1 => TimeMs(i64::MAX),
        _ => start.plus(HOUR),
    };
    facts.clients.insert(
        tablet(),
        ClientFacts::new(ClientKind::Device, me(), device_caps()),
    );
    let mut keeper = ClientFacts::new(ClientKind::Device, me(), device_caps());
    keeper.keeper = true;
    facts.clients.insert(client("keeper"), keeper);
    facts.streams.insert(
        detail(&tablet()),
        StreamFacts {
            class: StreamClass::Detail,
            owner: Some(tablet()),
        },
    );
    let regrant = |facts: &mut Facts, rules: Option<RuleCaps>| {
        if let Some(agent) = facts.clients.get_mut(&agent()) {
            agent.rules.push(RulesFrom {
                from: start.plus(2 * HOUR),
                rules,
            });
        }
    };
    // Releases (`docs/protocol.md`, "Giving up a revoked device's missing
    // rules"): devices this one is missing rules from, revoked at various
    // times, a root among them, and a wait short enough to end within a
    // history.
    match variant / 21 % 4 {
        0 => {}
        release => {
            facts.release_delay_ms = [10 * MIN, HOUR, RELEASE_DELAY_MS][release as usize - 1];
            facts.rules_missing.insert(laptop());
            facts.rules_missing.insert(partner_phone());
            let revoke = |facts: &mut Facts, client: &ClientId, at: TimeMs| {
                if let Some(c) = facts.clients.get_mut(client) {
                    c.revoked = Some(at);
                    c.rules.push(RulesFrom {
                        from: at,
                        rules: None,
                    });
                }
            };
            revoke(&mut facts, &laptop(), start);
            if release == 2 {
                revoke(&mut facts, &partner_phone(), start);
                if let Some(tablet) = facts.clients.get_mut(&tablet()) {
                    tablet.root = true;
                }
            }
        }
    }
    match variant % 7 {
        1 => {
            // The agent's grant no longer covers rules.
            if let Some(agent) = facts.clients.get_mut(&agent()) {
                agent.rules = vec![RulesFrom {
                    from: TimeMs(i64::MIN),
                    rules: None,
                }];
            }
        }
        4 => {
            // Two hours in, the agent's grant is replaced by one without
            // rules. What it sent before still counts.
            regrant(&mut facts, None);
        }
        5 => {
            // Two hours in, the agent is given every right. What it sent
            // before is still judged by its old grant.
            regrant(&mut facts, device_caps());
        }
        6 => {
            // This device knows it is missing rules events from the laptop.
            facts.rules_missing.insert(laptop());
        }
        2 => {
            facts.clients.remove(&laptop());
        }
        3 => {
            // This device isn't in its own facts: everything applies here.
            facts.clients.remove(&phone());
        }
        _ => {}
    }
    facts
}

fn activities() -> Vec<Activity> {
    vec![
        youtube(),
        app("com.tiktok"),
        dialer(),
        Activity {
            app: Some("org.browser".into()),
            domain: Some("m.youtube.com".into()),
            ..Activity::default()
        },
        Activity {
            app: Some("org.browser".into()),
            domain: Some("example.org".into()),
            ..Activity::default()
        },
        Activity {
            section: Some("shorts".into()),
            ..youtube()
        },
        // Labelled with a category under `video`.
        labelled("com.tiktok", "tiktok", "video/short-form"),
        Activity {
            app: Some("ios.opaque".into()),
            local: Some("tok1".into()),
            ..Activity::default()
        },
        Activity::default(),
    ]
}

fn matchers() -> Vec<Matcher> {
    vec![
        Matcher::Category("video".into()),
        Matcher::Category("video/short-form".into()),
        Matcher::Category("social".into()),
        Matcher::Category("phone".into()),
        Matcher::Service("youtube".into()),
        Matcher::Service("tiktok".into()),
        Matcher::App("com.tiktok".into()),
        Matcher::App("com.google.android.youtube".into()),
        Matcher::Domain("youtube.com".into()),
        Matcher::Domain("example.org".into()),
        Matcher::Section {
            service: "youtube".into(),
            section: "shorts".into(),
        },
        Matcher::Device(phone()),
        Matcher::Device(laptop()),
        Matcher::Local {
            device: phone(),
            token: "tok1".into(),
        },
    ]
}

fn members() -> Vec<Matcher> {
    vec![
        Matcher::App("com.tiktok".into()),
        Matcher::App("com.google.android.youtube".into()),
        Matcher::Domain("youtube.com".into()),
        Matcher::Domain("example.org".into()),
        Matcher::Service("youtube".into()),
        Matcher::Service("tiktok".into()),
        Matcher::Section {
            service: "youtube".into(),
            section: "shorts".into(),
        },
        Matcher::Category("video".into()),
    ]
}

fn labels() -> Vec<Label> {
    vec![
        Label::Category("video".into()),
        Label::Category("video/short-form".into()),
        Label::Category("social".into()),
        Label::Category("phone".into()),
        Label::Service("youtube".into()),
        Label::Service("tiktok".into()),
    ]
}

/// Rules draw their ids from a small pool, so some events claim the same id.
const RULE_IDS: u8 = 9;

/// Rule id number `n` of the pool. The last two are about the block that
/// stands for the laptop's missing rules (third review, finding 6): `r_` and
/// the laptop's base32, the id that block used to take and a real rule may
/// carry, and that block's own id, which no rule event may carry.
fn rule_n(n: u8) -> RuleId {
    match n {
        7 => RuleId::new_unchecked(format!("r_{}", &laptop().as_str()[2..])),
        8 => killjoy_engine::missing_rule_id(&laptop()),
        // Letters, since `0` and `1` aren't base32.
        n => rid(&format!("rule{}", char::from(b'a' + n))),
    }
}

const KINDS: [&str; 4] = [
    "app.focus/session",
    "app.strava/run",
    "core/attestation",
    "core/usage",
];

// ---- steps ----

/// When the relay received an event, relative to the clock.
#[derive(Debug, Clone, Copy)]
enum Recv {
    /// Made on a device and not sent yet.
    Unsent,
    Back(i64),
    Ahead(i64),
}

#[derive(Debug, Clone)]
struct RuleSpec {
    id: u8,
    rule: Rule,
    /// 0 as is, 1 no action, 2..=5 for a newer model version with various
    /// parts unreadable.
    shape: u8,
    sender: u8,
    in_rules_stream: bool,
}

#[derive(Debug, Clone)]
enum Op {
    Rule(Box<RuleSpec>, Recv),
    Retire {
        rule: u8,
        sender: u8,
        recv: Recv,
    },
    Cancel {
        retire: u8,
        sender: u8,
        recv: Recv,
    },
    /// A release of a device's missing rules, whose prefix this device may
    /// or may not hold.
    Release {
        device: u8,
        sender: u8,
        held: bool,
        recv: Recv,
    },
    Approve {
        what: u8,
        sender: u8,
        recv: Recv,
    },
    /// An acceptance of a rule event made earlier (decision G).
    Accept {
        what: u8,
        sender: u8,
        in_rules_stream: bool,
        recv: Recv,
    },
    Mapping {
        add: bool,
        member: u8,
        label: u8,
        sender: u8,
        recv: Recv,
    },
    Usage {
        device: u8,
        back: i64,
        seconds: u32,
        act: u8,
        items: u8,
        recv: Recv,
    },
    Foreground {
        device: u8,
        back: i64,
        ms: u64,
        act: u8,
        audible: bool,
        video: bool,
        items: u8,
        recv: Recv,
    },
    /// Something in a floating mini viewer, over what was in front or over
    /// nothing.
    Floating {
        device: u8,
        back: i64,
        ms: u64,
        act: u8,
        over: Option<u8>,
        recv: Recv,
    },
    Presence {
        device: u8,
        back: i64,
        ms: u64,
        state: u8,
        recv: Recv,
    },
    /// The node grows an interval it hasn't sent yet.
    Revise {
        which: u8,
        longer: u64,
    },
    Open {
        device: u8,
        back: i64,
        act: u8,
        /// What was in front before, if the open says.
        from: Option<u8>,
        recv: Recv,
    },
    Unlock {
        device: u8,
        back: i64,
        recv: Recv,
    },
    Context {
        device: u8,
        key: u8,
        value: u8,
        back: i64,
        recv: Recv,
    },
    Heartbeat {
        device: u8,
        recv: Recv,
    },
    Contribution {
        device: u8,
        rule: u8,
        aggregate: u8,
        window: u8,
        value: u8,
        recv: Recv,
    },
    ExitReceipt {
        device: u8,
        rule: u8,
        recv: Recv,
    },
    AppEvent {
        sender: u8,
        kind: u8,
        data: u8,
        /// Where it goes: mostly the sender's own `ext` stream, sometimes a
        /// shared stream, the sender's `detail` stream or one nobody knows.
        place: u8,
        recv: Recv,
    },
    /// The relay stamps an event made earlier.
    Stamp {
        which: u8,
        ahead: i64,
    },
    /// An earlier event arrives again.
    Again {
        which: u8,
    },
    Advance(i64),
    Evaluate {
        publish_exits: bool,
    },
    Decide,
    Rules,
    Zone(u8),
    Facts(u8),
    Heard(u8),
    Prune(u8),
    Restore,
}

fn recv() -> impl Strategy<Value = Recv> {
    let spans = || prop::sample::select(vec![0, 1, 1_000, 5 * MIN, 2 * HOUR, 2 * DAY]);
    prop_oneof![
        2 => Just(Recv::Unsent),
        8 => spans().prop_map(Recv::Back),
        1 => prop::sample::select(vec![1, 1_000, 10 * MIN]).prop_map(Recv::Ahead),
    ]
}

fn window() -> impl Strategy<Value = Window> {
    prop_oneof![
        3 => Just(Window::Day),
        1 => Just(Window::Week),
        2 => Just(Window::Hour),
        1 => Just(Window::Session),
        2 => prop::sample::select(vec![10 * MIN as u64, HOUR as u64, 2 * DAY as u64])
            .prop_map(Window::RollingMs),
    ]
}

fn source() -> impl Strategy<Value = Source> {
    let events = (
        0..KINDS.len(),
        any::<bool>(),
        0..3u8,
        any::<bool>(),
        0..SENDERS as u8,
    )
        .prop_map(|(kind, from, field, matching, who)| Source::Events {
            kind: KINDS[kind].into(),
            from: from.then(|| sender(who)),
            from_person: None,
            field: match field {
                0 => None,
                1 => Some("minutes".into()),
                _ => Some("seconds".into()),
            },
            matching: if matching {
                BTreeMap::from([("tag".to_owned(), "a".to_owned())])
            } else {
                BTreeMap::new()
            },
        });
    prop_oneof![
        4 => Just(Source::TargetSeconds),
        2 => Just(Source::TargetOpens),
        2 => Just(Source::TargetItems),
        3 => events,
    ]
}

fn aggregate() -> impl Strategy<Value = Aggregate> {
    (
        source(),
        prop::option::weighted(0.25, target()),
        window(),
        prop_oneof![Just(Scope::Shared), Just(Scope::Local)],
        prop_oneof![Just(Cmp::Over), Just(Cmp::AtLeast), Just(Cmp::Under)],
        prop::sample::select(vec![0.0, 0.6, 1.0, 2.0, 60.0, 600.0, 3600.0]),
    )
        .prop_map(|(source, agg_target, window, scope, cmp, value)| {
            let target = if matches!(source, Source::Events { .. }) {
                None
            } else {
                agg_target
            };
            Aggregate {
                source,
                target,
                window,
                scope,
                cmp,
                value,
            }
        })
}

/// Minutes of the day that sit on reset times and daylight-saving edges.
fn minute() -> impl Strategy<Value = u16> {
    prop::sample::select(vec![
        0u16,
        90,
        150,
        240,
        9 * 60,
        17 * 60,
        22 * 60,
        23 * 60 + 59,
    ])
}

fn condition() -> impl Strategy<Value = Condition> {
    let schedule = (vec(1..=7u8, 0..3), minute(), minute())
        .prop_map(|(days, start, end)| Condition::Schedule(Schedule { days, start, end }));
    // Times in a `between` are offsets here; `shift` adds the start.
    let between = (-12..72i64, 1..30i64).prop_map(|(from, hours)| Condition::Between {
        from: TimeMs(from * HOUR),
        to: TimeMs((from + hours) * HOUR),
    });
    let context = (0..3u8, 0..2u8, any::<bool>()).prop_map(|(key, value, strict)| {
        let mut ctx = match key {
            // The key the engine keeps from foreground intervals.
            2 => ContextIs::new("audible", ["true", "false"][value as usize]),
            _ => ContextIs::new(format!("key{key}"), format!("value{value}")),
        };
        if strict {
            ctx.fail_closed = true;
        }
        Condition::Context(ctx)
    });
    let device = prop_oneof![
        Just(Condition::Device(DeviceMatch::Client(phone()))),
        Just(Condition::Device(DeviceMatch::Client(laptop()))),
        Just(Condition::Device(DeviceMatch::Platform("android".into()))),
        Just(Condition::Device(DeviceMatch::Platform("linux".into()))),
    ];
    let place = (0..2u8, any::<bool>()).prop_map(|(idx, shared)| {
        let name = if idx == 0 { "Office" } else { "Home" };
        let pc = if shared {
            PlaceCondition::shared(name)
        } else {
            PlaceCondition::local(name)
        };
        Condition::Place(pc)
    });
    let leaf = prop_oneof![
        2 => Just(Condition::Always),
        6 => aggregate().prop_map(Condition::Aggregate),
        3 => schedule,
        2 => between,
        1 => context,
        1 => device,
        1 => place,
    ];
    leaf.prop_recursive(2, 6, 3, |inner| {
        prop_oneof![
            vec(inner.clone(), 1..3).prop_map(Condition::All),
            vec(inner.clone(), 1..3).prop_map(Condition::Any),
            inner.prop_map(|c| Condition::Not(Box::new(c))),
        ]
    })
}

fn target() -> impl Strategy<Value = Target> {
    let pick = || prop::sample::select(matchers());
    prop_oneof![
        4 => Just(video()),
        2 => Just(everything()),
        6 => vec(pick(), 1..3).prop_map(Target::Any),
        2 => vec(pick(), 0..2).prop_map(Target::AllExcept),
    ]
}

/// A plain daily limit on seconds, which most histories should have.
fn daily_limit() -> impl Strategy<Value = Condition> {
    prop::sample::select(vec![0.0, 60.0, 600.0]).prop_map(seconds_today_over)
}

/// Exit conditions that open often enough to be used.
fn exit_condition() -> impl Strategy<Value = Condition> {
    let earned = Condition::Aggregate(Aggregate {
        source: Source::Events {
            kind: KINDS[0].into(),
            from: None,
            from_person: None,
            field: None,
            matching: BTreeMap::new(),
        },
        target: None,
        window: Window::Day,
        scope: Scope::Shared,
        cmp: Cmp::AtLeast,
        value: 1.0,
    });
    prop_oneof![
        2 => Just(Condition::Always),
        2 => Just(earned),
        2 => (-12..12i64, 1..30i64).prop_map(|(from, hours)| Condition::Between {
            from: TimeMs(from * HOUR),
            to: TimeMs((from + hours) * HOUR),
        }),
        3 => condition(),
    ]
}

fn rule_spec() -> impl Strategy<Value = RuleSpec> {
    let people = || prop_oneof![4 => Just(me()), 1 => Just(partner())];
    let exit = prop::option::weighted(
        0.4,
        (
            exit_condition(),
            prop::option::of(prop::sample::select(vec![MIN as u64, HOUR as u64])),
        ),
    );
    let time = (
        0..ZONES.len() + 1,
        prop::sample::select(vec![0u16, 90, 240, 23 * 60]),
    )
        .prop_map(|(zone, day_resets)| RuleTime {
            zone: match ZONES.get(zone) {
                Some(name) => Zone::Fixed((*name).into()),
                None => Zone::Device,
            },
            day_resets,
        });
    let silence = (
        0..3u8,
        prop::sample::select(vec![MIN as u64, 15 * MIN as u64]),
    )
        .prop_map(|(policy, after_ms)| Silence {
            policy: match policy {
                0 => SilencePolicy::Ignore,
                1 => SilencePolicy::CountAsUsage,
                _ => SilencePolicy::Enforce,
            },
            after_ms,
        });
    let or_event = prop::option::weighted(
        0.12,
        (0..2usize, 0..SENDERS as u8, any::<bool>()).prop_map(|(kind, who, matching)| {
            killjoy_model::RetireEvent {
                kind: KINDS[kind].into(),
                from: sender(who),
                matching: if matching {
                    BTreeMap::from([("tag".to_owned(), "a".to_owned())])
                } else {
                    BTreeMap::new()
                },
            }
        }),
    );
    let retire = (
        prop::sample::select(vec![
            0,
            MIN as u64,
            HOUR as u64,
            DAY as u64,
            30 * DAY as u64,
        ]),
        prop::option::weighted(0.15, -6..48i64),
        prop::option::weighted(0.15, people()),
        or_event,
    )
        .prop_map(|(delay_ms, not_before, approver, or_event)| RetireTerms {
            delay_ms,
            // An offset; `shift` adds the start.
            not_before: not_before.map(|hours| TimeMs(hours * HOUR)),
            approver,
            or_event,
        });
    (
        (
            0..RULE_IDS,
            prop::bool::weighted(0.75),
            people(),
            people(),
            target(),
        ),
        (
            prop_oneof![1 => Just(Condition::Always), 2 => daily_limit(), 4 => condition()],
            exit,
            time,
            silence,
            retire,
        ),
        (
            prop_oneof![12 => Just(0u8), 1 => 1..6u8],
            prop_oneof![8 => Just(0u8), 3 => 1..3u8, 2 => 3..SENDERS as u8],
            prop::bool::weighted(0.95),
        ),
    )
        .prop_map(
            |(
                (id, block, owner, subject, target),
                (when, exit, time, on_silence, retire),
                (shape, sender, in_rules_stream),
            )| {
                let mut rule = Rule {
                    id: rule_n(id),
                    kind: if block {
                        RuleKind::Block
                    } else {
                        RuleKind::Allow
                    },
                    owner,
                    subject,
                    name: String::new(),
                    target,
                    when,
                    unless: exit.filter(|_| block).map(|(when, grants_ms)| Exit {
                        when,
                        grants_ms,
                        label: None,
                        url: None,
                    }),
                    action: if block {
                        vec![Action::Block { close: false }]
                    } else {
                        Vec::new()
                    },
                    time,
                    on_silence,
                    min_version: 1,
                    retire: if block {
                        retire
                    } else {
                        RetireTerms::default()
                    },
                };
                rule.min_version = rule.required_version();
                RuleSpec {
                    id,
                    rule,
                    shape,
                    sender,
                    in_rules_stream,
                }
            },
        )
}

fn op() -> impl Strategy<Value = Op> {
    let back = || {
        prop::sample::select(vec![
            -10 * MIN,
            0,
            1,
            MIN,
            9 * MIN,
            HOUR,
            5 * HOUR,
            30 * HOUR,
            8 * DAY,
        ])
    };
    let seconds = || prop::sample::select(vec![0u32, 1, 60, 300, 3_600, 90_000]);
    let ms = || prop::sample::select(vec![0u64, 1, 999, 60_000, 300_000, 3_600_000, 90_000_000]);
    let back = move || {
        prop_oneof![
            6 => prop::sample::select(vec![0, 1, MIN, 9 * MIN]),
            3 => prop::sample::select(vec![HOUR, 5 * HOUR]),
            1 => back(),
        ]
    };
    let advance = prop_oneof![
        5 => prop::sample::select(vec![0, 1, 1_000, MIN, 7 * MIN]),
        3 => prop::sample::select(vec![HOUR, 5 * HOUR]),
        1 => prop::sample::select(vec![DAY, 3 * DAY]),
    ];
    let s = || prop_oneof![3 => Just(0u8), 2 => 0..SENDERS as u8];
    // Mostly this device, and mostly the app the common rules are about.
    let d = || prop_oneof![3 => Just(0u8), 1 => 3..6u8];
    let a = || prop_oneof![3 => Just(0u8), 2 => 0..6u8];
    let o = || prop_oneof![3 => Just(0u8), 2 => 0..8u8];
    prop_oneof![
        10 => (rule_spec(), recv()).prop_map(|(spec, recv)| Op::Rule(Box::new(spec), recv)),
        3 => (0..RULE_IDS, s(), recv()).prop_map(|(rule, sender, recv)| Op::Retire { rule, sender, recv }),
        2 => (any::<u8>(), s(), recv())
            .prop_map(|(retire, sender, recv)| Op::Cancel { retire, sender, recv }),
        // Mostly this device releasing the laptop just now, so that it
        // counts; sometimes anything.
        3 => (
            prop_oneof![3 => Just(0u8), 1 => 0..4u8],
            s(),
            prop::bool::weighted(0.8),
            prop_oneof![3 => Just(Recv::Back(0)), 1 => recv()],
        )
            .prop_map(|(device, sender, held, recv)| Op::Release { device, sender, held, recv }),
        2 => (any::<u8>(), s(), recv())
            .prop_map(|(what, sender, recv)| Op::Approve { what, sender, recv }),
        // Mostly the partner's phone, since most rules about someone else
        // are mine about my partner; then my own devices; then anyone.
        12 => (
            any::<u8>(),
            prop_oneof![3 => Just(3u8), 2 => 0..3u8, 1 => 0..SENDERS as u8],
            prop::bool::weighted(0.9),
            recv(),
        ).prop_map(
            |(what, sender, in_rules_stream, recv)| Op::Accept { what, sender, in_rules_stream, recv }
        ),
        4 => (any::<bool>(), 0..7u8, 0..5u8, s(), recv()).prop_map(
            |(add, member, label, sender, recv)| Op::Mapping { add, member, label, sender, recv }
        ),
        12 => (d(), back(), seconds(), a(), 0..4u8, recv()).prop_map(
            |(device, back, seconds, act, items, recv)| Op::Usage {
                device, back, seconds, act, items, recv
            }
        ),
        8 => (d(), back(), ms(), a(), any::<bool>(), any::<bool>(), 0..3u8, recv()).prop_map(
            |(device, back, ms, act, audible, video, items, recv)| Op::Foreground {
                device, back, ms, act, audible, video, items, recv
            }
        ),
        5 => (d(), back(), ms(), a(), prop::option::of(a()), recv()).prop_map(
            |(device, back, ms, act, over, recv)| Op::Floating { device, back, ms, act, over, recv }
        ),
        6 => (d(), back(), ms(), 0..3u8, recv()).prop_map(
            |(device, back, ms, state, recv)| Op::Presence { device, back, ms, state, recv }
        ),
        3 => (any::<u8>(), prop::sample::select(vec![1u64, 1_000, MIN as u64, HOUR as u64]))
            .prop_map(|(which, longer)| Op::Revise { which, longer }),
        // Opens of anything an event can name (not the local selection),
        // from anything or from nothing said.
        4 => (d(), back(), o(), prop::option::of(o()), recv())
            .prop_map(|(device, back, act, from, recv)| Op::Open { device, back, act, from, recv }),
        // Sometimes dated ahead of the clock, as after the clock is set back.
        2 => (d(), prop_oneof![5 => back(), 1 => prop::sample::select(vec![-1, -MIN, -HOUR])], recv())
            .prop_map(|(device, back, recv)| Op::Unlock { device, back, recv }),
        2 => (d(), 0..2u8, 0..2u8, back(), recv()).prop_map(
            |(device, key, value, back, recv)| Op::Context { device, key, value, back, recv }
        ),
        3 => (0..6u8, recv()).prop_map(|(device, recv)| Op::Heartbeat { device, recv }),
        3 => (0..6u8, 0..RULE_IDS, 0..3u8, 0..5u8, 0..7u8, recv()).prop_map(
            |(device, rule, aggregate, window, value, recv)| Op::Contribution {
                device, rule, aggregate, window, value, recv
            }
        ),
        2 => (d(), 0..RULE_IDS, recv())
            .prop_map(|(device, rule, recv)| Op::ExitReceipt { device, rule, recv }),
        4 => (s(), 0..KINDS.len() as u8, 0..6u8, 0..10u8, recv()).prop_map(
            |(sender, kind, data, place, recv)| Op::AppEvent {
                sender, kind, data, place, recv
            }
        ),
        3 => (any::<u8>(), prop::sample::select(vec![0, 1_000, 10 * MIN]))
            .prop_map(|(which, ahead)| Op::Stamp { which, ahead }),
        2 => any::<u8>().prop_map(|which| Op::Again { which }),
        10 => advance.prop_map(Op::Advance),
        10 => any::<bool>().prop_map(|publish_exits| Op::Evaluate { publish_exits }),
        6 => Just(Op::Decide),
        3 => Just(Op::Rules),
        1 => (0..ZONES.len() as u8).prop_map(Op::Zone),
        1 => (0..84u8).prop_map(Op::Facts),
        1 => (0..4u8).prop_map(Op::Heard),
        2 => (0..4u8).prop_map(Op::Prune),
        1 => Just(Op::Restore),
    ]
}

#[derive(Debug, Clone)]
struct Case {
    start: usize,
    zone: u8,
    ops: Vec<Op>,
}

fn case() -> impl Strategy<Value = Case> {
    // Some rules up front, so most histories have something to evaluate.
    let rules = vec(
        (rule_spec(), recv()).prop_map(|(spec, recv)| Op::Rule(Box::new(spec), recv)),
        0..4,
    );
    // Some histories start with facts that releases matter to: devices
    // this one is missing rules from, revoked.
    let release_facts = prop::option::weighted(0.5, (21..84u8).prop_map(Op::Facts));
    (
        0..STARTS.len(),
        0..ZONES.len() as u8,
        release_facts,
        rules,
        vec(op(), 1..70),
    )
        .prop_map(|(start, zone, facts, rules, ops)| Case {
            start,
            zone,
            ops: facts.into_iter().chain(rules).chain(ops).collect(),
        })
}

// ---- playing a history ----

/// The two engines behind one face.
trait Eng: Clone {
    fn evaluate(&mut self, facts: &Facts, now: &Now) -> Evaluation;
    fn decide(&self, facts: &Facts, now: &Now, activity: &Activity) -> Decision;
}

macro_rules! eng {
    ($ty:ty) => {
        impl Eng for $ty {
            fn evaluate(&mut self, facts: &Facts, now: &Now) -> Evaluation {
                <$ty>::evaluate(self, facts, now)
            }
            fn decide(&self, facts: &Facts, now: &Now, activity: &Activity) -> Decision {
                <$ty>::decide(self, facts, now, activity)
            }
        }
    };
}
eng!(Engine);
eng!(Reference);

/// What `next_change` is about: everything `evaluate` reports besides it,
/// and what `decide` says about each activity. (`rules` also lists other
/// people's rules, which an evaluation on this device doesn't follow.)
#[derive(Debug, Clone, PartialEq)]
struct Answers {
    blocks: Vec<RuleId>,
    /// Values as bits, so that `-0.0` and `0.0` differ.
    contributions: Vec<(RuleId, u32, TimeMs, u64)>,
    exits_used: Vec<RuleId>,
    /// Per activity, the rules restricting it.
    decisions: Vec<Vec<RuleId>>,
}

fn contribution_bits(evaluation: &Evaluation) -> Vec<(RuleId, u32, TimeMs, u64)> {
    let contributions = evaluation.contributions.iter();
    contributions
        .map(|c| {
            (
                c.rule.clone(),
                c.aggregate,
                c.window_start,
                c.value.to_bits(),
            )
        })
        .collect()
}

/// What an engine would say at `now`, without disturbing it.
fn answers(engine: &impl Eng, facts: &Facts, now: &Now) -> Answers {
    let mut engine = engine.clone();
    let evaluation = engine.evaluate(facts, now);
    Answers {
        contributions: contribution_bits(&evaluation),
        blocks: evaluation.blocks.into_iter().map(|b| b.rule).collect(),
        exits_used: evaluation.exits_used,
        decisions: activities()
            .iter()
            .map(|a| engine.decide(facts, now, a).restrictions)
            .map(|restrictions| restrictions.into_iter().map(|r| r.rule).collect())
            .collect(),
    }
}

/// Adds the history's start to the offsets a generated rule carries.
fn shift(rule: &mut Rule, start: TimeMs) {
    fn condition(c: &mut Condition, start: TimeMs) {
        match c {
            Condition::All(parts) | Condition::Any(parts) => {
                parts.iter_mut().for_each(|p| condition(p, start));
            }
            Condition::Not(inner) => condition(inner, start),
            Condition::Between { from, to } => {
                *from = start.plus(from.0);
                *to = start.plus(to.0);
            }
            _ => {}
        }
    }
    condition(&mut rule.when, start);
    if let Some(exit) = &mut rule.unless {
        condition(&mut exit.when, start);
    }
    if let Some(not_before) = &mut rule.retire.not_before {
        *not_before = start.plus(not_before.0);
    }
}

fn reads_rolling_seconds(rule: &Rule) -> bool {
    fn condition(c: &Condition) -> bool {
        match c {
            Condition::All(parts) | Condition::Any(parts) => parts.iter().any(condition),
            Condition::Not(inner) => condition(inner),
            Condition::Aggregate(a) => {
                a.source == Source::TargetSeconds && matches!(a.window, Window::RollingMs(_))
            }
            _ => false,
        }
    }
    condition(&rule.when)
        || rule
            .unless
            .as_ref()
            .is_some_and(|exit| condition(&exit.when))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    /// The engine against the reference, with a twin fed out of order.
    Agreement,
    /// A pruned twin against the reference.
    Pruning,
    /// The engine's `next_change`: no answer changes before it.
    NextChange,
    /// The same for the reference's own `next_change`.
    ReferenceNextChange,
    /// Every block's `holds_until` never outlives when the block actually stops holding.
    HoldsUntil,
}

/// How often histories reached the states worth testing.
#[derive(Debug, Default)]
struct Reached {
    blocks_in_force: u32,
    holds_until_some: u32,
    restrictions: u32,
    nonzero_contributions: u32,
    exits_used: u32,
    next_changes: u32,
    allows_winning: u32,
    lifted: u32,
    retiring: u32,
    retired: u32,
    unreadable: u32,
    awaiting_acceptance: u32,
    accepted: u32,
    events_pruned: u32,
    events_kept_by_prune: u32,
    /// Rules standing for missing rules that a release will retire.
    releases_pending: u32,
    /// Rules standing for missing rules that a release retired.
    released: u32,
}

struct Play {
    reached: Reached,
    check: Check,
    start: TimeMs,
    now: TimeMs,
    zone: String,
    facts: Facts,
    /// 0 heard just now, 1 heard at the start, 2 heard ten minutes ago, 3 never.
    heard: u8,
    reference: Reference,
    engine: Engine,
    /// Gets each batch of events late, backwards and twice.
    twin: Engine,
    waiting: Vec<Decoded>,
    /// Pruned at every `Prune` step.
    pruned: Engine,
    has_pruned: bool,
    made: Vec<Decoded>,
    /// Retirements and releases, for cancellations to name.
    retires: Vec<EventId>,
    /// Releases whose prefix this device holds, kept across changes of facts.
    held: std::collections::BTreeSet<EventId>,
    /// Every `core/rule` event made, for acceptances to name.
    rule_events: Vec<EventId>,
    rules: BTreeMap<u8, Rule>,
    rolling_seconds: bool,
    next_id: u64,
}

impl Play {
    fn new(case: &Case, check: Check) -> Self {
        let start = at(STARTS[case.start]);
        Self {
            reached: Reached::default(),
            check,
            start,
            now: start,
            zone: ZONES[case.zone as usize % ZONES.len()].into(),
            facts: facts(0, start),
            heard: 0,
            reference: Reference::new(),
            engine: Engine::new(),
            twin: Engine::new(),
            waiting: Vec::new(),
            pruned: Engine::new(),
            has_pruned: false,
            made: Vec::new(),
            retires: Vec::new(),
            held: Default::default(),
            rule_events: Vec::new(),
            rules: BTreeMap::new(),
            rolling_seconds: false,
            next_id: 0,
        }
    }

    fn moment(&self, time: TimeMs) -> Now {
        Now {
            time,
            zone: self.zone.clone(),
            last_heard: match self.heard % 4 {
                0 => Some(self.now),
                1 => Some(self.start),
                2 => Some(self.now.minus(10 * MIN)),
                _ => None,
            },
        }
    }

    fn received(&self, recv: Recv) -> Option<TimeMs> {
        match recv {
            Recv::Unsent => None,
            Recv::Back(ms) => Some(self.now.minus(ms)),
            Recv::Ahead(ms) => Some(self.now.plus(ms)),
        }
    }

    /// Event ids that don't follow the order events were made in.
    fn id(&mut self) -> EventId {
        self.next_id += 1;
        EventId::new_unchecked(format!("01J{:023}", (self.next_id * 48_271) % 99_991))
    }

    fn give(&mut self, event: Decoded) {
        self.reference.apply(&event);
        self.engine.apply(&event);
        self.pruned.apply(&event);
        self.waiting.push(event.clone());
        self.made.push(event);
    }

    fn core(
        &mut self,
        sender: &ClientId,
        stream: StreamId,
        recv: Recv,
        time: TimeMs,
        e: CoreEvent,
    ) {
        let event = Decoded {
            id: self.id(),
            stream,
            sender: sender.clone(),
            seq: None,
            received: self.received(recv),
            body: e.to_body(time),
        };
        self.give(event);
    }

    /// Brings the twin up to date: the waiting events backwards, each twice.
    fn flush(&mut self) {
        for event in self.waiting.drain(..).rev() {
            self.twin.apply(&event);
            self.twin.apply(&event);
        }
    }

    fn step(&mut self, op: &Op) -> Result<(), TestCaseError> {
        let now = self.now;
        // After a prune, the promise covers the rules already held and the
        // facts as they were, and assumes no cancellation turns up stamped
        // before the prune.
        let settled = self.check == Check::Pruning && self.has_pruned;
        match op {
            Op::Rule(spec, recv) => {
                if settled {
                    return Ok(());
                }
                let mut rule = spec.rule.clone();
                shift(&mut rule, self.start);
                self.rolling_seconds |= reads_rolling_seconds(&rule);
                let mut data = serde_json::to_value(&rule).unwrap();
                match spec.shape {
                    0 => {}
                    1 => data["action"] = json!([]),
                    shape => {
                        data["min_version"] = json!(killjoy_model::MODEL_VERSION + 1);
                        data["when"] = json!({ "something_new": 1 });
                        match shape {
                            3 => data["retire"] = json!("soon"),
                            4 => data["target"] = json!(7),
                            5 => data["kind"] = json!("allow"),
                            _ => {}
                        }
                    }
                }
                self.rules.insert(spec.id, rule);
                let sender = sender(spec.sender);
                let id = self.id();
                self.rule_events.push(id.clone());
                let event = Decoded {
                    id,
                    stream: if spec.in_rules_stream {
                        rules_stream()
                    } else {
                        state_stream()
                    },
                    sender,
                    seq: None,
                    received: self.received(*recv),
                    body: Body {
                        kind: "core/rule".into(),
                        time: now,
                        data,
                    },
                };
                self.give(event);
            }
            Op::Retire {
                rule,
                sender: who,
                recv,
            } => {
                // Usually a rule that exists: the lowest id at or above the
                // one drawn. Otherwise, as drawn, there may be none.
                let rule = match self.rules.range(*rule..).next() {
                    Some((held, _)) => *held,
                    None => *rule,
                };
                let retire = CoreEvent::Retire(Retire { rule: rule_n(rule) });
                self.core(&sender(*who), rules_stream(), *recv, now, retire);
                let made = self.made.last().unwrap().id.clone();
                self.retires.push(made);
            }
            Op::Cancel {
                retire,
                sender: who,
                recv,
            } => {
                if self.retires.is_empty() {
                    return Ok(());
                }
                let retire = self.retires[*retire as usize % self.retires.len()].clone();
                let recv = match recv {
                    Recv::Back(_) if settled => Recv::Back(0),
                    other => *other,
                };
                let cancel = CoreEvent::Cancel(Cancel { retire });
                self.core(&sender(*who), rules_stream(), recv, now, cancel);
            }
            Op::Release {
                device,
                sender: who,
                held,
                recv,
            } => {
                if settled {
                    return Ok(());
                }
                let device =
                    [laptop(), partner_phone(), tablet(), agent()][*device as usize % 4].clone();
                let release = CoreEvent::Release(Release {
                    client: device,
                    rules: RulesLog {
                        count: 0,
                        hash: String::new(),
                    },
                });
                self.core(&sender(*who), rules_stream(), *recv, now, release);
                let made = self.made.last().unwrap().id.clone();
                if *held {
                    self.held.insert(made.clone());
                    self.facts.releases_held = self.held.clone();
                }
                self.retires.push(made);
            }
            Op::Approve {
                what,
                sender: who,
                recv,
            } => {
                // A retirement if there is one to name, otherwise a rule.
                let subject = if self.retires.is_empty() || what % 3 == 0 {
                    rule_n(what % RULE_IDS).to_string()
                } else {
                    self.retires[*what as usize % self.retires.len()].to_string()
                };
                let approval = CoreEvent::Attestation(Attestation {
                    kind: "approval".into(),
                    subject: Some(subject),
                    value: None,
                    detail: None,
                    day: None,
                });
                self.core(&sender(*who), state_stream(), *recv, now, approval);
            }
            Op::Accept {
                what,
                sender: who,
                in_rules_stream,
                recv,
            } => {
                // Usually a rule event made earlier; otherwise an id that
                // names no event.
                let rule_event = match self.rule_events.len() {
                    0 => EventId::new_unchecked("01J00000000000000000000000"),
                    n if what % 8 == 7 => self.rule_events[*what as usize % n].clone(),
                    n => self.rule_events[n - 1 - (*what as usize % n.min(3))].clone(),
                };
                let stream = if *in_rules_stream {
                    rules_stream()
                } else {
                    state_stream()
                };
                let accept = CoreEvent::Attestation(Attestation::accept(&rule_event));
                self.core(&sender(*who), stream, *recv, now, accept);
            }
            Op::Mapping {
                add,
                member,
                label,
                sender: who,
                recv,
            } => {
                let mapping = CoreEvent::Mapping(Mapping {
                    op: if *add {
                        MappingOp::Add
                    } else {
                        MappingOp::Remove
                    },
                    member: members()[*member as usize % members().len()].clone(),
                    label: labels()[*label as usize % labels().len()].clone(),
                });
                self.core(&sender(*who), rules_stream(), *recv, now, mapping);
            }
            Op::Usage {
                device: d,
                back,
                seconds,
                act,
                items,
                recv,
            } => {
                let activity = &activities()[*act as usize % 6];
                let usage = CoreEvent::Usage(Usage {
                    seconds: *seconds,
                    app: activity.app.clone(),
                    domain: activity.domain.clone(),
                    service: activity.service.clone(),
                    category: activity.category.clone(),
                    section: activity.section.clone(),
                    items: (*items > 0).then_some(u32::from(*items)),
                    ..Usage::default()
                });
                let device = device(*d);
                self.core(&device, detail(&device), *recv, now.minus(*back), usage);
            }
            Op::Foreground {
                device: d,
                back,
                ms,
                act,
                audible,
                video,
                items,
                recv,
            } => {
                let activity = &activities()[*act as usize % 6];
                let foreground = CoreEvent::Foreground(Foreground {
                    duration_ms: *ms,
                    app: activity.app.clone(),
                    domain: activity.domain.clone(),
                    service: activity.service.clone(),
                    category: activity.category.clone(),
                    section: activity.section.clone(),
                    audible: *audible,
                    video: *video,
                    items: (*items > 0).then_some(u32::from(*items)),
                    ..Foreground::default()
                });
                let device = device(*d);
                self.core(
                    &device,
                    detail(&device),
                    *recv,
                    now.minus(*back),
                    foreground,
                );
            }
            Op::Floating {
                device: d,
                back,
                ms,
                act,
                over,
                recv,
            } => {
                let front = |index: u8| {
                    let activity = &activities()[index as usize % 6];
                    Front {
                        app: activity.app.clone(),
                        domain: activity.domain.clone(),
                        service: activity.service.clone(),
                        category: activity.category.clone(),
                        section: activity.section.clone(),
                    }
                };
                let shown = front(*act);
                let floating = CoreEvent::Floating(Floating {
                    duration_ms: *ms,
                    app: shown.app,
                    domain: shown.domain,
                    service: shown.service,
                    category: shown.category,
                    section: shown.section,
                    over: over.map(front),
                });
                let device = device(*d);
                self.core(&device, detail(&device), *recv, now.minus(*back), floating);
            }
            Op::Presence {
                device: d,
                back,
                ms,
                state,
                recv,
            } => {
                let presence = CoreEvent::Presence(Presence {
                    duration_ms: *ms,
                    state: [
                        PresenceState::Active,
                        PresenceState::Idle,
                        PresenceState::Locked,
                    ][*state as usize % 3],
                });
                let device = device(*d);
                self.core(&device, detail(&device), *recv, now.minus(*back), presence);
            }
            Op::Revise { which, longer } => {
                let stamped = |id: &EventId| {
                    let mut copies = self.made.iter().filter(|e| &e.id == id);
                    copies.any(|e| e.received.is_some())
                };
                let open: Vec<&Decoded> = self
                    .made
                    .iter()
                    .filter(|e| {
                        e.received.is_none()
                            && !stamped(&e.id)
                            && matches!(e.body.kind.as_str(), "core/foreground" | "core/presence")
                    })
                    .collect();
                if open.is_empty() {
                    return Ok(());
                }
                let mut revised = open[*which as usize % open.len()].clone();
                let duration = revised.body.data["duration_ms"].as_u64().unwrap_or(0);
                revised.body.data["duration_ms"] = json!(duration + longer);
                // The twin catches up first, so it sees the same revision.
                self.flush();
                self.reference.revise(&revised);
                self.engine.revise(&revised);
                self.pruned.revise(&revised);
                self.twin.revise(&revised);
                self.made.push(revised);
            }
            Op::Open {
                device: d,
                back,
                act,
                from,
                recv,
            } => {
                // Any activity but the local selection, which no event can
                // name, opened from any of them or from nothing said.
                let pool = activities();
                let pool: Vec<&Activity> = pool.iter().filter(|a| a.local.is_none()).collect();
                let pick = |i: u8| front(pool[i as usize % pool.len()]);
                let session = CoreEvent::Session(Session::open(
                    pick(*act),
                    from.map(pick),
                    SessionCause::Unknown,
                ));
                let device = device(*d);
                self.core(&device, detail(&device), *recv, now.minus(*back), session);
            }
            Op::Unlock {
                device: d,
                back,
                recv,
            } => {
                let session = CoreEvent::Session(Session::unlock());
                let device = device(*d);
                self.core(&device, detail(&device), *recv, now.minus(*back), session);
            }
            Op::Context {
                device: d,
                key,
                value,
                back,
                recv,
            } => {
                let context = CoreEvent::Context(Context {
                    key: format!("key{key}"),
                    value: format!("value{value}"),
                });
                let device = device(*d);
                self.core(&device, detail(&device), *recv, now.minus(*back), context);
            }
            Op::Heartbeat { device: d, recv } => {
                let heartbeat = CoreEvent::Heartbeat(Heartbeat {
                    wants_keys: Vec::new(),
                    version: MODEL_VERSION,
                    clock: now,
                    platform: "test".into(),
                    rules: None,
                });
                self.core(&device(*d), state_stream(), *recv, now, heartbeat);
            }
            Op::Contribution {
                device: d,
                rule,
                aggregate,
                window,
                value,
                recv,
            } => {
                // Usually the start of the window the rule would be in.
                let time = self
                    .rules
                    .get(rule)
                    .map(|r| r.time.clone())
                    .unwrap_or_default();
                let zone = &self.zone;
                let window_start = match window {
                    0 | 1 => killjoy_engine::day_start(&time, zone, now).unwrap_or(now),
                    2 => killjoy_engine::week_start(&time, zone, now).unwrap_or(now),
                    3 => TimeMs(now.0 - now.0.rem_euclid(HOUR)),
                    _ => now,
                };
                let contribution = CoreEvent::Contribution(Contribution {
                    rule: rule_n(*rule),
                    aggregate: u32::from(*aggregate),
                    window_start,
                    value: [0.0, 1.0, 59.5, 600.0, 4000.0, -5.0, f64::INFINITY]
                        [*value as usize % 7],
                });
                self.core(&device(*d), state_stream(), *recv, now, contribution);
            }
            Op::ExitReceipt {
                device: d,
                rule,
                recv,
            } => {
                let device = device(*d);
                self.exit_receipt(&device, rule_n(*rule), *recv);
            }
            Op::AppEvent {
                sender: who,
                kind,
                data,
                place,
                recv,
            } => {
                let sender = sender(*who);
                let kind = KINDS[*kind as usize % KINDS.len()];
                let data = match (kind, data) {
                    ("core/attestation", n) => {
                        let tag = if n % 2 == 0 { "a" } else { "b" };
                        let mut data = json!({ "kind": "scan", "subject": "door",
                                "value": f64::from(*n), "minutes": n, "tag": tag });
                        // Some name the day they speak for: today, the day
                        // before, or something that isn't a time.
                        let day = match n {
                            1 => Some(json!(now.0)),
                            3 => Some(json!(now.0 - DAY)),
                            5 => Some(json!("today")),
                            _ => None,
                        };
                        if let Some(day) = day {
                            data["day"] = day;
                        }
                        data
                    }
                    ("core/usage", n) => json!({ "seconds": u32::from(*n) * 60, "tag": "a" }),
                    (_, 0) => json!({ "minutes": 30, "tag": "a" }),
                    (_, 1) => json!({ "minutes": 0.1 }),
                    (_, 2) => json!({ "minutes": 0.2, "tag": "b" }),
                    (_, 3) => json!({ "minutes": 0.3, "seconds": 18, "tag": "a" }),
                    (_, 4) => json!({ "minutes": "many" }),
                    _ => json!({}),
                };
                let event = Decoded {
                    id: self.id(),
                    stream: match place {
                        6 => stream("nowhere"),
                        7 => rules_stream(),
                        8 => state_stream(),
                        9 => detail(&sender),
                        _ => ext(&sender),
                    },
                    sender,
                    seq: None,
                    received: self.received(*recv),
                    body: Body {
                        kind: kind.into(),
                        time: now,
                        data,
                    },
                };
                self.give(event);
            }
            Op::Stamp { which, ahead } => {
                // The relay stamps an event once.
                let stamped = |id: &EventId| {
                    let mut copies = self.made.iter().filter(|e| &e.id == id);
                    copies.any(|e| e.received.is_some())
                };
                let unsent: Vec<&Decoded> = self
                    .made
                    .iter()
                    .filter(|e| e.received.is_none() && !stamped(&e.id))
                    .collect();
                if unsent.is_empty() {
                    return Ok(());
                }
                let mut stamped = unsent[*which as usize % unsent.len()].clone();
                stamped.received = Some(now.plus(*ahead));
                self.give(stamped);
            }
            Op::Again { which } => {
                if self.made.is_empty() {
                    return Ok(());
                }
                let again = self.made[*which as usize % self.made.len()].clone();
                self.give(again);
            }
            Op::Advance(ms) => self.now = now.plus(*ms),
            Op::Zone(zone) => self.zone = ZONES[*zone as usize % ZONES.len()].into(),
            Op::Facts(variant) => {
                if !settled {
                    self.facts = facts(*variant, self.start);
                    self.facts.releases_held = self.held.clone();
                }
            }
            Op::Heard(mode) => self.heard = *mode,
            Op::Prune(keep) => {
                let retention = Retention {
                    keep_ms: [0, HOUR as u64, DAY as u64, 9 * DAY as u64][*keep as usize % 4],
                };
                let moment = self.moment(now);
                let before = self.pruned.len();
                let report = self.pruned.prune(&self.facts, &moment, &retention);
                self.reached.events_pruned += report.dropped.len() as u32;
                self.reached.events_kept_by_prune += report.kept as u32;
                prop_assert_eq!(report.kept, self.pruned.len());
                prop_assert_eq!(report.dropped.len(), before - report.kept);
                self.has_pruned = true;
            }
            Op::Restore => {
                self.engine = Engine::restore(&self.engine.snapshot()).unwrap();
                self.pruned = Engine::restore(&self.pruned.snapshot()).unwrap();
            }
            Op::Evaluate { publish_exits } => {
                if !self.facts.releases_held.is_empty() {
                    let moment = self.moment(now);
                    for state in self.reference.rules(&self.facts, &moment) {
                        if state.event.as_str() == "00000000000000000000000000" {
                            self.reached.releases_pending += u32::from(state.retiring_at.is_some());
                            self.reached.released += u32::from(state.retired);
                        }
                    }
                }
                self.evaluate(*publish_exits)?
            }
            Op::Decide => {
                let moment = self.moment(now);
                self.flush();
                for activity in activities() {
                    let expected = self.reference.decide(&self.facts, &moment, &activity);
                    self.reached.restrictions += expected.restrictions.len() as u32;
                    for (name, engine) in self.engines() {
                        let got = engine.decide(&self.facts, &moment, &activity);
                        prop_assert_eq!(&got, &expected, "{} decides {:?}", name, activity);
                    }
                }
            }
            Op::Rules => {
                let moment = self.moment(now);
                self.flush();
                let expected = self.reference.rules(&self.facts, &moment);
                for state in &expected {
                    self.reached.allows_winning += u32::from(!state.wins_against.is_empty());
                    self.reached.lifted += u32::from(state.lifted);
                    self.reached.retiring += u32::from(state.retiring_at.is_some());
                    self.reached.retired += u32::from(state.retired);
                    self.reached.unreadable += u32::from(state.unreadable);
                    self.reached.awaiting_acceptance += u32::from(state.awaiting_acceptance);
                    self.reached.accepted += u32::from(state.accepted.is_some());
                    if state.event.as_str() == "00000000000000000000000000" {
                        self.reached.releases_pending += u32::from(state.retiring_at.is_some());
                        self.reached.released += u32::from(state.retired);
                    }
                }
                for (name, engine) in self.engines() {
                    let got = engine.rules(&self.facts, &moment);
                    prop_assert_eq!(&got, &expected, "{} lists rules", name);
                }
            }
        }
        Ok(())
    }

    fn exit_receipt(&mut self, device: &ClientId, rule: RuleId, recv: Recv) {
        let receipt = CoreEvent::Receipt(Receipt {
            kind: ReceiptKind::ExitUsed,
            rule: Some(rule),
            action: None,
            app: None,
            detail: None,
        });
        self.core(device, detail(device), recv, self.now, receipt);
    }

    /// The engines whose answers this check compares with the reference's.
    fn engines(&self) -> Vec<(&'static str, &Engine)> {
        match self.check {
            Check::Agreement => vec![("the engine", &self.engine), ("the twin", &self.twin)],
            Check::Pruning => vec![("the pruned engine", &self.pruned)],
            _ => vec![("the engine", &self.engine)],
        }
    }

    fn evaluate(&mut self, publish_exits: bool) -> Result<(), TestCaseError> {
        let moment = self.moment(self.now);
        self.flush();
        let facts = self.facts.clone();
        let expected = self.reference.evaluate(&facts, &moment);
        self.reached.blocks_in_force += expected.blocks.len() as u32;
        self.reached.holds_until_some += expected
            .blocks
            .iter()
            .filter(|b| b.holds_until.is_some())
            .count() as u32;
        self.reached.exits_used += expected.exits_used.len() as u32;
        self.reached.next_changes += u32::from(expected.next_change.is_some());
        let nonzero = expected.contributions.iter().filter(|c| c.value > 0.0);
        self.reached.nonzero_contributions += nonzero.count() as u32;
        let engine = self.engine.evaluate(&facts, &moment);
        let twin = self.twin.evaluate(&facts, &moment);
        let pruned = self.pruned.evaluate(&facts, &moment);
        let same = |name: &str, got: &Evaluation| -> Result<(), TestCaseError> {
            prop_assert_eq!(&got.blocks, &expected.blocks, "{}: blocks", name);
            prop_assert_eq!(&got.exits_used, &expected.exits_used, "{}: exits", name);
            prop_assert_eq!(
                contribution_bits(got),
                contribution_bits(&expected),
                "{}: contributions",
                name
            );
            Ok(())
        };
        let next_change = match self.check {
            Check::Agreement => {
                same("the engine", &engine)?;
                // What `explain` lists adds up to what the engine publishes.
                for c in &engine.contributions {
                    let explained = self.engine.explain(&facts, &moment, &c.rule);
                    let aggregate = explained
                        .as_ref()
                        .and_then(|e| e.aggregates.iter().find(|a| a.index == c.aggregate));
                    if let Some(aggregate) = aggregate {
                        prop_assert_eq!(aggregate.window_start, c.window_start);
                        prop_assert!(
                            aggregate.own == c.value,
                            "explained {} but contributed {} for {}",
                            aggregate.own,
                            c.value,
                            c.rule
                        );
                    }
                }
                same("the twin", &twin)?;
                prop_assert_eq!(
                    twin.next_change,
                    engine.next_change,
                    "the twin's next change"
                );
                if !self.rolling_seconds {
                    // Waking earlier than the reference is harmless; later isn't.
                    let late = match (engine.next_change, expected.next_change) {
                        (Some(engine), Some(reference)) => engine > reference,
                        (None, Some(_)) => true,
                        _ => false,
                    };
                    prop_assert!(
                        !late,
                        "the engine would wake at {:?}, after the reference's {:?}",
                        engine.next_change,
                        expected.next_change
                    );
                }
                None
            }
            Check::Pruning => {
                same("the pruned engine", &pruned)?;
                Some(pruned.next_change)
            }
            Check::NextChange => Some(engine.next_change),
            Check::ReferenceNextChange => (!self.rolling_seconds).then_some(expected.next_change),
            Check::HoldsUntil => {
                self.holds_until_never_late(&engine.blocks)?;
                None
            }
        };
        if let Some(next_change) = next_change {
            self.nothing_changes_before(next_change)?;
        }
        if publish_exits {
            // As a node does: record the receipt, and usually get it stamped.
            for (i, rule) in expected.exits_used.iter().enumerate() {
                self.exit_receipt(&phone(), rule.clone(), Recv::Unsent);
                if i % 2 == 0 {
                    let mut stamped = self.made.last().unwrap().clone();
                    stamped.received = Some(self.now);
                    self.give(stamped);
                }
            }
        }
        Ok(())
    }

    /// Asks the reference what it would say at moments before `next_change`
    /// and requires the same as now.
    fn nothing_changes_before(&self, next_change: Option<TimeMs>) -> Result<(), TestCaseError> {
        let now = self.now;
        prop_assert!(next_change.is_none_or(|next| next > now));
        let moment = self.moment(now);
        let at_now = answers(&self.reference, &self.facts, &moment);
        let probes = match next_change {
            Some(next) => vec![
                now.plus(1),
                TimeMs(now.0 + (next.0 - now.0) / 2),
                next.minus(1),
            ],
            None => vec![now.plus(1), now.plus(HOUR), now.plus(40 * DAY)],
        };
        for probe in probes {
            if probe <= now || next_change.is_some_and(|next| probe >= next) {
                continue;
            }
            // The same moment as far as hearing from the relay goes.
            let later = Now {
                time: probe,
                ..moment.clone()
            };
            let then = answers(&self.reference, &self.facts, &later);
            prop_assert_eq!(
                &then,
                &at_now,
                "an answer changed at {:?}, before the next change {:?} reported at {:?}",
                probe,
                next_change,
                now
            );
        }
        Ok(())
    }

    /// Checks that no active block's `holds_until` is later than the time the
    /// block stops being in force or stops restricting any activity it
    /// restricted at `now`, in a continuation with no new events.
    fn holds_until_never_late(
        &self,
        blocks: &[killjoy_engine::ActiveBlock],
    ) -> Result<(), TestCaseError> {
        let now = self.now;
        let moment = self.moment(now);
        let acts = activities();
        let initial_decisions: Vec<Vec<RuleId>> = acts
            .iter()
            .map(|a| {
                self.engine
                    .decide(&self.facts, &moment, a)
                    .restrictions
                    .into_iter()
                    .map(|r| r.rule)
                    .collect()
            })
            .collect();
        for block in blocks {
            let Some(until) = block.holds_until else {
                continue;
            };
            prop_assert!(
                until > now,
                "holds_until {:?} is not after now {:?} for {:?}",
                until,
                now,
                block.rule
            );
            let mut probes = vec![
                now.plus(1),
                TimeMs(now.0 + (until.0 - now.0) / 2),
                until.minus(1),
            ];
            let mut cursor = now;
            let mut probe_engine = self.engine.clone();
            for _ in 0..12 {
                let m = Now {
                    time: cursor,
                    ..moment.clone()
                };
                let Some(next) = probe_engine.evaluate(&self.facts, &m).next_change else {
                    break;
                };
                if next >= until {
                    break;
                }
                probes.push(next);
                cursor = next;
            }
            for probe in probes {
                if probe <= now || probe >= until {
                    continue;
                }
                let later = Now {
                    time: probe,
                    ..moment.clone()
                };
                let mut check_eng = self.engine.clone();
                let ev = check_eng.evaluate(&self.facts, &later);
                prop_assert!(
                    ev.blocks.iter().any(|b| b.rule == block.rule),
                    "block {:?} stopped being in force at {:?}, before holds_until {:?} (reported at {:?})",
                    block.rule,
                    probe,
                    until,
                    now
                );
                for (act, initial) in acts.iter().zip(&initial_decisions) {
                    if initial.contains(&block.rule) {
                        let dec = check_eng.decide(&self.facts, &later, act);
                        prop_assert!(
                            dec.restrictions.iter().any(|r| r.rule == block.rule),
                            "block {:?} stopped restricting {:?} at {:?}, before holds_until {:?} (reported at {:?})",
                            block.rule,
                            act,
                            probe,
                            until,
                            now
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// At the end: an engine given every event at once, in another order,
    /// answers `decide` and `rules` the same.
    fn finish(&mut self) -> Result<(), TestCaseError> {
        if self.check != Check::Agreement {
            return Ok(());
        }
        let moment = self.moment(self.now);
        let mut fresh = Engine::new();
        let middle = self.made.len() / 2;
        for at in (middle..self.made.len()).chain(0..middle) {
            let event = &self.made[at];
            // A store holds one version of an unsent event, the last one
            // written, so the fresh engine never sees the versions a
            // revision replaced. `apply` keeps the first unsent copy it is
            // given and would otherwise hold on to a shorter interval.
            let replaced = event.received.is_none()
                && self.made[at + 1..]
                    .iter()
                    .any(|later| later.id == event.id && later.received.is_none());
            if !replaced {
                fresh.apply(event);
            }
        }
        prop_assert_eq!(
            fresh.rules(&self.facts, &moment),
            self.reference.rules(&self.facts, &moment)
        );
        for activity in activities() {
            prop_assert_eq!(
                fresh.decide(&self.facts, &moment, &activity),
                self.reference.decide(&self.facts, &moment, &activity)
            );
        }
        Ok(())
    }
}

fn play(case: &Case, check: Check) -> Result<Reached, TestCaseError> {
    let mut play = Play::new(case, check);
    for op in &case.ops {
        play.step(op)?;
    }
    // Every history ends with a look at everything.
    play.step(&Op::Evaluate {
        publish_exits: false,
    })?;
    play.step(&Op::Decide)?;
    play.step(&Op::Rules)?;
    play.finish()?;
    Ok(play.reached)
}

/// The generator is only worth something if its histories get somewhere:
/// blocks in force, allows winning, exits used, rules retired, events pruned.
#[test]
fn generated_histories_reach_the_interesting_states() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let mut total = [0u32; 17];
    for _ in 0..400 {
        let case = case().new_tree(&mut runner).unwrap().current();
        let reached = play(&case, Check::Pruning).unwrap();
        let counts = [
            reached.blocks_in_force,
            reached.holds_until_some,
            reached.restrictions,
            reached.nonzero_contributions,
            reached.exits_used,
            reached.next_changes,
            reached.allows_winning,
            reached.lifted,
            reached.retiring,
            reached.retired,
            reached.unreadable,
            reached.awaiting_acceptance,
            reached.accepted,
            reached.events_pruned,
            reached.events_kept_by_prune,
            reached.releases_pending,
            reached.released,
        ];
        for (sum, count) in total.iter_mut().zip(counts) {
            *sum += count;
        }
    }
    let names = [
        "blocks in force",
        "blocks with holds_until",
        "restrictions",
        "contributions above zero",
        "exits used",
        "next changes",
        "allows winning",
        "lifted blocks",
        "pending retirements",
        "retired rules",
        "unreadable rules",
        "rules waiting for acceptance",
        "accepted rules",
        "events pruned",
        "events kept by a prune",
        "pending releases",
        "released devices",
    ];
    println!("{:?}", names.iter().zip(total).collect::<Vec<_>>());
    for (what, count) in names.iter().zip(total) {
        assert!(count >= 20, "only {count} {what} in 400 histories");
    }
}

/// A history the generator found once in several hundred runs. The limit
/// trips on the millisecond a revision adds, and the replay in `finish` was
/// given the interval as first made as well as the revised one, in an order
/// that made the engine keep the shorter. No store holds both.
#[test]
fn a_replay_is_given_only_the_last_version_of_a_revised_interval() {
    let time = RuleTime {
        zone: Zone::Fixed("Etc/UTC".into()),
        day_resets: 0,
    };
    let on_silence = Silence {
        policy: SilencePolicy::Ignore,
        after_ms: 60_000,
    };
    let rule = |rule: Rule, in_rules_stream: bool| {
        Op::Rule(
            Box::new(RuleSpec {
                id: 0,
                rule: Rule {
                    name: String::new(),
                    time: time.clone(),
                    on_silence: on_silence.clone(),
                    ..rule
                },
                shape: 0,
                sender: 0,
                in_rules_stream,
            }),
            Recv::Unsent,
        )
    };
    let an_allow = || {
        rule(
            Rule {
                id: rule_n(0),
                ..allow("rule", me(), video())
            },
            false,
        )
    };
    let a_limit = rule(
        Rule {
            id: rule_n(0),
            subject: partner(),
            ..block("rule", me(), video(), seconds_today_over(0.0), 0)
        },
        true,
    );
    let foreground = |device: u8| Op::Foreground {
        device,
        back: 0,
        ms: 0,
        act: 0,
        audible: false,
        video: false,
        items: 0,
        recv: Recv::Unsent,
    };
    let open = || Op::Open {
        device: 0,
        back: 0,
        act: 0,
        from: None,
        recv: Recv::Unsent,
    };
    let case = Case {
        start: 0,
        zone: 0,
        ops: vec![
            an_allow(),
            an_allow(),
            foreground(3),
            open(),
            open(),
            open(),
            Op::Cancel {
                retire: 0,
                sender: 0,
                recv: Recv::Unsent,
            },
            an_allow(),
            open(),
            a_limit,
            foreground(0),
            Op::Revise {
                which: 85,
                longer: 1,
            },
            Op::Revise {
                which: 0,
                longer: 1,
            },
        ],
    };
    play(&case, Check::Agreement).unwrap();
}

fn config() -> ProptestConfig {
    let cases = std::env::var("KILLJOY_PROPTEST_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(96);
    ProptestConfig {
        cases,
        failure_persistence: None,
        max_shrink_iters: 20_000,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn the_engine_agrees_with_the_reference(case in case()) {
        play(&case, Check::Agreement)?;
    }

    #[test]
    fn pruning_changes_no_answer(case in case()) {
        play(&case, Check::Pruning)?;
    }

    #[test]
    fn nothing_changes_before_next_change(case in case()) {
        play(&case, Check::NextChange)?;
    }

    #[test]
    fn nothing_changes_before_the_references_next_change(case in case()) {
        play(&case, Check::ReferenceNextChange)?;
    }

    #[test]
    fn holds_until_never_outlives_a_block(case in case()) {
        play(&case, Check::HoldsUntil)?;
    }
}
