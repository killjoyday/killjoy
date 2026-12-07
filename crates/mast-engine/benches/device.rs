//! How fast the engine answers on a device with a long history, next to the
//! reference engine it replaced.
//!
//! Run it with `rcargo bench -p mast-engine`. It is a plain timed harness: it
//! prints a table and asserts nothing about speed, because the build machine
//! is shared. It does assert that the two engines agree on the history it
//! builds, so the numbers compare like with like.
//!
//! The history is 90 days of one person's three devices: about 600 usage
//! events and 150 sessions a day, heartbeats, contributions, a focus app and
//! location changes, under 25 rules of mixed shapes and 24 mappings. "This
//! device" is the phone.

#[path = "../tests/common/mod.rs"]
mod common;

use std::hint::black_box;
use std::process::Command;
use std::time::{Duration, Instant};

use common::*;
use mast_engine::reference::Engine as Reference;
use mast_engine::templates::{self, Basics};
use mast_engine::{
    Activity, ClientFacts, Decision, Engine, Evaluation, Facts, Now, Retention, RuleState,
    StreamFacts,
};
use mast_model::*;

const DAYS: i64 = 90;
const ZONE: &str = "Europe/Berlin";

fn tablet() -> ClientId {
    client("tablet")
}

/// Midnight UTC on the first day of the history.
fn base() -> TimeMs {
    at("2026-09-08T00:00:00Z")
}

/// The moment the benchmark asks about: the evening of the last day.
fn end() -> TimeMs {
    base().plus((DAYS - 1) * DAY + 21 * HOUR + 17 * MIN)
}

fn facts() -> Facts {
    let mut facts = World::new().facts;
    facts.clients.insert(
        tablet(),
        ClientFacts::new(ClientKind::Device, me(), device_caps()),
    );
    facts.streams.insert(
        detail(&tablet()),
        StreamFacts {
            class: StreamClass::Detail,
            owner: Some(tablet()),
        },
    );
    facts
}

fn now(time: TimeMs) -> Now {
    Now {
        time,
        zone: ZONE.into(),
        last_heard: Some(time),
    }
}

fn activity(
    app: &str,
    domain: Option<&str>,
    service: Option<&str>,
    category: Option<&str>,
    section: Option<&str>,
) -> Activity {
    Activity {
        app: Some(app.into()),
        domain: domain.map(Into::into),
        service: service.map(Into::into),
        category: category.map(Into::into),
        section: section.map(Into::into),
        local: None,
    }
}

/// What the person does, most common first.
fn activities() -> Vec<Activity> {
    let browser = "com.android.chrome";
    vec![
        youtube(),
        activity(
            "com.google.android.youtube",
            None,
            Some("youtube"),
            Some("video"),
            Some("shorts"),
        ),
        labelled("com.instagram.android", "instagram", "social"),
        labelled("com.zhiliaoapp.musically", "tiktok", "social"),
        activity(
            browser,
            Some("old.reddit.com"),
            Some("reddit"),
            Some("social"),
            None,
        ),
        activity(browser, Some("news.example.org"), None, Some("news"), None),
        labelled("com.slack", "slack", "work"),
        labelled("com.google.android.gm", "gmail", "mail"),
        labelled("com.supercell.clashofclans", "clash", "games"),
        app("org.example.editor"),
        dialer(),
        maps(),
    ]
}

/// A small deterministic generator, so every run sees the same history.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % sides
    }
}

struct History<F: FnMut(Decoded)> {
    emit: F,
    next: u64,
    count: usize,
}

impl<F: FnMut(Decoded)> History<F> {
    fn send(
        &mut self,
        sender: &ClientId,
        stream: &StreamId,
        received: TimeMs,
        body: Body,
    ) -> EventId {
        self.next += 1;
        self.count += 1;
        let id = EventId::new_unchecked(format!("01J{:023}", self.next));
        (self.emit)(Decoded {
            id: id.clone(),
            stream: stream.clone(),
            sender: sender.clone(),
            seq: Some(self.next),
            received: Some(received),
            body,
        });
        id
    }

    fn core(
        &mut self,
        sender: &ClientId,
        stream: &StreamId,
        received: TimeMs,
        time: TimeMs,
        event: CoreEvent,
    ) -> EventId {
        self.send(sender, stream, received, event.to_body(time))
    }

    fn rule(&mut self, sender: &ClientId, received: TimeMs, rule: &Rule) {
        rule.validate().expect("a valid rule");
        self.core(
            sender,
            &rules_stream(),
            received,
            received,
            CoreEvent::Rule(rule.clone()),
        );
    }

    fn mapping(&mut self, received: TimeMs, op: MappingOp, member: Matcher, label: Label) {
        self.core(
            &phone(),
            &rules_stream(),
            received,
            received,
            CoreEvent::Mapping(Mapping { op, member, label }),
        );
    }

    /// A minute of foreground use, reported a few seconds after it ended.
    fn minute(
        &mut self,
        device: &ClientId,
        start: TimeMs,
        activity: &Activity,
        items: Option<u32>,
    ) {
        let usage = Usage {
            seconds: 60,
            app: activity.app.clone(),
            domain: activity.domain.clone(),
            service: activity.service.clone(),
            category: activity.category.clone(),
            section: activity.section.clone(),
            items,
            ..Usage::default()
        };
        self.core(
            device,
            &detail(device),
            start.plus(MIN + 3000),
            start,
            CoreEvent::Usage(usage),
        );
    }

