//! Standalone tests of [`Node`] with a fake platform and a fake clock. They
//! drive the node by hand (`observe`, `tick`, `flush_outbox`) instead of
//! through `run`, so every step is deterministic.

use std::sync::Arc;

use mast_model::{Action, Matcher, Target, TimeMs};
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

    async fn youtube_limit(&self, seconds: u32) -> RuleView {
        let rule = self
            .node
            .add_rule_from_template(TemplateRequest::DailyLimit {
                target: Target::Any(vec![Matcher::Service("youtube".into())]),
                limit_seconds: seconds,
                action: None,
                terms: TemplateTerms::default(),
            })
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
    let youtube = summary
        .iter()
        .find(|g| g.key.as_deref() == Some("youtube"))
        .expect("youtube use");
    assert_eq!(youtube.seconds, 180);

    let detail = f
        .node
        .usage_detail(UsageDetailQuery {
            app: Some(YOUTUBE.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(detail.iter().map(|d| d.seconds).sum::<u32>(), 180);
    assert!(detail
        .iter()
        .all(|d| d.category.as_deref() == Some("video")));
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
    assert_eq!(
        decision.restrictions[0]
            .enforced_with
            .as_ref()
            .map(Action::name),
        Some("block")
    );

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
        .unwrap();
    assert!(receipts
        .iter()
        .any(|r| r.data["kind"] == "enforced" && r.data["app"] == YOUTUBE));
}

#[tokio::test]
async fn lock_now_enforces_at_once_and_lifts_when_over() {
    let f = fixture();
    f.front("org.example.notes").await;
    f.node
        .add_rule_from_template(TemplateRequest::LockNow {
            minutes: 10,
            allow: vec![Matcher::App("org.example.dialer".into())],
            terms: TemplateTerms::default(),
        })
        .await
        .unwrap();
    assert_eq!(f.lock_outs(), vec![true]);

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
    f.node.flush_outbox().await.unwrap();
    let now = f.node.status().await.unwrap().now;
    assert_eq!(retirement.takes_effect_at, Some(now.plus(TimeMs::DAY)));

    let state = |rules: Vec<RuleView>| {
        rules
            .into_iter()
            .find(|r| r.rule.id == rule.rule.id)
            .unwrap()
    };
    let pending = state(f.node.rules().await.unwrap());
    assert!(!pending.retired);
    assert!(pending.retiring_at.is_some());
    assert_eq!(pending.retirements.len(), 1);

    // A daily limit can't be moved onto an account while it is still live.
    let refused = f
        .node
        .create_account(CreateAccount {
            relay: "http://127.0.0.1:9".into(),
            signup_token: None,
            device_name: None,
        })
        .await;
    assert!(matches!(refused, Err(NodeError::Conflict(_))));

    f.pass(23 * 60 * MINUTE).await;
    assert!(!state(f.node.rules().await.unwrap()).retired);
    f.pass(2 * 60 * MINUTE).await;
    assert!(state(f.node.rules().await.unwrap()).retired);
}

#[tokio::test]
async fn a_cancelled_retirement_keeps_the_rule() {
    let f = fixture();
    let rule = f.youtube_limit(60).await;
    let retirement = f.node.retire_rule(rule.rule.id.clone()).await.unwrap();
    f.node.cancel_retirement(retirement.event).await.unwrap();
    f.node.flush_outbox().await.unwrap();
    f.pass(25 * 60 * MINUTE).await;
    let rules = f.node.rules().await.unwrap();
    let state = rules.iter().find(|r| r.rule.id == rule.rule.id).unwrap();
    assert!(!state.retired);
    assert!(state.retiring_at.is_none());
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
    let rules = node.rules().await.unwrap();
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
    assert_eq!(after.mode, Mode::Standalone);
}

#[tokio::test]
async fn app_events_and_attestations_are_stored() {
    let f = fixture();
    let event = f
        .node
        .add_event(AddEvent {
            kind: "app.journal/entry".into(),
            time: None,
            data: serde_json::json!({ "words": 120 }),
        })
        .await
        .unwrap();
    assert_eq!(event.stream_class, Some(mast_model::StreamClass::Ext));
    assert!(f
        .node
        .add_event(AddEvent {
            kind: "core/rule".into(),
            time: None,
            data: serde_json::json!({}),
        })
        .await
        .is_err());
    f.node.flush_outbox().await.unwrap();
    let stored = f
        .node
        .query_events(EventsQuery {
            kind: Some("app.journal/entry".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].seq.is_some(), "the loopback stamped it");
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
        .unwrap();
    assert!(receipts.iter().any(|r| r.data["kind"] == "tamper"));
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
        if let WatchEvent::Event { event } = event {
            saw_rule |= event.kind == "core/rule";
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
        .add_rule(serde_json::json!({
            "kind": "block",
            "target": target,
            "action": [{ "do": "block", "close": true }],
            "retire": { "delay_ms": 60_000 },
        }))
        .await
        .unwrap();
    // An allow received no later than the block wins at once.
    f.pass(1_000).await;
    let allow = f
        .node
        .add_rule(serde_json::json!({ "kind": "allow", "target": target }))
        .await
        .unwrap();
    assert!(allow.received.is_some(), "the loopback received it at once");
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
    let rules = f.node.rules().await.unwrap();
    let allow = rules.iter().find(|r| r.rule.id == allow.rule.id).unwrap();
    assert_eq!(allow.wins_against.len(), 1);
}
