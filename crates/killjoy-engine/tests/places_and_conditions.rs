mod common;

use common::*;
use killjoy_engine::reference::Engine as Reference;
use killjoy_engine::{Activity, Engine};
use killjoy_model::*;

const OFFICE_LAT: f64 = -33.8688;
const OFFICE_LON: f64 = 151.2093;
const CAMPUS_B_LAT: f64 = -33.8750;
const CAMPUS_B_LON: f64 = 151.2150;
const HOME_LAT: f64 = -33.9000;
const HOME_LON: f64 = 151.1800;

fn t0() -> TimeMs {
    at("2026-12-07T09:00:00Z")
}

fn add_place(
    w: &mut World,
    sender: &ClientId,
    received: Option<TimeMs>,
    op: MappingOp,
    name: &str,
    zone: PlaceZone,
) -> EventId {
    let ev = w.event(
        sender,
        &rules_stream(),
        received,
        received.unwrap_or_else(t0),
        CoreEvent::Place(Place {
            op,
            name: name.into(),
            zone,
        }),
    );
    let id = ev.id.clone();
    w.push(ev);
    id
}

fn send_location(
    w: &mut World,
    device: &ClientId,
    received: Option<TimeMs>,
    time: TimeMs,
    loc: Location,
) -> EventId {
    let ev = w.event(
        device,
        &state_stream(),
        received,
        time,
        CoreEvent::Location(loc),
    );
    let id = ev.id.clone();
    w.push(ev);
    id
}

fn send_network(w: &mut World, device: &ClientId, time: TimeMs, ssid: &str) -> EventId {
    let ev = w.event(
        device,
        &detail(device),
        Some(time),
        time,
        CoreEvent::Context(Context {
            key: "network".into(),
            value: ssid.into(),
        }),
    );
    let id = ev.id.clone();
    w.push(ev);
    id
}

fn v4_block(name: &str, when: Condition, delay_ms: i64) -> Rule {
    let mut r = block(name, me(), video(), when, delay_ms);
    r.min_version = r.required_version();
    r
}

fn assert_both_agree(w: &mut World, at_time: TimeMs, act: &Activity) -> bool {
    let now = w.now(at_time);
    let fast_ev = w.engine.evaluate(&w.facts, &now);
    let fast_dec = w.engine.decide(&w.facts, &now, act);

    let mut reference = Reference::new();
    for ev in &w.log {
        reference.apply(ev);
    }
    let ref_ev = reference.evaluate(&w.facts, &now);
    let ref_dec = reference.decide(&w.facts, &now, act);

    assert_eq!(
        fast_ev.blocks, ref_ev.blocks,
        "blocks diverged at {at_time:?}"
    );
    assert_eq!(
        fast_ev.next_change, ref_ev.next_change,
        "next_change diverged at {at_time:?}"
    );
    assert_eq!(fast_dec, ref_dec, "decision diverged at {at_time:?}");
    !fast_dec.restrictions.is_empty()
}

#[test]
fn device_condition_matches_client_and_platform_and_fails_closed_when_unknown() {
    let mut w = World::new();
    let now = t0();

    // Rule matching only this phone by ClientId.
    let on_phone = v4_block(
        "phoneonly",
        Condition::Device(DeviceMatch::Client(phone())),
        0,
    );
    w.rule(&phone(), Some(now), &on_phone);
    assert!(assert_both_agree(&mut w, now, &youtube()));

    // Rule matching only laptop does not block on phone.
    let mut w2 = World::new();
    let on_laptop = v4_block(
        "laptoponly",
        Condition::Device(DeviceMatch::Client(laptop())),
        0,
    );
    w2.rule(&phone(), Some(now), &on_laptop);
    assert!(!assert_both_agree(&mut w2, now, &youtube()));

    // Platform condition: fails closed when platform is unknown.
    let mut w3 = World::new();
    let on_android = v4_block(
        "androidonly",
        Condition::Device(DeviceMatch::Platform("android".into())),
        0,
    );
    w3.rule(&phone(), Some(now), &on_android);
    assert!(
        assert_both_agree(&mut w3, now, &youtube()),
        "unknown platform must fail closed"
    );

    // Once Facts.this_platform says linux, android-only stops blocking.
    w3.facts.this_platform = Some("linux".into());
    assert!(!assert_both_agree(&mut w3, now, &youtube()));

    // Without Facts.this_platform, heartbeat platform is used.
    w3.facts.this_platform = None;
    let hb = w3.event(
        &phone(),
        &state_stream(),
        Some(now),
        now,
        CoreEvent::Heartbeat(Heartbeat {
            version: MODEL_VERSION,
            clock: now,
            platform: "linux".into(),
            rules: None,
            wants_keys: Vec::new(),
        }),
    );
    w3.push(hb);
    assert!(!assert_both_agree(&mut w3, now, &youtube()));
}