    fn session(
        &mut self,
        device: &ClientId,
        time: TimeMs,
        kind: SessionKind,
        to: Option<&Activity>,
        from: Option<&Activity>,
    ) {
        let front = |a: &Activity| Front {
            app: a.app.clone(),
            domain: a.domain.clone(),
            service: a.service.clone(),
            category: a.category.clone(),
            section: a.section.clone(),
        };
        let session = Session {
            kind,
            from: from.map(front),
            ..Session::open(
                to.map(front).unwrap_or_default(),
                None,
                SessionCause::Unknown,
            )
        };
        self.core(
            device,
            &detail(device),
            time.plus(500),
            time,
            CoreEvent::Session(session),
        );
    }
}

fn aggregate(source: Source, window: Window, scope: Scope, cmp: Cmp, value: f64) -> Condition {
    Condition::Aggregate(Aggregate {
        source,
        window,
        scope,
        cmp,
        value,
        target: None,
    })
}

fn any(matchers: &[Matcher]) -> Target {
    Target::Any(matchers.to_vec())
}

fn category(name: &str) -> Matcher {
    Matcher::Category(name.into())
}

fn service(name: &str) -> Matcher {
    Matcher::Service(name.into())
}

fn focus_minutes() -> Source {
    Source::Events {
        kind: "app.focus/session".into(),
        from: Some(focus_app()),
        from_person: None,
        field: Some("minutes".into()),
        matching: Default::default(),
    }
}

/// The ids of the rules summed across devices over a UTC day, for which the
/// other devices publish contributions.
const SHARED: [&str; 4] = ["video", "social", "earn", "nested"];

