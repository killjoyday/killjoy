//! Sums and counts over windows, and shared aggregates through contributions.

mod common;

use common::*;
use killjoy_engine::templates::{self, Basics};
use killjoy_engine::Activity;
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

fn window() -> TimeMs {
    at("2026-12-07T04:00:00Z")
}

/// 30 minutes of video a day, shared across devices.
fn limit(w: &mut World) -> Rule {
    let rule = block("limit", me(), video(), seconds_today_over(1800.0), DAY);
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &rule);
    rule
}

#[test]
fn contributions_from_my_other_devices_add_up() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 10, &youtube());
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        1500.0,
    );
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn a_contribution_for_another_window_is_ignored() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.contribution(
        &laptop(),
        at("2026-12-07T03:00:00Z"),
        &rule.id,
        window().minus(DAY),
        3000.0,
    );
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn only_the_latest_contribution_from_a_device_counts() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        1000.0,
    );
    w.contribution(
        &laptop(),
        at("2026-12-07T09:30:00Z"),
        &rule.id,
        window(),
        1500.0,
    );
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn contributions_from_other_people_and_other_rules_are_ignored() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.contribution(
        &partner_phone(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        3000.0,
    );
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rid("other"),
        window(),
        3000.0,
    );
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn local_scope_uses_only_this_device() {
    let mut w = World::new();
    let rule = block(
        "local",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::Over,
            value: 1800.0,
            target: None,
        }),
        DAY,
    );
    w.rule(&phone(), Some(window()), &rule);
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        3000.0,
    );
    w.usage(&laptop(), at("2026-12-07T08:00:00Z"), 45, &youtube());
    assert!(!w.blocked(t(), &youtube()));
    assert!(w.eval(t()).contributions.is_empty());
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 31, &youtube());
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn this_device_publishes_its_own_value() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 10, &youtube());
    w.usage(&phone(), at("2026-12-07T08:30:00Z"), 10, &dialer());
    w.usage(&laptop(), at("2026-12-07T08:00:00Z"), 10, &youtube());
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        600.0,
    );
    let contributions = w.eval(t()).contributions;
    assert_eq!(
        contributions,
        vec![Contribution {
            rule: rule.id,
            aggregate: 0,
            window_start: window(),
            value: 600.0,
        }]
    );
}

#[test]
fn usage_across_the_day_reset_is_split() {
    let mut w = World::new();
    limit(&mut w);
    // 03:40 to 04:20: only the 20 minutes after 04:00 count today.
    w.usage(&phone(), at("2026-12-07T03:40:00Z"), 40, &youtube());
    assert!(!w.blocked(t(), &youtube()));
    w.usage(&phone(), at("2026-12-07T09:00:00Z"), 15, &youtube());
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn the_day_window_resets_and_says_when() {
    let mut w = World::new();
    limit(&mut w);
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 40, &youtube());
    let evaluation = w.eval(t());
    assert_eq!(evaluation.blocks.len(), 1);
    assert_eq!(evaluation.next_change, Some(at("2026-12-08T04:00:00Z")));
    assert!(!w.blocked(at("2026-12-08T04:00:00Z"), &youtube()));
}

#[test]
fn events_sources_filter_by_sender_and_data() {
    let mut w = World::new();
    let mut matching = std::collections::BTreeMap::new();
    matching.insert("subject".to_string(), "maths".to_string());
    let homework = block(
        "homework",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::Events {
                kind: "app.school/due".into(),
                from: Some(focus_app()),
                from_person: None,
                field: None,
                matching,
            },
            window: Window::Day,
            scope: Scope::Shared,
            cmp: Cmp::AtLeast,
            value: 1.0,
            target: None,
        }),
        0,
    );
    w.rule(&phone(), Some(window()), &homework);
    w.app_event(
        &agent(),
        at("2026-12-07T08:00:00Z"),
        "app.school/due",
        serde_json::json!({ "subject": "maths" }),
    );
    w.app_event(
        &focus_app(),
        at("2026-12-07T08:00:00Z"),
        "app.school/due",
        serde_json::json!({ "subject": "art" }),
    );
    assert!(!w.blocked(t(), &youtube()));
    w.app_event(
        &focus_app(),
        at("2026-12-07T09:00:00Z"),
        "app.school/due",
        serde_json::json!({ "subject": "maths" }),
    );
    assert!(w.blocked(t(), &youtube()));
    // Not counted in contributions: every device sees the same events.
    assert!(w.eval(t()).contributions.is_empty());
}

