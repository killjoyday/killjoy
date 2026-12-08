//! Giving up a revoked device's missing rules (`docs/protocol.md`, "Giving
//! up a revoked device's missing rules"; `docs/security.md`, second review,
//! question A). Whether this device holds the prefix a release names is the
//! caller's to work out, so these tests set it directly; everything else
//! about a release the engine judges from its event and the facts.

mod common;

use common::*;
use killjoy_engine::{missing_rule_id, RuleState};
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

const WEEK: i64 = RELEASE_DELAY_MS;

/// This phone is missing rules from my laptop, which was revoked at `t`.
fn lost_laptop() -> World {
    let mut w = World::new();
    w.facts.rules_missing.insert(laptop());
    w.revoke(&laptop(), t());
    w
}

fn missing_state(w: &World, time: TimeMs) -> RuleState {
    let id = missing_rule_id(&laptop());
    w.engine
        .rules(&w.facts, &w.now(time))
        .into_iter()
        .find(|r| r.rule.id == id)
        .unwrap()
}

#[test]
fn a_release_lifts_the_block_seven_days_after_the_relay_received_it() {
    let mut w = lost_laptop();
    let sent = t().plus(HOUR);
    w.release(&phone(), Some(sent), &laptop(), true);
    let effect = sent.plus(WEEK);

    assert!(w.blocked(effect.plus(-1), &youtube()));
    // Devices show when the rules will be given up.
    let state = missing_state(&w, sent);
    assert!(state.in_force);
    assert_eq!(state.retiring_at, Some(effect));
    // Nothing else holds it, so the engine wakes up then.
    assert_eq!(w.eval(sent).next_change, Some(effect));

    assert!(!w.blocked(effect, &youtube()));
    assert!(w.active(effect).is_empty());
    assert!(missing_state(&w, effect).retired);
}

#[test]
fn the_wait_is_the_one_the_facts_give() {
    let mut w = lost_laptop();
    w.facts.release_delay_ms = MIN;
    w.release(&phone(), Some(t()), &laptop(), true);
    assert!(w.blocked(t().plus(MIN - 1), &youtube()));
    assert!(!w.blocked(t().plus(MIN), &youtube()));
}

#[test]
fn a_release_counts_only_on_a_device_that_holds_its_prefix() {
    let mut w = lost_laptop();
    w.release(&phone(), Some(t()), &laptop(), false);
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));
    assert_eq!(missing_state(&w, t()).retiring_at, None);
}

#[test]
fn a_release_counts_only_for_a_device_revoked_by_the_time_the_relay_received_it() {
    // Not revoked at all.
    let mut w = World::new();
    w.facts.rules_missing.insert(laptop());
    w.release(&phone(), Some(t()), &laptop(), true);
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));

    // Revoked only after the release: still nothing. A revoked device can
    // send nothing more, so its log is fixed; before that it isn't.
    let mut w = World::new();
    w.facts.rules_missing.insert(laptop());
    w.release(&phone(), Some(t()), &laptop(), true);
    w.revoke(&laptop(), t().plus(1));
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));

    // Revoked in the same millisecond counts.
    let mut w = World::new();
    w.facts.rules_missing.insert(laptop());
    w.revoke(&laptop(), t());
    w.release(&phone(), Some(t()), &laptop(), true);
    assert!(!w.blocked(t().plus(WEEK), &youtube()));
}

#[test]
fn only_a_device_with_a_grant_can_release() {
    // An agent of mine, or the focus app: never.
    for sender in [agent(), focus_app()] {
        let mut w = lost_laptop();
        w.release(&sender, Some(t()), &laptop(), true);
        assert!(w.blocked(t().plus(2 * WEEK), &youtube()), "{sender}");
    }
    // A device after its own revocation, even a root's.
    let mut w = lost_laptop();
    w.facts.clients.get_mut(&partner_phone()).unwrap().root = true;
    w.facts.rules_missing.insert(partner_phone());
    w.revoke(&partner_phone(), t());
    w.release(&partner_phone(), Some(t().plus(1)), &laptop(), true);
    w.facts.rules_missing.remove(&partner_phone());
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));
}

#[test]
fn a_release_never_counts_unsent() {
    let mut w = lost_laptop();
    w.release(&phone(), None, &laptop(), true);
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));
}

#[test]
fn a_release_must_be_in_the_rules_stream_and_name_a_device() {
    let mut w = lost_laptop();
    let id = w.send(
        &phone(),
        &state_stream(),
        Some(t()),
        CoreEvent::Release(Release {
            client: laptop(),
            rules: RulesLog {
                count: 0,
                hash: String::new(),
            },
        }),
    );
    w.facts.releases_held.insert(id);
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));

    // A revoked agent isn't a device: there is nothing to release.
    let mut w = lost_laptop();
    w.revoke(&agent(), t());
    w.release(&phone(), Some(t()), &agent(), true);
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));
}