/// The 25 rules and the events that retire some of them.
fn rules<F: FnMut(Decoded)>(h: &mut History<F>) {
    let start = base();
    let utc = RuleTime {
        zone: Zone::Fixed("Etc/UTC".into()),
        day_resets: 4 * 60,
    };
    let here = RuleTime {
        zone: Zone::Device,
        day_resets: 3 * 60,
    };
    let basics = |name: &str, time: &RuleTime, delay: i64| Basics {
        id: rid(name),
        person: me(),
        time: time.clone(),
        retire: RetireTerms {
            delay_ms: delay as u64,
            ..RetireTerms::default()
        },
    };
    let stop = || vec![Action::Block { close: false }];
    let in_zone = |mut rule: Rule, time: &RuleTime| {
        rule.time = time.clone();
        rule
    };
    let seconds =
        |window, scope, cmp, value| aggregate(Source::TargetSeconds, window, scope, cmp, value);
    let mut list: Vec<Rule> = Vec::new();

    // Limits of every window.
    let mut video = templates::daily_limit(basics("video", &utc, DAY), video(), 45 * 60, stop());
    video.on_silence = Silence {
        policy: SilencePolicy::CountAsUsage,
        after_ms: 30 * MIN as u64,
    };
    list.push(video);
    list.push(templates::daily_limit(
        basics("social", &utc, DAY),
        any(&[category("social")]),
        60 * 60,
        vec![Action::Grayscale, Action::Block { close: false }],
    ));
    list.push(block(
        "games-weekly",
        me(),
        any(&[category("games")]),
        seconds(Window::Week, Scope::Local, Cmp::Over, 5.0 * 3600.0),
        7 * DAY,
    ));
    list.push(in_zone(
        block(
            "hourly",
            me(),
            any(&[service("instagram"), service("tiktok")]),
            seconds(Window::Hour, Scope::Local, Cmp::Over, 15.0 * 60.0),
            DAY,
        ),
        &here,
    ));
    list.push(block(
        "rolling",
        me(),
        any(&[service("youtube")]),
        seconds(
            Window::RollingMs(2 * HOUR as u64),
            Scope::Local,
            Cmp::Over,
            40.0 * 60.0,
        ),
        DAY,
    ));
    list.push(block(
        "sitting",
        me(),
        everything(),
        seconds(Window::Session, Scope::Local, Cmp::Over, 3.0 * 3600.0),
        HOUR,
    ));
    list.push(block(
        "shorts",
        me(),
        any(&[Matcher::Section {
            service: "youtube".into(),
            section: "shorts".into(),
        }]),
        aggregate(
            Source::TargetItems,
            Window::Day,
            Scope::Local,
            Cmp::AtLeast,
            200.0,
        ),
        DAY,
    ));
    list.push(templates::break_the_loop(
        basics("loop", &here, HOUR),
        any(&[Matcher::App("com.instagram.android".into())]),
        4,
        10 * MIN as u64,
        vec![Action::Wait { seconds: 30 }],
    ));
    list.push(block(
        "month",
        me(),
        any(&[category("news")]),
        seconds(
            Window::RollingMs(30 * DAY as u64),
            Scope::Local,
            Cmp::Over,
            40.0 * 3600.0,
        ),
        DAY,
    ));

    // Schedules and dates.
    list.push(templates::bedtime(
        basics("bedtime", &here, 2 * DAY),
        Vec::new(),
        22 * 60 + 30,
        6 * 60 + 30,
        vec![category("phone"), service("maps")],
    ));
    list.push(in_zone(
        block(
            "work-hours",
            me(),
            any(&[category("social"), category("video"), category("games")]),
            Condition::Schedule(Schedule {
                days: vec![1, 2, 3, 4, 5],
                start: 9 * 60,
                end: 17 * 60,
            }),
            DAY,
        ),
        &here,
    ));
    list.push(templates::focus_session(
        basics("focus", &utc, 0),
        any(&[category("social")]),
        end().minus(30 * MIN),
        end().plus(90 * MIN),
    ));
    list.push(block(
        "exams",
        me(),
        any(&[category("games")]),
        Condition::Between {
            from: base().plus(80 * DAY),
            to: base().plus(100 * DAY),
        },
        DAY,
    ));
    let mut held = block(
        "held",
        me(),
        any(&[service("tiktok")]),
        Condition::Always,
        DAY,
    );
    held.retire.not_before = Some(base().plus(200 * DAY));
    list.push(held);

    // Conditions on other events and on context.
    list.push(templates::earn_it(
        basics("earn", &utc, DAY),
        any(&[category("games"), category("video")]),
        20 * 60,
        focus_minutes(),
        50.0,
        HOUR as u64,
    ));
    list.push(block(
        "at-work",
        me(),
        any(&[category("games")]),
        Condition::Context(ContextIs {
            key: "location".into(),
            is: "work".into(),
        }),
        DAY,
    ));
    let mut library = block(
        "evenings",
        me(),
        any(&[Matcher::Domain("reddit.com".into())]),
        Condition::Always,
        3 * DAY,
    );
    library.unless = Some(Exit {
        when: Condition::Context(ContextIs {
            key: "location".into(),
            is: "library".into(),
        }),
        grants_ms: None,
        label: None,
        url: None,
    });
    list.push(library);
    list.push(block(
        "nested",
        me(),
        any(&[category("news"), Matcher::Domain("example.org".into())]),
        Condition::All(vec![
            Condition::Any(vec![
                seconds(Window::Day, Scope::Shared, Cmp::Over, 30.0 * 60.0),
                aggregate(
                    Source::TargetOpens,
                    Window::Hour,
                    Scope::Local,
                    Cmp::AtLeast,
                    6.0,
                ),
            ]),
            Condition::Not(Box::new(Condition::Schedule(Schedule {
                days: vec![6, 7],
                start: 8 * 60,
                end: 12 * 60,
            }))),
            Condition::Not(Box::new(aggregate(
                focus_minutes(),
                Window::Week,
                Scope::Shared,
                Cmp::AtLeast,
                600.0,
            ))),
        ]),
        DAY,
    ));
    list.push(block(
        "laptop-only",
        me(),
        any(&[Matcher::Device(laptop())]),
        Condition::Schedule(Schedule {
            days: Vec::new(),
            start: 23 * 60,
            end: 5 * 60,
        }),
        DAY,
    ));

    // Blocks with terms someone else holds, or that are on their way out.
    let mut partnered = block(
        "partnered",
        me(),
        any(&[category("gambling")]),
        Condition::Always,
        DAY,
    );
    partnered.retire.approver = Some(partner());
    list.push(partnered);
    list.push(block(
        "old",
        me(),
        any(&[service("slack")]),
        Condition::Always,
        HOUR,
    ));
    list.push(block(
        "leaving",
        me(),
        any(&[service("clash")]),
        Condition::Always,
        7 * DAY,
    ));

    // Allows.
    list.push(allow(
        "essentials",
        me(),
        any(&[category("phone"), service("maps"), category("mail")]),
    ));
    let mut lunch = allow("lunch", me(), any(&[category("social")]));
    lunch.when = Condition::Schedule(Schedule {
        days: vec![1, 2, 3, 4, 5],
        start: 12 * 60 + 30,
        end: 13 * 60 + 15,
    });
    lunch.time = here.clone();
    list.push(lunch);

    assert_eq!(list.len(), 24);
    for (i, rule) in list.iter().enumerate() {
        h.rule(&phone(), start.plus(i as i64 * MIN), rule);
    }
    // The 25th is an agent's, within the day its capability allows.
    h.rule(
        &agent(),
        end().minus(3 * HOUR),
        &block(
            "agent",
            me(),
            any(&[service("gmail")]),
            Condition::Between {
                from: end().minus(3 * HOUR),
                to: end().plus(5 * HOUR),
            },
            HOUR,
        ),
    );

    let retire = |h: &mut History<F>, name: &str, at: TimeMs| {
        h.core(
            &phone(),
            &rules_stream(),
            at,
            at,
            CoreEvent::Retire(Retire { rule: rid(name) }),
        )
    };
    retire(h, "old", base().plus(30 * DAY));
    retire(h, "leaving", end().minus(2 * DAY));
    // Asked for, and never approved.
    retire(h, "partnered", end().minus(10 * DAY));
}