#[test]
fn break_the_loop_counts_opens_in_a_rolling_window() {
    let mut w = World::new();
    let rule = templates::break_the_loop(
        Basics {
            id: rid("loop"),
            person: me(),
            time: RuleTime::default(),
            retire: RetireTerms::default(),
        },
        Target::Any(vec![Matcher::App("com.instagram.android".into())]),
        3,
        10 * MIN as u64,
        vec![Action::Wait { seconds: 60 }],
    );
    w.rule(&phone(), Some(t().minus(DAY)), &rule);
    let instagram = app("com.instagram.android");
    w.open(&phone(), t(), "com.instagram.android");
    w.open(&phone(), t().plus(3 * MIN), "com.instagram.android");
    // Opens on another device don't count: the window is local.
    w.open(&laptop(), t().plus(4 * MIN), "com.instagram.android");
    assert!(!w.blocked(t().plus(5 * MIN), &instagram));
    w.open(&phone(), t().plus(6 * MIN), "com.instagram.android");
    let evaluation = w.eval(t().plus(6 * MIN));
    assert_eq!(evaluation.blocks.len(), 1);
    // The first open drops out of the window just after 10:10.
    assert_eq!(evaluation.next_change, Some(t().plus(10 * MIN + 1)));
    assert!(w.blocked(t().plus(10 * MIN), &instagram));
    assert!(!w.blocked(t().plus(10 * MIN + 1), &instagram));
}

/// A browser showing `domain` (and `section` of `service`), as the tracker
/// labels it.
fn site(domain: Option<&str>, service: Option<&str>, section: Option<&str>) -> Activity {
    Activity {
        app: Some("firefox".into()),
        domain: domain.map(Into::into),
        service: service.map(Into::into),
        category: service.map(|_| "video".into()),
        section: section.map(Into::into),
        ..Activity::default()
    }
}

/// A limit of `opens` opens a day on `target`, and how many this device has
/// counted at `time`.
fn opens_counted(w: &mut World, name: &str, target: Target, time: TimeMs) -> f64 {
    let rule = block(
        name,
        me(),
        target,
        Condition::Aggregate(Aggregate {
            source: Source::TargetOpens,
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 100.0,
            target: None,
        }),
        0,
    );
    w.rule(&phone(), Some(t().minus(DAY)), &rule);
    let explained = w
        .engine
        .explain(&w.facts.clone(), &w.now(time), &rule.id)
        .expect("the rule is held");
    explained.aggregates[0].own
}

/// An open counts for a target when the front moves into it: what was
/// opened matches and what was in front before doesn't. Sites and sections
/// count as apps always have; moving within one doesn't.
#[test]
fn opens_of_sites_and_sections_count_when_they_come_to_the_front() {
    let mut w = World::new();
    let firefox = site(None, None, None);
    let reddit = site(Some("reddit.com"), None, None);
    let youtube = site(Some("youtube.com"), Some("youtube"), None);
    let shorts = site(Some("youtube.com"), Some("youtube"), Some("shorts"));
    // The browser comes up with no site, then Reddit, YouTube, its Shorts,
    // back to Reddit, a blank tab and Reddit again.
    w.open_from(&phone(), t(), &firefox, None);
    w.open_from(&phone(), t().plus(MIN), &reddit, Some(&firefox));
    w.open_from(&phone(), t().plus(2 * MIN), &youtube, Some(&reddit));
    w.open_from(&phone(), t().plus(3 * MIN), &shorts, Some(&youtube));
    w.open_from(&phone(), t().plus(4 * MIN), &reddit, Some(&shorts));
    w.open_from(&phone(), t().plus(5 * MIN), &firefox, Some(&reddit));
    w.open_from(&phone(), t().plus(6 * MIN), &reddit, Some(&firefox));
    // An open recorded before opens said where they came from counts for
    // everything it names.
    w.open_from(&phone(), t().plus(7 * MIN), &reddit, None);
    let at = t().plus(8 * MIN);

    let domain = Target::Any(vec![Matcher::Domain("reddit.com".into())]);
    assert_eq!(opens_counted(&mut w, "reddit", domain, at), 4.0);
    let section = Target::Any(vec![Matcher::Section {
        service: "youtube".into(),
        section: "shorts".into(),
    }]);
    assert_eq!(opens_counted(&mut w, "shorts", section, at), 1.0);
    // Home to Shorts is not an open of YouTube.
    let service = Target::Any(vec![Matcher::Service("youtube".into())]);
    assert_eq!(opens_counted(&mut w, "youtube", service, at), 1.0);
    // Moving between sites is not an open of the browser.
    let browser = Target::Any(vec![Matcher::App("firefox".into())]);
    assert_eq!(opens_counted(&mut w, "firefox", browser, at), 2.0);
}

/// "Open Reddit at most three times a day" blocks Reddit at the third open,
/// on the engine and its reference alike (the property tests compare them
/// over generated histories).
#[test]
fn a_limit_on_opens_of_a_site_blocks_it() {
    let mut w = World::new();
    let reddit = site(Some("reddit.com"), None, None);
    let elsewhere = site(Some("example.org"), None, None);
    let rule = block(
        "reddit",
        me(),
        Target::Any(vec![Matcher::Domain("reddit.com".into())]),
        Condition::Aggregate(Aggregate {
            source: Source::TargetOpens,
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 3.0,
            target: None,
        }),
        0,
    );
    w.rule(&phone(), Some(t().minus(DAY)), &rule);
    for (i, minute) in [0, 10, 20].into_iter().enumerate() {
        assert!(!w.blocked(t().plus(minute * MIN), &reddit), "open {i}");
        w.open_from(&phone(), t().plus(minute * MIN), &reddit, Some(&elsewhere));
        w.open_from(
            &phone(),
            t().plus(minute * MIN + 30_000),
            &elsewhere,
            Some(&reddit),
        );
    }
    assert!(w.blocked(t().plus(21 * MIN), &reddit));
    assert!(!w.blocked(t().plus(21 * MIN), &elsewhere));
}