/// Who signs decides which devices a release covers: the released device's
/// person or a root for every device, anyone else for their own.
#[test]
fn another_person_releases_only_for_their_own_devices() {
    // The partner releases my laptop: not on my phone.
    let mut w = lost_laptop();
    w.release(&partner_phone(), Some(t()), &laptop(), true);
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));

    // On the partner's phone it counts.
    w.facts.this_device = partner_phone();
    assert!(!w.blocked(t().plus(WEEK), &youtube()));

    // A root releases for everyone.
    let mut w = lost_laptop();
    w.facts.clients.get_mut(&partner_phone()).unwrap().root = true;
    w.release(&partner_phone(), Some(t()), &laptop(), true);
    assert!(!w.blocked(t().plus(WEEK), &youtube()));
}

/// The released device's person releases for everyone, including on the
/// devices of other people.
#[test]
fn the_released_devices_person_releases_for_everyone() {
    let mut w = lost_laptop();
    w.facts.this_device = partner_phone();
    w.release(&phone(), Some(t()), &laptop(), true);
    assert!(w.blocked(t().plus(WEEK - 1), &youtube()));
    assert!(!w.blocked(t().plus(WEEK), &youtube()));
}

#[test]
fn a_cancellation_during_the_wait_keeps_everything_blocked() {
    let mut w = lost_laptop();
    w.facts.clients.insert(
        client("tablet"),
        killjoy_engine::ClientFacts::new(ClientKind::Device, me(), device_caps()),
    );
    let release = w.release(&phone(), Some(t()), &laptop(), true);
    // Another device of mine cancels a moment before it would take effect.
    w.cancel(&client("tablet"), Some(t().plus(WEEK - 1)), &release);
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));
    assert_eq!(missing_state(&w, t()).retiring_at, None);
}

#[test]
fn a_cancellation_after_the_wait_comes_too_late() {
    let mut w = lost_laptop();
    let release = w.release(&phone(), Some(t()), &laptop(), true);
    w.cancel(&phone(), Some(t().plus(WEEK)), &release);
    assert!(!w.blocked(t().plus(WEEK), &youtube()));
}

#[test]
fn an_unsent_cancellation_holds_a_release_only_until_its_time() {
    let mut w = lost_laptop();
    let release = w.release(&phone(), Some(t()), &laptop(), true);
    w.cancel(&phone(), None, &release);
    assert!(w.blocked(t().plus(WEEK - 1), &youtube()));
    // Still unsent when the time comes: it would arrive too late.
    assert!(!w.blocked(t().plus(WEEK), &youtube()));
}

/// A root or the released device's person can cancel a release on other
/// people's devices, but not on the signer's own: otherwise they could keep
/// that person's devices blocked for good by cancelling every release.
#[test]
fn nobody_can_cancel_a_release_on_the_signers_own_devices_but_the_signer() {
    // The partner, a root, cancels a release I made for my lost laptop.
    let mut w = lost_laptop();
    w.facts.clients.get_mut(&partner_phone()).unwrap().root = true;
    let release = w.release(&phone(), Some(t()), &laptop(), true);
    w.cancel(&partner_phone(), Some(t().plus(HOUR)), &release);
    // On my phone it still counts.
    assert!(!w.blocked(t().plus(WEEK), &youtube()));
    // On the partner's phone it was cancelled.
    w.facts.this_device = partner_phone();
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));

    // The partner's own release, for the partner's devices, is theirs: a
    // device of the laptop's person (me) can't cancel it there.
    let mut w = lost_laptop();
    w.facts.this_device = partner_phone();
    let release = w.release(&partner_phone(), Some(t()), &laptop(), true);
    w.cancel(&phone(), Some(t().plus(HOUR)), &release);
    assert!(!w.blocked(t().plus(WEEK), &youtube()));

    // Someone who is neither cancels nothing.
    let mut w = lost_laptop();
    w.facts.clients.get_mut(&partner_phone()).unwrap().root = false;
    let release = w.release(&phone(), Some(t()), &laptop(), true);
    w.facts.this_device = partner_phone();
    w.cancel(&partner_phone(), Some(t().plus(HOUR)), &release);
    // The partner is neither a root nor the laptop's person, so their
    // cancellation counts for nothing, even on their own phone.
    assert!(!w.blocked(t().plus(WEEK), &youtube()));
}

#[test]
fn an_app_cannot_cancel_a_release() {
    let mut w = lost_laptop();
    let release = w.release(&phone(), Some(t()), &laptop(), true);
    w.cancel(&agent(), Some(t().plus(HOUR)), &release);
    assert!(!w.blocked(t().plus(WEEK), &youtube()));
}

/// A release is not a way round the block for an allow: no allow, however
/// long it has stood, wins against what a device is missing.
#[test]
fn an_allow_never_wins_against_the_missing_rules_during_the_wait() {
    let mut w = lost_laptop();
    w.rule(&phone(), Some(t()), &allow("all", me(), everything()));
    w.release(&phone(), Some(t().plus(3 * WEEK)), &laptop(), true);
    assert!(w.blocked(t().plus(4 * WEEK - 1), &youtube()));
}