fn mappings<F: FnMut(Decoded)>(h: &mut History<F>) {
    let at = base().plus(HOUR);
    let apps = [
        ("com.vimeo.android", "vimeo"),
        ("tv.twitch.android.app", "twitch"),
        ("com.netflix.mediaclient", "netflix"),
        ("com.reddit.frontpage", "reddit"),
        ("com.twitter.android", "x"),
        ("org.mozilla.firefox.news", "news-reader"),
        ("com.example.cards", "cards"),
        ("com.example.puzzle", "puzzle"),
    ];
    for (i, (app, service)) in apps.into_iter().enumerate() {
        h.mapping(
            at.plus(i as i64),
            MappingOp::Add,
            Matcher::App(app.into()),
            Label::Service(service.into()),
        );
    }
    let services = [
        ("vimeo", "video"),
        ("twitch", "video"),
        ("netflix", "video"),
        ("reddit", "social"),
        ("x", "social"),
        ("news-reader", "news"),
        ("cards", "games"),
        ("puzzle", "games"),
        ("slack", "social"),
        ("gmail", "work"),
    ];
    for (i, (service, category)) in services.into_iter().enumerate() {
        h.mapping(
            at.plus(100 + i as i64),
            MappingOp::Add,
            Matcher::Service(service.into()),
            Label::Category(category.into()),
        );
    }
    let domains = [
        ("reddit.com", "reddit"),
        ("twitch.tv", "twitch"),
        ("example.org", "news-reader"),
    ];
    for (i, (domain, service)) in domains.into_iter().enumerate() {
        h.mapping(
            at.plus(200 + i as i64),
            MappingOp::Add,
            Matcher::Domain(domain.into()),
            Label::Service(service.into()),
        );
    }
    // Loosenings, long matured.
    let later = base().plus(20 * DAY);
    h.mapping(
        later,
        MappingOp::Remove,
        Matcher::Service("slack".into()),
        Label::Category("social".into()),
    );
    h.mapping(
        later.plus(1),
        MappingOp::Remove,
        Matcher::Service("puzzle".into()),
        Label::Category("games".into()),
    );
    h.mapping(
        later.plus(2),
        MappingOp::Remove,
        Matcher::App("com.example.cards".into()),
        Label::Service("cards".into()),
    );
}

/// Something to send later, once the day's events are in order.
type Send<F> = Box<dyn FnOnce(&mut History<F>)>;

/// One day of the three devices, up to `until`.
fn day<F: FnMut(Decoded)>(h: &mut History<F>, dice: &mut Dice, day: i64, until: TimeMs) {
    let acts = activities();
    let midnight = base().plus(day * DAY);
    let window = midnight.plus(4 * HOUR);
    let awake = midnight.plus(6 * HOUR);
    // Favour the first few activities.
    let pick = |dice: &mut Dice| -> usize {
        let roll = dice.roll(20) as usize;
        if roll < 12 {
            roll % 5
        } else {
            roll % 12
        }
    };
    // (device, sittings, minutes each, opens a session)
    let plan = [
        (phone(), 100, 3, true),
        (laptop(), 40, 5, true),
        (tablet(), 25, 4, false),
    ];
    let mut events: Vec<(TimeMs, Send<F>)> = Vec::new();
    let mut shared = [[0.0f64; SHARED.len()]; 3];
    for (d, (device, sittings, minutes, opens)) in plan.into_iter().enumerate() {
        let gap = 16 * HOUR / sittings;
        for s in 0..sittings {
            let at = awake.plus(s * gap + dice.roll(60) as i64 * 1000);
            let a = acts[pick(dice)].clone();
            // Opened from something else, without drawing from the dice so
            // the history is the one earlier runs measured.
            let from = acts[s as usize % acts.len()].clone();
            if opens {
                if d == 0 && s % 10 == 0 {
                    let device = device.clone();
                    events.push((
                        at.minus(2000),
                        Box::new(move |h| {
                            h.session(&device, at.minus(2000), SessionKind::Unlock, None, None)
                        }),
                    ));
                }
                let (device, a) = (device.clone(), a.clone());
                events.push((
                    at,
                    Box::new(move |h| {
                        h.session(&device, at, SessionKind::Open, Some(&a), Some(&from))
                    }),
                ));
            }
            for m in 0..minutes {
                let start = at.plus(m * MIN);
                let (device, a) = (device.clone(), a.clone());
                let items = (a.section.is_some()).then(|| 4 + dice.roll(5) as u32);
                events.push((
                    start.plus(MIN + 3000),
                    Box::new(move |h| h.minute(&device, start, &a, items)),
                ));
            }
            // The other devices publish what they have counted so far for
            // the shared rules, every other sitting.
            if d > 0 {
                let hits = [
                    a.category.as_deref() == Some("video"),
                    a.category.as_deref() == Some("social"),
                    matches!(a.category.as_deref(), Some("video" | "games")),
                    a.category.as_deref() == Some("news"),
                ];
                for (i, hit) in hits.into_iter().enumerate() {
                    if hit {
                        shared[d][i] += minutes as f64 * 60.0;
                    }
                    if s % 2 == 1 {
                        let value = shared[d][i];
                        let sent = at.plus(minutes * MIN + 5000);
                        let device = device.clone();
                        events.push((
                            sent,
                            Box::new(move |h| {
                                h.core(
                                    &device,
                                    &state_stream(),
                                    sent,
                                    sent,
                                    CoreEvent::Contribution(Contribution {
                                        rule: rid(SHARED[i]),
                                        aggregate: 0,
                                        window_start: window,
                                        value,
                                    }),
                                );
                            }),
                        ));
                    }
                }
            }
        }
        // A heartbeat every quarter of an hour while awake.
        for beat in 0..64 {
            let at = awake.plus(beat * 15 * MIN + d as i64 * 7000);
            let device = device.clone();
            events.push((
                at,
                Box::new(move |h| {
                    h.core(
                        &device,
                        &state_stream(),
                        at,
                        at,
                        CoreEvent::Heartbeat(Heartbeat {
                            wants_keys: Vec::new(),
                            version: MODEL_VERSION,
                            clock: at,
                            platform: "bench".into(),
                            rules: None,
                        }),
                    );
                }),
            ));
        }
    }
    for (i, place) in ["home", "work", "library", "home"].into_iter().enumerate() {
        let at = awake.plus(HOUR + i as i64 * 4 * HOUR);
        events.push((
            at,
            Box::new(move |h| {
                h.core(
                    &phone(),
                    &detail(&phone()),
                    at,
                    at,
                    CoreEvent::Context(Context {
                        key: "location".into(),
                        value: place.into(),
                    }),
                );
            }),
        ));
    }
    for i in 0..3 {
        let at = awake.plus(3 * HOUR + i * 5 * HOUR);
        let minutes = 15 + dice.roll(20);
        events.push((
            at,
            Box::new(move |h| {
                h.send(
                    &focus_app(),
                    &ext(&focus_app()),
                    at,
                    Body {
                        kind: "app.focus/session".into(),
                        time: at,
                        data: serde_json::json!({ "minutes": minutes, "subject": "work" }),
                    },
                );
            }),
        ));
    }
    events.sort_by_key(|(at, _)| *at);
    for (at, send) in events {
        if at <= until {
            send(h);
        }
    }
}