#[test]
fn items_scrolled_are_summed() {
    let mut w = World::new();
    let shorts = Target::Any(vec![Matcher::Section {
        service: "youtube".into(),
        section: "shorts".into(),
    }]);
    let rule = block(
        "reels",
        me(),
        shorts,
        Condition::Aggregate(Aggregate {
            source: Source::TargetItems,
            window: Window::Session,
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 15.0,
            target: None,
        }),
        0,
    );
    w.rule(&phone(), Some(window()), &rule);
    let scrolled = |w: &mut World, start: TimeMs, items: u32| {
        let usage = Usage {
            seconds: 60,
            app: Some("com.google.android.youtube".into()),
            service: Some("youtube".into()),
            section: Some("shorts".into()),
            items: Some(items),
            ..Usage::default()
        };
        let event = w.event(
            &phone(),
            &detail(&phone()),
            Some(start.plus(MIN)),
            start,
            CoreEvent::Usage(usage),
        );
        w.push(event);
    };
    let unlock = |w: &mut World, time: TimeMs| {
        let session = Session::unlock();
        let event = w.event(
            &phone(),
            &detail(&phone()),
            Some(time),
            time,
            CoreEvent::Session(session),
        );
        w.push(event);
    };
    let shorts_now = killjoy_engine::Activity {
        section: Some("shorts".into()),
        ..youtube()
    };
    unlock(&mut w, t());
    scrolled(&mut w, t(), 10);
    assert!(!w.blocked(t().plus(2 * MIN), &shorts_now));
    scrolled(&mut w, t().plus(2 * MIN), 5);
    assert!(w.blocked(t().plus(4 * MIN), &shorts_now));
    assert!(
        !w.blocked(t().plus(4 * MIN), &youtube()),
        "only the section"
    );
    // A new session starts the count again.
    unlock(&mut w, t().plus(30 * MIN));
    assert!(!w.blocked(t().plus(31 * MIN), &shorts_now));
}

#[test]
fn a_weekly_limit_runs_monday_to_monday() {
    let mut w = World::new();
    let weekly = block(
        "weekly",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            window: Window::Week,
            scope: Scope::Shared,
            cmp: Cmp::Over,
            value: 2.0 * 3600.0,
            target: None,
        }),
        0,
    );
    w.rule(&phone(), Some(at("2026-11-01T00:00:00Z")), &weekly);
    // Sunday 6 December belongs to the week that started on Monday 30 November.
    w.usage(&phone(), at("2026-12-01T10:00:00Z"), 70, &youtube());
    w.usage(&phone(), at("2026-12-06T10:00:00Z"), 60, &youtube());
    assert!(w.blocked(at("2026-12-07T03:00:00Z"), &youtube()));
    assert!(!w.blocked(at("2026-12-07T04:00:00Z"), &youtube()));
}

/// Third review, finding 1: an open counts when it moves the front into the
/// target from outside it, so adding the place opens came from to the
/// target makes them stop counting. That is the looser side of a mapping
/// here, and it must wait out the block's terms as an allow does, not
/// count at once as an add to the target itself does.
#[test]
fn mapping_where_opens_came_from_into_the_target_waits_like_an_allow() {
    let mut w = World::new();
    let youtube = site(Some("youtube.com"), Some("youtube"), None);
    let elsewhere = site(Some("example.org"), None, None);
    let rule = block(
        "yt",
        me(),
        Target::Any(vec![Matcher::Service("youtube".into())]),
        Condition::Aggregate(Aggregate {
            source: Source::TargetOpens,
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 3.0,
            target: None,
        }),
        DAY,
    );
    w.rule(&phone(), Some(t().minus(DAY)), &rule);
    for minute in [0, 10, 20] {
        w.open_from(&phone(), t().plus(minute * MIN), &youtube, Some(&elsewhere));
        w.open_from(
            &phone(),
            t().plus(minute * MIN + 30_000),
            &elsewhere,
            Some(&youtube),
        );
    }
    assert!(w.blocked(t().plus(21 * MIN), &youtube));
    w.mapping(
        &phone(),
        Some(t().plus(22 * MIN)),
        MappingOp::Add,
        Matcher::Domain("example.org".into()),
        Label::Service("youtube".into()),
    );
    assert!(
        w.blocked(t().plus(23 * MIN), &youtube),
        "the opens already counted stay counted until the block's delay has passed"
    );
}