#[test]
fn place_multiple_circles_and_wifi_fail_closed_and_expire() {
    let mut w = World::new();
    let now = t0();

    // Define "Office" with TWO circles (Campus A & Campus B) plus CorpWiFi.
    add_place(
        &mut w,
        &phone(),
        Some(now.minus(HOUR)),
        MappingOp::Add,
        "Office",
        PlaceZone::Circle {
            lat: OFFICE_LAT,
            lon: OFFICE_LON,
            radius_m: 150.0,
        },
    );
    add_place(
        &mut w,
        &phone(),
        Some(now.minus(HOUR)),
        MappingOp::Add,
        "Office",
        PlaceZone::Circle {
            lat: CAMPUS_B_LAT,
            lon: CAMPUS_B_LON,
            radius_m: 100.0,
        },
    );
    add_place(
        &mut w,
        &phone(),
        Some(now.minus(HOUR)),
        MappingOp::Add,
        "Office",
        PlaceZone::Wifi {
            ssid: "CorpWiFi".into(),
        },
    );

    let rule = v4_block(
        "officeblock",
        Condition::Place(PlaceCondition {
            name: "Office".into(),
            scope: Scope::Local,
            max_age_ms: Some((10 * MIN) as u64),
        }),
        DAY,
    );
    w.rule(&phone(), Some(now.minus(30 * MIN)), &rule);

    // Neither location nor network reported -> fails closed (blocked).
    assert!(assert_both_agree(&mut w, now, &youtube()));

    // At home with both GPS and HomeWiFi -> not blocked.
    send_network(&mut w, &phone(), now, "HomeWiFi");
    send_location(
        &mut w,
        &phone(),
        Some(now),
        now,
        Location::fix(HOME_LAT, HOME_LON, Some(10.0)),
    );
    assert!(!assert_both_agree(&mut w, now, &youtube()));

    // Walk into Campus B circle -> blocked.
    send_location(
        &mut w,
        &phone(),
        Some(now.plus(MIN)),
        now.plus(MIN),
        Location::fix(CAMPUS_B_LAT, CAMPUS_B_LON, Some(10.0)),
    );
    assert!(assert_both_agree(&mut w, now.plus(MIN), &youtube()));

    // Back at Home GPS, but connected to CorpWiFi -> blocked.
    send_location(
        &mut w,
        &phone(),
        Some(now.plus(2 * MIN)),
        now.plus(2 * MIN),
        Location::fix(HOME_LAT, HOME_LON, Some(10.0)),
    );
    send_network(&mut w, &phone(), now.plus(2 * MIN), "CorpWiFi");
    assert!(assert_both_agree(&mut w, now.plus(2 * MIN), &youtube()));

    // Off CorpWiFi, still at Home GPS -> unblocked.
    send_network(&mut w, &phone(), now.plus(3 * MIN), "HomeWiFi");
    assert!(!assert_both_agree(&mut w, now.plus(3 * MIN), &youtube()));

    // GPS goes stale (> 10 minutes after the fix at now + 2m) -> fails closed!
    assert!(assert_both_agree(
        &mut w,
        now.plus(12 * MIN + 1),
        &youtube()
    ));

    // Fresh unavailable fix -> fails closed!
    send_location(
        &mut w,
        &phone(),
        Some(now.plus(13 * MIN)),
        now.plus(13 * MIN),
        Location::unavailable(),
    );
    assert!(assert_both_agree(&mut w, now.plus(13 * MIN), &youtube()));
}