/// Feeds the whole history to `emit`, in the order it was received, and
/// returns how many events that was.
fn history(emit: impl FnMut(Decoded)) -> usize {
    let mut h = History {
        emit,
        next: 0,
        count: 0,
    };
    let mut dice = Dice(42);
    mappings(&mut h);
    rules(&mut h);
    for d in 0..DAYS {
        day(&mut h, &mut dice, d, end());
    }
    h.count
}

/// A minute of use that ended just before `time`, as the tracker reports it.
fn fresh_minute(n: u64, time: TimeMs, activity: &Activity) -> Decoded {
    let mut made = None;
    let mut h = History {
        emit: |event| made = Some(event),
        next: 10_000_000 + n,
        count: 0,
    };
    h.minute(&phone(), time.minus(MIN + 3000), activity, None);
    let mut event = made.expect("an event");
    event.received = Some(time);
    event
}

/// This device's open foreground interval, `minutes` long, as the node shows
/// it to the engine every tick: unsent, always under the same id.
fn open_interval(start: TimeMs, minutes: i64, activity: &Activity) -> Decoded {
    let body = CoreEvent::Foreground(Foreground {
        duration_ms: u64::try_from(minutes * MIN).unwrap_or(0),
        app: activity.app.clone(),
        domain: activity.domain.clone(),
        service: activity.service.clone(),
        category: activity.category.clone(),
        section: activity.section.clone(),
        ..Foreground::default()
    })
    .to_body(start);
    Decoded {
        id: EventId::parse("01JZZZZZZZZZZZZZZZZZZZZZZZ").expect("a valid id"),
        stream: detail(&phone()),
        sender: phone(),
        seq: None,
        received: None,
        body,
    }
}

trait Eng: Clone {
    fn new() -> Self;
    fn apply(&mut self, event: &Decoded) -> bool;
    fn revise(&mut self, event: &Decoded) -> bool;
    fn evaluate(&mut self, facts: &Facts, now: &Now) -> Evaluation;
    fn decide(&self, facts: &Facts, now: &Now, activity: &Activity) -> Decision;
    fn rules(&self, facts: &Facts, now: &Now) -> Vec<RuleState>;
    fn snapshot(&self) -> serde_json::Value;
    fn restore(snapshot: &serde_json::Value) -> Self;
}

macro_rules! eng {
    ($ty:ty) => {
        impl Eng for $ty {
            fn new() -> Self {
                <$ty>::new()
            }
            fn apply(&mut self, event: &Decoded) -> bool {
                <$ty>::apply(self, event)
            }
            fn revise(&mut self, event: &Decoded) -> bool {
                <$ty>::revise(self, event)
            }
            fn evaluate(&mut self, facts: &Facts, now: &Now) -> Evaluation {
                <$ty>::evaluate(self, facts, now)
            }
            fn decide(&self, facts: &Facts, now: &Now, activity: &Activity) -> Decision {
                <$ty>::decide(self, facts, now, activity)
            }
            fn rules(&self, facts: &Facts, now: &Now) -> Vec<RuleState> {
                <$ty>::rules(self, facts, now)
            }
            fn snapshot(&self) -> serde_json::Value {
                <$ty>::snapshot(self)
            }
            fn restore(snapshot: &serde_json::Value) -> Self {
                <$ty>::restore(snapshot).expect("a snapshot that restores")
            }
        }
    };
}
eng!(Engine);
eng!(Reference);

/// The median and the slowest of the middle 90% of some timings.
#[derive(Clone, Copy)]
struct Timing {
    median: Duration,
    p95: Duration,
}

