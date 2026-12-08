//! End-to-end scenarios for the node against a running relay.
//!
//! ```text
//! killjoy-node-e2e <relay-url> <signup-token> [data-dir]
//! ```
//!
//! Runs nodes with fake platforms against the relay and checks: account
//! creation and pairing, a rule added on one device enforced on another, usage
//! on two devices counting towards one shared limit, an allow added later not
//! winning until the block's retirement delay has passed, a revoked device's
//! events being dropped, and a rule one person makes about another counting
//! only once a device of the other accepts it, a device missing a `rules`
//! event a proxy withholds blocking everything until the proxy hands it over,
//! a device joining while the proxy withholds the root grant or lists it at
//! another time than the cut-off the pairing answer carries, and a device
//! pruning its own old events from the relay (a fourth node, on a fake
//! clock). `proxy.rs` is the withholding relay. Prints each step and exits
//! non-zero on the first failure. Data goes in `data-dir` (default
//! `target/killjoy-node-e2e`), which is removed afterwards.
//!
//! Environment variables:
//! - `KILLJOY_E2E_WAIT_SCALE`: integer multiplier for `wait_for` timeouts (distant relay).
//! - `KILLJOY_E2E_PRUNE_FLOOR_LOWERED`: expect relay pruning to free events immediately.
//! - `KILLJOY_E2E_ONLY`: run a single scenario (`release` or `silent`) after creating
//!   an account on A.
//! - `KILLJOY_E2E_EXTRA_DEVICES`: with `KILLJOY_E2E_ONLY`, pair this many extra devices
//!   onto A's account first (and stop them, leaving their grants and streams on the
//!   account) to match a larger account.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use killjoy_crypto::{
    ext_stream_for, new_event_id, new_rule_id, open_event, seal_event, unwrap_stream_key,
    AccountSecret, EncPublicKey, GrantSet, Identity, PairingSecret, SignPublicKey, Signed,
};
use killjoy_model::{
    Action, AddBlockCap, Attestation, Body, ClientKind, CoreEvent, GrantPayload, Label, Mapping,
    MappingOp, Matcher, PairingRequest, Proposal, Receipt, ReceiptKind, Retire, RuleCaps, RuleId,
    RuleTime, StreamClass, StreamId, StreamOp, Target, TimeMs, ALL_STREAMS,
};
use killjoy_node::api::*;
use killjoy_node::testing::FakePlatform;
use killjoy_node::{FakeClock, Node, NodeConfig};
use killjoy_platform::DirectiveKind;
use killjoy_sync::{FetchEventsParams, RelayClient, RelayErrorCode};
use tokio::task::JoinHandle;

mod proxy;
use proxy::{Hold, Proxy};

const YOUTUBE: &str = "com.google.android.youtube";
const REDDIT: &str = "com.reddit.frontpage";
const TWITCH: &str = "tv.twitch.android.app";
const NOTES: &str = "org.example.notes";
const GAME: &str = "org.example.dinnergame";
/// An app no rule names: blocked only when everything is.
const CALCULATOR: &str = "org.example.calculator";
const CLIPS: &str = "org.example.clips";
const FIREFOX: &str = "firefox";
/// Blocked only by the lost device's withheld block in the release step.
const SKETCH: &str = "org.example.sketchpad";
/// Blocked by rules sealed to keys of a device revoked since, and after it.
const PUZZLE: &str = "org.example.puzzle";
const CHESS: &str = "org.example.chess";
const DICE: &str = "org.example.dice";
/// Blocked while a device's connection is silent, to check recovery after reconnect.
const SILENT_APP: &str = "org.example.silentapp";

struct Device {
    name: String,
    node: Node,
    platform: Arc<FakePlatform>,
    task: JoinHandle<killjoy_node::Result<()>>,
}

impl Device {
    fn open(dir: &Path, name: &str) -> Result<Self> {
        Self::open_with_clock(dir, name, None)
    }

    /// A device on `clock` instead of the system clock, if given.
    fn open_with_clock(dir: &Path, name: &str, clock: Option<FakeClock>) -> Result<Self> {
        let platform = FakePlatform::new(&["block", "lock_out", "inform"]);
        let mut config = NodeConfig::new(dir.join(name), name, "Etc/UTC", platform.clone());
        if let Some(clock) = clock {
            config = config.with_clock(Arc::new(clock));
        }
        Self::open_config(name, config, platform)
    }

    /// A device whose releases of missing rules take `ms` instead of a week.
    /// Only a debug build can shorten it.
    #[cfg(debug_assertions)]
    fn open_with_release_delay(dir: &Path, name: &str, ms: i64) -> Result<Self> {
        let platform = FakePlatform::new(&["block", "lock_out", "inform"]);
        let config = NodeConfig::new(dir.join(name), name, "Etc/UTC", platform.clone())
            .with_release_delay(ms);
        Self::open_config(name, config, platform)
    }

    fn open_config(name: &str, config: NodeConfig, platform: Arc<FakePlatform>) -> Result<Self> {
        let node = Node::open(config)?;
        let task = tokio::spawn({
            let node = node.clone();
            async move { node.run().await }
        });
        Ok(Self {
            name: name.to_owned(),
            node,
            platform,
            task,
        })
    }

    async fn now(&self) -> Result<TimeMs> {
        Ok(self.node.status().await?.now)
    }

    /// Keeps `app` in front for `seconds`, then puts notes in front. The
    /// time really passes: a device measures an interval as it is observed,
    /// so use can't be reported after the fact.
    async fn use_app(&self, app: &str, seconds: u64) -> Result<()> {
        let now = self.now().await?;
        self.node
            .observe(FakePlatform::foreground(now, app))
            .await?;
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        let now = self.now().await?;
        self.node
            .observe(FakePlatform::foreground(now, NOTES))
            .await?;
        Ok(())
    }

