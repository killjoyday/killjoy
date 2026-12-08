//! Category and service mappings: adding a member is instant, removing one
//! waits out each block's terms.

mod common;

use common::*;
use killjoy_engine::Activity;
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

fn tiktok() -> Activity {
    labelled("com.zhiliaoapp.musically", "tiktok", "social")
}

#[test]
fn adding_a_member_is_instant() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, DAY),
    );
    assert!(!w.blocked(t(), &tiktok()));
    w.mapping(
        &agent(),
        Some(t().plus(MIN)),
        MappingOp::Add,
        Matcher::App("com.zhiliaoapp.musically".into()),
        Label::Category("video".into()),
    );
    assert!(w.blocked(t().plus(MIN), &tiktok()));
}

/// Decision F of `docs/security.md`: a mapping from a client with a capped
/// `add_block` counts only against blocks whose retirement terms are within
/// its cap. The agent may add blocks retirable within a day, so it can't put
/// the dialer under a week-long block, or one with an end date or an
/// approver, though it can under a one-day block.
#[test]
fn a_capped_mapping_counts_only_against_blocks_within_its_cap() {
    let mut w = World::new();
    let dialer_app = Matcher::App(dialer().app.unwrap());
    let calls = || Target::Any(vec![Matcher::Category("calls".into())]);
    let week = block("week", me(), calls(), Condition::Always, 7 * DAY);
    let mut dated = block("dated", me(), calls(), Condition::Always, HOUR);
    dated.retire.not_before = Some(t().plus(2 * DAY));
    let mut approved = block("approved", me(), calls(), Condition::Always, HOUR);
    approved.retire.approver = Some(partner());
    let day = block("day", me(), calls(), Condition::Always, DAY);
    for rule in [&week, &dated, &approved, &day] {
        w.rule(&phone(), Some(t()), rule);
    }
    w.mapping(
        &agent(),
        Some(t().plus(MIN)),
        MappingOp::Add,
        dialer_app.clone(),
        Label::Category("calls".into()),
    );
    assert_eq!(
        w.restricted_by(t().plus(MIN), &dialer()),
        vec![day.id.clone()]
    );

    // The same mapping from a device counts against all of them.
    w.mapping(
        &laptop(),
        Some(t().plus(2 * MIN)),
        MappingOp::Add,
        dialer_app,
        Label::Category("calls".into()),
    );
    assert_eq!(w.restricted_by(t().plus(2 * MIN), &dialer()).len(), 4);
}

#[test]
fn mappings_reach_through_services() {
    let mut w = World::new();
    let by_service = block(
        "youtube",
        me(),
        Target::Any(vec![Matcher::Service("youtube".into())]),
        Condition::Always,
        DAY,
    );
    let by_category = block("video", me(), video(), Condition::Always, DAY);
    w.rule(&phone(), Some(t()), &by_service);
    w.rule(&phone(), Some(t()), &by_category);
    // An app joins a service; a service joins a category.
    w.mapping(
        &phone(),
        Some(t()),
        MappingOp::Add,
        Matcher::App("org.newpipe".into()),
        Label::Service("youtube".into()),
    );
    w.mapping(
        &phone(),
        Some(t()),
        MappingOp::Add,
        Matcher::Service("tiktok".into()),
        Label::Category("video".into()),
    );
    assert_eq!(
        w.restricted_by(t().plus(MIN), &app("org.newpipe")),
        vec![by_service.id.clone()]
    );
    assert_eq!(
        w.restricted_by(t().plus(MIN), &tiktok()),
        vec![by_category.id.clone()]
    );
}

#[test]
fn removing_a_member_waits_for_each_blocks_delay() {
    let mut w = World::new();
    let hour = block("hour", me(), video(), Condition::Always, HOUR);
    let week = block("week", me(), video(), Condition::Always, 7 * DAY);
    w.rule(&phone(), Some(t()), &hour);
    w.rule(&phone(), Some(t()), &week);
    w.mapping(
        &phone(),
        Some(t().plus(MIN)),
        MappingOp::Remove,
        Matcher::Service("youtube".into()),
        Label::Category("video".into()),
    );
    assert_eq!(
        w.restricted_by(t().plus(2 * MIN), &youtube()),
        vec![hour.id.clone(), week.id.clone()]
    );
    assert_eq!(
        w.eval(t().plus(2 * MIN)).next_change,
        Some(t().plus(61 * MIN))
    );
    assert_eq!(
        w.restricted_by(t().plus(61 * MIN), &youtube()),
        vec![week.id.clone()]
    );
    assert!(!w.blocked(t().plus(7 * DAY + MIN), &youtube()));
}