/// Times `run` up to `most` times or for about `budget`, whichever ends
/// first. `run` gets the run's number and returns how long the timed part
/// took.
fn sample(most: usize, budget: Duration, mut run: impl FnMut(usize) -> Duration) -> Timing {
    let began = Instant::now();
    let mut times = Vec::new();
    for i in 0..most {
        times.push(run(i));
        if began.elapsed() > budget && times.len() >= 3 {
            break;
        }
    }
    times.sort();
    Timing {
        median: times[times.len() / 2],
        p95: times[(times.len() * 95 / 100).min(times.len() - 1)],
    }
}

fn timed<R>(f: impl FnOnce() -> R) -> Duration {
    let began = Instant::now();
    black_box(f());
    began.elapsed()
}

fn show(d: Duration) -> String {
    let ns = d.as_nanos() as f64;
    if ns < 1e3 {
        format!("{ns:.0} ns")
    } else if ns < 1e6 {
        format!("{:.1} µs", ns / 1e3)
    } else if ns < 1e9 {
        format!("{:.2} ms", ns / 1e6)
    } else {
        format!("{:.2} s", ns / 1e9)
    }
}

struct Row {
    name: &'static str,
    cells: Vec<Option<Timing>>,
}

struct Table {
    columns: Vec<String>,
    rows: Vec<Row>,
}

impl Table {
    fn put(&mut self, column: usize, name: &'static str, timing: Timing) {
        let width = self.columns.len();
        let row = match self.rows.iter_mut().find(|r| r.name == name) {
            Some(row) => row,
            None => {
                self.rows.push(Row {
                    name,
                    cells: vec![None; width],
                });
                self.rows.last_mut().expect("just pushed")
            }
        };
        row.cells[column] = Some(timing);
    }

    fn print(&self) {
        println!("\nMedian (95th percentile) of each call:\n");
        print!("{:<44}", "");
        for column in &self.columns {
            print!("{column:>28}");
        }
        println!();
        for row in &self.rows {
            print!("{:<44}", row.name);
            for cell in &row.cells {
                let text = cell.map_or("-".to_string(), |t| {
                    format!("{} ({})", show(t.median), show(t.p95))
                });
                print!("{text:>28}");
            }
            println!();
        }
    }
}

const BUDGET: Duration = Duration::from_secs(4);

/// Times every call on `engine`, which holds the history up to `end()`.
fn measure<E: Eng>(table: &mut Table, column: usize, engine: &E, facts: &Facts) {
    let acts = activities();
    let at = |i: usize| end().plus(i as i64 * 1000);

    // A device that just sits there: the clock moves, nothing arrives.
    let mut e = engine.clone();
    e.evaluate(facts, &now(end()));
    let t = sample(2000, BUDGET, |i| {
        let now = now(at(i + 1));
        timed(|| e.evaluate(facts, &now))
    });
    table.put(column, "evaluate, a second later", t);

    let t = sample(5000, BUDGET, |i| {
        let now = now(at(2000));
        let activity = &acts[i % acts.len()];
        timed(|| e.decide(facts, &now, activity))
    });
    table.put(column, "decide", t);

    let t = sample(500, BUDGET, |_| {
        let now = now(at(2000));
        timed(|| e.rules(facts, &now))
    });
    table.put(column, "rules", t);

    // A device in use: a minute of usage arrives, then the node evaluates
    // and asks about the app in front.
    let mut e = engine.clone();
    e.evaluate(facts, &now(end()));
    let mut applies = Vec::new();
    let mut evaluations = Vec::new();
    let mut decisions = Vec::new();
    let began = Instant::now();
    for i in 0..600usize {
        let time = end().plus((i as i64 + 1) * MIN);
        let activity = &acts[i % 5];
        let event = fresh_minute(i as u64, time, activity);
        let now = now(time);
        applies.push(timed(|| e.apply(&event)));
        evaluations.push(timed(|| e.evaluate(facts, &now)));
        decisions.push(timed(|| e.decide(facts, &now, activity)));
        if began.elapsed() > BUDGET * 3 && i >= 3 {
            break;
        }
    }
    for (name, mut times) in [
        ("apply, a new usage event", applies),
        ("evaluate, after a new usage event", evaluations),
        ("decide, after that evaluate", decisions),
    ] {
        times.sort();
        let timing = Timing {
            median: times[times.len() / 2],
            p95: times[(times.len() * 95 / 100).min(times.len() - 1)],
        };
        table.put(column, name, timing);
    }

    // The same, where the node asks before it evaluates.
    let mut e = engine.clone();
    e.evaluate(facts, &now(end()));
    let t = sample(300, BUDGET, |i| {
        let time = end().plus((i as i64 + 1) * MIN);
        let activity = &acts[i % 5];
        e.apply(&fresh_minute(i as u64, time, activity));
        let now = now(time);
        timed(|| e.decide(facts, &now, activity))
    });
    table.put(column, "decide, straight after a new usage event", t);

    // A tick while one app stays in front: the open foreground interval
    // grows, then the node evaluates and asks about it.
    let mut e = engine.clone();
    e.evaluate(facts, &now(end()));
    let activity = &acts[0];
    let mut revisions = Vec::new();
    let mut evaluations = Vec::new();
    let mut decisions = Vec::new();
    let began = Instant::now();
    for i in 0..600usize {
        let minutes = i as i64 + 1;
        let time = end().plus(minutes * MIN);
        let event = open_interval(end(), minutes, activity);
        let now = now(time);
        revisions.push(timed(|| e.revise(&event)));
        evaluations.push(timed(|| e.evaluate(facts, &now)));
        decisions.push(timed(|| e.decide(facts, &now, activity)));
        if began.elapsed() > BUDGET * 3 && i >= 3 {
            break;
        }
    }
    for (name, mut times) in [
        ("revise, the open foreground interval", revisions),
        ("evaluate, after that revise", evaluations),
        ("decide, after that evaluate (open interval)", decisions),
    ] {
        times.sort();
        let timing = Timing {
            median: times[times.len() / 2],
            p95: times[(times.len() * 95 / 100).min(times.len() - 1)],
        };
        table.put(column, name, timing);
    }

    let t = sample(20, BUDGET, |_| timed(|| engine.snapshot()));
    table.put(column, "snapshot", t);
    let snapshot = engine.snapshot();
    let t = sample(20, BUDGET, |_| timed(|| E::restore(&snapshot)));
    table.put(column, "restore", t);
    let t = sample(10, BUDGET, |_| {
        let mut restored = E::restore(&snapshot);
        let now = now(end());
        timed(|| restored.evaluate(facts, &now))
    });
    table.put(column, "first evaluate after a restore", t);
    let t = sample(10, BUDGET, |_| {
        let began = Instant::now();
        let mut restored = E::restore(&snapshot);
        black_box(restored.evaluate(facts, &now(end())));
        black_box(restored.decide(facts, &now(end()), &acts[0]));
        began.elapsed()
    });
    table.put(column, "restore, evaluate and decide", t);
}