#[test]
fn place_edits_obey_retirement_delay_in_both_polarities_and_allows() {
    let mut w = World::new();
    let now = t0();

    let office_circle = PlaceZone::Circle {
        lat: OFFICE_LAT,
        lon: OFFICE_LON,
        radius_m: 150.0,
    };
    let home_circle = PlaceZone::Circle {
        lat: HOME_LAT,
        lon: HOME_LON,
        radius_m: 150.0,
    };
    add_place(
        &mut w,
        &phone(),
        Some(now.minus(2 * HOUR)),
        MappingOp::Add,
        "Office",
        office_circle.clone(),
    );
    add_place(
        &mut w,
        &phone(),
        Some(now.minus(2 * HOUR)),
        MappingOp::Add,
        "Home",
        home_circle.clone(),
    );

    // Block 1: block while at Office (24h retirement delay).
    let at_office = v4_block(
        "atoffice",
        Condition::Place(PlaceCondition::local("Office")),
        DAY,
    );
    w.rule(&phone(), Some(now.minus(HOUR)), &at_office);

    send_location(
        &mut w,
        &phone(),
        Some(now),
        now,
        Location::fix(OFFICE_LAT, OFFICE_LON, Some(10.0)),
    );
    assert!(assert_both_agree(&mut w, now, &youtube()));

    // Try to bypass by removing Office's circle: must wait 24h!
    add_place(
        &mut w,
        &phone(),
        Some(now.plus(MIN)),
        MappingOp::Remove,
        "Office",
        office_circle,
    );
    assert!(
        assert_both_agree(&mut w, now.plus(2 * MIN), &youtube()),
        "removing a zone from a blocked place must not lift immediately"
    );

    // After 24h delay passes (with fresh fix at Office), block lifts!
    let after_delay = now.plus(DAY + 2 * MIN);
    send_location(
        &mut w,
        &phone(),
        Some(after_delay),
        after_delay,
        Location::fix(OFFICE_LAT, OFFICE_LON, Some(10.0)),
    );
    assert!(!assert_both_agree(&mut w, after_delay, &youtube()));

    // Inverted polarity: "block unless at Home" (Not(Place("Home"))), 24h delay.
    let mut w2 = World::new();
    add_place(
        &mut w2,
        &phone(),
        Some(now.minus(2 * HOUR)),
        MappingOp::Add,
        "Home",
        home_circle.clone(),
    );
    let away_from_home = v4_block(
        "awayfromhome",
        Condition::Not(Box::new(Condition::Place(PlaceCondition::local("Home")))),
        DAY,
    );
    w2.rule(&phone(), Some(now.minus(HOUR)), &away_from_home);

    // At Office -> blocked.
    send_location(
        &mut w2,
        &phone(),
        Some(now),
        now,
        Location::fix(OFFICE_LAT, OFFICE_LON, Some(10.0)),
    );
    assert!(assert_both_agree(&mut w2, now, &youtube()));

    // Try to bypass by adding Office to "Home": loosening -> waits 24h!
    add_place(
        &mut w2,
        &phone(),
        Some(now.plus(MIN)),
        MappingOp::Add,
        "Home",
        PlaceZone::Circle {
            lat: OFFICE_LAT,
            lon: OFFICE_LON,
            radius_m: 150.0,
        },
    );
    assert!(
        assert_both_agree(&mut w2, now.plus(2 * MIN), &youtube()),
        "adding a zone to Not(Place) must wait out retirement delay"
    );

    // Removing Home's original circle is stricter -> instant!
    send_location(
        &mut w2,
        &phone(),
        Some(now.plus(3 * MIN)),
        now.plus(3 * MIN),
        Location::fix(HOME_LAT, HOME_LON, Some(10.0)),
    );
    assert!(!assert_both_agree(&mut w2, now.plus(3 * MIN), &youtube()));
    add_place(
        &mut w2,
        &phone(),
        Some(now.plus(4 * MIN)),
        MappingOp::Remove,
        "Home",
        home_circle,
    );
    assert!(
        assert_both_agree(&mut w2, now.plus(5 * MIN), &youtube()),
        "removing a zone from Not(Place) is stricter and instant"
    );

    // Standing Allow with Place("Home") against a new 24h Block:
    // adding Office to "Home" must wait out the Block's 24h delay!
    let mut w3 = World::new();
    add_place(
        &mut w3,
        &phone(),
        Some(now.minus(3 * HOUR)),
        MappingOp::Add,
        "Home",
        PlaceZone::Circle {
            lat: HOME_LAT,
            lon: HOME_LON,
            radius_m: 150.0,
        },
    );
    let mut allow_at_home = allow("allowhome", me(), video());
    allow_at_home.when = Condition::Place(PlaceCondition::local("Home"));
    allow_at_home.min_version = allow_at_home.required_version();
    w3.rule(&phone(), Some(now.minus(2 * HOUR)), &allow_at_home);
    let always_block = block("blockvideo", me(), video(), Condition::Always, DAY);
    w3.rule(&phone(), Some(now.minus(HOUR)), &always_block);

    // At Home: standing Allow wins immediately.
    send_location(
        &mut w3,
        &phone(),
        Some(now),
        now,
        Location::fix(HOME_LAT, HOME_LON, Some(10.0)),
    );
    assert!(!assert_both_agree(&mut w3, now, &youtube()));

    // At Office: blocked. Adding Office to Home must wait 24h before Allow beats Block!
    send_location(
        &mut w3,
        &phone(),
        Some(now.plus(MIN)),
        now.plus(MIN),
        Location::fix(OFFICE_LAT, OFFICE_LON, Some(10.0)),
    );
    assert!(assert_both_agree(&mut w3, now.plus(MIN), &youtube()));
    add_place(
        &mut w3,
        &phone(),
        Some(now.plus(2 * MIN)),
        MappingOp::Add,
        "Home",
        PlaceZone::Circle {
            lat: OFFICE_LAT,
            lon: OFFICE_LON,
            radius_m: 150.0,
        },
    );
    assert!(
        assert_both_agree(&mut w3, now.plus(3 * MIN), &youtube()),
        "expanding an Allow's place must wait out the Block's delay"
    );
}