#[test]
fn a_removal_older_than_the_block_counts_at_once() {
    let mut w = World::new();
    w.mapping(
        &phone(),
        Some(t().minus(HOUR)),
        MappingOp::Remove,
        Matcher::Service("youtube".into()),
        Label::Category("video".into()),
    );
    w.rule(
        &phone(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, DAY),
    );
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn a_removal_needs_the_add_allow_capability() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, 0),
    );
    w.mapping(
        &agent(),
        Some(t().plus(MIN)),
        MappingOp::Remove,
        Matcher::Service("youtube".into()),
        Label::Category("video".into()),
    );
    assert!(w.blocked(t().plus(DAY), &youtube()));
}

#[test]
fn a_later_add_undoes_a_removal() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, 0),
    );
    let member = Matcher::Service("youtube".into());
    let label = Label::Category("video".into());
    w.mapping(
        &phone(),
        Some(t().plus(MIN)),
        MappingOp::Remove,
        member.clone(),
        label.clone(),
    );
    assert!(!w.blocked(t().plus(2 * MIN), &youtube()));
    w.mapping(
        &agent(),
        Some(t().plus(3 * MIN)),
        MappingOp::Add,
        member,
        label,
    );
    assert!(w.blocked(t().plus(3 * MIN), &youtube()));
}

#[test]
fn growing_an_exception_is_a_loosening() {
    // "Everything except phone": putting YouTube under `phone` would free it,
    // so it counts like an allow, not like a block.
    let mut w = World::new();
    let except_phone = block(
        "lock",
        me(),
        Target::AllExcept(vec![Matcher::Category("phone".into())]),
        Condition::Always,
        HOUR,
    );
    w.rule(&phone(), Some(t()), &except_phone);
    assert!(!w.blocked(t(), &dialer()));
    let member = Matcher::App("com.google.android.youtube".into());
    let label = Label::Category("phone".into());
    w.mapping(
        &agent(),
        Some(t().plus(MIN)),
        MappingOp::Add,
        member.clone(),
        label.clone(),
    );
    assert!(w.blocked(t().plus(DAY), &youtube()));
    w.mapping(&phone(), Some(t().plus(MIN)), MappingOp::Add, member, label);
    assert!(w.blocked(t().plus(30 * MIN), &youtube()));
    assert!(!w.blocked(t().plus(61 * MIN), &youtube()));

    // Shrinking the exception is stricter and instant, even from the agent.
    w.mapping(
        &agent(),
        Some(t().plus(2 * HOUR)),
        MappingOp::Remove,
        Matcher::Service("phone".into()),
        Label::Category("phone".into()),
    );
    assert!(w.blocked(t().plus(2 * HOUR), &dialer()));
}

#[test]
fn widening_an_allow_through_a_mapping_waits_like_an_allow() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t().minus(DAY)),
        &allow(
            "nav",
            me(),
            Target::Any(vec![Matcher::Category("navigation".into())]),
        ),
    );
    w.rule(
        &phone(),
        Some(t()),
        &block("b", me(), everything(), Condition::Always, HOUR),
    );
    assert!(!w.blocked(t(), &maps()));
    w.mapping(
        &phone(),
        Some(t().plus(MIN)),
        MappingOp::Add,
        Matcher::App("com.google.android.youtube".into()),
        Label::Category("navigation".into()),
    );
    assert!(w.blocked(t().plus(30 * MIN), &youtube()));
    assert!(!w.blocked(t().plus(61 * MIN), &youtube()));
}

#[test]
fn mappings_feed_aggregates() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(at("2026-12-07T05:00:00Z")),
        &block("limit", me(), video(), seconds_today_over(1800.0), DAY),
    );
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 40, &tiktok());
    assert!(!w.blocked(t(), &youtube()));
    w.mapping(
        &laptop(),
        Some(t()),
        MappingOp::Add,
        Matcher::Service("tiktok".into()),
        Label::Category("video".into()),
    );
    assert!(w.blocked(t(), &youtube()));
}

fn category(name: &str) -> Target {
    Target::Any(vec![Matcher::Category(name.into())])
}

/// Categories are paths: a rule on `video` covers `video/short-form`, by
/// the activity's own label or by a mapping.
#[test]
fn a_category_covers_the_categories_under_it() {
    let mut w = World::new();
    let all_video = block("video", me(), video(), Condition::Always, DAY);
    let short = block(
        "short",
        me(),
        category("video/short-form"),
        Condition::Always,
        DAY,
    );
    w.rule(&phone(), Some(t()), &all_video);
    w.rule(&phone(), Some(t()), &short);
    let clips = labelled("org.clips", "clips", "video/short-form");
    // Restrictions are listed by rule id.
    assert_eq!(
        w.restricted_by(t(), &clips),
        vec![short.id.clone(), all_video.id.clone()]
    );
    // Plain video is under `video` but not under `video/short-form`.
    assert_eq!(w.restricted_by(t(), &youtube()), vec![all_video.id.clone()]);
    // `videos` is not under `video`.
    assert!(w
        .restricted_by(t(), &labelled("org.x", "x", "videos"))
        .is_empty());

    // A mapping into the subcategory reaches the rule on the parent at once.
    w.mapping(
        &agent(),
        Some(t().plus(MIN)),
        MappingOp::Add,
        Matcher::App("org.reels".into()),
        Label::Category("video/short-form".into()),
    );
    assert_eq!(
        w.restricted_by(t().plus(MIN), &app("org.reels")),
        vec![short.id.clone(), all_video.id.clone()]
    );
}