/// Everything an engine can be asked at `time`.
fn answers<E: Eng>(
    engine: &mut E,
    facts: &Facts,
    time: TimeMs,
) -> (Evaluation, Vec<Decision>, Vec<RuleState>) {
    let now = now(time);
    let evaluation = engine.evaluate(facts, &now);
    let decisions = activities()
        .iter()
        .map(|a| engine.decide(facts, &now, a))
        .collect();
    (evaluation, decisions, engine.rules(facts, &now))
}

/// Panics unless `engine` answers as `reference` does from `end()` on.
///
/// The times asked about are the ones `engine` itself names as its next
/// change, and the millisecond before each, for two days or sixty times,
/// whichever comes first (the reference is slow). `next_change` is
/// not compared directly: for a rolling window of usage the reference wakes
/// at every interval that leaves the window, while the engine names the
/// instant the sum crosses the limit.
fn assert_agreement(reference: &Reference, engine: &Engine, facts: &Facts, what: &str) -> usize {
    let (mut a, mut b) = (reference.clone(), engine.clone());
    let mut both = |time: TimeMs| {
        let mut expected = answers(&mut a, facts, time);
        let mut got = answers(&mut b, facts, time);
        let next = got.0.next_change.take();
        expected.0.next_change = None;
        assert_eq!(got, expected, "{what} at {time:?}");
        next
    };
    let mut time = end();
    let mut asked = 0;
    while time <= end().plus(2 * DAY) && asked < 60 {
        asked += 1;
        let Some(next) = both(time) else {
            break;
        };
        assert!(next > time, "{what}: a next change that isn't later");
        if next.minus(1) > time {
            asked += 1;
            both(next.minus(1));
        }
        time = next;
    }
    asked
}

fn build<E: Eng>() -> (E, Duration, usize) {
    let mut engine = E::new();
    let mut spent = Duration::ZERO;
    let count = history(|event| {
        let began = Instant::now();
        engine.apply(&event);
        spent += began.elapsed();
    });
    (engine, spent, count)
}

/// Resident memory of this process in kilobytes.
fn resident_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

fn kept_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("mast-engine-bench-kept.txt")
}

/// Run in a child process, so that nothing else has touched the heap: builds
/// one engine the way `mode` says and prints the resident memory it added,
/// first holding the events alone and then after an evaluation, which builds
/// the index and the caches.
fn child(mode: &str) {
    fn report<E: Eng>(before: u64, keep: impl Fn(&Decoded) -> bool) {
        let mut engine = E::new();
        history(|event| {
            if keep(&event) {
                engine.apply(&event);
            }
        });
        let events = resident_kb().unwrap_or(0).saturating_sub(before);
        black_box(engine.evaluate(&facts(), &now(end())));
        let all = resident_kb().unwrap_or(0).saturating_sub(before);
        println!("{events} {all}");
        black_box(&engine);
    }
    let before = resident_kb().unwrap_or(0);
    match mode {
        "nothing" => {
            black_box(history(|event| {
                black_box(event);
            }));
            let added = resident_kb().unwrap_or(0).saturating_sub(before);
            println!("{added} {added}");
        }
        "reference" => report::<Reference>(before, |_| true),
        "engine" => report::<Engine>(before, |_| true),
        // Only the events a prune kept, as after a restart of a node that
        // deleted the rest.
        "pruned" => {
            let kept: std::collections::BTreeSet<String> = std::fs::read_to_string(kept_path())
                .expect("the list of kept events")
                .lines()
                .map(str::to_owned)
                .collect();
            let before = resident_kb().unwrap_or(0);
            report::<Engine>(before, |event| kept.contains(event.id.as_str()));
        }
        other => panic!("unknown mode {other}"),
    }
}

