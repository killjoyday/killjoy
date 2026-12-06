//! End-to-end scenarios for the node against a running relay.
//!
//! ```text
//! mast-node-e2e <relay-url> <signup-token> [data-dir]
//! ```
//!
//! Runs three nodes with fake platforms against the relay and checks: account
//! creation and pairing, a rule added on one device enforced on another, usage
//! on two devices counting towards one shared limit, an allow added later not
//! winning until the block's retirement delay has passed, and a revoked
//! device's events being dropped. Prints each step and exits non-zero on the
//! first failure. Data goes in `data-dir` (default `target/mast-node-e2e`),
//! which is removed afterwards.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use mast_model::{Action, Attestation, Matcher, RuleTime, Target, TimeMs};
use mast_node::api::*;
use mast_node::testing::FakePlatform;
use mast_node::{Node, NodeConfig};
use mast_platform::DirectiveKind;
use tokio::task::JoinHandle;

const YOUTUBE: &str = "com.google.android.youtube";
const REDDIT: &str = "com.reddit.frontpage";
const TWITCH: &str = "tv.twitch.android.app";
const NOTES: &str = "org.example.notes";

struct Device {
    name: &'static str,
    node: Node,
    platform: Arc<FakePlatform>,
    task: JoinHandle<mast_node::Result<()>>,
}

impl Device {
    fn open(dir: &Path, name: &'static str) -> Result<Self> {
        let platform = FakePlatform::new(&["block", "lock_out", "inform"]);
        let node = Node::open(NodeConfig::new(
            dir.join(name),
            name,
            "Etc/UTC",
            platform.clone(),
        ))?;
        let task = tokio::spawn({
            let node = node.clone();
            async move { node.run().await }
        });
        Ok(Self {
            name,
            node,
            platform,
            task,
        })
    }

    async fn now(&self) -> Result<TimeMs> {
        Ok(self.node.status().await?.now)
    }

    /// Records `seconds` of use of `app` ending now, then puts notes in front.
    async fn use_app(&self, app: &str, seconds: i64) -> Result<()> {
        let now = self.now().await?;
        self.node
            .observe(FakePlatform::foreground(now.minus(seconds * 1000), app))
            .await?;
        self.node
            .observe(FakePlatform::foreground(now, NOTES))
            .await?;
        Ok(())
    }

    async fn allowed(&self, app: &str) -> Result<bool> {
        Ok(self
            .node
            .decide(DecideQuery {
                app: Some(app.into()),
                domain: None,
            })
            .await?
            .allowed)
    }

    fn blocked(&self, app: &str) -> bool {
        self.platform.directives().iter().any(|d| {
            matches!(&d.kind, DirectiveKind::App { app: a, action: Action::Block { .. }, .. } if a == app)
        })
    }

    async fn stop(self) -> Result<()> {
        self.node.shutdown();
        self.task.await??;
        Ok(())
    }
}

fn step(text: impl AsRef<str>) {
    println!("• {}", text.as_ref());
}

fn ok(text: impl AsRef<str>) {
    println!("  ✓ {}", text.as_ref());
}