/// A release gives up only what this device doesn't hold. The laptop's
/// rules it holds still count, and those that arrive later count too.
#[test]
fn a_release_never_takes_away_a_rule_the_device_holds() {
    let mut w = lost_laptop();
    w.rule(
        &laptop(),
        Some(t().plus(-HOUR)),
        &block("held", me(), video(), Condition::Always, 30 * DAY),
    );
    w.release(&phone(), Some(t()), &laptop(), true);
    assert_eq!(
        w.restricted_by(t().plus(WEEK), &youtube()),
        vec![rid("held")]
    );
    assert!(!w.blocked(t().plus(WEEK), &dialer()));

    // One the relay held back arrives after the release took effect.
    w.rule(
        &laptop(),
        Some(t().plus(-2 * HOUR)),
        &block(
            "late",
            me(),
            Target::Any(vec![Matcher::App(dialer().app.unwrap())]),
            Condition::Always,
            DAY,
        ),
    );
    assert!(w.blocked(t().plus(2 * WEEK), &dialer()));
}

/// Of several releases, the earliest that counts decides.
#[test]
fn the_earliest_release_that_counts_decides() {
    let mut w = lost_laptop();
    w.release(&phone(), Some(t().plus(DAY)), &laptop(), true);
    w.release(&phone(), Some(t()), &laptop(), false);
    w.release(&phone(), Some(t().plus(2 * DAY)), &laptop(), true);
    assert!(w.blocked(t().plus(WEEK + DAY - 1), &youtube()));
    assert!(!w.blocked(t().plus(WEEK + DAY), &youtube()));
}

/// Releasing one device lifts nothing for another that is still missing.
#[test]
fn a_release_lifts_only_the_device_it_names() {
    let mut w = lost_laptop();
    w.facts.rules_missing.insert(partner_phone());
    w.release(&phone(), Some(t()), &laptop(), true);
    assert!(w.blocked(t().plus(WEEK), &youtube()));
    assert_eq!(
        w.active(t().plus(WEEK)),
        vec![missing_rule_id(&partner_phone())]
    );
}

/// Question 7: an older build reads `core/release` as a type it doesn't
/// define. This shows what such a build does with one, using a type this
/// build doesn't define in its place: nothing. The missing rules stay in
/// force, so an older build stays blocked and never opens.
#[test]
fn an_event_type_this_build_does_not_define_lifts_nothing() {
    let mut w = lost_laptop();
    let mut event = w.event(
        &phone(),
        &rules_stream(),
        Some(t()),
        t(),
        CoreEvent::Release(Release {
            client: laptop(),
            rules: RulesLog {
                count: 0,
                hash: String::new(),
            },
        }),
    );
    event.body.kind = "core/release-from-a-later-build".into();
    w.facts.releases_held.insert(event.id.clone());
    w.push(event);
    assert!(w.blocked(t().plus(2 * WEEK), &youtube()));
    assert_eq!(missing_state(&w, t()).retiring_at, None);
}

/// Third review, finding 6: the rule standing for a device's missing rules
/// used to take the id `r_` and the device's base32, which a real rule could
/// also carry, and a release retired both. It now takes an id outside the
/// form of a rule id, so a held rule with the old id keeps applying once the
/// release retires the missing rules, and keeps applying before it too.
#[test]
fn a_release_never_takes_away_a_held_rule_that_shares_the_missing_rules_id() {
    let mut w = lost_laptop();
    let mut held = block("held", me(), video(), Condition::Always, 30 * DAY);
    held.id = RuleId::parse(format!("r_{}", &laptop().as_str()[2..])).unwrap();
    w.rule(&phone(), Some(t().plus(-HOUR)), &held);
    w.release(&phone(), Some(t()), &laptop(), true);
    let mut active = w.active(t());
    active.sort();
    let mut both = vec![held.id.clone(), missing_rule_id(&laptop())];
    both.sort();
    assert_eq!(active, both, "both count before the release");
    assert!(!w.blocked(t().plus(WEEK), &dialer()));
    assert!(w.blocked(t().plus(WEEK), &youtube()));
    assert_eq!(w.active(t().plus(WEEK)), vec![held.id.clone()]);
}

/// No rule event can carry the id of the rule standing for missing rules:
/// one that tries is not a valid rule, and is ignored like any other.
#[test]
fn a_rule_event_cannot_take_the_missing_rules_id() {
    let mut w = lost_laptop();
    let mut taken = allow("taken", me(), everything());
    taken.id = missing_rule_id(&laptop());
    w.rule(&phone(), Some(t().plus(-HOUR)), &taken);
    let mut held = block("held", me(), video(), Condition::Always, 30 * DAY);
    held.id = missing_rule_id(&laptop());
    w.rule(&phone(), Some(t().plus(-HOUR)), &held);
    w.release(&phone(), Some(t()), &laptop(), true);

    assert!(w.blocked(t(), &dialer()), "the allow is not a rule");
    assert_eq!(w.active(t()), vec![missing_rule_id(&laptop())]);
    let states = w.engine.rules(&w.facts, &w.now(t()));
    assert_eq!(states.len(), 1);
    assert!(states[0].unreadable);
    assert!(
        !w.blocked(t().plus(WEEK), &youtube()),
        "the block is not a rule either"
    );
}