/// The memory a child process in `mode` reports: events alone, then all.
fn resident_in_child(mode: &str) -> Option<(u64, u64)> {
    let exe = std::env::current_exe().ok()?;
    let output = Command::new(exe)
        .env("MAST_BENCH_CHILD", mode)
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let mut numbers = text.split_whitespace().map(|n| n.parse().ok());
    Some((numbers.next()??, numbers.next()??))
}

fn mb(kb: u64) -> String {
    format!("{:.1} MB", kb as f64 / 1024.0)
}

fn main() {
    if let Ok(mode) = std::env::var("MAST_BENCH_CHILD") {
        child(&mode);
        return;
    }
    let facts = facts();
    let (reference, reference_build, count) = build::<Reference>();
    let (engine, engine_build, _) = build::<Engine>();
    println!("{count} events over {DAYS} days; 25 rules, 24 mappings");

    // The numbers only mean something if both engines say the same.
    let asked = assert_agreement(&reference, &engine, &facts, "the engines disagree");
    println!("the engines agree at {asked} times from the end on");
    let first = answers(&mut engine.clone(), &facts, end());
    println!(
        "at the end: {} blocks in force, {} contributions, {} of {} activities restricted",
        first.0.blocks.len(),
        first.0.contributions.len(),
        first.1.iter().filter(|d| !d.is_allowed()).count(),
        first.1.len(),
    );

    let mut pruned = engine.clone();
    let began = Instant::now();
    let report = pruned.prune(&facts, &now(end()), &Retention::default());
    let prune_time = began.elapsed();
    assert_eq!(report.kept, pruned.len());
    assert_agreement(&reference, &pruned, &facts, "pruning changed an answer");
    // What a daily prune costs once the backlog is gone.
    let mut next_day = pruned.clone();
    next_day.evaluate(&facts, &now(end().plus(DAY)));
    let began = Instant::now();
    let again = next_day.prune(&facts, &now(end().plus(DAY)), &Retention::default());
    let prune_again = began.elapsed();

    let mut table = Table {
        columns: vec![
            "before (reference)".into(),
            "after".into(),
            "after, pruned".into(),
        ],
        rows: Vec::new(),
    };
    let per_event = |total: Duration| Timing {
        median: total / count as u32,
        p95: total / count as u32,
    };
    table.put(
        0,
        "apply, while replaying the history",
        per_event(reference_build),
    );
    table.put(
        1,
        "apply, while replaying the history",
        per_event(engine_build),
    );
    measure(&mut table, 0, &reference, &facts);
    measure(&mut table, 1, &engine, &facts);
    measure(&mut table, 2, &pruned, &facts);
    table.print();

    println!("\nReplaying the whole history through apply:");
    println!("  reference {}", show(reference_build));
    println!("  engine    {}", show(engine_build));
    println!(
        "\nprune: {} for {} events; dropped {}, kept {}",
        show(prune_time),
        count,
        report.dropped.len(),
        report.kept
    );
    println!(
        "prune again a day later, with nothing new: {}; dropped {}, kept {}",
        show(prune_again),
        again.dropped.len(),
        again.kept
    );

    let full = serde_json::to_string(&engine.snapshot()).expect("a snapshot");
    let small = serde_json::to_string(&pruned.snapshot()).expect("a snapshot");
    println!(
        "snapshot as JSON: {:.1} MB whole, {:.2} MB pruned",
        full.len() as f64 / 1e6,
        small.len() as f64 / 1e6
    );
    for (name, text) in [("whole", &full), ("pruned", &small)] {
        let t = sample(10, BUDGET, |_| {
            let began = Instant::now();
            let value: serde_json::Value = serde_json::from_str(text).expect("JSON");
            let mut restored = <Engine as Eng>::restore(&value);
            black_box(restored.evaluate(&facts, &now(end())));
            black_box(restored.decide(&facts, &now(end()), &activities()[0]));
            began.elapsed()
        });
        println!(
            "{name} snapshot, from JSON text to a first evaluation and decision: {}",
            show(t.median)
        );
    }

    println!("\nResident memory added by one engine: holding the events, then after evaluating:");
    let dropped: std::collections::BTreeSet<&str> =
        report.dropped.iter().map(|id| id.as_str()).collect();
    let mut kept = String::new();
    history(|event| {
        if !dropped.contains(event.id.as_str()) {
            kept.push_str(event.id.as_str());
            kept.push('\n');
        }
    });
    if std::fs::write(kept_path(), kept).is_err() {
        println!("  could not write the list of kept events for the child process");
        return;
    }
    for (name, mode) in [
        ("generating the history alone", "nothing"),
        ("reference, whole history", "reference"),
        ("engine, whole history", "engine"),
        ("engine, only what a prune kept", "pruned"),
    ] {
        match resident_in_child(mode) {
            Some((events, all)) => println!("  {name:<32} {:>9} {:>9}", mb(events), mb(all)),
            None => println!("  {name:<32} unknown"),
        }
    }
    let _ = std::fs::remove_file(kept_path());
}