/// Polls `check` until it returns true or `timeout` passes.
async fn wait_for<F, Fut>(what: &str, timeout: Duration, mut check: F) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<bool>>,
{
    let start = Instant::now();
    loop {
        if check().await? {
            ok(format!("{what} ({} ms)", start.elapsed().as_millis()));
            return Ok(());
        }
        if start.elapsed() > timeout {
            bail!("timed out waiting for: {what}");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

const SYNC: Duration = Duration::from_secs(20);

/// A rule time whose day starts twelve hours from now, so a scenario never
/// straddles the start of a day.
fn far_from_day_start() -> RuleTime {
    let hour = (mast_platform::now_ms().0 / 3_600_000 + 12) % 24;
    RuleTime {
        day_resets: u16::try_from(hour * 60).unwrap_or(0),
        ..RuleTime::default()
    }
}

async fn pair(relay: &str, existing: &Device, new: &Device) -> Result<PairingAccepted> {
    let started = new
        .node
        .start_pairing(StartPairing {
            relay: relay.into(),
            device_name: String::new(),
        })
        .await?;
    ok(format!("{} shows code {}", new.name, started.code));
    let admitted = existing
        .node
        .accept_pairing(AcceptPairing { code: started.code })
        .await?;
    ok(format!("{} admitted {}", existing.name, admitted.device));
    wait_for(&format!("{} joins the account", new.name), SYNC, || async {
        match new.node.pairing_state().await? {
            PairingState::Failed { reason } => bail!("pairing failed: {reason}"),
            state => Ok(matches!(state, PairingState::Done { .. })),
        }
    })
    .await?;
    Ok(admitted)
}

async fn scenarios(relay: &str, token: &str, dir: &Path) -> Result<()> {
    step("open devices A, B and C standalone");
    let a = Device::open(dir, "a")?;
    let b = Device::open(dir, "b")?;
    let c = Device::open(dir, "c")?;

    step("create an account on A");
    let account = a
        .node
        .create_account(CreateAccount {
            relay: relay.into(),
            signup_token: token.into(),
            device_name: String::new(),
        })
        .await?;
    ok(format!("account {}", account.account));
    if a.node.status().await?.account.is_none() {
        bail!("A is not in relay mode after creating an account");
    }

    step("pair B; A admits it");
    pair(relay, &a, &b).await?;
    wait_for("A and B both list two valid devices", SYNC, || async {
        let on_a = a
            .node
            .devices()
            .await?
            .devices
            .iter()
            .filter(|d| d.valid)
            .count();
        let on_b = b
            .node
            .devices()
            .await?
            .devices
            .iter()
            .filter(|d| d.valid)
            .count();
        Ok(on_a == 2 && on_b == 2)
    })
    .await?;

    step("a rule added on A is enforced on B");
    let focus = a
        .node
        .add_rule_from_template(Template::FocusSession(FocusSession {
            target: Target::Any(vec![Matcher::App(REDDIT.into())]),
            from: None,
            duration_ms: 30 * 60_000,
            terms: Terms::default(),
        }))
        .await?;
    ok(format!("A added {}", focus.rule.id));
    wait_for("B has the rule in force", SYNC, || async {
        Ok(b.node
            .rules()
            .await?
            .rules
            .iter()
            .any(|r| r.rule.id == focus.rule.id && r.in_force))
    })
    .await?;
    let now = b.now().await?;
    b.node
        .observe(FakePlatform::foreground(now, REDDIT))
        .await?;
    if !b.blocked(REDDIT) {
        bail!("B did not block {REDDIT}");
    }
    ok("B blocked reddit when it came to the front");
    b.node.observe(FakePlatform::foreground(now, NOTES)).await?;

    step("usage on A and B counts toward one shared limit of 3 minutes");
    let limit = a
        .node
        .add_rule_from_template(Template::DailyLimit(DailyLimit {
            target: Target::Any(vec![Matcher::Service("youtube".into())]),
            limit_seconds: 180,
            action: vec![Action::Block { close: true }],
            terms: Terms {
                time: far_from_day_start(),
                ..Terms::default()
            },
        }))
        .await?;
    wait_for("B has the limit", SYNC, || async {
        Ok(b.node
            .rules()
            .await?
            .rules
            .iter()
            .any(|r| r.rule.id == limit.rule.id))
    })
    .await?;
    a.use_app(YOUTUBE, 120).await?;
    if !a.allowed(YOUTUBE).await? {
        bail!("A blocked youtube after 2 of 3 minutes");
    }
    ok("2 minutes on A: still allowed");
    b.use_app(YOUTUBE, 100).await?;
    wait_for(
        "A and B both block youtube after 2 + 1⅔ minutes",
        SYNC,
        || async { Ok(!a.allowed(YOUTUBE).await? && !b.allowed(YOUTUBE).await?) },
    )
    .await?;
    let total: u64 = a
        .node
        .usage_summary(UsageSummaryQuery {
            from: a.now().await?.minus(10 * 60_000),
            to: a.now().await?,
            group_by: GroupBy::Service,
        })
        .await?
        .groups
        .iter()
        .filter(|g| g.key.as_deref() == Some("youtube"))
        .map(|g| g.seconds)
        .sum();
    ok(format!("A's usage summary counts {total} s of youtube"));

    step("an allow added later waits out the block's 20 s retirement delay");
    let block = a
        .node
        .add_rule(NewRule::from_value(serde_json::json!({
            "kind": "block",
            "name": "No twitch",
            "target": { "any": [{ "app": TWITCH }] },
            "action": [{ "do": "block", "close": true }],
            "retire": { "delay_ms": 20_000 },
        }))?)
        .await?;
    wait_for("B blocks twitch", SYNC, || async {
        Ok(!b.allowed(TWITCH).await?)
    })
    .await?;
    let allow = a
        .node
        .add_rule(NewRule::from_value(serde_json::json!({
            "kind": "allow",
            "name": "Twitch is fine",
            "target": { "any": [{ "app": TWITCH }] },
        }))?)
        .await?;
    let added = Instant::now();
    wait_for("B has the allow", SYNC, || async {
        Ok(b.node
            .rules()
            .await?
            .rules
            .iter()
            .any(|r| r.rule.id == allow.rule.id))
    })
    .await?;
    if b.allowed(TWITCH).await? || a.allowed(TWITCH).await? {
        bail!("the allow won before the block's delay passed");
    }
    ok("right after: twitch is still blocked on A and B");
    wait_for(
        "the allow wins on A and B",
        Duration::from_secs(40),
        || async { Ok(a.allowed(TWITCH).await? && b.allowed(TWITCH).await?) },
    )
    .await?;
    let waited = added.elapsed();
    if waited < Duration::from_secs(15) {
        bail!("the allow won after only {waited:?}");
    }
    ok(format!(
        "it won {} s after it was added; the block was {}",
        waited.as_secs(),
        block.rule.id
    ));

    step("pair C, then revoke it from before its last events");
    let c_id = pair(relay, &a, &c).await?.device;
    let before = c.now().await?;
    // Let the revocation time fall clearly before what C sends next.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let sent = c
        .node
        .add_attestation(Attestation {
            kind: "e2e".into(),
            subject: Some("c-before-revocation".into()),
            value: Some(1.0),
            detail: None,
        })
        .await?;
    let has_c_event = |device: &Device| {
        let id = sent.event.clone();
        let node = device.node.clone();
        async move {
            Ok::<_, anyhow::Error>(
                node.query_events(EventsQuery {
                    kind: Some("core/attestation".into()),
                    ..EventsQuery::default()
                })
                .await?
                .events
                .iter()
                .any(|e| e.id == id),
            )
        }
    };
    wait_for("A and B have C's attestation", SYNC, || async {
        Ok(has_c_event(&a).await? && has_c_event(&b).await?)
    })
    .await?;
    a.node.revoke_device(c_id.clone(), Some(before)).await?;
    ok("A revoked C from before the attestation");
    wait_for("A and B dropped C's attestation", SYNC, || async {
        Ok(!has_c_event(&a).await? && !has_c_event(&b).await?)
    })
    .await?;
    wait_for("A and B list C as no longer valid", SYNC, || async {
        let invalid = |devices: Devices| devices.devices.iter().any(|d| d.id == c_id && !d.valid);
        Ok(invalid(a.node.devices().await?) && invalid(b.node.devices().await?))
    })
    .await?;
    let late = c
        .node
        .add_attestation(Attestation {
            kind: "e2e".into(),
            subject: Some("c-after-revocation".into()),
            value: Some(1.0),
            detail: None,
        })
        .await?;
    let refused = match c.node.flush_outbox().await {
        Err(error) => format!("append failed: {error}"),
        Ok(_) => {
            let status = c.node.status().await?;
            if status.rejected == 0 {
                bail!("the relay accepted C's events after its revocation");
            }
            format!("{} event(s) rejected", status.rejected)
        }
    };
    ok(format!("C can no longer append: {refused}"));
    tokio::time::sleep(Duration::from_secs(2)).await;
    for device in [&a, &b] {
        let seen = device
            .node
            .query_events(EventsQuery {
                limit: Some(EventsQuery::MAX_LIMIT),
                order: Some(Order::Desc),
                ..EventsQuery::default()
            })
            .await?
            .events
            .iter()
            .any(|e| e.id == late.event);
        if seen {
            bail!("{} stored C's event from after its revocation", device.name);
        }
    }
    ok("neither A nor B has C's later event");

    step("B restarts and resumes with the same identity, account and rules");
    let b_id = b.node.device()?;
    b.stop().await?;
    let missed = a
        .node
        .add_rule_from_template(Template::FocusSession(FocusSession {
            target: Target::Any(vec![Matcher::App(NOTES.into())]),
            from: None,
            duration_ms: 5 * 60_000,
            terms: Terms::default(),
        }))
        .await?;
    ok("A added a rule while B was down");
    let b = Device::open(dir, "b")?;
    if b.node.device()? != b_id {
        bail!("B came back with a different identity");
    }
    let status = b.node.status().await?;
    if status.account.map(|a| a.account) != Some(account.account) {
        bail!("B came back without its account");
    }
    if b.allowed(YOUTUBE).await? {
        bail!("B forgot the crossed shared limit");
    }
    ok("same device and account, and youtube is still blocked");
    wait_for("B catches up with the rule it missed", SYNC, || async {
        Ok(b.node
            .rules()
            .await?
            .rules
            .iter()
            .any(|r| r.rule.id == missed.rule.id && r.in_force))
    })
    .await?;

    step("shut down");
    for device in [a, b, c] {
        device.stop().await?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: mast-node-e2e <relay-url> <signup-token> [data-dir]";
    let relay = args.next().context(usage)?;
    let token = args.next().context(usage)?;
    let dir: PathBuf = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/mast-node-e2e"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    let result = scenarios(&relay, &token, &dir).await;
    let _ = std::fs::remove_dir_all(&dir);
    match result {
        Ok(()) => {
            println!("all scenarios passed");
            Ok(())
        }
        Err(error) => {
            println!("  ✗ {error:#}");
            std::process::exit(1);
        }
    }
}