    /// The person this device belongs to, from its own row in `devices`.
    async fn person(&self) -> Result<killjoy_model::PersonId> {
        self.node
            .devices()
            .await?
            .devices
            .into_iter()
            .find(|d| d.this_device)
            .map(|d| d.person)
            .context("this device isn't in its own device list")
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

    /// Puts Firefox in front, if it isn't, showing `domain`, as its
    /// extension reports it.
    async fn visit(&self, domain: Option<&str>) -> Result<BrowserDecision> {
        let at = self.now().await?;
        self.node
            .browser_heartbeat(BrowserHeartbeat {
                browser: "firefox".into(),
                enabled: true,
                incognito_allowed: true,
                extension_version: None,
                at,
            })
            .await?;
        self.node
            .observe(FakePlatform::foreground(at, FIREFOX))
            .await?;
        Ok(self
            .node
            .browser_observation(BrowserObservation {
                browser: "firefox".into(),
                domain: domain.map(str::to_owned),
                section: None,
                title: None,
                at,
                incognito: false,
                audible: false,
                video: false,
            })
            .await?)
    }

    async fn site_allowed(&self, domain: &str) -> Result<bool> {
        Ok(self
            .node
            .decide(DecideQuery {
                app: Some(FIREFOX.into()),
                domain: Some(domain.into()),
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
    let timeout = timeout * wait_scale();
    let start = Instant::now();
    loop {
        // A check that never returns fails the wait too, saying what it was.
        let left = timeout.saturating_sub(start.elapsed()) + Duration::from_secs(5);
        let done = tokio::time::timeout(left, check()).await.map_err(|_| {
            anyhow::anyhow!("timed out waiting for: {what} (a check never returned)")
        })??;
        if done {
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

/// Stretches every wait, for a relay that is far away, where each request takes
/// longer and an account with many devices joins slowly: `KILLJOY_E2E_WAIT_SCALE=3`.
fn wait_scale() -> u32 {
    std::env::var("KILLJOY_E2E_WAIT_SCALE")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(1)
}

/// Awaits one call a scenario makes, failing with `what` if it takes longer
/// than `limit`, so a call that hangs fails the run instead of stalling it.
async fn within<T>(what: &str, limit: Duration, call: impl Future<Output = T>) -> Result<T> {
    tokio::time::timeout(limit, call)
        .await
        .map_err(|_| anyhow::anyhow!("{what} took longer than {} s", limit.as_secs()))
}

/// How long one call to a device may take in a scenario.
const CALL: Duration = Duration::from_secs(60);

/// How far past a limit shared by two devices the total may go: one step of
/// unsent use (`MIN_STEP_SECONDS`, 5 s) and the relay's delivery, given 2 s
/// here (`docs/node.md`, "Shared limits").
const SHARED_LIMIT_SLACK_S: u64 = 7;

/// A rule time whose day starts twelve hours from now, so a scenario never
/// straddles the start of a day.
fn far_from_day_start() -> RuleTime {
    let hour = (killjoy_platform::now_ms().0 / 3_600_000 + 12) % 24;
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
        .accept_pairing(AcceptPairing {
            code: started.code,
            kind: None,
            grant: None,
        })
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

    if let Ok(only) = std::env::var("KILLJOY_E2E_ONLY") {
        let extra: usize = std::env::var("KILLJOY_E2E_EXTRA_DEVICES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if extra > 0 {
            step(format!("pairing {extra} extra devices onto A's account"));
            for i in 0..extra {
                let d = Device::open(dir, &format!("extra-{i}"))?;
                pair(relay, &a, &d).await?;
                d.stop().await?;
            }
        }
        match only.as_str() {
            "release" => {
                // `release_scenario` looks up the rules stream from a rule on A.
                a.node
                    .add_rule(NewRule::from_value(serde_json::json!({
                        "kind": "block",
                        "name": "Seed rule",
                        "target": { "any": [{ "app": REDDIT }] },
                        "action": [{ "do": "block" }],
                    }))?)
                    .await?;
                #[cfg(debug_assertions)]
                {
                    step("release scenario only (KILLJOY_E2E_ONLY=release)");
                    release_scenario(relay, dir, &a).await?;
                }
                #[cfg(not(debug_assertions))]
                bail!("KILLJOY_E2E_ONLY=release requires a debug build");
            }
            "silent" => {
                step("silent connection scenario only (KILLJOY_E2E_ONLY=silent)");
                silent_connection_scenario(relay, dir, &a).await?;
            }
            "account" => {
                step("bundle sign-in scenario only (KILLJOY_E2E_ONLY=account)");
                bundle_sign_in_scenario(relay, token, dir).await?;
            }
            other => {
                bail!("unknown KILLJOY_E2E_ONLY={other:?} (supported: release, silent, account)")
            }
        }
        for device in [a, b, c] {
            device.stop().await?;
        }
        return Ok(());
    }

    step("B starts a pairing and cancels it; A can't admit it");
    let cancelled = b
        .node
        .start_pairing(StartPairing {
            relay: relay.into(),
            device_name: String::new(),
        })
        .await?;
    let stopped = b.node.cancel_pairing().await?;
    if stopped.code != cancelled.code || !stopped.withdrawn {
        bail!("cancelling didn't close the mailbox: {stopped:?}");
    }
    ok(format!("B cancelled {}", cancelled.code));
    match a
        .node
        .accept_pairing(AcceptPairing {
            code: cancelled.code,
            kind: None,
            grant: None,
        })
        .await
    {
        Err(killjoy_node::NodeError::Conflict(reason)) => ok(format!("A refuses: {reason}")),
        other => bail!("A admitted a cancelled pairing: {other:?}"),
    }
    if b.node.status().await?.account.is_some() {
        bail!("B is half-joined after cancelling");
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

    step("A invites a second person; their first device joins and adds a device of its own");
    person_scenario(relay, dir, &a, &b).await?;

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

    step("usage on A and B counts toward one shared limit of 8 seconds");
    let limit = a
        .node
        .add_rule_from_template(Template::DailyLimit(DailyLimit {
            target: Target::Any(vec![Matcher::Service("youtube".into())]),
            limit_seconds: 8,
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
    a.use_app(YOUTUBE, 5).await?;
    if !a.allowed(YOUTUBE).await? {
        bail!("A blocked youtube after 5 of 8 seconds");
    }
    ok("5 seconds on A: still allowed");
    // A sends its count when it stops counting, not a minute later.
    let a_id = a.node.device()?;
    wait_for(
        "B hears A's 5 seconds",
        Duration::from_secs(SHARED_LIMIT_SLACK_S),
        || async {
            Ok(b.node.rules().await?.rules.iter().any(|r| {
                r.rule.id == limit.rule.id
                    && r.progress.as_ref().is_some_and(|p| {
                        p.by_device
                            .iter()
                            .any(|d| d.device == a_id && d.value >= 5.0)
                    })
            }))
        },
    )
    .await?;
    // B reaches the limit after 3 more seconds. It wakes then and blocks,
    // and sends the crossing at once, so A blocks as soon as it hears.
    // `docs/node.md`, "Shared limits": with two devices the total passes
    // the limit by at most a step (5 s) and the relay's delivery on each.
    let now = b.now().await?;
    b.node
        .observe(FakePlatform::foreground(now, YOUTUBE))
        .await?;
    let started = Instant::now();
    // When each device first blocks, to tell which one was late: B by its
    // own count, A by hearing B's crossing.
    let blocked_at = std::cell::Cell::new((None::<Duration>, None::<Duration>));
    let result = wait_for(
        "A and B both block youtube once B has used the 3 seconds left",
        Duration::from_secs(3 + SHARED_LIMIT_SLACK_S),
        || async {
            let (mut on_a, mut on_b) = blocked_at.get();
            if on_a.is_none() && !a.allowed(YOUTUBE).await? {
                on_a = Some(started.elapsed());
            }
            if on_b.is_none() && !b.allowed(YOUTUBE).await? {
                on_b = Some(started.elapsed());
            }
            blocked_at.set((on_a, on_b));
            Ok(on_a.is_some() && on_b.is_some())
        },
    )
    .await;
    let (on_a, on_b) = blocked_at.get();
    let ms = |at: Option<Duration>| at.map_or("not".into(), |d| format!("{} ms", d.as_millis()));
    println!(
        "  · B blocked {} and A {} after B started (polled every 250 ms)",
        ms(on_b),
        ms(on_a)
    );
    result?;
    let took = started.elapsed();
    let now = b.now().await?;
    b.node.observe(FakePlatform::foreground(now, NOTES)).await?;
    ok(format!(
        "both blocked {} ms after B started, {} ms past the limit",
        took.as_millis(),
        took.as_millis().saturating_sub(3_000)
    ));
    let total: u64 = a
        .node
        .usage_summary(UsageSummaryQuery {
            from: a.now().await?.minus(10 * 60_000),
            to: a.now().await?,
            group_by: GroupBy::Service,
            active: false,
        })
        .await?
        .groups
        .iter()
        .filter(|g| g.key.as_deref() == Some("youtube"))
        .map(|g| g.seconds)
        .sum();
    ok(format!("A's usage summary counts {total} s of youtube"));

    step("opens of a site on A and B count toward one shared limit of 3");
    let opens = a
        .node
        .add_rule(NewRule::from_value(serde_json::json!({
            "kind": "block",
            "name": "Reddit three times a day",
            "target": { "any": [{ "domain": "reddit.com" }] },
            "when": { "aggregate": { "source": "target_opens", "window": "day",
                                     "scope": "shared", "cmp": "at_least", "value": 3.0 } },
            "time": far_from_day_start(),
            "action": [{ "do": "block", "close": false }],
        }))?)
        .await?;
    wait_for("B has the limit on opens", SYNC, || async {
        Ok(b.node
            .rules()
            .await?
            .rules
            .iter()
            .any(|r| r.rule.id == opens.rule.id))
    })
    .await?;
    // On A: Reddit, the next page (a moment with no site), another site,
    // Reddit again. Two opens.
    a.visit(Some("reddit.com")).await?;
    a.visit(None).await?;
    a.visit(Some("reddit.com")).await?;
    a.visit(Some("example.org")).await?;
    a.visit(Some("reddit.com")).await?;
    let explained = a.node.explain_rule(opens.rule.id.clone()).await?;
    if explained.aggregates[0].own != 2.0 {
        bail!(
            "A counted {} opens of reddit, not 2",
            explained.aggregates[0].own
        );
    }
    a.node
        .observe(FakePlatform::foreground(a.now().await?, NOTES))
        .await?;
    if !a.site_allowed("reddit.com").await? {
        bail!("A blocked reddit after 2 of 3 opens");
    }
    ok("two opens on A: still allowed");
    // A sends its count when counting stops; B's third open reaches it.
    let a_id = a.node.device()?;
    wait_for("B hears A's two opens", SYNC, || async {
        Ok(b.node.rules().await?.rules.iter().any(|r| {
            r.rule.id == opens.rule.id
                && r.progress.as_ref().is_some_and(|p| {
                    p.by_device
                        .iter()
                        .any(|d| d.device == a_id && d.value >= 2.0)
                })
        }))
    })
    .await?;
    let decision = b.visit(Some("reddit.com")).await?;
    if decision.allowed {
        bail!("B's open, the third, didn't reach the limit");
    }
    ok("B's open is the third: B blocks reddit");
    wait_for("A blocks reddit", SYNC, || async {
        Ok(!a.site_allowed("reddit.com").await?)
    })
    .await?;
    let explained = b.node.explain_rule(opens.rule.id.clone()).await?;
    let from_a = explained.aggregates[0]
        .other_counted
        .iter()
        .filter(|p| p.device.as_ref() == Some(&a_id))
        .count();
    if from_a != 2 {
        bail!("B's \"what counted\" shows {from_a} of A's opens, not 2");
    }
    b.node
        .observe(FakePlatform::foreground(b.now().await?, NOTES))
        .await?;
    ok("A blocks reddit too, and B's \"what counted\" lists A's two opens");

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

    step("pair C, then revoke it: what it sent before stands, nothing after is taken");
    let c_id = pair(relay, &a, &c).await?.device;
    // A time from before C's event. The revocation claims it, and the claim
    // must decide nothing: a revocation that reached back could take a
    // device's blocks with it.
    let before = c.now().await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let sent = c
        .node
        .add_attestation(Attestation {
            kind: "e2e".into(),
            subject: Some("c-before-revocation".into()),
            value: Some(1.0),
            detail: None,
            day: None,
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
    ok("A revoked C, claiming a time before the attestation");
    wait_for("A and B list C as no longer valid", SYNC, || async {
        let invalid = |devices: Devices| devices.devices.iter().any(|d| d.id == c_id && !d.valid);
        Ok(invalid(a.node.devices().await?) && invalid(b.node.devices().await?))
    })
    .await?;
    if !(has_c_event(&a).await? && has_c_event(&b).await?) {
        bail!("the revocation reached back and dropped what C sent before it");
    }
    ok("A and B kept what C sent before the revocation was registered");
    let late = c
        .node
        .add_attestation(Attestation {
            kind: "e2e".into(),
            subject: Some("c-after-revocation".into()),
            value: Some(1.0),
            detail: None,
            day: None,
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

    step("revoked C reports removal, keeps enforcing existing rules, and can rejoin");
    wait_for(
        "C marks itself revoked and stops retrying",
        SYNC,
        || async {
            let status = c.node.status().await?;
            Ok(status
                .account
                .is_some_and(|acct| acct.revoked && !acct.connected)
                && status.relay_error.as_deref()
                    == Some("this device was removed from the account"))
        },
    )
    .await?;
    if c.allowed(YOUTUBE).await? {
        bail!("revoked C stopped enforcing existing youtube block");
    }
    ok("revoked C still fails closed on existing rules");
    let rejoined = pair(relay, &a, &c).await?;
    if rejoined.device == c_id {
        bail!("rejoined C kept its revoked client id");
    }
    wait_for(
        "rejoined C clears revoked state and reconnects",
        SYNC,
        || async {
            let status = c.node.status().await?;
            Ok(status
                .account
                .is_some_and(|acct| !acct.revoked && acct.connected))
        },
    )
    .await?;
    ok(format!(
        "C rejoined with fresh client id {}",
        rejoined.device
    ));

    step("A, B and C use one app at once under one shared limit of 30 seconds: all three block close to it");
    three_devices_scenario(&a, &b, &c).await?;

    step("headless agent pairs with limited grant, respects caps, maps within its cap, sends untrusted ext + proposals (one a mapping), and can be revoked");
    agent_scenario(relay, dir, &a, &b).await?;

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

    step("a relay that withholds a device's rules event from another: the other blocks everything, and recovers by itself once it is handed over");
    withhold_scenario(relay, dir, &a).await?;

    step("a relay that withholds the root grant, the account's first version 2 grant, from a device joining, or lists it at another time than the cut-off in the pairing answer: the device joins only with the answer's cut-off");
    withheld_root_grant_scenario(relay, dir, &a).await?;

    step("a device that rotated the stream keys is revoked, and the device that revokes it is cut off before it rotates: a device rotates at its next start, and devices that join later read every device's rules, also one that couldn't get the revoked device's keys at first and recovers by itself");
    revoked_keys_scenario(relay, dir, &a).await?;

    #[cfg(debug_assertions)]
    {
        step("a lost device's rules that a relay withholds from two devices: one releases it, cancels, releases again; both block everything until the (shortened) wait is up, and its withheld block applies once it arrives");
        release_scenario(relay, dir, &a).await?;
    }
    #[cfg(not(debug_assertions))]
    step("skipped giving up a lost device's missing rules: only a debug build can shorten the week's wait");

    step("a fourth device of A's fills its detail stream, prunes 100 days later, and the relay's storage goes down");
    prune_scenario(relay, dir, &a, &b).await?;

    step("a device whose connection goes silent stops reporting connected within the pong deadline, and recovers once the relay answers again");
    silent_connection_scenario(relay, dir, &a).await?;

    step("sign in from a bundle via the accounts link flow: a second node reads and enforces what the first did, and a third joins after the first node is revoked");
    bundle_sign_in_scenario(relay, token, dir).await?;

    step("shut down");
    for device in [a, b, c] {
        device.stop().await?;
    }
    Ok(())
}

/// A shared limit across three devices of one person, all using the target
/// at once (`docs/node.md`, "Shared limits"). Together they reach the
/// 30-second limit after 10 s; each must block soon after, within the bound
/// for three devices (10 s + 2D of its own use past the crossing, D the
/// relay's delivery), and the step prints how far past each one went.
async fn three_devices_scenario(a: &Device, b: &Device, c: &Device) -> Result<()> {
    const LIMIT_S: u32 = 30;
    let devices = [a, b, c];
    let limit = a
        .node
        .add_rule_from_template(Template::DailyLimit(DailyLimit {
            target: Target::Any(vec![Matcher::App(CLIPS.into())]),
            limit_seconds: LIMIT_S,
            action: vec![Action::Block { close: true }],
            terms: Terms {
                time: far_from_day_start(),
                ..Terms::default()
            },
        }))
        .await?;
    wait_for("B and C have the limit", SYNC, || async {
        let has = |rules: Rules| rules.rules.iter().any(|r| r.rule.id == limit.rule.id);
        Ok(has(b.node.rules().await?) && has(c.node.rules().await?))
    })
    .await?;
    for device in devices {
        if !device.node.facts()?.rules_missing.is_empty() || !device.allowed(CLIPS).await? {
            bail!("{} doesn't allow clips before anyone used it", device.name);
        }
    }
    for device in devices {
        let now = device.now().await?;
        device
            .node
            .observe(FakePlatform::foreground(now, CLIPS))
            .await?;
    }
    let started = Instant::now();
    let crossing = Duration::from_secs(u64::from(LIMIT_S / 3));
    // The bound for three devices, with a second for the relay's delivery.
    let bound = Duration::from_secs(10 + 2);
    let mut blocked: [Option<Duration>; 3] = [None; 3];
    while blocked.iter().any(Option::is_none) && started.elapsed() < crossing + bound + bound {
        for (i, device) in devices.iter().enumerate() {
            if blocked[i].is_none() && !device.allowed(CLIPS).await? {
                blocked[i] = Some(started.elapsed());
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for device in devices {
        let now = device.now().await?;
        device
            .node
            .observe(FakePlatform::foreground(now, NOTES))
            .await?;
    }
    let past: Vec<String> = devices
        .iter()
        .zip(blocked)
        .map(|(device, at)| match at {
            Some(at) => format!(
                "{} {} ms",
                device.name.to_uppercase(),
                at.as_millis() as i128 - crossing.as_millis() as i128
            ),
            None => format!("{} never", device.name.to_uppercase()),
        })
        .collect();
    println!(
        "  · blocked past the moment the three reached {LIMIT_S} s together (polled every 100 ms): {}",
        past.join(", ")
    );
    for (device, at) in devices.iter().zip(blocked) {
        match at {
            None => bail!("{} never blocked clips", device.name),
            Some(at) if at > crossing + bound => {
                bail!(
                    "{} blocked {} ms past the limit, beyond the bound",
                    device.name,
                    (at - crossing).as_millis()
                )
            }
            Some(at) if at + Duration::from_millis(500) < crossing => {
                bail!(
                    "{} blocked {} ms before the three could reach the limit",
                    device.name,
                    (crossing - at).as_millis()
                )
            }
            Some(_) => {}
        }
    }
    let last = blocked.iter().flatten().max().copied().unwrap_or_default();
    ok(format!(
        "all three blocked within {} ms of reaching the limit together",
        last.saturating_sub(crossing).as_millis()
    ));
    Ok(())
}

/// Decision D against a relay that lies by leaving out: "watcher" (W)
/// joins A's account through a proxy that passes everything through but
/// what it is told to hold. A second new device, "sender" (S), joins
/// directly. The proxy holds S's `rules` events back from W; S adds a
/// block, and on restarting sends a heartbeat whose rules log counts it.
/// W, missing an event the log counts, must block everything, not only the
/// block's target. Once the proxy hands the event over when asked, W must
/// catch up and lift the block on everything by itself, within the node's
/// catch-up interval (30 s), without a restart or a reconnect.
async fn withhold_scenario(relay: &str, dir: &Path, a: &Device) -> Result<()> {
    let proxy = Proxy::start(relay).await?;
    let w = Device::open(dir, "watcher")?;
    let s = Device::open(dir, "sender")?;
    pair(proxy.url(), a, &w).await?;
    pair(relay, a, &s).await?;
    let s_id = s.node.device()?;
    let rules_stream = a
        .node
        .query_events(EventsQuery {
            kind: Some("core/rule".into()),
            ..EventsQuery::default()
        })
        .await?
        .events
        .first()
        .map(|e| e.stream.clone())
        .context("A holds no rule to find the rules stream from")?;
    wait_for("W holds every device's rules", SYNC, || async {
        Ok(w.node.facts()?.rules_missing.is_empty() && w.allowed(CALCULATOR).await?)
    })
    .await?;

    proxy.hold(Hold::Events {
        stream: rules_stream,
        sender: s_id.clone(),
    });
    let held = s
        .node
        .add_rule(NewRule::from_value(serde_json::json!({
            "kind": "block",
            "name": "No dinner game",
            "target": { "any": [{ "app": GAME }] },
            "action": [{ "do": "block", "close": true }],
            "retire": { "delay_ms": 60_000 },
        }))?)
        .await?;
    wait_for("A has S's block, through the relay", SYNC, || async {
        Ok(!a.allowed(GAME).await?)
    })
    .await?;
    // S restarts and sends a heartbeat whose rules log counts the block.
    let s = {
        s.stop().await?;
        Device::open(dir, "sender")?
    };
    let started = Instant::now();
    wait_for(
        "W hears S's heartbeat, misses the block it counts, and blocks everything",
        SYNC,
        || async {
            Ok(w.node.facts()?.rules_missing.contains(&s_id)
                && !w.allowed(CALCULATOR).await?
                && !w.allowed(GAME).await?)
        },
    )
    .await?;
    if proxy.withheld().is_empty() {
        bail!("the proxy withheld nothing, so W blocked for another reason");
    }
    if w.node
        .rules()
        .await?
        .rules
        .iter()
        .any(|r| r.rule.id == held.rule.id)
    {
        bail!("W holds the block the proxy withheld");
    }
    ok(format!(
        "W blocks the calculator too, which no rule names ({} ms after S restarted)",
        started.elapsed().as_millis()
    ));
    // Still blocked a while later: the device doesn't give up waiting.
    tokio::time::sleep(Duration::from_secs(3)).await;
    if w.allowed(CALCULATOR).await? {
        bail!("W stopped blocking everything while the event was still withheld");
    }

    proxy.release();
    let released = Instant::now();
    wait_for(
        "the relay hands the event over when asked: W catches up and blocks only the dinner game",
        Duration::from_secs(45),
        || async {
            Ok(w.node.facts()?.rules_missing.is_empty()
                && w.allowed(CALCULATOR).await?
                && !w.allowed(GAME).await?)
        },
    )
    .await?;
    ok(format!(
        "W recovered {} s after the relay stopped withholding, with S's block in force",
        released.elapsed().as_secs()
    ));
    s.stop().await?;
    w.stop().await?;

    Ok(())
}

/// Whether `device` holds every device's rules in the revoked keys
/// scenario: it misses nobody's, blocks each block's app, and nothing else.
async fn holds_every_block(device: &Device) -> Result<bool> {
    Ok(device.node.facts()?.rules_missing.is_empty()
        && device.allowed(CALCULATOR).await?
        && !device.allowed(PUZZLE).await?
        && !device.allowed(CHESS).await?
        && !device.allowed(DICE).await?)
}

/// Stream keys of a revoked device (`docs/security.md`, "Stream keys of a
/// revoked device"). K revokes a spare device, which makes K announce a new
/// epoch of every stream, and adds a block sealed to K's key. R revokes K,
/// but its rotation is cut off (the proxy fails every key announcement), so
/// the newest epoch of the `rules` stream is still K's. R rotates when it
/// starts again, unless another device that may issue refreshed first and
/// did. A and R add a block each. Then:
///
/// - N2 joins and must hold every device's rules: before the fix it refused
///   K's keys, because K is revoked now, dropped K's block and counted K as
///   missing rules, blocking everything.
/// - R admits N through a proxy that drops K's keys: N blocks
///   everything and says which device's rules it can't read and why. Its
///   store is then put in the state a device on an older build was left in
///   (no note of why). Its admitter's wraps of K's keys never reached the
///   relay, so N asks for them in its heartbeat, a device that holds them
///   wraps them to N, and N recovers by itself.
async fn revoked_keys_scenario(relay: &str, dir: &Path, a: &Device) -> Result<()> {
    let proxy = Proxy::start(relay).await?;
    let k = Device::open(dir, "keymaker")?;
    let spare = Device::open(dir, "spare")?;
    let r = Device::open(dir, "rotator")?;
    pair(relay, a, &k).await?;
    let spare_id = pair(relay, a, &spare).await?.device;
    pair(proxy.url(), a, &r).await?;
    let k_id = k.node.device()?;
    let r_id = r.node.device()?;
    let rules_stream = a
        .node
        .facts()?
        .streams
        .iter()
        .find(|(_, s)| s.class == StreamClass::Rules)
        .map(|(id, _)| id.to_string())
        .context("A knows no rules stream")?;

    k.node.revoke_device(spare_id, None).await?;
    let block = |name: &str, app: &str| {
        NewRule::from_value(serde_json::json!({
            "kind": "block",
            "name": name,
            "target": { "any": [{ "app": app }] },
            "action": [{ "do": "block", "close": true }],
        }))
    };
    k.node.add_rule(block("No puzzle", PUZZLE)?).await?;
    wait_for("A and R hold K's block", SYNC, || async {
        Ok(!a.allowed(PUZZLE).await? && !r.allowed(PUZZLE).await?)
    })
    .await?;
    ok("K revoked a spare device, announcing new keys, and added a block sealed to K's key");

    proxy.hold(Hold::KeyAnnouncements);
    let revoked = Instant::now();
    match r.node.revoke_device(k_id.clone(), None).await {
        Ok(_) => bail!("R's rotation went through although the proxy failed it"),
        Err(error) => ok(format!(
            "R revoked K, and its rotation was cut off: {error}"
        )),
    }
    // K does nothing: the relay closing K's subscription is what tells it.
    wait_for(
        "K, idle, says it was removed and no longer connected",
        Duration::from_secs(10),
        || async {
            let status = k.node.status().await?;
            Ok(status
                .account
                .is_some_and(|account| account.revoked && !account.connected))
        },
    )
    .await?;
    ok(format!(
        "K said it was removed {} ms after R revoked it",
        revoked.elapsed().as_millis()
    ));
    // Other devices hear of it at their next refresh; with no new key
    // announced, nothing makes A refresh sooner.
    if !r
        .node
        .devices()
        .await?
        .devices
        .iter()
        .any(|d| d.id == k_id && !d.valid)
    {
        bail!("R doesn't list K as revoked");
    }
    // R lists the stream keys through the proxy, which learns who announced
    // which epoch from it.
    r.node.refresh_account().await?;
    let k_epochs: Vec<u64> = proxy
        .issuers()
        .into_iter()
        .filter(|((stream, _), issuer)| *stream == rules_stream && *issuer == k_id.as_str())
        .map(|((_, epoch), _)| epoch)
        .collect();
    let newest_k = k_epochs
        .iter()
        .copied()
        .max()
        .context("R never listed a rules epoch of K's")?;
    if proxy
        .issuers()
        .keys()
        .any(|(stream, epoch)| *stream == rules_stream && *epoch > newest_k)
    {
        bail!("an epoch of the rules stream newer than K's was announced although R's rotation failed");
    }
    ok(format!(
        "the newest epoch of the rules stream is still K's ({newest_k})"
    ));

    proxy.release();
    let r = {
        r.stop().await?;
        Device::open(dir, "rotator")?
    };
    // R rotates when it starts again, unless another device that may issue
    // refreshed first (A does on reconnecting) and rotated already; then R
    // finds the stream rotated and leaves it.
    let rotated = Instant::now();
    let rotator = || {
        proxy
            .issuers()
            .into_iter()
            .find(|((stream, epoch), issuer)| {
                *stream == rules_stream && *epoch > newest_k && *issuer != k_id.as_str()
            })
            .map(|(_, issuer)| issuer)
    };
    // Rotating announces a new epoch of every stream K could read and wraps
    // each to every reader, one request at a time through the proxy, so it
    // takes longer than one sync on a busy machine.
    let waited = wait_for(
        "R, started again, lists a rules epoch newer than K's, announced by a device that isn't K",
        Duration::from_secs(60),
        || async {
            r.node.refresh_account().await?;
            Ok(rotator().is_some())
        },
    )
    .await;
    if let Err(error) = waited {
        let relay_error = r.node.status().await.ok().and_then(|s| s.relay_error);
        return Err(error.context(format!("R's last relay error: {relay_error:?}")));
    }
    let who = if rotator().as_deref() == Some(r_id.as_str()) {
        "R"
    } else {
        "another device"
    };
    ok(format!(
        "{who} rotated the keys a removed device holds, {} ms after R started again",
        rotated.elapsed().as_millis()
    ));
    a.node.add_rule(block("No chess", CHESS)?).await?;
    r.node.add_rule(block("No dice", DICE)?).await?;
    wait_for("A and R hold each other's blocks", SYNC, || async {
        Ok(!a.allowed(DICE).await? && !r.allowed(CHESS).await?)
    })
    .await?;

    let n2 = Device::open(dir, "latecomer")?;
    pair(relay, a, &n2).await?;
    wait_for(
        "N2, joining after K's removal, holds K's block and every other: nothing else is blocked",
        SYNC,
        || holds_every_block(&n2),
    )
    .await?;
    ok("N2 reads what was sealed to K's keys and blocks only what the rules name");

    // R admits N, both through the proxy, which drops R's wraps of K's keys
    // to N and won't hand N any wrap of them.
    proxy.hold(Hold::WrappedKeys {
        issuer: k_id.clone(),
    });
    let n = Device::open(dir, "keyless")?;
    pair(proxy.url(), &r, &n).await?;
    wait_for(
        "N, with none of K's keys, blocks everything and says it can't read K's rules",
        SYNC,
        || async {
            let releases = n.node.releases().await?;
            let unreadable = releases
                .missing
                .iter()
                .any(|m| m.device == k_id && m.unreadable && m.blocking);
            Ok(unreadable && !n.allowed(CALCULATOR).await? && !n.allowed(CHESS).await?)
        },
    )
    .await?;
    if !proxy.withheld().iter().any(|w| w.starts_with("key:")) {
        bail!("the proxy withheld no key, so N blocked for another reason");
    }
    ok("N blocks everything and names K as the device whose rules it can't read");

    // What a device on an older build was left with: K's keys refused, K's
    // events dropped, and no note of why. No wrap of K's keys to N is on the
    // relay: N's heartbeat asks for them, and A or R wraps them to N.
    n.stop().await?;
    killjoy_store::Store::open(dir.join("keyless").join("node.db"))?
        .kv_delete("node/unreadable")?;
    proxy.release();
    let n = Device::open(dir, "keyless")?;
    wait_for(
        "N, started again, asks for K's keys, is given them, reads K's rules and lifts the block on everything",
        Duration::from_secs(90),
        || holds_every_block(&n),
    )
    .await?;
    if n.node
        .releases()
        .await?
        .missing
        .iter()
        .any(|m| m.unreadable)
    {
        bail!("N still says it can't read some device's rules");
    }
    ok("N recovered by itself");

    for device in [k, spare, r, n2, n] {
        device.stop().await?;
    }
    Ok(())
}

/// Giving up a lost device's missing rules (`docs/protocol.md`, "Giving up
/// a revoked device's missing rules"), with the week shortened to
/// `RELEASE_WAIT`. The proxy withholds L's `rules` events from R and W, so
/// a block L sends reaches the relay and A but neither of them; L's next
/// heartbeat counts it, and both block everything. L is then lost: R
/// revokes it and gives up its missing rules, which names the part of L's
/// log R holds. R cancels that during the wait, and both stay blocked
/// after it; R releases again, and once the wait is up both lift the block
/// on everything, with L's withheld block gone. When the proxy stops
/// withholding, that block arrives late and applies after all. A held L's
/// block throughout and was never blocked.
#[cfg(debug_assertions)]
async fn release_scenario(relay: &str, dir: &Path, a: &Device) -> Result<()> {
    const RELEASE_WAIT: i64 = 20_000;
    let proxy = Proxy::start(relay).await?;
    let r = Device::open_with_release_delay(dir, "releaser", RELEASE_WAIT)?;
    let w = Device::open_with_release_delay(dir, "waiter", RELEASE_WAIT)?;
    let l = Device::open(dir, "lost")?;
    pair(proxy.url(), a, &r).await?;
    pair(proxy.url(), a, &w).await?;
    pair(relay, a, &l).await?;
    let l_id = l.node.device()?;
    let rules_stream = a
        .node
        .query_events(EventsQuery {
            kind: Some("core/rule".into()),
            ..EventsQuery::default()
        })
        .await?
        .events
        .first()
        .map(|e| e.stream.clone())
        .context("A holds no rule to find the rules stream from")?;
    wait_for("R and W hold every device's rules", SYNC, || async {
        Ok(r.node.facts()?.rules_missing.is_empty()
            && w.node.facts()?.rules_missing.is_empty()
            && r.allowed(CALCULATOR).await?
            && w.allowed(CALCULATOR).await?)
    })
    .await?;

    proxy.hold(Hold::Events {
        stream: rules_stream,
        sender: l_id.clone(),
    });
    l.node
        .add_rule(NewRule::from_value(serde_json::json!({
            "kind": "block",
            "name": "No sketching",
            "target": { "any": [{ "app": SKETCH }] },
            "action": [{ "do": "block", "close": true }],
        }))?)
        .await?;
    wait_for("A has L's block, through the relay", SYNC, || async {
        Ok(!a.allowed(SKETCH).await?)
    })
    .await?;
    // L restarts, sends a heartbeat whose log counts the block, and is lost.
    let l = {
        l.stop().await?;
        Device::open(dir, "lost")?
    };
    wait_for(
        "R and W hear L's heartbeat, miss the block it counts, and block everything",
        SYNC,
        || async {
            Ok(r.node.facts()?.rules_missing.contains(&l_id)
                && w.node.facts()?.rules_missing.contains(&l_id)
                && !r.allowed(CALCULATOR).await?
                && !w.allowed(CALCULATOR).await?)
        },
    )
    .await?;
    within("L stopping", CALL, l.stop()).await??;
    if proxy.withheld().is_empty() {
        bail!("the proxy withheld nothing, so R and W blocked for another reason");
    }

    // A is the account's root, and only a root may revoke a root, so R
    // can't give up A's missing rules; L it can.
    if r.node.may_revoke(&a.node.device()?)? || !r.node.may_revoke(&l_id)? {
        bail!("R may revoke the root A, or may not revoke L");
    }
    let started = Instant::now();
    let first = within(
        "R revoking L and giving up its missing rules",
        CALL,
        r.node.release_device(l_id.clone()),
    )
    .await?
    .context("R revoking L and giving up its missing rules failed")?;
    let Some(first_at) = first.at else {
        bail!("R's release wasn't stamped by the relay");
    };
    ok(format!(
        "R revoked L and gave up its missing rules in {} ms; it takes effect in {} s",
        started.elapsed().as_millis(),
        (first_at.0 - r.now().await?.0) / 1000
    ));
    wait_for(
        "W sees the release, and when it takes effect",
        SYNC,
        || async {
            Ok(w.node
                .releases()
                .await?
                .missing
                .iter()
                .any(|m| m.device == l_id && m.released_at == Some(first_at)))
        },
    )
    .await?;
    within(
        "R cancelling its release",
        CALL,
        r.node.cancel_release(first.event.clone()),
    )
    .await??;
    wait_for("W sees the cancellation", SYNC, || async {
        Ok(w.node
            .releases()
            .await?
            .releases
            .iter()
            .any(|x| x.event == first.event && x.cancelled))
    })
    .await?;
    let wait = (first_at.0 - r.now().await?.0).max(0) as u64;
    tokio::time::sleep(Duration::from_millis(wait) + Duration::from_secs(16)).await;
    if r.allowed(CALCULATOR).await? || w.allowed(CALCULATOR).await? {
        bail!("a cancelled release lifted the block on everything");
    }
    ok("after the cancelled release's time, R and W still block everything");

    let second = within(
        "R giving up L's missing rules again",
        CALL,
        r.node.release_device(l_id.clone()),
    )
    .await??;
    let Some(second_at) = second.at else {
        bail!("R's second release wasn't stamped by the relay");
    };
    if r.allowed(CALCULATOR).await? || w.allowed(CALCULATOR).await? {
        bail!("a release lifted the block before its wait");
    }
    wait_for(
        "once the wait is up, R and W lift the block on everything, without L's withheld block",
        Duration::from_millis(RELEASE_WAIT as u64) + Duration::from_secs(45),
        || async {
            Ok(r.allowed(CALCULATOR).await?
                && w.allowed(CALCULATOR).await?
                && r.allowed(SKETCH).await?
                && w.allowed(SKETCH).await?)
        },
    )
    .await?;
    let late = r.now().await?.0 - second_at.0;
    if late < 0 {
        bail!("R lifted the block {} ms before the release's time", -late);
    }
    ok(format!(
        "R lifted the block {late} ms after the release's time"
    ));

    proxy.release();
    wait_for(
        "the withheld block arrives late and applies on R and W; everything else stays open",
        Duration::from_secs(45),
        || async {
            Ok(!r.allowed(SKETCH).await?
                && !w.allowed(SKETCH).await?
                && r.allowed(CALCULATOR).await?
                && w.allowed(CALCULATOR).await?)
        },
    )
    .await?;
    if !a.allowed(CALCULATOR).await? || a.allowed(SKETCH).await? {
        bail!("A, which held L's block throughout, changed");
    }
    ok("A held L's block throughout and was never blocked");
    r.stop().await?;
    w.stop().await?;
    Ok(())
}

/// Design question F (`docs/security.md`) in an account made with grant
/// version 2, where the account's first version 2 grant is the root grant.
///
/// A relay that withholds it from a device joining leaves the device
/// nothing to check its own grant against, and a listing with no version 2
/// grant at the cut-off the pairing answer carries: the join fails (on the
/// cut-off, which is checked first) and the device stays as it was,
/// standalone, enforcing nothing new.
///
/// The pairing answer carries A's cut-off, which the device pins before it
/// reads the listing, and it joins only on a listing that agrees. One that
/// moves the root grant a millisecond earlier contradicts it, and so does
/// one that moves it a millisecond later, which is what withholding the
/// first version 2 grant does in an account upgraded from version 1 (the
/// next one listed would become the cut-off): either way the device refuses
/// to join and stays standalone. Listed honestly, it joins with A's cut-off.
/// The local relay can't hold version 1 grants, so moving the root grant
/// stands in for withholding here; the node's
/// `a_joining_device_pins_the_cut_off_from_the_pairing_answer` and `killjoy-web`'s
/// `a_cut_off_from_the_pairing_answer_holds_when_the_first_version_2_grant_is_withheld`
/// cover the upgraded account.
async fn withheld_root_grant_scenario(relay: &str, dir: &Path, a: &Device) -> Result<()> {
    let root = a.node.device()?;
    let proxy = Proxy::start(relay).await?;
    proxy.hold(Hold::Grant {
        client: root.clone(),
    });
    let late = Device::open(dir, "late")?;
    match pair(proxy.url(), a, &late).await {
        Err(error) if error.to_string().contains("contradicts the cut-off") => {
            ok(format!("the join fails: {error}"));
        }
        other => bail!("the device joined without the root grant: {other:?}"),
    }
    if proxy.withheld().is_empty() {
        bail!("the proxy withheld nothing");
    }
    if late.node.status().await?.account.is_some() || !late.allowed(CALCULATOR).await? {
        bail!("the device took something from a join that failed");
    }
    ok("the device stays standalone and blocks nothing");

    for (by_ms, how) in [(-1, "early"), (1, "late")] {
        proxy.release();
        proxy.hold(Hold::Restamp {
            client: root.clone(),
            by_ms,
        });
        match pair(proxy.url(), a, &late).await {
            Err(error) if error.to_string().contains("contradicts the cut-off") => {
                ok(format!(
                    "listed a millisecond {how}, it doesn't join: {error}"
                ));
            }
            other => {
                bail!("the device joined on a listing that contradicts the answer: {other:?}")
            }
        }
        if late.node.status().await?.account.is_some() || !late.allowed(CALCULATOR).await? {
            bail!("the device took something from a join it refused");
        }
    }

    proxy.release();
    pair(proxy.url(), a, &late).await?;
    let (theirs, mine) = (
        a.node.facts()?.consent_from,
        late.node.facts()?.consent_from,
    );
    if mine != theirs {
        bail!(
            "the device took the cut-off {} rather than A's {}",
            mine.0,
            theirs.0
        );
    }
    ok(format!(
        "listed honestly, it joins with A's cut-off ({})",
        mine.0
    ));
    wait_for("it holds every rule", SYNC, || async {
        Ok(late.node.facts()?.rules_missing.is_empty() && !late.allowed(GAME).await?)
    })
    .await?;
    late.stop().await?;
    Ok(())
}

/// Pruning (`docs/protocol.md`, "Pruning"). A device can't be made to wait
/// 90 days, so a fourth device, "pruner" (D below), runs on a fake clock: it joins, records events in its
/// `detail` stream and sends them, stops, and its clock moves 100 days on.
/// Its own prune then deletes those events, and the watermark it sends
/// after that frees them on the relay; the one it sent before freed
/// nothing. B checks D's prune record and still holds every device's rules.
///
/// The relay also keeps whatever it stamped less than `PRUNE_MIN_AGE_MS` ago
/// (90 days when deployed), which no fake clock moves. `just e2e-node` runs a
/// relay with it set to 1 ms and sets `KILLJOY_E2E_PRUNE_FLOOR_LOWERED`, and then
/// storage must go down; against any other relay this step reports what it
/// freed and goes on.
async fn prune_scenario(relay: &str, dir: &Path, a: &Device, b: &Device) -> Result<()> {
    const FILLER: usize = 200;
    let floor_lowered = std::env::var_os("KILLJOY_E2E_PRUNE_FLOOR_LOWERED").is_some();
    let clock = FakeClock::new(a.now().await?);
    let d = Device::open_with_clock(dir, "pruner", Some(clock.clone()))?;
    pair(relay, a, &d).await?;
    for i in 0..FILLER {
        d.node
            .record_receipt(
                Receipt {
                    kind: ReceiptKind::Attempt,
                    rule: None,
                    action: None,
                    app: Some(YOUTUBE.into()),
                    detail: Some(format!("e2e filler {i}: {}", "x".repeat(500))),
                },
                None,
            )
            .await?;
    }
    d.node.flush_outbox().await?;
    let node = d.node.clone();
    d.stop().await?;
    let Some(kept) = node.send_prune_watermark().await? else {
        ok("skipped: this relay has no pruning (it answered not_found)");
        return Ok(());
    };
    if kept.events != 0 {
        bail!(
            "D's first watermark freed {} events it still keeps",
            kept.events
        );
    }
    ok(format!(
        "while D keeps them, the relay holds {} bytes of D's ({} in the account)",
        kept.client_bytes, kept.account_bytes
    ));

    clock.advance(100 * TimeMs::DAY);
    let report = node.prune().await?;
    if report.deleted_from_store < FILLER {
        bail!(
            "D's prune 100 days on deleted {} events, expected at least its {FILLER}",
            report.deleted_from_store
        );
    }
    let freed = node
        .send_prune_watermark()
        .await?
        .context("the relay stopped answering prunes")?;
    if floor_lowered {
        if freed.events < FILLER as u64 {
            bail!(
                "the relay freed {} events, expected at least {FILLER}",
                freed.events
            );
        }
        if freed.client_bytes >= kept.client_bytes || freed.account_bytes >= kept.account_bytes {
            bail!(
                "storage didn't go down: D {} -> {}, account {} -> {}",
                kept.client_bytes,
                freed.client_bytes,
                kept.account_bytes,
                freed.account_bytes
            );
        }
    }
    ok(format!(
        "the relay freed {} events ({} bytes, {} tombstones): D {} -> {} bytes, account {} -> {}",
        freed.events,
        freed.bytes,
        freed.tombstones,
        kept.client_bytes,
        freed.client_bytes,
        kept.account_bytes,
        freed.account_bytes
    ));
    let again = node
        .send_prune_watermark()
        .await?
        .context("the relay stopped answering prunes")?;
    if again.events != 0 {
        bail!("a second watermark freed {} more events", again.events);
    }
    ok("a second watermark frees nothing more");

    for device in [a, b] {
        device.node.refresh_account().await?;
        if !device.node.facts()?.rules_missing.is_empty() {
            bail!(
                "{} treats a device as missing rules after D's prune",
                device.name
            );
        }
    }
    ok("A and B checked D's prune record and still hold every device's rules");
    Ok(())
}

/// A device connected through the proxy whose socket goes completely silent
/// (simulating a half-open network or NAT drop): the proxy swallows all frames
/// without closing the socket and stalls any reconnect attempt. Within the
/// subscription's ping interval plus pong timeout (40 s default), the node
/// must stop reporting `connected: true` and surface a transport error. Once
/// the proxy stops silencing traffic, the node must reconnect by itself and
/// enforce a rule added while it was cut off.
async fn silent_connection_scenario(relay: &str, dir: &Path, a: &Device) -> Result<()> {
    let proxy = Proxy::start(relay).await?;
    let s = Device::open(dir, "silent")?;
    pair(proxy.url(), a, &s).await?;
    wait_for("silent device connects through proxy", SYNC, || async {
        let status = s.node.status().await?;
        Ok(status.account.is_some_and(|acct| acct.connected) && status.relay_error.is_none())
    })
    .await?;

    let silenced_at = Instant::now();
    proxy.hold(Hold::Silence);
    wait_for(
        "silent device drops connected status within pong deadline",
        Duration::from_secs(55),
        || async {
            let status = s.node.status().await?;
            Ok(status.account.is_some_and(|acct| !acct.connected) && status.relay_error.is_some())
        },
    )
    .await?;
    let detected_in = silenced_at.elapsed();
    let status = s.node.status().await?;
    let err_msg = status.relay_error.as_deref().unwrap_or_default();
    ok(format!(
        "silent device reported disconnected in {:.1} s ({err_msg})",
        detected_in.as_secs_f64()
    ));

    // A adds a block while the silent device is disconnected.
    a.node
        .add_rule(NewRule::from_value(serde_json::json!({
            "kind": "block",
            "name": "No silent app",
            "target": { "any": [{ "app": SILENT_APP }] },
            "action": [{ "do": "block" }],
            "retire": { "delay_ms": 3_600_000 },
        }))?)
        .await?;

    proxy.release();
    wait_for(
        "silent device reconnects and enforces the rule added while silent",
        SYNC,
        || async {
            let status = s.node.status().await?;
            let connected =
                status.account.is_some_and(|acct| acct.connected) && status.relay_error.is_none();
            Ok(connected && !s.allowed(SILENT_APP).await?)
        },
    )
    .await?;
    ok("silent device reconnected by itself and enforced the rule added while silent");
    s.stop().await?;
    Ok(())
}

/// Adds a second person, as `docs/protocol.md` ("Adding a person")
/// describes: B, a device of A's person but not a root, can't invite; A
/// invites; D answers as the new person's first device and A admits it; D
/// then pairs E as that person's second device. Everyone sees the names the
/// devices gave in their directories, since grants carry none.
async fn person_scenario(relay: &str, dir: &Path, a: &Device, b: &Device) -> Result<()> {
    match b.node.invite_person().await {
        Err(killjoy_node::NodeError::Forbidden(_)) => ok("B, not a root, can't invite a person"),
        other => bail!("B invited a person: {other:?}"),
    }
    let d = Device::open(dir, "d")?;
    let e = Device::open(dir, "e")?;
    let invite = a.node.invite_person().await?;
    ok(format!("A shows invitation code {}", invite.code));
    let answered = d
        .node
        .join_as_person(JoinAsPerson {
            relay: relay.into(),
            code: invite.code.clone(),
            device_name: String::new(),
        })
        .await?;
    if answered.code != invite.code {
        bail!("D answered with another code");
    }
    let admitted = a
        .node
        .admit_person(AdmitPerson {
            code: invite.code.clone(),
        })
        .await?;
    ok(format!(
        "A admitted {} ({})",
        admitted.name, admitted.device
    ));
    wait_for("D joins the account", SYNC, || async {
        match d.node.pairing_state().await? {
            PairingState::Failed { reason } => bail!("joining failed: {reason}"),
            state => Ok(matches!(state, PairingState::Done { .. })),
        }
    })
    .await?;
    let a_person = a.person().await?;
    let d_person = d.person().await?;
    if a_person == d_person {
        bail!("D joined as A's person");
    }
    ok(format!("D is the first device of {d_person}"));

    pair(relay, &d, &e).await?;
    let e_person = e.person().await?;
    if e_person != d_person {
        bail!("E joined as {e_person}, not D's person");
    }
    ok("D, not a root, admitted E for its own person");

    wait_for(
        "A lists D and E by name, as the new person's",
        SYNC,
        || async {
            let devices = a.node.devices().await?.devices;
            let named = |name: &str| {
                devices
                    .iter()
                    .any(|x| x.valid && x.name == name && x.person == d_person)
            };
            Ok(named("d") && named("e"))
        },
    )
    .await?;
    wait_for("E lists A by name", SYNC, || async {
        Ok(e.node
            .devices()
            .await?
            .devices
            .iter()
            .any(|x| x.valid && x.name == "a" && x.person == a_person))
    })
    .await?;

    accept_scenario(a, b, &d, &a_person).await?;
    d.stop().await?;
    e.stop().await?;
    Ok(())
}

/// D makes a rule about A's person. It doesn't count on A or B until a
/// device of A's person accepts it (`docs/protocol.md`, "Accepting a rule
/// about you"); D can't accept it for them. B, not a root, accepts, and both
/// enforce it from then on.
async fn accept_scenario(
    a: &Device,
    b: &Device,
    d: &Device,
    a_person: &killjoy_model::PersonId,
) -> Result<()> {
    let added = d
        .node
        .add_rule(NewRule::from_value(serde_json::json!({
            "kind": "block",
            "name": "No games at dinner",
            "subject": a_person,
            "target": { "any": [{ "app": GAME }] },
            "action": [{ "do": "block" }],
            "retire": { "delay_ms": 3_600_000 },
        }))?)
        .await?;
    let id = added.rule.id;
    ok(format!("D added {id} about A's person"));
    for (device, name) in [(a, "A"), (b, "B")] {
        wait_for(
            &format!("{name} lists the rule as waiting for acceptance"),
            SYNC,
            || async {
                Ok(device
                    .node
                    .rules()
                    .await?
                    .rules
                    .iter()
                    .any(|r| r.rule.id == id && r.awaiting_acceptance && !r.in_force))
            },
        )
        .await?;
        if !device.allowed(GAME).await? {
            bail!("{name} blocked {GAME} before the rule was accepted");
        }
    }
    ok("A and B list it as waiting and don't block the game");
    match d.node.accept_rule(id.clone()).await {
        Err(killjoy_node::NodeError::NotFound(_)) => ok("D can't accept a rule about A's person"),
        other => bail!("D accepted a rule about A's person: {other:?}"),
    }

    let accepted = b.node.accept_rule(id.clone()).await?;
    ok(format!("B accepted it with {}", accepted.event));
    wait_for("A and B both block the game", SYNC, || async {
        Ok(!a.allowed(GAME).await? && !b.allowed(GAME).await?)
    })
    .await?;
    let on_a = a.node.rules().await?.rules;
    match on_a.iter().find(|r| r.rule.id == id) {
        Some(r) if !r.awaiting_acceptance && r.accepted.is_some() => {}
        other => bail!("A doesn't show the rule as accepted: {other:?}"),
    }
    let now = a.now().await?;
    a.node.observe(FakePlatform::foreground(now, GAME)).await?;
    if !a.blocked(GAME) {
        bail!("A did not block {GAME} once the rule was accepted");
    }
    a.node.observe(FakePlatform::foreground(now, NOTES)).await?;
    ok("once B accepted it, A and B enforce it");
    Ok(())
}

/// Runs a headless agent client built directly on `killjoy-crypto` and
/// `killjoy-sync` (matching `docs/protocol.md`) against devices A and B:
/// 1. Pairs via mailbox, inspected and admitted by A with limited grant
///    (`read: summary,rules`, `add_block <= 24h`, `expires: 30d`).
/// 2. Verifies key-wrapping isolation (can unwrap `summary` & `rules`, cannot
///    fetch wrapped keys or events for A's `detail` stream).
/// 3. Appends a block within cap (enforced on A and B) and 4 violations
///    (block over cap, allow, retirement, and a removal from a category,
///    which needs `add_allow`: all dropped & counted).
/// 4. Adds a site to a category: A and B keep it and count it against the
///    agent's own block, not against A's week-long block on the same
///    category (decision F).
/// 5. Appends an `app.coach/checkin` event (`trusted: false`) and two
///    `core/proposal`s to its `ext` stream: a retirement, which A accepts
///    with normal timing, and a mapping, whose effect A's inbox states and
///    which, once A accepts it, counts against both blocks on A and B.
/// 6. A revokes the agent; relay rejects further appends from it.
async fn agent_scenario(relay: &str, dir: &Path, a: &Device, b: &Device) -> Result<()> {
    let agent_id = Identity::generate();
    let agent_client = RelayClient::new(relay, Arc::new(agent_id.clone()))?;
    let secret = PairingSecret::generate();
    let req = PairingRequest {
        sign_key: agent_id.sign_key().to_b64(),
        enc_key: agent_id.enc_key().to_b64(),
        name: "coach-agent".into(),
        kind: ClientKind::Agent,
    };
    agent_client
        .put_pairing_request(&secret.id(), &secret.seal_request(&req))
        .await?;
    let code = secret.code().to_string();

    // Device A inspects the request before accepting.
    let preview = a
        .node
        .inspect_pairing(InspectPairing { code: code.clone() })
        .await?;
    if preview.kind != ClientKind::Agent
        || preview.name != "coach-agent"
        || preview.client != *agent_id.client_id()
    {
        bail!("unexpected pairing preview: {preview:?}");
    }
    ok(format!(
        "A inspected waiting agent {:?} ({})",
        preview.name, preview.client
    ));

    // Trying to admit an agent as a device must be refused.
    if a.node
        .accept_pairing(AcceptPairing {
            code: code.clone(),
            kind: None,
            grant: None,
        })
        .await
        .is_ok()
    {
        bail!("A admitted an agent request as a full device");
    }

    let now = a.now().await?;
    let admitted = a
        .node
        .accept_pairing(AcceptPairing {
            code,
            kind: Some(ClientKind::Agent),
            grant: Some(GrantSpec {
                read: vec![StreamClass::Summary, StreamClass::Rules],
                write: vec![],
                rules: Some(RuleCaps {
                    add_block: Some(AddBlockCap {
                        max_retire_ms: Some(24 * 3_600_000),
                    }),
                    add_allow: false,
                    retire: false,
                }),
                expires_at: Some(now.plus(30 * TimeMs::DAY)),
            }),
        })
        .await?;
    if admitted.kind != Some(ClientKind::Agent) || admitted.device != *agent_id.client_id() {
        bail!("unexpected admitted response: {admitted:?}");
    }
    ok(format!("A admitted agent {}", admitted.device));

    // Agent retrieves and verifies its pairing response.
    let boxed = agent_client.get_pairing_response(&secret.id()).await?;
    let resp = secret.open_response(&boxed.data)?;
    let account_secret = AccountSecret::from_b64(&resp.account_secret)?;
    let signed_grant = Signed::<GrantPayload>::parse(&resp.grant, &resp.account)?;
    let grant = signed_grant.payload;
    if grant.kind != ClientKind::Agent || grant.issue {
        bail!("agent received invalid grant kind or issue=true");
    }

    let summary_stream = account_secret.stream_id(StreamClass::Summary, None);
    let rules_stream = account_secret.stream_id(StreamClass::Rules, None);
    let a_detail_stream = account_secret.stream_id(StreamClass::Detail, Some(&a.node.device()?));

    // Locate the agent's own `ext` stream from its grant (appendable stream other than `rules`).
    let agent_ext_stream = grant
        .streams
        .iter()
        .filter(|(s, ops)| s.as_str() != ALL_STREAMS && ops.contains(&StreamOp::Append))
        .filter_map(|(s, _)| StreamId::parse(s).ok())
        .find(|s| *s != rules_stream)
        .context("agent grant missing its own ext stream")?;

    // Verify grants + stream keys and unwrap only the streams granted for reading.
    let listed_grants = agent_client.get_grants(&resp.account).await?;
    let roots: Vec<SignPublicKey> = resp
        .roots
        .iter()
        .map(|r| SignPublicKey::from_b64(r))
        .collect::<Result<_, _>>()?;
    let mut grant_set = GrantSet::new(resp.account.clone(), roots);
    let mut sorted_grants = listed_grants.grants.clone();
    sorted_grants.sort_by_key(|g| g.registered_at);
    for g in &sorted_grants {
        let _ = grant_set.add_grant(&g.grant, g.registered_at);
    }
    let streams = agent_client.list_streams(&resp.account).await?.streams;
    let relay_now = agent_client.get_time().await?.now;
    let check_at = sorted_grants
        .iter()
        .map(|g| g.registered_at)
        .max()
        .unwrap_or(relay_now)
        .max(relay_now);

    let mut rules_pub: Option<(u32, EncPublicKey)> = None;
    let mut ext_pub: Option<(u32, EncPublicKey)> = None;
    let mut rules_privs = std::collections::BTreeMap::new();
    for s in &streams {
        let verified = grant_set
            .verify_stream_key(&s.record, check_at)
            .with_context(|| format!("verify stream key for {} epoch {}", s.stream, s.epoch))?;
        let pk = EncPublicKey::from_b64(&verified.enc_key)?;
        if s.stream == rules_stream {
            if rules_pub.as_ref().is_none_or(|(e, _)| s.epoch > *e) {
                rules_pub = Some((s.epoch, pk));
            }
            let wrapped = agent_client
                .get_wrapped_key(&resp.account, &s.stream, s.epoch, agent_id.client_id())
                .await?;
            rules_privs.insert(
                s.epoch,
                unwrap_stream_key(&agent_id, &wrapped.wrapped, &s.stream, s.epoch)?,
            );
        } else if s.stream == summary_stream {
            let wrapped = agent_client
                .get_wrapped_key(&resp.account, &s.stream, s.epoch, agent_id.client_id())
                .await?;
            let _ = unwrap_stream_key(&agent_id, &wrapped.wrapped, &s.stream, s.epoch)?;
        } else if s.stream == agent_ext_stream && ext_pub.as_ref().is_none_or(|(e, _)| s.epoch > *e)
        {
            ext_pub = Some((s.epoch, pk));
        }
    }
    let (rules_epoch, rules_key) = rules_pub.context("agent did not see rules stream key")?;
    let (ext_epoch, ext_key) = ext_pub.context("agent did not see its ext stream key")?;
    if rules_privs.is_empty() {
        bail!("agent could not unwrap any rules private key");
    }

    // Agent can decrypt existing rules, and CANNOT fetch A's detail stream or its wrapped key.
    let existing_rules = agent_client
        .fetch_events(
            &resp.account,
            &FetchEventsParams {
                after: 0,
                limit: Some(10),
                streams: vec![rules_stream.clone()],
            },
        )
        .await?;
    if existing_rules.events.is_empty() {
        bail!("agent could not read existing rules stream");
    }
    let first_rule = &existing_rules.events[0];
    let first_rule_key = rules_privs
        .get(&first_rule.epoch)
        .with_context(|| format!("missing rules private key for epoch {}", first_rule.epoch))?;
    let _ = open_event(first_rule, first_rule_key)?;
    match agent_client
        .fetch_events(
            &resp.account,
            &FetchEventsParams {
                after: 0,
                limit: Some(10),
                streams: vec![a_detail_stream.clone()],
            },
        )
        .await
    {
        Err(err) if err.relay_code() == Some(RelayErrorCode::Forbidden) => {}
        other => bail!("expected forbidden reading A's detail stream, got {other:?}"),
    }
    match agent_client
        .get_wrapped_key(&resp.account, &a_detail_stream, 1, agent_id.client_id())
        .await
    {
        Err(err) if err.relay_code() == Some(RelayErrorCode::NotFound) => {}
        other => bail!("expected no wrapped key for A's detail stream, got {other:?}"),
    }
    ok("agent unwrapped summary & rules keys and was denied detail stream");

    // Record baseline `dropped` counts on A and B.
    let a_dropped_before = a.node.status().await?.dropped;
    let b_dropped_before = b.node.status().await?.dropped;

    // A's own week-long block on a category the agent's block names too.
    let coach_games = "coach-games";
    let week_block = a
        .node
        .add_rule(NewRule::from_value(serde_json::json!({
            "kind": "block",
            "name": "Coach games, a week to retire",
            "target": { "any": [{ "category": coach_games }] },
            "action": [{ "do": "block" }],
            "retire": { "delay_ms": 7 * 24 * 3_600_000i64 },
        }))?)
        .await?
        .rule
        .id;

    // 1. Valid block within cap (1h <= 24h) on a test domain and a category.
    let agent_rule_id = new_rule_id();
    let blocked_domain = "agent-blocked.example";
    let mapped_domain = "agent-mapped.example";
    let proposed_domain = "agent-proposed.example";
    let t = agent_client.get_time().await?.now;
    let ok_block = seal_event(
        &agent_id,
        &rules_stream,
        rules_epoch,
        &rules_key,
        new_event_id(t),
        None,
        &Body {
            kind: "core/rule".into(),
            time: t,
            data: serde_json::json!({
                "id": agent_rule_id,
                "kind": "block",
                "owner": resp.person,
                "subject": resp.person,
                "name": "Coach block",
                "target": { "any": [{ "domain": blocked_domain }, { "category": coach_games }] },
                "action": [{ "do": "block" }],
                "retire": { "delay_ms": 3_600_000 },
            }),
        },
    )?;

    // 2. Four cap violations: block over cap (48h), allow, retirement, and a
    // removal from a category (taking something out needs add_allow).
    let over_cap_domain = "agent-overcap.example";
    let over_cap = seal_event(
        &agent_id,
        &rules_stream,
        rules_epoch,
        &rules_key,
        new_event_id(t.plus(1)),
        None,
        &Body {
            kind: "core/rule".into(),
            time: t,
            data: serde_json::json!({
                "id": new_rule_id(),
                "kind": "block",
                "owner": resp.person,
                "subject": resp.person,
                "name": "Too long",
                "target": { "any": [{ "domain": over_cap_domain }] },
                "action": [{ "do": "block" }],
                "retire": { "delay_ms": 48 * 3_600_000 },
            }),
        },
    )?;
    let bad_allow = seal_event(
        &agent_id,
        &rules_stream,
        rules_epoch,
        &rules_key,
        new_event_id(t.plus(2)),
        None,
        &Body {
            kind: "core/rule".into(),
            time: t,
            data: serde_json::json!({
                "id": new_rule_id(),
                "kind": "allow",
                "owner": resp.person,
                "subject": resp.person,
                "name": "Unauthorized allow",
                "target": { "any": [{ "domain": blocked_domain }] },
            }),
        },
    )?;
    let bad_retire = seal_event(
        &agent_id,
        &rules_stream,
        rules_epoch,
        &rules_key,
        new_event_id(t.plus(3)),
        None,
        &CoreEvent::Retire(Retire {
            rule: agent_rule_id.clone(),
        })
        .to_body(t),
    )?;
    let bad_mapping = seal_event(
        &agent_id,
        &rules_stream,
        rules_epoch,
        &rules_key,
        new_event_id(t.plus(4)),
        None,
        &CoreEvent::Mapping(Mapping {
            op: MappingOp::Remove,
            member: Matcher::Domain(blocked_domain.into()),
            label: Label::Category(coach_games.into()),
        })
        .to_body(t),
    )?;
    // An addition to a category, which a capped agent may make (decision F).
    let ok_mapping = seal_event(
        &agent_id,
        &rules_stream,
        rules_epoch,
        &rules_key,
        new_event_id(t.plus(7)),
        None,
        &CoreEvent::Mapping(Mapping {
            op: MappingOp::Add,
            member: Matcher::Domain(mapped_domain.into()),
            label: Label::Category(coach_games.into()),
        })
        .to_body(t),
    )?;

    // 3. Untrusted ext event + core/proposal in the agent's own ext stream.
    let ext_id = new_event_id(t.plus(5));
    let ext_env = seal_event(
        &agent_id,
        &agent_ext_stream,
        ext_epoch,
        &ext_key,
        ext_id.clone(),
        None,
        &Body {
            kind: "app.coach/checkin".into(),
            time: t,
            data: serde_json::json!({ "mood": "focused" }),
        },
    )?;
    let prop_id = new_event_id(t.plus(6));
    let prop_env = seal_event(
        &agent_id,
        &agent_ext_stream,
        ext_epoch,
        &ext_key,
        prop_id.clone(),
        None,
        &Body {
            kind: "core/proposal".into(),
            time: t,
            data: serde_json::json!({
                "retire": agent_rule_id,
                "reason": "Agent suggests retiring block after check-in",
            }),
        },
    )?;

    let map_prop_id = new_event_id(t.plus(8));
    let map_prop_env = seal_event(
        &agent_id,
        &agent_ext_stream,
        ext_epoch,
        &ext_key,
        map_prop_id.clone(),
        None,
        &CoreEvent::Proposal(Proposal {
            add: None,
            retire: None,
            mapping: Some(Mapping {
                op: MappingOp::Add,
                member: Matcher::Domain(proposed_domain.into()),
                label: Label::Category(coach_games.into()),
            }),
            place: None,
            reason: "This site is a game".into(),
        })
        .to_body(t),
    )?;

    let append_res = agent_client
        .append_events(
            &resp.account,
            &[
                ok_block,
                over_cap,
                bad_allow,
                bad_retire,
                bad_mapping,
                ok_mapping,
                ext_env,
                prop_env,
                map_prop_env,
            ],
        )
        .await?;
    if append_res.accepted.len() != 9 || !append_res.rejected.is_empty() {
        bail!("agent append failed: {append_res:?}");
    }
    ok("agent appended valid block and mapping, 4 cap violations, ext event and two proposals");

    // Verify A and B enforce the valid block, ignore & count all 4 violations,
    // mark the ext event untrusted, and show the proposal in the inbox.
    let domain_allowed = |device: &Device, domain: &'static str| {
        let node = device.node.clone();
        async move {
            Ok::<_, anyhow::Error>(
                node.decide(DecideQuery {
                    app: None,
                    domain: Some(domain.into()),
                })
                .await?
                .allowed,
            )
        }
    };
    wait_for(
        "A and B enforce agent's valid block and drop all 4 violations",
        SYNC,
        || async {
            let a_st = a.node.status().await?;
            let b_st = b.node.status().await?;
            Ok(!domain_allowed(a, blocked_domain).await?
                && !domain_allowed(b, blocked_domain).await?
                && domain_allowed(a, over_cap_domain).await?
                && domain_allowed(b, over_cap_domain).await?
                && a_st.dropped >= a_dropped_before + 4
                && b_st.dropped >= b_dropped_before + 4)
        },
    )
    .await?;

    let restricted_by = |device: &Device, domain: &'static str| {
        let node = device.node.clone();
        async move {
            let mut rules: Vec<RuleId> = node
                .decide(DecideQuery {
                    app: None,
                    domain: Some(domain.into()),
                })
                .await?
                .restrictions
                .into_iter()
                .map(|r| r.rule)
                .collect();
            rules.sort();
            Ok::<_, anyhow::Error>(rules)
        }
    };
    wait_for(
        "A and B count the agent's mapping against its own block, not A's week-long one",
        SYNC,
        || async {
            let only_agents = vec![agent_rule_id.clone()];
            Ok(restricted_by(a, mapped_domain).await? == only_agents
                && restricted_by(b, mapped_domain).await? == only_agents)
        },
    )
    .await?;

    wait_for(
        "A and B receive agent's ext event (untrusted) and proposal",
        SYNC,
        || async {
            let check = |device: &Device| {
                let ext_id = ext_id.clone();
                let prop_id = prop_id.clone();
                let node = device.node.clone();
                async move {
                    let evs = node
                        .query_events(EventsQuery {
                            kind: Some("app.coach/checkin".into()),
                            ..Default::default()
                        })
                        .await?
                        .events;
                    let has_ext = evs.iter().any(|e| e.id == ext_id && !e.trusted);
                    let props = node.proposals().await?.proposals;
                    let has_prop = props.iter().any(|p| p.event == prop_id);
                    Ok::<_, anyhow::Error>(has_ext && has_prop)
                }
            };
            Ok(check(a).await? && check(b).await?)
        },
    )
    .await?;

    // A accepts the proposal -> retirement starts with normal 1h delay & clears from both inboxes.
    let accepted = a.node.accept_proposal(prop_id.clone()).await?;
    let retired = accepted
        .retired
        .context("accepting retire proposal did not start retirement")?;
    if retired.at.is_none() {
        bail!("expected timed retirement for 1h block");
    }
    wait_for(
        "proposal clears from A and B inboxes and pending retirement syncs",
        SYNC,
        || async {
            let a_open = a
                .node
                .proposals()
                .await?
                .proposals
                .iter()
                .any(|p| p.event == prop_id);
            let b_open = b
                .node
                .proposals()
                .await?
                .proposals
                .iter()
                .any(|p| p.event == prop_id);
            let b_retiring = b
                .node
                .rules()
                .await?
                .rules
                .iter()
                .any(|r| r.rule.id == agent_rule_id && !r.retiring.is_empty());
            Ok(!a_open && !b_open && b_retiring)
        },
    )
    .await?;

    // A's inbox says what the proposed mapping would do; accepting it makes
    // A's own mapping, which counts against both blocks, beyond the agent's cap.
    let mut both = vec![agent_rule_id.clone(), week_block.clone()];
    both.sort();
    let proposal = a
        .node
        .proposals()
        .await?
        .proposals
        .into_iter()
        .find(|p| p.event == map_prop_id)
        .context("the mapping proposal is not in A's inbox")?;
    let effect = proposal
        .mapping_effect
        .context("the mapping proposal has no effect")?;
    let mut brings: Vec<RuleId> = effect.brings_under.into_iter().map(|r| r.id).collect();
    brings.sort();
    if brings != both || !effect.takes_out_of.is_empty() {
        bail!("unexpected effect of the mapping proposal: {brings:?}");
    }
    if !restricted_by(a, proposed_domain).await?.is_empty() {
        bail!("a proposed mapping counted before it was accepted");
    }
    let accepted = a.node.accept_proposal(map_prop_id.clone()).await?;
    if accepted.mapped.is_none() {
        bail!("accepting the mapping proposal made no mapping");
    }
    wait_for(
        "the accepted mapping counts against both blocks on A and B",
        SYNC,
        || async {
            Ok(restricted_by(a, proposed_domain).await? == both
                && restricted_by(b, proposed_domain).await? == both)
        },
    )
    .await?;

    // Devices list shows the agent with kind + grant summary; revocation stops it.
    let a_devices = a.node.devices().await?.devices;
    let agent_info = a_devices
        .iter()
        .find(|d| d.id == *agent_id.client_id())
        .context("agent missing from GET /devices")?;
    if agent_info.kind != ClientKind::Agent || !agent_info.valid || agent_info.grant.is_none() {
        bail!("unexpected agent device info: {agent_info:?}");
    }
    // A proposal nobody answers before the agent is removed.
    let open_prop_id = new_event_id(agent_client.get_time().await?.now);
    let open_prop = seal_event(
        &agent_id,
        &agent_ext_stream,
        ext_epoch,
        &ext_key,
        open_prop_id.clone(),
        None,
        &Body {
            kind: "core/proposal".into(),
            time: t,
            data: serde_json::json!({
                "retire": week_block,
                "reason": "Left unanswered",
            }),
        },
    )?;
    agent_client
        .append_events(&resp.account, &[open_prop])
        .await?;
    wait_for(
        "A and B list the agent's unanswered proposal",
        SYNC,
        || async {
            let lists =
                |proposals: Proposals| proposals.proposals.iter().any(|p| p.event == open_prop_id);
            Ok(lists(a.node.proposals().await?) && lists(b.node.proposals().await?))
        },
    )
    .await?;
    a.node
        .revoke_device(agent_id.client_id().clone(), None)
        .await?;
    let after_revoke = seal_event(
        &agent_id,
        &agent_ext_stream,
        ext_epoch,
        &ext_key,
        new_event_id(t.plus(10)),
        None,
        &Body {
            kind: "app.coach/checkin".into(),
            time: t,
            data: serde_json::json!({ "after": true }),
        },
    )?;
    match agent_client
        .append_events(&resp.account, &[after_revoke])
        .await
    {
        Err(err) if err.relay_code() == Some(RelayErrorCode::Unauthenticated) => {}
        other => bail!("expected relay to reject revoked agent, got {other:?}"),
    }
    ok("agent revoked and refused by relay");

    // Second review, finding 3: the agent's own stream is derived from its
    // client id, and A cleared it on the relay when it revoked the agent. B
    // takes A's clearing record in: it counts nobody as missing rules, and
    // finds nothing left to clear (it would clear the stream itself if no
    // valid record were listed).
    if agent_ext_stream != ext_stream_for(&resp.account, agent_id.client_id()) {
        bail!("the agent's ext stream is not the one derived from its client id");
    }
    if !a.node.clear_revoked_streams().await?.is_empty() {
        bail!("A had not cleared the revoked agent's stream when it revoked it");
    }
    b.node.refresh_account().await?;
    if !b.node.facts()?.rules_missing.is_empty() {
        bail!("B treats a device as missing rules after A cleared the agent's stream");
    }
    if !b.node.clear_revoked_streams().await?.is_empty() {
        bail!("B found the revoked agent's stream not cleared");
    }
    ok("A cleared the revoked agent's own stream; B checked the record");

    // What the agent asked for and nobody answered goes with it.
    wait_for(
        "A and B no longer list the removed agent's proposal",
        SYNC,
        || async {
            Ok(a.node.proposals().await?.proposals.is_empty()
                && b.node.proposals().await?.proposals.is_empty())
        },
    )
    .await?;
    match a.node.accept_proposal(open_prop_id.clone()).await {
        Err(killjoy_node::NodeError::Conflict(reason)) => {
            ok(format!("A can't accept it: {reason}"));
        }
        other => bail!("A accepted a removed agent's proposal: {other:?}"),
    }

    // A device that joins now never sees the agent's stream: its events,
    // its proposals, answered or not. It must still hold every device's
    // rules and agree with A and B on what counts.
    let newcomer = Device::open(dir, "newcomer")?;
    pair(relay, a, &newcomer).await?;
    let rules_of = |device: &Device| {
        let node = device.node.clone();
        async move {
            Ok::<_, anyhow::Error>(
                node.rules()
                    .await?
                    .rules
                    .into_iter()
                    .map(|r| {
                        (
                            r.rule.id,
                            r.event,
                            r.in_force,
                            r.retired,
                            serde_json::to_string(&r.retiring).unwrap_or_default(),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        }
    };
    wait_for(
        "the newcomer holds every device's rules and agrees with A and B on them",
        SYNC,
        || async {
            let mine = rules_of(&newcomer).await?;
            Ok(newcomer.node.facts()?.rules_missing.is_empty()
                && newcomer.allowed(CALCULATOR).await?
                && mine == rules_of(a).await?
                && mine == rules_of(b).await?)
        },
    )
    .await?;
    if !newcomer.node.proposals().await?.proposals.is_empty() {
        bail!("the newcomer lists a proposal");
    }
    // What the agent's proposals did once accepted is A's own, in `rules`:
    // the retirement it asked for, and the mapping counting against both
    // blocks.
    for domain in [blocked_domain, mapped_domain, proposed_domain] {
        if restricted_by(&newcomer, domain).await? != restricted_by(a, domain).await? {
            bail!("the newcomer and A disagree about {domain}");
        }
    }
    let seen = newcomer
        .node
        .query_events(EventsQuery {
            kind: Some("core/proposal".into()),
            ..EventsQuery::default()
        })
        .await?
        .events
        .len();
    if seen != 0 {
        bail!("the newcomer read {seen} proposal(s) from a cleared stream");
    }
    ok("the newcomer agrees with A and B on rules, retirements, mappings and the empty inbox, and holds none of the agent's proposals");
    newcomer.stop().await?;
    Ok(())
}

/// Small in-process fake accounts service implementing only the three link
/// endpoints (`POST /v1/links`, `GET /v1/links/{id}/answer`,
/// `PUT /v1/links/{id}/bundle`) so `killjoy-node-e2e` exercises the real link
/// client against a local relay without the accounts Worker.
mod fake_accounts {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use anyhow::Result;
    use killjoy_crypto::{open_link_bundle, seal_link_answer, EncKeyPair, EncPublicKey, LinkId};
    use killjoy_model::{AttachAnswer, AttachOffer};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Clone)]
    struct Record {
        key_b64: String,
        answer_box: Option<String>,
        bundle_box: Option<String>,
    }

    #[derive(Clone)]
    pub struct FakeAccounts {
        pub url: String,
        links: Arc<Mutex<BTreeMap<String, Record>>>,
    }

    impl FakeAccounts {
        pub async fn start() -> Result<Self> {
            let links: Arc<Mutex<BTreeMap<String, Record>>> = Arc::new(Mutex::new(BTreeMap::new()));
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;
            let shared = links.clone();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let shared = shared.clone();
                    tokio::spawn(async move {
                        let mut raw = Vec::new();
                        let mut buf = [0u8; 8192];
                        let (head, body) = loop {
                            let Ok(n) = stream.read(&mut buf).await else {
                                return;
                            };
                            if n == 0 {
                                return;
                            }
                            raw.extend_from_slice(&buf[..n]);
                            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                let head = String::from_utf8_lossy(&raw[..pos]).into_owned();
                                let len = head
                                    .lines()
                                    .find_map(|l| {
                                        l.to_ascii_lowercase()
                                            .strip_prefix("content-length:")
                                            .and_then(|v| v.trim().parse::<usize>().ok())
                                    })
                                    .unwrap_or(0);
                                if raw.len() >= pos + 4 + len {
                                    let body =
                                        String::from_utf8_lossy(&raw[pos + 4..pos + 4 + len])
                                            .into_owned();
                                    break (head, body);
                                }
                            }
                        };
                        let mut words = head.split_whitespace();
                        let method = words.next().unwrap_or("");
                        let path = words.next().unwrap_or("");
                        let (status, reply) = handle(&shared, method, path, &body);
                        let resp = format!(
                            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                            reply.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    });
                }
            });
            Ok(Self {
                url: format!("http://{addr}"),
                links,
            })
        }

        pub fn answer_attach(&self, id: &str) -> Result<EncKeyPair> {
            let key_b64 = self.links.lock().unwrap()[id].key_b64.clone();
            let link_id = LinkId::from_base32(id)?;
            let device_pk = EncPublicKey::from_b64(&key_b64)?;
            let page = EncKeyPair::generate();
            let plain = serde_json::to_vec(&AttachAnswer {
                attach: AttachOffer {
                    key: page.public_key().to_b64(),
                    signup_ticket: None,
                },
            })?;
            let boxed = seal_link_answer(&device_pk, &link_id, &plain)?;
            self.links.lock().unwrap().get_mut(id).unwrap().answer_box = Some(boxed);
            Ok(page)
        }

        pub fn open_uploaded_bundle(&self, id: &str, page: &EncKeyPair) -> Result<String> {
            let link_id = LinkId::from_base32(id)?;
            let boxed = self.links.lock().unwrap()[id]
                .bundle_box
                .clone()
                .ok_or_else(|| anyhow::anyhow!("bundle not uploaded yet"))?;
            let plain = open_link_bundle(page, &link_id, &boxed)?;
            Ok(String::from_utf8(plain.to_vec())?)
        }

        pub fn answer_join(&self, id: &str, bundle_json: &str) -> Result<()> {
            let key_b64 = self.links.lock().unwrap()[id].key_b64.clone();
            let link_id = LinkId::from_base32(id)?;
            let device_pk = EncPublicKey::from_b64(&key_b64)?;
            let boxed = seal_link_answer(&device_pk, &link_id, bundle_json.as_bytes())?;
            self.links.lock().unwrap().get_mut(id).unwrap().answer_box = Some(boxed);
            Ok(())
        }
    }

    fn handle(
        links: &Arc<Mutex<BTreeMap<String, Record>>>,
        method: &str,
        path: &str,
        body: &str,
    ) -> (u16, String) {
        let err = |status: u16, code: &str, msg: &str| {
            (
                status,
                serde_json::json!({ "error": { "code": code, "message": msg } }).to_string(),
            )
        };
        let mut st = links.lock().unwrap();
        if method == "POST" && path == "/v1/links" {
            let v: serde_json::Value = match serde_json::from_str(body) {
                Ok(v) => v,
                Err(_) => return err(400, "bad_request", "invalid json"),
            };
            let id = v["id"].as_str().unwrap_or_default().to_owned();
            let key_b64 = v["key"].as_str().unwrap_or_default().to_owned();
            st.insert(
                id,
                Record {
                    key_b64,
                    answer_box: None,
                    bundle_box: None,
                },
            );
            return (201, "{}".into());
        }
        let Some(rest) = path.strip_prefix("/v1/links/") else {
            return err(404, "not_found", "no route");
        };
        let parts: Vec<&str> = rest.split('/').collect();
        match (method, parts.as_slice()) {
            ("GET", [id, "answer"]) => match st.get(*id).and_then(|r| r.answer_box.as_ref()) {
                Some(boxed) => (200, serde_json::json!({ "box": boxed }).to_string()),
                None => err(404, "not_found", "waiting"),
            },
            ("PUT", [id, "bundle"]) => match st.get_mut(*id) {
                Some(rec) => {
                    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
                    rec.bundle_box = v["box"].as_str().map(str::to_owned);
                    (200, "{}".into())
                }
                None => err(404, "not_found", "no link"),
            },
            _ => err(404, "not_found", "no route"),
        }
    }
}

/// Exercises sign-in from a bundle end to end against a real local relay:
/// - Root `R` creates a fresh account and pairs `first` (depth 2).
/// - `first` adds a block (with `on_silence: Enforce` and a 24h retirement
///   delay) and attaches a sign-in via the fake accounts service, producing a
///   keeper (depth 3) and a sealed bundle.
/// - `second` signs in from that bundle (depth 4) and enforces `first`'s block;
///   the keeper is invisible in `devices()` and never trips `on_silence`.
/// - `R` revokes `first` (rotating stream keys, which reach the keeper).
/// - `third` signs in from the same bundle *after* `first` is revoked and
///   still reads and enforces `first`'s block with no missing rules.
/// - `R` detaches the sign-in (revoking the keeper), after which a fourth node
///   cannot sign in with the old bundle.
async fn bundle_sign_in_scenario(relay: &str, token: &str, dir: &Path) -> Result<()> {
    const BUNDLE_APP: &str = "org.example.bundleapp";
    let accounts = fake_accounts::FakeAccounts::start().await?;
    let sub_dir = dir.join("bundle-sign-in");
    std::fs::create_dir_all(&sub_dir)?;

    let open = |name: &str| -> Result<Device> {
        let platform = FakePlatform::new(&["block", "lock_out", "inform"]);
        let config = NodeConfig::new(sub_dir.join(name), name, "Etc/UTC", platform.clone())
            .with_accounts_url(accounts.url.clone());
        Device::open_config(name, config, platform)
    };

    let root = open("bundle-root")?;
    root.node
        .create_account(CreateAccount {
            relay: relay.into(),
            signup_token: token.into(),
            device_name: "Bundle Root".into(),
        })
        .await?;
    wait_for("bundle root connects", SYNC, || async {
        Ok(root
            .node
            .status()
            .await?
            .account
            .is_some_and(|a| a.connected))
    })
    .await?;

    // Pair `first` onto the account at depth 2.
    let first = open("bundle-first")?;
    let pair = first
        .node
        .start_pairing(StartPairing {
            relay: relay.into(),
            device_name: "First".into(),
        })
        .await?;
    root.node
        .accept_pairing(AcceptPairing {
            code: pair.code,
            kind: None,
            grant: None,
        })
        .await?;
    wait_for("first paired and connected", SYNC, || async {
        Ok(first
            .node
            .status()
            .await?
            .account
            .is_some_and(|a| a.connected))
    })
    .await?;

    // First adds a block on BUNDLE_APP with a 24h retirement delay and
    // `on_silence: Enforce`, so any keeper mistaken for a silent device would
    // lock everything down.
    let block_added = first
        .node
        .add_rule(NewRule::from_value(serde_json::json!({
            "kind": "block",
            "name": "No bundle app",
            "target": { "any": [{ "app": BUNDLE_APP }] },
            "when": "always",
            "action": [{ "do": "block", "close": true }],
            "on_silence": { "policy": "enforce", "after_ms": 60_000 },
            "retire": { "delay_ms": 86_400_000 }
        }))?)
        .await?;
    wait_for("root receives first's block", SYNC, || async {
        Ok(!root.allowed(BUNDLE_APP).await?)
    })
    .await?;

    // First attaches a sign-in via the fake accounts service -> keeper + bundle.
    let attach = first
        .node
        .start_account_link(StartAccountLink {
            purpose: killjoy_model::LinkPurpose::Attach,
            accounts_url: Some(accounts.url.clone()),
            device_name: String::new(),
            return_to: None,
        })
        .await?;
    let page_key = accounts.answer_attach(&attach.id)?;
    wait_for("first finishes attach link", SYNC, || async {
        Ok(matches!(
            first.node.account_link_state().await,
            Ok(AccountLinkState::Done { .. })
        ))
    })
    .await?;
    let bundle_json = accounts.open_uploaded_bundle(&attach.id, &page_key)?;
    let keeper_id = first
        .node
        .account_sign_in_status()
        .await?
        .keeper
        .context("first should have an active keeper")?;
    if first
        .node
        .devices()
        .await?
        .devices
        .iter()
        .any(|d| d.id == keeper_id)
    {
        bail!("keeper {keeper_id} leaked into first's devices()");
    }
    ok(format!(
        "first attached sign-in with keeper {keeper_id} (invisible in devices)"
    ));

    // Second node signs in from the bundle.
    let second = open("bundle-second")?;
    let join2 = second
        .node
        .start_account_link(StartAccountLink {
            purpose: killjoy_model::LinkPurpose::Join,
            accounts_url: Some(accounts.url.clone()),
            device_name: "Second".into(),
            return_to: None,
        })
        .await?;
    accounts.answer_join(&join2.id, &bundle_json)?;
    wait_for("second signs in from bundle", SYNC, || async {
        Ok(matches!(
            second.node.account_link_state().await,
            Ok(AccountLinkState::Done { .. })
        ))
    })
    .await?;
    wait_for(
        "second reads and enforces first's block with no missing rules",
        SYNC,
        || async {
            Ok(second.node.facts()?.rules_missing.is_empty()
                && !second.allowed(BUNDLE_APP).await?
                && second.allowed(CALCULATOR).await?)
        },
    )
    .await?;
    // Confirm the retirement delay holds on second (signing in loosens nothing).
    let retire = second.node.retire_rule(block_added.rule.id.clone()).await?;
    if second.allowed(BUNDLE_APP).await? {
        bail!("retiring on bundle-joined device loosened the 24h delay");
    }
    second.node.cancel_retirement(retire.event).await?;
    if second
        .node
        .devices()
        .await?
        .devices
        .iter()
        .any(|d| d.id == keeper_id)
    {
        bail!("keeper {keeper_id} leaked into second's devices()");
    }
    ok("second signed in from the bundle, enforces first's block and respects its retirement delay");

    // Revoke `first` from `root` (rotates stream keys; keeper receives new epochs).
    let first_id = first.node.device()?;
    root.node.revoke_device(first_id.clone(), None).await?;
    wait_for("first sees itself revoked", SYNC, || async {
        Ok(first
            .node
            .status()
            .await?
            .account
            .is_some_and(|a| a.revoked))
    })
    .await?;
    ok(format!(
        "root revoked first ({first_id}) and rotated stream keys"
    ));

    // Third node signs in from the SAME bundle AFTER `first` is revoked!
    let third = open("bundle-third")?;
    let join3 = third
        .node
        .start_account_link(StartAccountLink {
            purpose: killjoy_model::LinkPurpose::Join,
            accounts_url: Some(accounts.url.clone()),
            device_name: "Third".into(),
            return_to: None,
        })
        .await?;
    accounts.answer_join(&join3.id, &bundle_json)?;
    wait_for(
        "third signs in from bundle after first was revoked",
        SYNC,
        || async {
            Ok(matches!(
                third.node.account_link_state().await,
                Ok(AccountLinkState::Done { .. })
            ))
        },
    )
    .await?;
    wait_for(
        "third reads and enforces first's block with no missing rules",
        SYNC,
        || async {
            Ok(third.node.facts()?.rules_missing.is_empty()
                && !third.allowed(BUNDLE_APP).await?
                && third.allowed(CALCULATOR).await?)
        },
    )
    .await?;
    ok("third joined from the bundle after first was revoked and still enforces first's block");

    // Detach revokes the keeper; a fourth node trying the old bundle fails.
    root.node.detach_account().await?;
    let fourth = open("bundle-fourth")?;
    let join4 = fourth
        .node
        .start_account_link(StartAccountLink {
            purpose: killjoy_model::LinkPurpose::Join,
            accounts_url: Some(accounts.url.clone()),
            device_name: "Fourth".into(),
            return_to: None,
        })
        .await?;
    accounts.answer_join(&join4.id, &bundle_json)?;
    wait_for("fourth fails after detach", SYNC, || async {
        Ok(matches!(
            fourth.node.account_link_state().await,
            Ok(AccountLinkState::Failed { .. })
        ))
    })
    .await?;
    ok("after detach, signing in with the old bundle is refused");

    for dev in [root, first, second, third, fourth] {
        dev.stop().await?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: killjoy-node-e2e <relay-url> <signup-token> [data-dir]";
    let relay = args.next().context(usage)?;
    let token = args.next().context(usage)?;
    let dir: PathBuf = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/killjoy-node-e2e"));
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
