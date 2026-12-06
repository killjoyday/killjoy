//! The [`Node`] handle: opening, the loops that drive it, and every
//! operation of the local API.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mast_api::*;
use mast_crypto::{
    new_rule_id, sign_payload, wrap_stream_key, EncPublicKey, Identity, PairingSecret,
    SignPublicKey,
};
use mast_engine::{Engine, Facts};
use mast_model::{
    AccountId, Attestation, Body, Cancel, ClientId, ClientKind, CoreEvent, EventId, GrantPayload,
    Mapping, PairingRequest, PairingResponse, Receipt, ReceiptKind, Retire, RevocationPayload,
    Rule, RuleId, RuleKind, StreamClass, TimeMs, Usage, MODEL_VERSION,
};
use mast_platform::{Observation, ObservationKind, ObservationStream, Platform};
use mast_store::{
    DeliveredEvent, EventQuery, Order as StoreOrder, RejectedEvent, Store, StoredGrant,
    StoredRevocation, StoredStreamKey,
};
use mast_sync::{RelayClient, RelayErrorCode, SubscribeConfig, SubscribeMessage, SyncError};
use tokio::sync::{broadcast, watch, Notify};

use crate::account::{device_rule_caps, device_streams, Account};
use crate::clock::{Clock, Jump, SystemClock, TimeKeeper};
use crate::enforce::{self, Enforcement};
use crate::error::{NodeError, Result};
use crate::labels::Labeler;
use crate::state::{Accept, Published, State, To, HIGH_WATER_KEY, OFFSET_KEY};
use crate::tracker::{self, Signal, Tracker};

/// How often the run loop ticks when nothing else wakes it.
const TICK: Duration = Duration::from_secs(15);
/// How often a heartbeat and the daily totals go out.
const HEARTBEAT_MS: i64 = 5 * TimeMs::MINUTE;
/// How often grants and stream keys are fetched again without a reason.
const REFRESH_EVERY: Duration = Duration::from_secs(15 * 60);
/// How often the engine is rebuilt from the store, which drops events
/// replaced through their slots.
const REBUILD_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// The relay accepts at most this many events per append.
const BATCH: usize = 256;
/// How long a pairing mailbox lives on the relay.
const PAIRING_LIFETIME: Duration = Duration::from_secs(10 * 60);
const PAIRING_POLL: Duration = Duration::from_secs(2);

/// What a node is opened with.
#[derive(Clone)]
pub struct NodeConfig {
    /// Where the node keeps its database. Created if missing.
    pub data_dir: PathBuf,
    /// The name this device gives itself in grants and directories.
    pub device_name: String,
    /// The device's IANA time zone, such as `Europe/Lisbon`.
    pub zone: String,
    pub platform: Arc<dyn Platform>,
    pub clock: Arc<dyn Clock>,
}

impl NodeConfig {
    pub fn new(
        data_dir: impl Into<PathBuf>,
        device_name: impl Into<String>,
        zone: impl Into<String>,
        platform: Arc<dyn Platform>,
    ) -> Self {
        Self {
            data_dir: data_dir.into(),
            device_name: device_name.into(),
            zone: zone.into(),
            platform,
            clock: Arc::new(SystemClock::new()),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
}

/// The device node. Cloning gives another handle to the same node.
#[derive(Clone)]
pub struct Node {
    inner: Arc<Inner>,
}

struct Inner {
    platform: Arc<dyn Platform>,
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
    /// The relay client and account, when there is an account.
    relay: Mutex<Option<(RelayClient, AccountId)>>,
    enforcer: tokio::sync::Mutex<Enforcer>,
    events: broadcast::Sender<WatchMessage>,
    outbox: Arc<Notify>,
    wake: Notify,
    account_changed: watch::Sender<u64>,
    shutdown: watch::Sender<bool>,
    /// The pairing this device started, if any.
    pairing: Mutex<Option<PairingState>>,
    next_change: Mutex<Option<TimeMs>>,
    send_lock: tokio::sync::Mutex<()>,
    refresh_lock: tokio::sync::Mutex<()>,
    setup_lock: tokio::sync::Mutex<()>,
}

/// What enforcement remembers between evaluations.
#[derive(Default)]
struct Enforcer {
    enforcement: Enforcement,
    decision: Option<Decision>,
    blocks: Vec<RuleId>,
}

fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| NodeError::Internal("a node lock was poisoned".into()))
}

fn not_found(error: &SyncError) -> bool {
    error.relay_code() == Some(RelayErrorCode::NotFound)
}

impl Node {
    /// Opens the node in `config.data_dir`, creating a standalone identity on
    /// first use. Reopening resumes with the same identity, account, keys,
    /// cursor and rules; the engine is rebuilt by replaying the store.
    pub fn open(config: NodeConfig) -> Result<Node> {
        std::fs::create_dir_all(&config.data_dir)?;
        let store = Store::open(config.data_dir.join("node.db"))?;
        let clock = config.clock.clone();
        let high: Option<TimeMs> = store.kv_get_json(HIGH_WATER_KEY)?;
        let offset: Option<i64> = store.kv_get_json(OFFSET_KEY)?;
        let wall = clock.now();
        let account = match Account::load(&store, wall)? {
            Some(account) => account,
            None => {
                let identity = match store.get_identity_key()? {
                    Some(bytes) => Identity::from_bytes(&bytes)?,
                    None => Identity::generate(),
                };
                let now = high.map_or(wall, |h| h.max(wall));
                let (account, keys) =
                    Account::generate(identity, config.device_name.clone(), None, now)?;
                for key in &keys {
                    Account::save_key(&store, key)?;
                }
                store.put_grant(&account.grant, now)?;
                account.save(&store)?;
                account
            }
        };
        let time = TimeKeeper::new(clock.as_ref(), account.standalone(), offset, high);
        let (events, _) = broadcast::channel(1024);
        let outbox = Arc::new(Notify::new());
        let capabilities = config.platform.capabilities();
        let relay = match &account.settings.relay {
            Some(url) => Some((
                RelayClient::new(url, Arc::new(account.identity.clone()))?,
                account.id.clone(),
            )),
            None => None,
        };
        let facts = account.facts(time.now(clock.as_ref()));
        let mut state = State {
            store,
            clock: clock.clone(),
            account,
            engine: Engine::new(),
            facts,
            tracker: Tracker::new(State::catalog()),
            labeler: Labeler::new(State::catalog()),
            time,
            zone: config.zone.clone(),
            capabilities,
            last_heard: None,
            connected: false,
            relay_error: None,
            dropped: 0,
            published: Published::default(),
            foreground: None,
            foreground_instance: 0,
            events: events.clone(),
            outbox: outbox.clone(),
        };
        state.rebuild_engine()?;
        Ok(Node {
            inner: Arc::new(Inner {
                platform: config.platform,
                clock,
                state: Mutex::new(state),
                relay: Mutex::new(relay),
                enforcer: tokio::sync::Mutex::new(Enforcer::default()),
                events,
                outbox,
                wake: Notify::new(),
                account_changed: watch::channel(0).0,
                shutdown: watch::channel(false).0,
                pairing: Mutex::new(None),
                next_change: Mutex::new(None),
                send_lock: tokio::sync::Mutex::new(()),
                refresh_lock: tokio::sync::Mutex::new(()),
                setup_lock: tokio::sync::Mutex::new(()),
            }),
        })
    }

