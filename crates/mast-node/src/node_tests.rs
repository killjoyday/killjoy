//! Standalone tests of [`Node`] with a fake platform and a fake clock. They
//! drive the node by hand (`observe`, `tick`, `flush_outbox`) instead of
//! through `run`, so every step is deterministic.

use std::sync::Arc;

use mast_api::{DailyLimit, LockNow, Terms};
use mast_model::{Action, Attestation, Matcher, Target, TimeMs};
use mast_platform::{DeviceState, DirectiveKind};

use super::*;
use crate::clock::FakeClock;
use crate::testing::FakePlatform;

const YOUTUBE: &str = "com.google.android.youtube";
/// 2026-12-01T10:00:00Z.
const START: TimeMs = TimeMs(1_796_119_200_000);
const MINUTE: i64 = 60_000;

struct Fixture {
    dir: tempfile::TempDir,
    clock: FakeClock,
    platform: Arc<FakePlatform>,
    node: Node,
}

fn open_in(dir: &std::path::Path, clock: &FakeClock, platform: &Arc<FakePlatform>) -> Node {
    let config = NodeConfig::new(dir, "test device", "Etc/UTC", platform.clone())
        .with_clock(Arc::new(clock.clone()));
    Node::open(config).expect("open the node")
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let clock = FakeClock::new(START);
    let platform = FakePlatform::new(&["block", "lock_out", "inform"]);
    let node = open_in(dir.path(), &clock, &platform);
    Fixture {
        dir,
        clock,
        platform,
        node,
    }
}

impl Fixture {
    async fn pass(&self, ms: i64) {
        self.clock.advance(ms);
        self.node.tick().await.expect("tick");
        self.node.flush_outbox().await.expect("flush");
    }

    async fn front(&self, app: &str) {
        let at = self.node.status().await.expect("status").now;
        self.node
            .observe(FakePlatform::foreground(at, app))
            .await
            .expect("observe");
    }

    async fn youtube_limit(&self, seconds: u32) -> RuleAdded {
        let rule = self
            .node
            .add_rule_from_template(Template::DailyLimit(DailyLimit {
                target: Target::Any(vec![Matcher::Service("youtube".into())]),
                limit_seconds: seconds,
                action: vec![Action::Block { close: true }],
                terms: Terms::default(),
            }))
            .await
            .expect("add the rule");
        self.node.flush_outbox().await.expect("flush");
        rule
    }

    fn blocked_apps(&self) -> Vec<String> {
        self.platform
            .directives()
            .into_iter()
            .filter_map(|d| match d.kind {
                DirectiveKind::App {
                    app,
                    action: Action::Block { .. },
                    ..
                } => Some(app),
                _ => None,
            })
            .collect()
    }

    fn lock_outs(&self) -> Vec<bool> {
        self.platform
            .directives()
            .into_iter()
            .filter_map(|d| match d.kind {
                DirectiveKind::Device(DeviceState::LockOut { active, .. }) => Some(active),
                _ => None,
            })
            .collect()
    }
}

#[tokio::test]
async fn usage_is_recorded() {
    let f = fixture();
    f.front(YOUTUBE).await;
    f.pass(3 * MINUTE).await;
    f.front("org.example.notes").await;
    f.pass(MINUTE).await;

    let now = f.node.status().await.unwrap().now;
    let summary = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START,
            to: now,
            group_by: GroupBy::Service,
        })
        .await
        .unwrap();
    assert_eq!(summary.total_seconds, 240);
    let youtube = summary
        .groups
        .iter()
        .find(|g| g.key.as_deref() == Some("youtube"))
        .expect("youtube use");
    assert_eq!(youtube.seconds, 180);

    let detail = f
        .node
        .usage_detail(UsageDetailQuery {
            from: START,
            to: now,
            app: Some(YOUTUBE.into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .intervals;
    assert_eq!(detail.iter().map(|d| d.usage.seconds).sum::<u32>(), 180);
    assert!(detail
        .iter()
        .all(|d| d.usage.category.as_deref() == Some("video")));

    // A window that cuts an interval counts only the part inside it.
    let clipped = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START.plus(MINUTE),
            to: START.plus(2 * MINUTE),
            group_by: GroupBy::Device,
        })
        .await
        .unwrap();
    assert_eq!(clipped.total_seconds, 60);
    assert_eq!(clipped.groups[0].name.as_deref(), Some("test device"));
    assert_eq!(f.node.status().await.unwrap().outbox, 0);
}