#[test]
fn shared_place_uses_other_own_device_location_and_ignores_other_people() {
    let mut w = World::new();
    let now = t0();
    // Simulate evaluating on laptop (which has no GPS), while phone sends location.
    w.facts.this_device = laptop();

    add_place(
        &mut w,
        &phone(),
        Some(now.minus(HOUR)),
        MappingOp::Add,
        "Office",
        PlaceZone::Circle {
            lat: OFFICE_LAT,
            lon: OFFICE_LON,
            radius_m: 150.0,
        },
    );
    let rule = v4_block(
        "officeshared",
        Condition::Place(PlaceCondition::shared("Office")),
        0,
    );
    w.rule(&phone(), Some(now.minus(30 * MIN)), &rule);

    // Partner's phone is at Home, but belongs to partner(), not me() -> still unknown -> blocked!
    send_location(
        &mut w,
        &partner_phone(),
        Some(now),
        now,
        Location::fix(HOME_LAT, HOME_LON, Some(10.0)),
    );
    assert!(assert_both_agree(&mut w, now, &youtube()));

    // My phone reports Home -> laptop sees fresh fix -> unblocked!
    send_location(
        &mut w,
        &phone(),
        Some(now.plus(MIN)),
        now.plus(MIN),
        Location::fix(HOME_LAT, HOME_LON, Some(10.0)),
    );
    assert!(!assert_both_agree(&mut w, now.plus(MIN), &youtube()));

    // My phone reports Office -> laptop blocks!
    send_location(
        &mut w,
        &phone(),
        Some(now.plus(2 * MIN)),
        now.plus(2 * MIN),
        Location::fix(OFFICE_LAT, OFFICE_LON, Some(10.0)),
    );
    assert!(assert_both_agree(&mut w, now.plus(2 * MIN), &youtube()));

    // Pruning keeps core/place and latest core/location intact.
    let mut pruned_engine = Engine::new();
    for ev in &w.log {
        pruned_engine.apply(ev);
    }
    let _ = pruned_engine.prune(&w.facts, &w.now(now.plus(2 * MIN)), &Default::default());
    let dec = pruned_engine.decide(&w.facts, &w.now(now.plus(2 * MIN)), &youtube());
    assert!(!dec.restrictions.is_empty());
}

#[test]
fn strict_context_fails_closed_and_respects_max_age_and_polarity() {
    let mut w = World::new();
    let now = t0();

    // Block when focus_mode == "dnd" (strict + 5 min freshness).
    let mut ctx = ContextIs::strict("focus_mode", "dnd");
    ctx.max_age_ms = Some((5 * MIN) as u64);
    let rule = v4_block("dndstrict", Condition::Context(ctx), 0);
    w.rule(&phone(), Some(now.minus(HOUR)), &rule);

    // Never reported -> strict fails closed -> blocked!
    assert!(assert_both_agree(&mut w, now, &youtube()));

    // Reported "off" -> unblocked!
    let ev = w.event(
        &phone(),
        &detail(&phone()),
        Some(now),
        now,
        CoreEvent::Context(Context {
            key: "focus_mode".into(),
            value: "off".into(),
        }),
    );
    w.push(ev);
    assert!(!assert_both_agree(&mut w, now, &youtube()));

    // After 5m + 1ms -> stale -> strict fails closed -> blocked!
    assert!(assert_both_agree(&mut w, now.plus(5 * MIN + 1), &youtube()));
}