/// A removal takes an activity out of the label it names and everything
/// under it, once it matures; taking it out of a subcategory leaves it
/// under the parent.
#[test]
fn a_removal_covers_the_categories_under_its_label() {
    let mut w = World::new();
    let all_video = block("video", me(), video(), Condition::Always, HOUR);
    let short = block(
        "short",
        me(),
        category("video/short-form"),
        Condition::Always,
        HOUR,
    );
    w.rule(&phone(), Some(t()), &all_video);
    w.rule(&phone(), Some(t()), &short);
    let clips = labelled("org.clips", "clips", "video/short-form");
    w.mapping(
        &phone(),
        Some(t().plus(MIN)),
        MappingOp::Remove,
        Matcher::App("org.clips".into()),
        Label::Category("video/short-form".into()),
    );
    let later = t().plus(2 * HOUR);
    assert_eq!(w.restricted_by(later, &clips), vec![all_video.id.clone()]);
    w.mapping(
        &phone(),
        Some(t().plus(2 * MIN)),
        MappingOp::Remove,
        Matcher::App("org.clips".into()),
        Label::Category("video".into()),
    );
    // Not yet: each removal waits out each block's delay.
    assert_eq!(w.restricted_by(t().plus(3 * MIN), &clips).len(), 2);
    assert!(w.restricted_by(later, &clips).is_empty());
}

/// A section of a service can be a mapping member: YouTube Shorts under
/// short-form video, the rest of YouTube not.
#[test]
fn a_section_can_be_mapped() {
    let mut w = World::new();
    let short = block(
        "short",
        me(),
        category("video/short-form"),
        Condition::Always,
        DAY,
    );
    w.rule(&phone(), Some(t()), &short);
    w.mapping(
        &phone(),
        Some(t()),
        MappingOp::Add,
        Matcher::Section {
            service: "youtube".into(),
            section: "shorts".into(),
        },
        Label::Category("video/short-form".into()),
    );
    let shorts = Activity {
        section: Some("shorts".into()),
        ..youtube()
    };
    assert_eq!(
        w.restricted_by(t().plus(MIN), &shorts),
        vec![short.id.clone()]
    );
    assert!(w.restricted_by(t().plus(MIN), &youtube()).is_empty());
}

/// What a lock-out lets through is read as the block's exceptions: adding
/// something to a label it lets through loosens the block, so it counts like
/// an allow, after the block's delay, and never from a client that may not
/// add allows, whatever its `add_block`.
#[test]
fn adding_to_what_a_lock_out_lets_through_waits_like_an_allow() {
    let mut w = World::new();
    let navigation = vec![Matcher::Category("navigation".into())];
    let mut lock = block("lock", me(), everything(), Condition::Always, DAY);
    lock.action = vec![Action::LockOut {
        allow: navigation.clone(),
        screen_off: false,
    }];
    w.rule(&phone(), Some(t()), &lock);
    let lets_through = |w: &World, time: TimeMs, activity: &Activity| {
        w.engine
            .lock_out_lets_through(&w.facts, &w.now(time), &lock.id, &navigation, activity)
    };
    assert!(lets_through(&w, t(), &maps()));
    assert!(!lets_through(&w, t(), &youtube()));

    let youtube_app = Matcher::App(youtube().app.unwrap());
    w.mapping(
        &agent(),
        Some(t().plus(MIN)),
        MappingOp::Add,
        youtube_app.clone(),
        Label::Category("navigation".into()),
    );
    assert!(!lets_through(&w, t().plus(2 * DAY), &youtube()));

    w.mapping(
        &laptop(),
        Some(t().plus(2 * MIN)),
        MappingOp::Add,
        youtube_app,
        Label::Category("navigation".into()),
    );
    assert!(!lets_through(&w, t().plus(3 * MIN), &youtube()));
    assert!(lets_through(&w, t().plus(2 * MIN + DAY), &youtube()));

    // A rule that doesn't count lets nothing through.
    assert!(!w.engine.lock_out_lets_through(
        &w.facts,
        &w.now(t()),
        &rid("nothing"),
        &navigation,
        &maps()
    ));
}