#[tokio::test]
async fn a_daily_limit_blocks_once_crossed() {
    let f = fixture();
    f.youtube_limit(120).await;
    f.front(YOUTUBE).await;
    f.pass(MINUTE).await;
    assert!(f.blocked_apps().is_empty());
    let decision = f
        .node
        .decide(DecideQuery {
            app: Some(YOUTUBE.into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(decision.allowed);

    f.pass(2 * MINUTE).await;
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_string()]);
    let decision = f
        .node
        .decide(DecideQuery {
            app: Some(YOUTUBE.into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(!decision.allowed);
    assert_eq!(decision.activity.service.as_deref(), Some("youtube"));
    assert_eq!(
        decision.restrictions[0].action,
        vec![Action::Block { close: true }]
    );
    // The directive says when the limit lifts: at the next day reset, 04:00 UTC.
    let until = f.platform.directives()[0].until;
    assert_eq!(until, Some(TimeMs(1_796_184_000_000)));

    // Other apps stay usable, and the enforcement was receipted.
    let other = f
        .node
        .decide(DecideQuery {
            app: Some("org.example.notes".into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(other.allowed);
    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert!(receipts
        .iter()
        .any(|r| r.body.data["kind"] == "enforced" && r.body.data["app"] == YOUTUBE));
}

#[tokio::test]
async fn lock_now_enforces_at_once_and_lifts_when_over() {
    let f = fixture();
    f.front("org.example.notes").await;
    f.node
        .add_rule_from_template(Template::LockNow(LockNow {
            duration_ms: 10 * MINUTE as u64,
            allow: vec![Matcher::App("org.example.dialer".into())],
            terms: Terms::default(),
        }))
        .await
        .unwrap();
    assert_eq!(f.lock_outs(), vec![true]);
    assert_eq!(
        f.platform.directives()[0].until,
        Some(START.plus(10 * MINUTE))
    );

    f.pass(5 * MINUTE).await;
    assert_eq!(f.lock_outs(), vec![true], "held, not sent again");
    f.pass(6 * MINUTE).await;
    assert_eq!(f.lock_outs(), vec![true, false]);
}

#[tokio::test]
async fn retirement_waits_for_its_delay() {
    let f = fixture();
    let rule = f.youtube_limit(60).await;
    let retirement = f.node.retire_rule(rule.rule.id.clone()).await.unwrap();
    let now = f.node.status().await.unwrap().now;
    assert_eq!(retirement.at, Some(now.plus(TimeMs::DAY)));
    assert!(!retirement.needs_approval);

    let state = |rules: Rules| {
        rules
            .rules
            .into_iter()
            .find(|r| r.rule.id == rule.rule.id)
            .unwrap()
    };
    let pending = state(f.node.rules().await.unwrap());
    assert!(pending.retired.is_none());
    assert_eq!(pending.retiring.len(), 1);
    assert_eq!(pending.retiring[0].event, retirement.event);
    assert_eq!(pending.retiring[0].at, Some(now.plus(TimeMs::DAY)));

    // A daily limit can't be moved onto an account while it is still live.
    let refused = f
        .node
        .create_account(CreateAccount {
            relay: "http://127.0.0.1:9".into(),
            signup_token: String::new(),
            device_name: String::new(),
        })
        .await;
    assert!(matches!(refused, Err(NodeError::Conflict(_))));

    f.pass(23 * 60 * MINUTE).await;
    assert!(state(f.node.rules().await.unwrap()).retired.is_none());
    f.pass(2 * 60 * MINUTE).await;
    let retired = state(f.node.rules().await.unwrap());
    assert_eq!(retired.retired, Some(now.plus(TimeMs::DAY)));
    assert!(!retired.in_force && retired.retiring.is_empty());
    let again = f.node.retire_rule(rule.rule.id.clone()).await;
    assert!(matches!(again, Err(NodeError::Conflict(_))));
}

#[tokio::test]
async fn a_cancelled_retirement_keeps_the_rule() {
    let f = fixture();
    let rule = f.youtube_limit(60).await;
    let retirement = f.node.retire_rule(rule.rule.id.clone()).await.unwrap();
    f.node.cancel_retirement(retirement.event).await.unwrap();
    f.node.flush_outbox().await.unwrap();
    f.pass(25 * 60 * MINUTE).await;
    let rules = f.node.rules().await.unwrap().rules;
    let state = rules.iter().find(|r| r.rule.id == rule.rule.id).unwrap();
    assert!(state.retired.is_none());
    assert!(state.retiring.is_empty());
}

#[tokio::test]
async fn state_survives_reopening() {
    let f = fixture();
    let device = f.node.device().unwrap();
    let rule = f.youtube_limit(120).await;
    f.front(YOUTUBE).await;
    f.pass(3 * MINUTE).await;
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_string()]);
    let before = f.node.status().await.unwrap();
    drop(f.node);

    let platform = FakePlatform::new(&["block"]);
    let node = open_in(f.dir.path(), &f.clock, &platform);
    assert_eq!(node.device().unwrap(), device);
    let rules = node.rules().await.unwrap().rules;
    assert!(rules
        .iter()
        .any(|r| r.rule.id == rule.rule.id && r.in_force));
    let decision = node
        .decide(DecideQuery {
            app: Some(YOUTUBE.into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(
        !decision.allowed,
        "the limit is still crossed after reopening"
    );
    let after = node.status().await.unwrap();
    assert!(after.now >= before.now);
    assert!(after.account.is_none(), "still standalone");
}

#[tokio::test]
async fn app_events_and_attestations_are_stored() {
    let f = fixture();
    f.node
        .add_event(NewEvent {
            kind: "app.journal/entry".into(),
            time: None,
            data: serde_json::json!({ "words": 120 }),
        })
        .await
        .unwrap();
    assert!(matches!(
        f.node
            .add_event(NewEvent {
                kind: "core/rule".into(),
                time: None,
                data: serde_json::json!({}),
            })
            .await,
        Err(NodeError::BadRequest(_))
    ));
    // An agent's proposal goes to the ext stream too, and changes nothing.
    f.node
        .add_event(NewEvent {
            kind: "core/proposal".into(),
            time: None,
            data: serde_json::json!({
                "retire": "r_aaaaaaaaaaaaaaaaaaaaaaaaaa", "reason": "done for today"
            }),
        })
        .await
        .unwrap();
    f.node
        .add_attestation(Attestation {
            kind: "scan".into(),
            subject: Some("desk".into()),
            value: None,
            detail: None,
        })
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();
    let stored = f
        .node
        .query_events(EventsQuery {
            kind: Some("app.journal/*".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].stream_class, mast_model::StreamClass::Ext);
    assert!(!stored[0].trusted);
    assert!(stored[0].seq.is_some(), "the loopback stamped it");
    let ext = f
        .node
        .query_events(EventsQuery {
            stream_class: Some(mast_model::StreamClass::Ext),
            order: Some(Order::Desc),
            limit: Some(1),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(ext.len(), 1);
    assert_eq!(ext[0].body.kind, "core/proposal");
    let state = f
        .node
        .query_events(EventsQuery {
            stream_class: Some(mast_model::StreamClass::State),
            kind: Some("core/attestation".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(state.len(), 1);
}

#[tokio::test]
async fn a_clock_moved_back_is_a_tamper_receipt() {
    let f = fixture();
    f.pass(MINUTE).await;
    f.clock.set_wall(START.minus(60 * MINUTE));
    f.pass(MINUTE).await;
    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert!(receipts.iter().any(|r| r.body.data["kind"] == "tamper"));
    // Standalone time keeps going forward regardless.
    assert!(f.node.status().await.unwrap().now > START);
}

#[tokio::test]
async fn watch_sees_stored_events() {
    let f = fixture();
    let mut watch = f.node.watch();
    f.youtube_limit(60).await;
    let mut saw_rule = false;
    while let Ok(event) = watch.try_recv() {
        if let WatchMessage::Event { event } = event {
            saw_rule |= event.body.kind == "core/rule";
        }
    }
    assert!(saw_rule);
}

#[tokio::test]
async fn an_allow_waits_for_the_block_retirement_delay() {
    let f = fixture();
    let twitch = "tv.twitch.android.app";
    let target = serde_json::json!({ "any": [{ "app": twitch }] });
    f.node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "target": target,
            "action": [{ "do": "block", "close": true }],
            "retire": { "delay_ms": 60_000 },
        })))
        .await
        .unwrap();
    // An allow received no later than the block wins at once.
    f.pass(1_000).await;
    let allow = f
        .node
        .add_rule(rule(
            serde_json::json!({ "kind": "allow", "target": target }),
        ))
        .await
        .unwrap();
    let received = |rules: &Rules| {
        rules
            .rules
            .iter()
            .find(|r| r.rule.id == allow.rule.id)
            .and_then(|r| r.received)
    };
    assert!(
        received(&f.node.rules().await.unwrap()).is_some(),
        "the loopback received it at once"
    );
    let allowed = || async {
        f.node
            .decide(DecideQuery {
                app: Some(twitch.into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    };
    assert!(!allowed().await);
    f.pass(30_000).await;
    assert!(!allowed().await);
    f.pass(31_000).await;
    assert!(allowed().await);
    let rules = f.node.rules().await.unwrap().rules;
    let allow = rules.iter().find(|r| r.rule.id == allow.rule.id).unwrap();
    assert_eq!(allow.wins_against.len(), 1);
}

fn rule(value: serde_json::Value) -> NewRule {
    NewRule::from_value(value).unwrap()
}

#[tokio::test]
async fn setup_errors_say_what_is_missing() {
    let f = fixture();
    assert!(matches!(
        f.node.pairing_state().await,
        Err(NodeError::NotFound(_))
    ));
    let other = mast_model::ClientId::new_unchecked("c_bbbbbbbbbbbbbbbbbbbbbbbbbb");
    let error = f.node.revoke_device(other, None).await.unwrap_err();
    assert_eq!(error.code(), mast_api::ErrorCode::Unavailable);
    let error = f
        .node
        .accept_pairing(AcceptPairing {
            code: "WXYZ-2345".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(error.code(), mast_api::ErrorCode::Unavailable);
    let missing = f
        .node
        .retire_rule(mast_model::RuleId::new_unchecked(
            "r_aaaaaaaaaaaaaaaaaaaaaaaaaa",
        ))
        .await
        .unwrap_err();
    assert_eq!(
        mast_api::ApiError::from(missing).code,
        mast_api::ErrorCode::NotFound
    );
}

#[tokio::test]
async fn the_node_serves_the_api_through_its_backend() {
    use futures_util::{FutureExt, StreamExt};
    let f = fixture();
    let backend: Arc<dyn Backend> = Arc::new(f.node.clone());
    let mut watch = backend.watch().await.unwrap();
    let added = backend
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "target": { "any": [{ "app": "org.example.game" }] },
            "action": [{ "do": "block" }],
        })))
        .await
        .unwrap();
    let mut saw = false;
    while let Some(Some(message)) = watch.next().now_or_never() {
        saw |=
            matches!(message, WatchMessage::Event { ref event } if event.body.kind == "core/rule");
    }
    assert!(saw);
    let rules = backend.rules().await.unwrap().rules;
    assert!(rules
        .iter()
        .any(|r| r.rule.id == added.rule.id && r.in_force));
    let error = backend.decide(DecideQuery::default()).await.unwrap_err();
    assert_eq!(error.code, mast_api::ErrorCode::BadRequest);
}