    fn state(&self) -> Result<MutexGuard<'_, State>> {
        lock(&self.inner.state)
    }

    fn relay(&self) -> Result<Option<(RelayClient, AccountId)>> {
        Ok(lock(&self.inner.relay)?.clone())
    }

    fn require_relay(&self) -> Result<(RelayClient, AccountId)> {
        self.relay()?
            .ok_or_else(|| NodeError::Unavailable("this device has no account".into()))
    }

    // ---- running ----------------------------------------------------------

    /// Drives the node until [`Node::shutdown`]: observes the platform,
    /// evaluates and enforces, sends the outbox, holds the relay
    /// subscription and publishes state. On shutdown the tracker is flushed
    /// and the outbox sent once more.
    pub async fn run(&self) -> Result<()> {
        let mut shutdown = self.inner.shutdown.subscribe();
        if *shutdown.borrow() {
            return Ok(());
        }
        let mut observations: Option<ObservationStream> = Some(self.inner.platform.start().await?);
        {
            let mut st = self.state()?;
            st.publish_capabilities()?;
            st.publish_heartbeat()?;
            st.publish_totals()?;
        }
        let sender = tokio::spawn({
            let node = self.clone();
            async move { node.send_loop().await }
        });
        let sync = tokio::spawn({
            let node = self.clone();
            async move { node.sync_loop().await }
        });
        self.evaluate().await?;
        let mut last_rebuild = Instant::now();

        loop {
            let pause = self.pause()?;
            tokio::select! {
                _ = shutdown.changed() => break,
                observation = async {
                    match observations.as_mut() {
                        Some(stream) => stream.next().await,
                        None => std::future::pending().await,
                    }
                } => match observation {
                    Some(observation) => self.observe(observation).await?,
                    None => observations = None,
                },
                _ = tokio::time::sleep(pause) => {
                    self.tick().await?;
                    if last_rebuild.elapsed() >= REBUILD_EVERY {
                        let mut st = self.state()?;
                        st.rebuild_engine()?;
                        st.save_exit_memory()?;
                        last_rebuild = Instant::now();
                    }
                }
                _ = self.inner.wake.notified() => self.evaluate().await?,
            }
        }

        if let Some(stream) = observations {
            stream.stop();
        }
        {
            let mut st = self.state()?;
            let at = self.inner.clock.now();
            let events = st.tracker.stop(at);
            st.record_tracked(events)?;
            st.save_exit_memory()?;
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), self.flush_outbox()).await;
        sender.abort();
        sync.abort();
        Ok(())
    }

    /// Asks [`Node::run`] to stop.
    pub fn shutdown(&self) {
        let _ = self.inner.shutdown.send(true);
    }

    /// How long the run loop may sleep: until the next tick or the engine's
    /// next change, whichever is sooner.
    fn pause(&self) -> Result<Duration> {
        let now = self.state()?.now();
        let next = *lock(&self.inner.next_change)?;
        let tick = TICK.as_millis() as i64;
        let until = next.map_or(tick, |t| t.since(now).clamp(0, tick));
        Ok(Duration::from_millis(u64::try_from(until).unwrap_or(0) + 1))
    }

    /// Handles one observation from the platform. [`Node::run`] calls this for
    /// each; drivers and tests may call it directly.
    pub async fn observe(&self, observation: Observation) -> Result<()> {
        {
            let mut st = self.state()?;
            let signal = match observation.kind {
                ObservationKind::Foreground(fg) => {
                    let fg = fg.map(|fg| tracker::Foreground {
                        app: (!fg.app.is_empty()).then_some(fg.app),
                        domain: fg.domain,
                        section: None,
                        title: fg.title,
                    });
                    let same = match (&st.foreground, &fg) {
                        (Some(a), Some(b)) => {
                            a.app == b.app && a.domain == b.domain && a.section == b.section
                        }
                        (None, None) => true,
                        _ => false,
                    };
                    if !same {
                        st.foreground_instance += 1;
                    }
                    st.foreground = fg.clone();
                    Signal::Foreground(fg)
                }
                ObservationKind::Idle => Signal::Idle,
                ObservationKind::Active => Signal::Active,
                ObservationKind::Locked => Signal::Locked,
                ObservationKind::Unlocked => Signal::Unlocked,
                ObservationKind::Notification { app } => Signal::Notification { app },
            };
            let events = st.tracker.on(observation.at, signal);
            st.record_tracked(events)?;
        }
        self.evaluate().await
    }

    /// The periodic work: time passes for the tracker, the clock is checked,
    /// heartbeat and totals go out when due, and rules are evaluated.
    /// [`Node::run`] calls this every 15 seconds and when the engine says an
    /// answer could change.
    pub async fn tick(&self) -> Result<()> {
        let reestimate = {
            let mut st = self.state()?;
            let wall = self.inner.clock.now();
            let events = st.tracker.on(wall, Signal::Tick);
            st.record_tracked(events)?;

            let standalone = st.account.standalone();
            let jump = st.time.check(self.inner.clock.as_ref());
            let reestimate = !standalone && jump != Jump::None;
            if let (true, Jump::Backward(ms)) = (standalone, jump) {
                let now = st.now();
                st.record_core(
                    To::Detail,
                    CoreEvent::Receipt(tamper(format!("the clock moved back by {} s", ms / 1000))),
                    now,
                    None,
                )?;
            }
            if standalone {
                let now = st.now();
                let high: Option<TimeMs> = st.store.kv_get_json(HIGH_WATER_KEY)?;
                if high.is_none_or(|h| h < now) {
                    st.store.kv_set_json(HIGH_WATER_KEY, &now)?;
                }
            }

            let now = st.now();
            if st
                .published
                .heartbeat
                .is_none_or(|t| now.since(t) >= HEARTBEAT_MS)
            {
                st.publish_heartbeat()?;
            }
            if st
                .published
                .totals_at
                .is_none_or(|t| now.since(t) >= HEARTBEAT_MS)
            {
                st.publish_totals()?;
            }
            reestimate
        };
        if reestimate {
            if let Some((client, _)) = self.relay()? {
                let _ = self.estimate_clock(&client).await;
            }
        }
        self.evaluate().await
    }

    /// Evaluates the rules now and enforces the result: records exit
    /// receipts and contributions, sends the directives that changed and
    /// records their receipts.
    pub async fn evaluate(&self) -> Result<()> {
        let mut enforcer = self.inner.enforcer.lock().await;
        let (sends, now) = {
            let mut st = self.state()?;
            let now = st.engine_now();
            let facts = st.facts.clone();
            let evaluation = st.engine.evaluate(&facts, &now);
            for rule in &evaluation.exits_used {
                st.record_core(
                    To::Detail,
                    CoreEvent::Receipt(Receipt {
                        kind: ReceiptKind::ExitUsed,
                        rule: Some(rule.clone()),
                        action: None,
                        app: None,
                        detail: None,
                    }),
                    now.time,
                    None,
                )?;
            }
            st.publish_contributions(evaluation.contributions.clone())?;

            let front = st.foreground.clone().map(|fg| {
                let activity = st.activity(&fg);
                let decision = st.engine.decide(&facts, &now, &activity);
                (fg, activity, decision)
            });
            let supported: BTreeSet<String> = st.capabilities.enforce.iter().cloned().collect();
            let plan = enforce::plan(
                &evaluation.blocks,
                front.as_ref().map(|(fg, _, d)| (fg, d)),
                &supported,
            );
            let names = if plan.device.is_empty() && plan.app.is_empty() {
                BTreeMap::new()
            } else {
                st.rule_names()
            };
            let instance = st.foreground_instance;
            let (sends, receipts) = enforcer.enforcement.update(
                &plan,
                st.foreground.as_ref().map(|fg| (instance, fg)),
                &names,
            );
            for receipt in receipts {
                st.record_core(To::Detail, CoreEvent::Receipt(receipt), now.time, None)?;
            }
            // Say how long each restriction lasts, so the platform can tell
            // the person. Lifts act for no rule and need no end.
            let mut ends = BTreeMap::new();
            let sends: Vec<_> = sends
                .into_iter()
                .map(|mut send| {
                    if !send.rules.is_empty() {
                        let rule = send.directive.rule.clone();
                        let until = *ends
                            .entry(rule.clone())
                            .or_insert_with(|| st.block_ends(&rule, &facts, &now));
                        send.directive = send.directive.with_until(until);
                    }
                    send
                })
                .collect();

            let decision = front.map(|(_, activity, decision)| Decision::new(activity, decision));
            if decision != enforcer.decision {
                enforcer.decision = decision.clone();
                if let Some(decision) = decision {
                    let _ = self.inner.events.send(WatchMessage::Decision {
                        activity: decision.activity.clone(),
                        decision,
                    });
                }
            }
            let blocks: Vec<RuleId> = evaluation.blocks.iter().map(|b| b.rule.clone()).collect();
            if blocks != enforcer.blocks {
                enforcer.blocks = blocks;
                let _ = self.inner.events.send(WatchMessage::Rules);
            }
            *lock(&self.inner.next_change)? = evaluation.next_change;
            (sends, now.time)
        };
        for send in sends {
            let outcome = self.inner.platform.apply(&send.directive).await;
            let mut st = self.state()?;
            for receipt in send.receipts(&outcome) {
                st.record_core(To::Detail, CoreEvent::Receipt(receipt), now, None)?;
            }
        }
        Ok(())
    }

    // ---- sending ----------------------------------------------------------

    async fn send_loop(&self) {
        let mut shutdown = self.inner.shutdown.subscribe();
        let mut backoff = Duration::from_secs(1);
        loop {
            let wait = match self.flush_outbox().await {
                Ok(_) => {
                    backoff = Duration::from_secs(1);
                    Duration::from_secs(30)
                }
                Err(error) => {
                    if let Ok(mut st) = self.state() {
                        st.relay_error = Some(error.to_string());
                    }
                    let wait = backoff;
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                    wait
                }
            };
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = self.inner.outbox.notified() => {}
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }

    /// Sends everything in the outbox now, in batches: to the relay, or
    /// standalone to the loopback. Each event is marked delivered with the
    /// `seq` and `received` it was given and applied again to the engine;
    /// events the relay refuses are marked rejected. Returns how many were
    /// accepted. The send loop calls this; tests may too.
    pub async fn flush_outbox(&self) -> Result<usize> {
        let _guard = self.inner.send_lock.lock().await;
        let mut total = 0;
        loop {
            let batch = self.state()?.store.take_outbox_batch(BATCH)?;
            if batch.is_empty() {
                break;
            }
            let (accepted, rejected) = match self.relay()? {
                None => (self.state()?.loopback_stamp(&batch)?, Vec::new()),
                Some((client, account)) => {
                    let response = client.append_events(&account, &batch).await?;
                    (
                        response
                            .accepted
                            .into_iter()
                            .map(|a| DeliveredEvent {
                                id: a.id,
                                seq: a.seq,
                                received: a.received,
                            })
                            .collect::<Vec<_>>(),
                        response
                            .rejected
                            .into_iter()
                            .map(|r| RejectedEvent {
                                id: r.id,
                                code: r.code,
                            })
                            .collect::<Vec<_>>(),
                    )
                }
            };
            let mut st = self.state()?;
            total += st.delivered(&accepted, &rejected)?;
            st.relay_error = None;
            if accepted.len() + rejected.len() < batch.len() {
                // The relay answered for fewer events than were sent; try the
                // rest later rather than loop.
                break;
            }
        }
        if total > 0 {
            self.evaluate().await?;
        }
        Ok(total)
    }

    // ---- receiving --------------------------------------------------------

    async fn sync_loop(&self) {
        let mut shutdown = self.inner.shutdown.subscribe();
        let mut account_changed = self.inner.account_changed.subscribe();
        loop {
            let relay = self.relay().ok().flatten();
            let Some((client, account)) = relay else {
                tokio::select! {
                    _ = shutdown.changed() => return,
                    _ = account_changed.changed() => continue,
                }
            };
            let _ = self.estimate_clock(&client).await;
            if let Err(error) = self.refresh_account().await {
                self.note_error(&error);
            }
            let cursor = self.state().map(|st| st.store.get_sync_cursor());
            let Ok(Ok(cursor)) = cursor else {
                return;
            };
            let mut subscription =
                client.subscribe_resuming(account, cursor, SubscribeConfig::default());
            let mut first = true;
            let mut refresh = tokio::time::interval(REFRESH_EVERY);
            refresh.tick().await;
            loop {
                tokio::select! {
                    _ = shutdown.changed() => return,
                    _ = account_changed.changed() => break,
                    _ = refresh.tick() => {
                        if let Err(error) = self.refresh_account().await {
                            self.note_error(&error);
                        }
                    }
                    message = subscription.next() => match message {
                        Some(Ok(SubscribeMessage::Hello { now, .. })) => {
                            if let Ok(mut st) = self.state() {
                                st.connected = true;
                                st.last_heard = Some(now);
                                st.relay_error = None;
                            }
                            if !first {
                                // A reconnect: check the clock and the grants again.
                                let _ = self.estimate_clock(&client).await;
                                if let Err(error) = self.refresh_account().await {
                                    self.note_error(&error);
                                }
                            }
                            first = false;
                        }
                        Some(Ok(SubscribeMessage::Events(envelopes))) => {
                            if let Err(error) = self.receive(envelopes).await {
                                self.note_error(&error);
                            }
                        }
                        Some(Err(error)) => {
                            self.note_error(&NodeError::Sync(error));
                            if let Ok(mut st) = self.state() {
                                st.connected = false;
                            }
                            tokio::select! {
                                _ = shutdown.changed() => return,
                                _ = tokio::time::sleep(Duration::from_secs(60)) => break,
                            }
                        }
                        None => {
                            if let Ok(mut st) = self.state() {
                                st.connected = false;
                            }
                            break;
                        }
                    }
                }
            }
        }
    }

    fn note_error(&self, error: &NodeError) {
        if let Ok(mut st) = self.state() {
            st.relay_error = Some(error.to_string());
        }
    }

    /// Verifies, decrypts, stores and applies envelopes from the relay, then
    /// advances the cursor and evaluates. An envelope from an unknown sender,
    /// stream or key epoch makes the node fetch grants and keys once and try
    /// it again; what still fails is dropped and counted.
    pub(crate) async fn receive(&self, envelopes: Vec<mast_model::Envelope>) -> Result<()> {
        let mut retry = Vec::new();
        {
            let mut st = self.state()?;
            let now = st.now();
            st.last_heard = Some(st.last_heard.map_or(now, |t| t.max(now)));
            for envelope in &envelopes {
                match st.accept(envelope, false) {
                    Accept::Stored => {}
                    Accept::Retry => retry.push(envelope.clone()),
                    Accept::Dropped(_) => st.dropped += 1,
                }
            }
        }
        if !retry.is_empty() {
            if let Err(error) = self.refresh_account().await {
                self.note_error(&error);
            }
            let mut st = self.state()?;
            for envelope in &retry {
                if let Accept::Dropped(_) = st.accept(envelope, true) {
                    st.dropped += 1;
                }
            }
        }
        if let Some(max) = envelopes.iter().filter_map(|e| e.seq).max() {
            let st = self.state()?;
            if max > st.store.get_sync_cursor()? {
                st.store.set_sync_cursor(max)?;
            }
        }
        self.evaluate().await
    }

    /// Fetches grants, revocations, stream key records and the keys wrapped
    /// to this device. A revocation learned here discards what the revoked
    /// client sent after it took effect.
    pub async fn refresh_account(&self) -> Result<()> {
        let _guard = self.inner.refresh_lock.lock().await;
        let Some((client, account)) = self.relay()? else {
            return Ok(());
        };
        let listed = client.get_grants(&account).await?;
        {
            let mut st = self.state()?;
            let grants: Vec<StoredGrant> = listed
                .grants
                .iter()
                .map(|g| StoredGrant {
                    grant: g.grant.clone(),
                    registered_at: g.registered_at,
                })
                .collect();
            let revocations: Vec<StoredRevocation> = listed
                .revocations
                .iter()
                .map(|r| StoredRevocation {
                    revocation: r.revocation.clone(),
                    registered_at: r.registered_at,
                })
                .collect();
            st.store.put_grants_and_revocations(&grants, &revocations)?;
            st.account.add_grants(&grants)?;
            let revoked = st.account.add_revocations(&revocations)?;
            st.refresh_facts();
            if !revoked.is_empty() {
                st.purge(&revoked)?;
            }
        }
        let streams = client.list_streams(&account).await?;
        let records: Vec<StoredStreamKey> = streams
            .streams
            .into_iter()
            .map(|s| StoredStreamKey {
                stream: s.stream,
                epoch: s.epoch,
                record: s.record,
            })
            .collect();
        let (missing, me) = {
            let st = self.state()?;
            st.store.put_stream_keys(&records)?;
            let missing: Vec<_> = records
                .iter()
                .filter(|r| {
                    !st.account
                        .private
                        .contains_key(&(r.stream.clone(), r.epoch))
                })
                .map(|r| (r.stream.clone(), r.epoch))
                .collect();
            (missing, st.me().clone())
        };
        for (stream, epoch) in missing {
            match client.get_wrapped_key(&account, &stream, epoch, &me).await {
                Ok(wrapped) => {
                    let mut st = self.state()?;
                    if let Ok(pair) = st.account.unwrap_key(&stream, epoch, &wrapped.wrapped) {
                        st.store.set_stream_private_key(
                            &stream,
                            epoch,
                            pair.to_bytes().as_ref(),
                        )?;
                    }
                }
                Err(error) if not_found(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let mut st = self.state()?;
        let now = st.now();
        st.account.refresh_public(&records, now);
        st.refresh_facts();
        Ok(())
    }

    /// Measures the relay's clock. An offset that moved more than two minutes
    /// since the last measurement is recorded as a tamper receipt.
    async fn estimate_clock(&self, client: &RelayClient) -> Result<()> {
        let before = self.inner.clock.now();
        let started = Instant::now();
        let relay = client.get_time().await?.now;
        let rtt = i64::try_from(started.elapsed().as_millis()).unwrap_or(0);
        let offset = relay.since(before.plus(rtt / 2));
        let mut st = self.state()?;
        st.last_heard = Some(relay);
        if let Some(moved) = st.time.set_offset(offset) {
            st.record_core(
                To::Detail,
                CoreEvent::Receipt(tamper(format!(
                    "the clock offset from the relay moved by {} s",
                    moved / 1000
                ))),
                relay,
                None,
            )?;
        }
        st.store.kv_set_json(OFFSET_KEY, &offset)?;
        Ok(())
    }

    // ---- account setup ----------------------------------------------------

    /// Refuses account setup on a device that already has an account, or
    /// whose standalone rules would be left behind.
    fn check_can_set_up(&self) -> Result<()> {
        let st = self.state()?;
        if !st.account.standalone() {
            return Err(NodeError::Conflict(
                "this device already has an account".into(),
            ));
        }
        if st.has_unretired_blocks() {
            return Err(NodeError::Conflict(
                "this device has standalone blocks that haven't retired; moving it onto an \
                 account would leave them behind"
                    .into(),
            ));
        }
        Ok(())
    }

    /// `POST /account`: creates an account on a relay with this device as its
    /// root, and announces a key for `summary`, `rules`, `state` and this
    /// device's `detail` and `ext` streams. Events made standalone stay in the
    /// store but no longer count.
    pub async fn create_account(&self, request: CreateAccount) -> Result<AccountCreated> {
        let _setup = self.inner.setup_lock.lock().await;
        self.check_can_set_up()?;
        let (identity, name) = self.identity_and_name(&request.device_name)?;
        let client = RelayClient::new(&request.relay, Arc::new(identity.clone()))?;
        let now = client.get_time().await?.now;
        let (mut account, keys) =
            Account::generate(identity, name, Some(request.relay.clone()), now)?;
        client
            .create_account(
                &account.id,
                &account.grant,
                Some(request.signup_token.as_str()).filter(|t| !t.is_empty()),
            )
            .await?;
        let listed = client.get_grants(&account.id).await?;
        let grants: Vec<StoredGrant> = listed
            .grants
            .into_iter()
            .map(|g| StoredGrant {
                grant: g.grant,
                registered_at: g.registered_at,
            })
            .collect();
        account.add_grants(&grants)?;
        let me = account.me().clone();
        let my_key = account.identity.enc_key().clone();
        for key in &keys {
            client
                .put_stream_key(&account.id, &key.stream, key.epoch, &key.record)
                .await?;
            let wrapped = wrap_stream_key(&key.pair, &key.stream, key.epoch, &me, &my_key)?;
            client
                .put_wrapped_key(&account.id, &key.stream, key.epoch, &me, &wrapped)
                .await?;
        }
        let created = AccountCreated {
            account: account.id.clone(),
            person: account.person.clone(),
            device: me,
        };
        self.switch_account(account, &keys, &grants, client).await?;
        Ok(created)
    }

    /// This device's identity, and the name to give it: `name` unless it is
    /// empty, otherwise the name it was opened with.
    fn identity_and_name(&self, name: &str) -> Result<(Identity, String)> {
        let st = self.state()?;
        let name = if name.trim().is_empty() {
            st.account.settings.device_name.clone()
        } else {
            name.trim().to_owned()
        };
        Ok((st.account.identity.clone(), name))
    }

    /// Makes `account` this device's account and starts using the relay.
    async fn switch_account(
        &self,
        account: Account,
        keys: &[crate::account::OwnKey],
        grants: &[StoredGrant],
        client: RelayClient,
    ) -> Result<()> {
        let account_id = account.id.clone();
        {
            let mut st = self.state()?;
            st.store.put_grants_and_revocations(grants, &[])?;
            for key in keys {
                Account::save_key(&st.store, key)?;
            }
            for ((stream, epoch), pair) in &account.private {
                st.store
                    .set_stream_private_key(stream, *epoch, pair.to_bytes().as_ref())?;
            }
            account.save(&st.store)?;
            st.store.set_sync_cursor(0)?;
            st.account = account;
            st.time.use_relay(None);
            st.published = Published::default();
            st.refresh_facts();
            st.rebuild_engine()?;
            st.connected = false;
            st.last_heard = None;
        }
        *lock(&self.inner.relay)? = Some((client.clone(), account_id));
        self.inner.enforcer.lock().await.enforcement.reset();
        let _ = self.estimate_clock(&client).await;
        {
            let mut st = self.state()?;
            st.publish_capabilities()?;
            st.publish_heartbeat()?;
        }
        self.inner.account_changed.send_modify(|n| *n += 1);
        let _ = self.inner.events.send(WatchMessage::Rules);
        self.evaluate().await
    }

    /// `POST /pairing/start`: on a new device, puts a pairing request in the
    /// relay's mailbox and returns the code to show. The node then waits for
    /// an existing device to answer; [`Node::pairing_state`] says how it went.
    pub async fn start_pairing(&self, request: StartPairing) -> Result<PairingStarted> {
        let _setup = self.inner.setup_lock.lock().await;
        self.check_can_set_up()?;
        if matches!(
            *lock(&self.inner.pairing)?,
            Some(PairingState::Waiting { .. })
        ) {
            return Err(NodeError::Conflict("a pairing is already waiting".into()));
        }
        let (identity, name) = self.identity_and_name(&request.device_name)?;
        let client = RelayClient::new(&request.relay, Arc::new(identity.clone()))?;
        let secret = PairingSecret::generate();
        let pairing = PairingRequest {
            sign_key: identity.sign_key().to_b64(),
            enc_key: identity.enc_key().to_b64(),
            name: name.clone(),
            kind: ClientKind::Device,
        };
        client
            .put_pairing_request(&secret.id(), &secret.seal_request(&pairing))
            .await?;
        let code = secret.code().to_string();
        let lifetime = i64::try_from(PAIRING_LIFETIME.as_millis()).unwrap_or(i64::MAX);
        let expires_at = self.state()?.now().plus(lifetime);
        *lock(&self.inner.pairing)? = Some(PairingState::Waiting {
            code: code.clone(),
            expires_at,
        });
        let node = self.clone();
        let relay = request.relay.clone();
        tokio::spawn(async move {
            let result = node
                .wait_for_pairing(client, secret, identity, name, relay)
                .await;
            let state = match result {
                Ok(()) => match node.state() {
                    Ok(st) => PairingState::Done {
                        account: st.account.id.clone(),
                        person: st.account.person.clone(),
                    },
                    Err(error) => PairingState::Failed {
                        reason: error.to_string(),
                    },
                },
                Err(error) => PairingState::Failed {
                    reason: error.to_string(),
                },
            };
            if let Ok(mut status) = lock(&node.inner.pairing) {
                *status = Some(state);
            }
        });
        Ok(PairingStarted { code, expires_at })
    }

    async fn wait_for_pairing(
        &self,
        client: RelayClient,
        secret: PairingSecret,
        identity: Identity,
        name: String,
        relay: String,
    ) -> Result<()> {
        let deadline = Instant::now() + PAIRING_LIFETIME;
        let mut shutdown = self.inner.shutdown.subscribe();
        let response = loop {
            match client.get_pairing_response(&secret.id()).await {
                Ok(boxed) => break secret.open_response(&boxed.data)?,
                Err(error) if not_found(&error) || error.is_retryable() => {}
                Err(error) => return Err(error.into()),
            }
            if Instant::now() >= deadline {
                return Err(NodeError::Conflict(
                    "no device answered the pairing in time".into(),
                ));
            }
            tokio::select! {
                _ = shutdown.changed() => return Err(NodeError::Internal("shutting down".into())),
                _ = tokio::time::sleep(PAIRING_POLL) => {}
            }
        };
        let _setup = self.inner.setup_lock.lock().await;
        self.join(client, response, identity, name, relay).await
    }

    /// Takes in what an existing device answered: checks the grant, fetches
    /// grants, stream key records and the keys wrapped to this device, and
    /// makes this device's `detail` and `ext` streams.
    async fn join(
        &self,
        client: RelayClient,
        response: PairingResponse,
        identity: Identity,
        name: String,
        relay: String,
    ) -> Result<()> {
        let mut account = Account::joined(identity, &response, name, relay)?;
        let listed = client.get_grants(&account.id).await?;
        let grants: Vec<StoredGrant> = listed
            .grants
            .into_iter()
            .map(|g| StoredGrant {
                grant: g.grant,
                registered_at: g.registered_at,
            })
            .collect();
        let revocations: Vec<StoredRevocation> = listed
            .revocations
            .into_iter()
            .map(|r| StoredRevocation {
                revocation: r.revocation,
                registered_at: r.registered_at,
            })
            .collect();
        account.add_grants(&grants)?;
        account.add_revocations(&revocations)?;
        let now = client.get_time().await?.now;
        if account
            .grants
            .grant_at(account.me(), now.max(latest(&grants)))
            .is_none()
        {
            return Err(NodeError::Conflict(
                "the grant in the pairing response isn't valid on the relay".into(),
            ));
        }
        let records: Vec<StoredStreamKey> = client
            .list_streams(&account.id)
            .await?
            .streams
            .into_iter()
            .map(|s| StoredStreamKey {
                stream: s.stream,
                epoch: s.epoch,
                record: s.record,
            })
            .collect();
        let me = account.me().clone();
        for record in &records {
            match client
                .get_wrapped_key(&account.id, &record.stream, record.epoch, &me)
                .await
            {
                Ok(wrapped) => {
                    let _ = account.unwrap_key(&record.stream, record.epoch, &wrapped.wrapped);
                }
                Err(error) if not_found(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        account.refresh_public(&records, now);
        let mut keys = Vec::new();
        for stream in [account.detail_stream(), account.settings.ext_stream.clone()] {
            let epoch = account.public.get(&stream).map_or(1, |(e, _)| e + 1);
            let key = account.new_key(stream.clone(), epoch, now);
            client
                .put_stream_key(&account.id, &stream, epoch, &key.record)
                .await?;
            for (reader, reader_key) in account.readers(&stream, now) {
                let wrapped = wrap_stream_key(&key.pair, &stream, epoch, &reader, &reader_key)?;
                client
                    .put_wrapped_key(&account.id, &stream, epoch, &reader, &wrapped)
                    .await?;
            }
            keys.push(key);
        }
        {
            let st = self.state()?;
            st.store.put_stream_keys(&records)?;
            st.store.put_grants_and_revocations(&[], &revocations)?;
        }
        self.switch_account(account, &keys, &grants, client).await
    }

    /// `GET /pairing`: how the pairing this device started is going.
    pub async fn pairing_state(&self) -> Result<PairingState> {
        lock(&self.inner.pairing)?
            .clone()
            .ok_or_else(|| NodeError::NotFound("this device hasn't started a pairing".into()))
    }

    /// `POST /pairing/accept`: on an existing device, admits the device
    /// showing `code`: issues and registers its grant, wraps every stream key
    /// this device holds to it, and answers the mailbox.
    pub async fn accept_pairing(&self, request: AcceptPairing) -> Result<PairingAccepted> {
        let (client, account) = self.require_relay()?;
        let secret = PairingSecret::from_code(&request.code)
            .map_err(|_| NodeError::bad("that is not a pairing code"))?;
        let boxed = match client.get_pairing_request(&secret.id()).await {
            Ok(boxed) => boxed,
            Err(error) if not_found(&error) => {
                return Err(NodeError::NotFound(
                    "no device is waiting with that code".into(),
                ))
            }
            Err(error) => return Err(error.into()),
        };
        let pairing = secret.open_request(&boxed.data)?;
        if pairing.kind != ClientKind::Device {
            return Err(NodeError::bad("only devices can pair this way"));
        }
        let sign_key = SignPublicKey::from_b64(&pairing.sign_key)?;
        let enc_key = EncPublicKey::from_b64(&pairing.enc_key)?;
        let new_client = sign_key.client_id();
        let (grant, wraps, response) = {
            let st = self.state()?;
            let payload = GrantPayload {
                v: 1,
                account: account.clone(),
                client: new_client.clone(),
                sign_key: pairing.sign_key.clone(),
                enc_key: pairing.enc_key.clone(),
                kind: ClientKind::Device,
                person: st.account.person.clone(),
                name: pairing.name.clone(),
                streams: device_streams(),
                rules: Some(device_rule_caps()),
                issue: true,
                issued_at: st.now(),
                expires_at: None,
                issuer: st.me().clone(),
            };
            let grant = sign_payload(&st.account.identity, &payload);
            let wraps: Vec<_> = st
                .account
                .wrap_all_to(&new_client, &enc_key)?
                .into_iter()
                .filter(|(stream, _, _)| st.facts.streams.contains_key(stream))
                .collect();
            let response = PairingResponse {
                relay: st.account.settings.relay.clone().unwrap_or_default(),
                account: account.clone(),
                person: st.account.person.clone(),
                grant: grant.clone(),
                roots: st.account.roots.clone(),
                account_secret: st.account.secret.to_b64().to_string(),
            };
            (grant, wraps, response)
        };
        client.register_grant(&account, &grant).await?;
        for (stream, epoch, wrapped) in wraps {
            client
                .put_wrapped_key(&account, &stream, epoch, &new_client, &wrapped)
                .await?;
        }
        client
            .put_pairing_response(&secret.id(), &secret.seal_response(&response))
            .await?;
        self.refresh_account().await?;
        Ok(PairingAccepted {
            device: new_client,
            name: pairing.name,
        })
    }

    /// `POST /devices/{id}/revoke`: revokes another client of the account
    /// as of `revoked_at` (default now), discards what it sent after that,
    /// and rotates every stream key to the remaining readers. An earlier
    /// `revoked_at` is for a device known to be lost since then.
    pub async fn revoke_device(
        &self,
        device: ClientId,
        revoked_at: Option<TimeMs>,
    ) -> Result<DeviceRevoked> {
        let (client, account) = self.require_relay()?;
        let (revocation, revoked_at) = {
            let st = self.state()?;
            if &device == st.me() {
                return Err(NodeError::bad("a device can't revoke itself"));
            }
            if !st.account.clients(st.now()).contains_key(&device) {
                return Err(NodeError::NotFound(format!(
                    "no client {device} on this account"
                )));
            }
            let revoked_at = revoked_at.unwrap_or_else(|| st.now());
            let revocation = sign_payload(
                &st.account.identity,
                &RevocationPayload {
                    v: 1,
                    account: account.clone(),
                    client: device.clone(),
                    revoked_at,
                    issuer: st.me().clone(),
                },
            );
            (revocation, revoked_at)
        };
        client.register_revocation(&account, &revocation).await?;
        self.refresh_account().await?;
        self.rotate_keys().await?;
        self.state()?.publish_heartbeat()?;
        self.evaluate().await?;
        Ok(DeviceRevoked { device, revoked_at })
    }

    /// Announces a new epoch for every stream this device seals to and wraps
    /// it to every client that may still read the stream.
    async fn rotate_keys(&self) -> Result<()> {
        let (client, account) = self.require_relay()?;
        let plan: Vec<_> = {
            let st = self.state()?;
            let now = st.now();
            st.account
                .public
                .iter()
                .map(|(stream, (epoch, _))| {
                    (
                        st.account.make_key(stream.clone(), epoch + 1, now),
                        st.account.readers(stream, now),
                    )
                })
                .collect()
        };
        for (key, readers) in plan {
            match client
                .put_stream_key(&account, &key.stream, key.epoch, &key.record)
                .await
            {
                Ok(()) => {}
                // Another device rotated this stream first.
                Err(error) if error.relay_code() == Some(RelayErrorCode::Conflict) => continue,
                Err(error) => return Err(error.into()),
            }
            for (reader, reader_key) in readers {
                let wrapped =
                    wrap_stream_key(&key.pair, &key.stream, key.epoch, &reader, &reader_key)?;
                client
                    .put_wrapped_key(&account, &key.stream, key.epoch, &reader, &wrapped)
                    .await?;
            }
            let mut st = self.state()?;
            Account::save_key(&st.store, &key)?;
            st.account.keep_key(&key);
        }
        self.refresh_account().await
    }

    // ---- reading ----------------------------------------------------------

    /// `GET /status`.
    pub async fn status(&self) -> Result<Status> {
        let st = self.state()?;
        let now = st.now();
        Ok(Status {
            version: env!("CARGO_PKG_VERSION").into(),
            model_version: MODEL_VERSION,
            device: st.me().clone(),
            device_name: st.account.settings.device_name.clone(),
            person: st.account.person.clone(),
            capabilities: st.capabilities.clone(),
            zone: Some(st.zone.clone()),
            now,
            clock_offset_ms: st.time.offset().unwrap_or(0),
            account: st
                .account
                .settings
                .relay
                .as_ref()
                .map(|relay| AccountStatus {
                    account: st.account.id.clone(),
                    relay: relay.clone(),
                    connected: st.connected,
                    last_heard: st.last_heard,
                }),
            outbox: st.store.pending_outbox_count()? as u64,
            rejected: st.store.list_rejected_outbox()?.len() as u64,
            dropped: st.dropped,
            relay_error: st.relay_error.clone(),
        })
    }

    /// `GET /devices`: every client of the account.
    pub async fn devices(&self) -> Result<Devices> {
        let st = self.state()?;
        let now = st.now();
        let state_stream = st.account.stream(StreamClass::State, None);
        let latest = |kind: &str| -> Result<BTreeMap<ClientId, mast_model::Decoded>> {
            let mut out = BTreeMap::new();
            for event in st.store.query_events(
                &EventQuery::new()
                    .kind(kind)
                    .stream(state_stream.clone())
                    .oldest_first(),
            )? {
                out.insert(event.sender.clone(), event);
            }
            Ok(out)
        };
        let heartbeats = latest("core/heartbeat")?;
        let capabilities = latest("core/capabilities")?;
        let devices = st
            .account
            .clients(now)
            .into_iter()
            .map(|(client, (grant, valid))| DeviceInfo {
                this_device: &client == st.me(),
                valid,
                last_heartbeat: heartbeats.get(&client).and_then(|e| e.received),
                capabilities: capabilities.get(&client).and_then(|e| {
                    match CoreEvent::from_body(&e.body) {
                        Ok(Some(CoreEvent::Capabilities(c))) => Some(c),
                        _ => None,
                    }
                }),
                id: client,
                kind: grant.kind,
                name: grant.name,
                person: grant.person,
            })
            .collect();
        Ok(Devices { devices })
    }

    /// Usage intervals that overlap `[from, to)`, from devices' own `detail`
    /// streams, each clipped to the window: the event, its usage with
    /// `seconds` clipped, and where the clipped part starts.
    fn usage_in(
        &self,
        st: &State,
        from: TimeMs,
        to: TimeMs,
    ) -> Result<Vec<(mast_model::Decoded, Usage, TimeMs)>> {
        // An interval that started a little before the window may reach into it.
        let query = EventQuery::new()
            .kind("core/usage")
            .from(from.minus(TimeMs::HOUR))
            .to(to)
            .oldest_first();
        let mut out = Vec::new();
        for event in st.store.query_events(&query)? {
            let own_detail = st.facts.streams.get(&event.stream).is_some_and(|s| {
                s.class == StreamClass::Detail && s.owner.as_ref() == Some(&event.sender)
            });
            if !own_detail {
                continue;
            }
            let Ok(Some(CoreEvent::Usage(mut usage))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            let start = event.body.time;
            let end = start.plus(i64::from(usage.seconds) * 1000);
            let start_in = start.max(from);
            let seconds = end.min(to).since(start_in).max(0) / 1000;
            if seconds > 0 {
                usage.seconds = u32::try_from(seconds).unwrap_or(u32::MAX);
                out.push((event, usage, start_in));
            }
        }
        Ok(out)
    }

    /// `GET /usage/summary`: seconds of use grouped by category, service, app
    /// or device, across every device this one has data for.
    pub async fn usage_summary(&self, query: UsageSummaryQuery) -> Result<UsageSummary> {
        if query.to < query.from {
            return Err(NodeError::bad("to is before from"));
        }
        let st = self.state()?;
        let names: BTreeMap<String, String> = st
            .account
            .clients(st.now())
            .into_iter()
            .map(|(client, (grant, _))| (client.to_string(), grant.name))
            .collect();
        let mut groups: BTreeMap<Option<String>, u64> = BTreeMap::new();
        for (event, usage, _) in self.usage_in(&st, query.from, query.to)? {
            let key = match query.group_by {
                GroupBy::Category => usage.category,
                GroupBy::Service => usage.service,
                GroupBy::App => usage.app.or(usage.domain),
                GroupBy::Device => Some(event.sender.to_string()),
            };
            *groups.entry(key).or_default() += u64::from(usage.seconds);
        }
        let mut groups: Vec<UsageGroup> = groups
            .into_iter()
            .map(|(key, seconds)| UsageGroup {
                name: match query.group_by {
                    GroupBy::Device => key.as_ref().and_then(|k| names.get(k).cloned()),
                    _ => None,
                },
                key,
                seconds,
            })
            .collect();
        groups.sort_by(|a, b| b.seconds.cmp(&a.seconds).then(a.key.cmp(&b.key)));
        Ok(UsageSummary {
            from: query.from,
            to: query.to,
            group_by: query.group_by,
            total_seconds: groups.iter().map(|g| g.seconds).sum(),
            groups,
        })
    }

    /// `GET /usage/detail`: individual foreground intervals, oldest first.
    /// With a limit, the latest ones are kept.
    pub async fn usage_detail(&self, query: UsageDetailQuery) -> Result<UsageDetail> {
        if query.to < query.from {
            return Err(NodeError::bad("to is before from"));
        }
        let st = self.state()?;
        let limit = query.limit.map_or(1000, |l| l as usize);
        let mut intervals: Vec<Interval> = self
            .usage_in(&st, query.from, query.to)?
            .into_iter()
            .filter(|(event, usage, _)| {
                query.device.as_ref().is_none_or(|d| *d == event.sender)
                    && query
                        .app
                        .as_ref()
                        .is_none_or(|a| usage.app.as_ref() == Some(a))
                    && query
                        .service
                        .as_ref()
                        .is_none_or(|s| usage.service.as_ref() == Some(s))
                    && query
                        .category
                        .as_ref()
                        .is_none_or(|c| usage.category.as_ref() == Some(c))
            })
            .map(|(event, usage, start)| Interval {
                event: event.id,
                device: event.sender,
                start,
                usage,
            })
            .collect();
        let excess = intervals.len().saturating_sub(limit);
        intervals.drain(..excess);
        Ok(UsageDetail { intervals })
    }

    /// `GET /events`: stored events, decoded. Events in streams this device
    /// can't place (such as those it made standalone before joining an
    /// account) no longer count and aren't listed.
    pub async fn query_events(&self, query: EventsQuery) -> Result<Events> {
        let st = self.state()?;
        let mut store_query = EventQuery::new().order(match query.order.unwrap_or_default() {
            Order::Asc => StoreOrder::OldestFirst,
            Order::Desc => StoreOrder::NewestFirst,
        });
        if let Some(kind) = query.kind.as_ref().filter(|k| !k.ends_with('*')) {
            store_query = store_query.kind(kind.clone());
        }
        if let Some(sender) = &query.sender {
            store_query = store_query.sender(sender.clone());
        }
        if let Some(from) = query.from {
            store_query = store_query.from(from);
        }
        if let Some(to) = query.to {
            store_query = store_query.to(to);
        }
        if let Some(class @ (StreamClass::Summary | StreamClass::Rules | StreamClass::State)) =
            query.stream_class
        {
            store_query = store_query.stream(st.account.stream(class, None));
        }
        let events = st
            .store
            .query_events(&store_query)?
            .iter()
            .filter_map(|event| st.view(event))
            .filter(|event| query.matches(event))
            .take(query.effective_limit())
            .collect();
        Ok(Events { events })
    }

    /// `GET /watch`: every stored event as it arrives, plus decision and rule
    /// change notices.
    pub fn watch(&self) -> broadcast::Receiver<WatchMessage> {
        self.inner.events.subscribe()
    }

    /// `GET /decide`: what the engine would do about this activity now.
    pub async fn decide(&self, query: DecideQuery) -> Result<Decision> {
        query.check()?;
        let st = self.state()?;
        let fg = tracker::Foreground {
            app: query.app,
            domain: query.domain,
            section: None,
            title: None,
        };
        let activity = st.activity(&fg);
        let now = st.engine_now();
        let decision = st.engine.decide(&st.facts, &now, &activity);
        Ok(Decision::new(activity, decision))
    }

    /// `GET /rules`: every rule with its state, ordered by rule id. A rule
    /// this device made that the relay hasn't received yet is listed with no
    /// `received` time; an allow isn't in force until it has one.
    pub async fn rules(&self) -> Result<Rules> {
        let st = self.state()?;
        let now = st.engine_now();
        let rules_stream = st.account.stream(StreamClass::Rules, None);
        let of_kind = |kind: &str| {
            st.store.query_events(
                &EventQuery::new()
                    .kind(kind)
                    .stream(rules_stream.clone())
                    .oldest_first(),
            )
        };
        let retires = of_kind("core/retire")?;
        let cancelled: BTreeSet<EventId> = of_kind("core/cancel")?
            .iter()
            .filter_map(|e| match CoreEvent::from_body(&e.body) {
                Ok(Some(CoreEvent::Cancel(c))) => Some(c.retire),
                _ => None,
            })
            .collect();
        let approvals: Vec<(String, mast_model::PersonId, TimeMs)> = st
            .store
            .query_events(&EventQuery::new().kind("core/attestation").oldest_first())?
            .into_iter()
            .filter_map(|e| {
                let Ok(Some(CoreEvent::Attestation(a))) = CoreEvent::from_body(&e.body) else {
                    return None;
                };
                let person = st.facts.clients.get(&e.sender)?.person.clone();
                (a.kind == "approval")
                    .then(|| Some((a.subject?, person, e.received?)))
                    .flatten()
            })
            .collect();

        // When each retirement takes effect: `None` while it waits for the
        // relay's time or an approval.
        let effective = |rule: &Rule, event: &mast_model::Decoded| -> (Option<TimeMs>, bool) {
            let Some(requested) = event.received else {
                return (None, false);
            };
            if rule.kind == RuleKind::Allow {
                return (Some(requested), false);
            }
            let terms = &rule.retire;
            let mut at = requested.plus(i64::try_from(terms.delay_ms).unwrap_or(i64::MAX));
            if let Some(not_before) = terms.not_before {
                at = at.max(not_before);
            }
            if let Some(approver) = &terms.approver {
                let approved = approvals
                    .iter()
                    .filter(|(subject, person, _)| {
                        subject == event.id.as_str() && person == approver
                    })
                    .map(|(_, _, received)| *received)
                    .min();
                match approved {
                    Some(approved) => at = at.max(approved),
                    None => return (None, true),
                }
            }
            (Some(at), false)
        };

        let mut by_id: BTreeMap<RuleId, RuleState> = BTreeMap::new();
        for r in st.engine.rules(&st.facts, &now) {
            let mut pending = Vec::new();
            let mut retired = None;
            for event in &retires {
                let counts = matches!(CoreEvent::from_body(&event.body),
                    Ok(Some(CoreEvent::Retire(x))) if x.rule == r.rule.id)
                    && st.facts.clients.get(&event.sender).map(|c| &c.person)
                        == Some(&r.rule.owner)
                    && !cancelled.contains(&event.id);
                if !counts {
                    continue;
                }
                match effective(&r.rule, event) {
                    (Some(at), _) if at <= now.time => {
                        retired = Some(retired.map_or(at, |t: TimeMs| t.min(at)));
                    }
                    (at, needs_approval) => pending.push(Retirement {
                        event: event.id.clone(),
                        requested: event.received,
                        at,
                        needs_approval,
                    }),
                }
            }
            pending.sort_by_key(|p| (p.at.is_none(), p.at));
            let retired = if r.retired {
                Some(retired.unwrap_or(now.time))
            } else {
                None
            };
            if retired.is_some() {
                pending.clear();
            }
            by_id.insert(
                r.rule.id.clone(),
                RuleState {
                    in_force: r.in_force && retired.is_none(),
                    lifted: r.lifted,
                    lifted_until: r.lifted_until,
                    retiring: pending,
                    retired,
                    wins_against: r.wins_against,
                    unreadable: r.unreadable,
                    event: r.event,
                    received: Some(r.received),
                    rule: r.rule,
                },
            );
        }
        // The engine places an allow only once the relay has given it a
        // `received` time, and an unsent block it treats as received now.
        for event in of_kind("core/rule")? {
            if event.received.is_some() {
                continue;
            }
            let Ok(Some(CoreEvent::Rule(rule))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            match by_id.get_mut(&rule.id) {
                Some(state) => state.received = None,
                None => {
                    by_id.insert(
                        rule.id.clone(),
                        RuleState {
                            rule,
                            event: event.id,
                            received: None,
                            in_force: false,
                            lifted: false,
                            lifted_until: None,
                            retiring: Vec::new(),
                            retired: None,
                            wins_against: Vec::new(),
                            unreadable: false,
                        },
                    );
                }
            }
        }
        Ok(Rules {
            rules: by_id.into_values().collect(),
        })
    }

    // ---- writing ----------------------------------------------------------

    /// `POST /rules`: adds a rule. `id`, `owner` and `subject` default to a
    /// new id and this device's person. Blocks apply at once.
    pub async fn add_rule(&self, rule: NewRule) -> Result<RuleAdded> {
        let person = self.state()?.account.person.clone();
        let rule = rule.into_rule(new_rule_id(), &person)?;
        self.add_parsed_rule(rule).await
    }

    /// `POST /rules/from-template`. Daily limit, bedtime, break the loop and
    /// earn it default to a 24-hour retirement delay; focus sessions and
    /// locks can't be retired before they end.
    pub async fn add_rule_from_template(&self, template: Template) -> Result<RuleAdded> {
        let (person, now) = {
            let st = self.state()?;
            (st.account.person.clone(), st.now())
        };
        let rule = template.into_rule(new_rule_id(), person, now)?;
        self.add_parsed_rule(rule).await
    }

    async fn add_parsed_rule(&self, rule: Rule) -> Result<RuleAdded> {
        rule.validate()?;
        let event = {
            let mut st = self.state()?;
            if rule.owner != st.account.person {
                return Err(NodeError::bad(
                    "a rule's owner must be this device's person; nothing else would honour it",
                ));
            }
            let exists = st
                .store
                .query_events(
                    &EventQuery::new()
                        .kind("core/rule")
                        .stream(st.account.stream(StreamClass::Rules, None)),
                )?
                .iter()
                .any(|e| {
                    matches!(CoreEvent::from_body(&e.body),
                        Ok(Some(CoreEvent::Rule(r))) if r.id == rule.id)
                });
            if exists {
                return Err(NodeError::Conflict(format!(
                    "rule {} already exists",
                    rule.id
                )));
            }
            let now = st.now();
            st.record_core(To::Rules, CoreEvent::Rule(rule.clone()), now, None)?
        };
        self.evaluate().await?;
        // Send it at once so an allow's delay starts counting; if the relay
        // can't be reached the send loop tries again.
        self.send_now().await;
        Ok(RuleAdded {
            rule,
            event: event.id,
        })
    }

    /// Sends the outbox now, leaving a failure for the send loop to retry.
    async fn send_now(&self) {
        if let Err(error) = self.flush_outbox().await {
            self.note_error(&error);
        }
    }

    /// `POST /rules/{id}/retire`: asks to retire a rule this device's person
    /// owns. `at` is when it should take effect, counted from now; the
    /// relay's `received` time is what counts, so it can be a little later.
    pub async fn retire_rule(&self, rule: RuleId) -> Result<RetireStarted> {
        let started = {
            let mut st = self.state()?;
            let now = st.engine_now();
            let state = st
                .engine
                .rules(&st.facts, &now)
                .into_iter()
                .find(|r| r.rule.id == rule)
                .ok_or_else(|| NodeError::NotFound(format!("no rule {rule}")))?;
            if state.rule.owner != st.account.person {
                return Err(NodeError::Forbidden(
                    "only the rule's owner can retire it".into(),
                ));
            }
            if state.retired {
                return Err(NodeError::Conflict(format!(
                    "rule {rule} has already retired"
                )));
            }
            let terms = &state.rule.retire;
            let (at, needs_approval) = match state.rule.kind {
                RuleKind::Allow => (Some(now.time), false),
                RuleKind::Block if terms.approver.is_some() => (None, true),
                RuleKind::Block => {
                    let at = now
                        .time
                        .plus(i64::try_from(terms.delay_ms).unwrap_or(i64::MAX));
                    (Some(terms.not_before.map_or(at, |nb| nb.max(at))), false)
                }
            };
            let event = st.record_core(
                To::Rules,
                CoreEvent::Retire(Retire { rule: rule.clone() }),
                now.time,
                None,
            )?;
            RetireStarted {
                event: event.id,
                at,
                needs_approval,
            }
        };
        // The delay counts from the relay's `received` time: send it now.
        self.send_now().await;
        Ok(started)
    }

    /// `POST /retirements/{event}/cancel`: cancels a pending retirement.
    pub async fn cancel_retirement(&self, retire: EventId) -> Result<Recorded> {
        let event = {
            let mut st = self.state()?;
            let known = st.store.get_event(&retire)?;
            if known.is_none_or(|e| e.body.kind != "core/retire") {
                return Err(NodeError::NotFound(format!(
                    "no pending retirement {retire}"
                )));
            }
            let now = st.now();
            st.record_core(To::Rules, CoreEvent::Cancel(Cancel { retire }), now, None)?
        };
        self.evaluate().await?;
        self.send_now().await;
        Ok(Recorded { event: event.id })
    }

    /// `POST /mappings`: adds or removes a member under a category or service.
    pub async fn change_mapping(&self, mapping: Mapping) -> Result<Recorded> {
        let event = {
            let mut st = self.state()?;
            let now = st.now();
            st.record_core(To::Rules, CoreEvent::Mapping(mapping), now, None)?
        };
        self.evaluate().await?;
        self.send_now().await;
        Ok(Recorded { event: event.id })
    }

    /// `POST /events`: adds an `app.*` event, or a `core/proposal`, to this
    /// device's `ext` stream.
    pub async fn add_event(&self, event: NewEvent) -> Result<Recorded> {
        event.check()?;
        let recorded = {
            let mut st = self.state()?;
            let time = event.time.unwrap_or_else(|| st.now());
            st.record(
                To::Ext,
                Body {
                    kind: event.kind,
                    time,
                    data: event.data,
                },
                None,
            )?
        };
        self.evaluate().await?;
        Ok(Recorded { event: recorded.id })
    }

    /// `POST /attestations`: records that something happened on this device,
    /// in the `state` stream.
    pub async fn add_attestation(&self, attestation: Attestation) -> Result<Recorded> {
        let event = {
            let mut st = self.state()?;
            let now = st.now();
            st.record_core(To::State, CoreEvent::Attestation(attestation), now, None)?
        };
        self.evaluate().await?;
        Ok(Recorded { event: event.id })
    }

    /// This device's client id.
    pub fn device(&self) -> Result<ClientId> {
        Ok(self.state()?.me().clone())
    }

    /// The facts the engine evaluates with, for diagnostics.
    pub fn facts(&self) -> Result<Facts> {
        Ok(self.state()?.facts.clone())
    }
}

/// The latest `registered_at` of a list of grants.
fn latest(grants: &[StoredGrant]) -> TimeMs {
    grants
        .iter()
        .map(|g| g.registered_at)
        .max()
        .unwrap_or_default()
}

fn tamper(detail: String) -> Receipt {
    Receipt {
        kind: ReceiptKind::Tamper,
        rule: None,
        action: None,
        app: None,
        detail: Some(detail),
    }
}

#[cfg(test)]
#[path = "node_tests.rs"]
mod tests;
