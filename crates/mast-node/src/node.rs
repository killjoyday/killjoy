//! The [`Node`] handle: opening, the loops that drive it, and every
//! operation of the local API.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mast_crypto::{
    new_rule_id, sign_payload, wrap_stream_key, EncPublicKey, Identity, PairingSecret,
    SignPublicKey,
};
use mast_engine::templates;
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
use crate::api::*;
use crate::clock::{Clock, Jump, SystemClock, TimeKeeper};
use crate::enforce::{self, first_supported, Enforcement};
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

/// `POST /devices/{client}/revoke`: not in `docs/local-api.md` yet. Revokes
/// another client of the account and rotates every stream key.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RevokeDevice {
    pub client: ClientId,
    /// When the revocation takes effect. Defaults to now; an earlier time
    /// also discards what the client sent since then.
    #[serde(default)]
    pub revoked_at: Option<TimeMs>,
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
    events: broadcast::Sender<WatchEvent>,
    outbox: Arc<Notify>,
    wake: Notify,
    account_changed: watch::Sender<u64>,
    shutdown: watch::Sender<bool>,
    pairing: Mutex<PairingStatus>,
    next_change: Mutex<Option<TimeMs>>,
    send_lock: tokio::sync::Mutex<()>,
    refresh_lock: tokio::sync::Mutex<()>,
    setup_lock: tokio::sync::Mutex<()>,
}

/// What enforcement remembers between evaluations.
#[derive(Default)]
struct Enforcer {
    enforcement: Enforcement,
    decision: Option<DecisionView>,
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
                pairing: Mutex::new(PairingStatus {
                    state: PairingState::None,
                    error: None,
                }),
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
            .ok_or_else(|| NodeError::Conflict("this device has no account".into()))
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

            let view = front.map(|(_, activity, decision)| {
                decision_view(&activity, &decision, &supported, &names)
            });
            if view != enforcer.decision {
                enforcer.decision = view.clone();
                if let Some(decision) = view {
                    let _ = self.inner.events.send(WatchEvent::Decision { decision });
                }
            }
            let blocks: Vec<RuleId> = evaluation.blocks.iter().map(|b| b.rule.clone()).collect();
            if blocks != enforcer.blocks {
                enforcer.blocks = blocks;
                let _ = self.inner.events.send(WatchEvent::Rules { at: now.time });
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
    pub async fn create_account(&self, request: CreateAccount) -> Result<AccountStatus> {
        let _setup = self.inner.setup_lock.lock().await;
        self.check_can_set_up()?;
        let (identity, name) = {
            let st = self.state()?;
            (
                st.account.identity.clone(),
                request
                    .device_name
                    .clone()
                    .unwrap_or_else(|| st.account.settings.device_name.clone()),
            )
        };
        let client = RelayClient::new(&request.relay, Arc::new(identity.clone()))?;
        let now = client.get_time().await?.now;
        let (mut account, keys) =
            Account::generate(identity, name, Some(request.relay.clone()), now)?;
        client
            .create_account(&account.id, &account.grant, request.signup_token.as_deref())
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
        let status = AccountStatus {
            account: account.id.clone(),
            person: account.person.clone(),
            relay: request.relay.clone(),
        };
        self.switch_account(account, &keys, &grants, client).await?;
        Ok(status)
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
        let _ = self.inner.events.send(WatchEvent::Rules {
            at: self.state()?.now(),
        });
        self.evaluate().await
    }

    /// `POST /pairing/start`: on a new device, puts a pairing request in the
    /// relay's mailbox and returns the code to show. The node then waits for
    /// an existing device to answer; [`Node::pairing_state`] says how it went.
    pub async fn start_pairing(&self, request: StartPairing) -> Result<PairingStarted> {
        let _setup = self.inner.setup_lock.lock().await;
        self.check_can_set_up()?;
        if lock(&self.inner.pairing)?.state == PairingState::Waiting {
            return Err(NodeError::Conflict("a pairing is already waiting".into()));
        }
        let (identity, name) = {
            let st = self.state()?;
            (
                st.account.identity.clone(),
                request
                    .device_name
                    .clone()
                    .unwrap_or_else(|| st.account.settings.device_name.clone()),
            )
        };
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
        *lock(&self.inner.pairing)? = PairingStatus {
            state: PairingState::Waiting,
            error: None,
        };
        let code = secret.code().to_string();
        let node = self.clone();
        let relay = request.relay.clone();
        tokio::spawn(async move {
            let result = node
                .wait_for_pairing(client, secret, identity, name, relay)
                .await;
            if let Ok(mut status) = lock(&node.inner.pairing) {
                *status = match result {
                    Ok(()) => PairingStatus {
                        state: PairingState::Done,
                        error: None,
                    },
                    Err(error) => PairingStatus {
                        state: PairingState::Failed,
                        error: Some(error.to_string()),
                    },
                };
            }
        });
        Ok(PairingStarted { code })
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

    /// `GET /pairing`.
    pub async fn pairing_state(&self) -> Result<PairingStatus> {
        Ok(lock(&self.inner.pairing)?.clone())
    }

    /// `POST /pairing/accept`: on an existing device, admits the device
    /// showing `code`: issues and registers its grant, wraps every stream key
    /// this device holds to it, and answers the mailbox.
    pub async fn accept_pairing(&self, request: AcceptPairing) -> Result<Admitted> {
        let (client, account) = self.require_relay()?;
        let secret = PairingSecret::from_code(&request.code)
            .map_err(|_| NodeError::bad("that is not a pairing code"))?;
        let boxed = match client.get_pairing_request(&secret.id()).await {
            Ok(boxed) => boxed,
            Err(error) if not_found(&error) => {
                return Err(NodeError::NotFound(
                    "a pairing request for that code".into(),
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
        Ok(Admitted {
            client: new_client,
            name: pairing.name,
        })
    }

    /// Revokes another client of the account, discards what it sent after
    /// `revoked_at`, and rotates every stream key to the remaining readers.
    pub async fn revoke_device(&self, request: RevokeDevice) -> Result<()> {
        let (client, account) = self.require_relay()?;
        let revocation = {
            let st = self.state()?;
            if &request.client == st.me() {
                return Err(NodeError::bad("a device can't revoke itself"));
            }
            sign_payload(
                &st.account.identity,
                &RevocationPayload {
                    v: 1,
                    account: account.clone(),
                    client: request.client.clone(),
                    revoked_at: request.revoked_at.unwrap_or_else(|| st.now()),
                    issuer: st.me().clone(),
                },
            )
        };
        client.register_revocation(&account, &revocation).await?;
        self.refresh_account().await?;
        self.rotate_keys().await?;
        self.state()?.publish_heartbeat()?;
        self.evaluate().await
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
        let standalone = st.account.standalone();
        Ok(Status {
            version: env!("CARGO_PKG_VERSION").into(),
            model_version: MODEL_VERSION,
            device: st.me().clone(),
            device_name: st.account.settings.device_name.clone(),
            platform: st.capabilities.clone(),
            mode: if standalone {
                Mode::Standalone
            } else {
                Mode::Relay
            },
            account: st
                .account
                .settings
                .relay
                .as_ref()
                .map(|relay| AccountStatus {
                    account: st.account.id.clone(),
                    person: st.account.person.clone(),
                    relay: relay.clone(),
                }),
            connected: standalone || st.connected,
            last_heard: if standalone {
                Some(st.now())
            } else {
                st.last_heard
            },
            clock_offset_ms: st.time.offset(),
            now: st.now(),
            outbox: st.store.pending_outbox_count()?,
            rejected: st.store.list_rejected_outbox()?.len(),
            dropped: st.dropped,
            relay_error: st.relay_error.clone(),
        })
    }

    /// `GET /devices`: every client of the account.
    pub async fn devices(&self) -> Result<Vec<DeviceInfo>> {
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
        Ok(st
            .account
            .clients(now)
            .into_iter()
            .map(|(client, (grant, valid))| DeviceInfo {
                this_device: &client == st.me(),
                last_heartbeat: heartbeats.get(&client).and_then(|e| e.received),
                capabilities: capabilities.get(&client).and_then(|e| {
                    match CoreEvent::from_body(&e.body) {
                        Ok(Some(CoreEvent::Capabilities(c))) => Some(c),
                        _ => None,
                    }
                }),
                client,
                kind: grant.kind,
                name: grant.name,
                person: grant.person,
                valid,
            })
            .collect())
    }

    /// Usage events in `[from, to)` from devices' own `detail` streams, each
    /// clipped to the window.
    fn usage_in(
        &self,
        st: &State,
        from: Option<TimeMs>,
        to: Option<TimeMs>,
    ) -> Result<Vec<(mast_model::Decoded, Usage, u32)>> {
        let mut query = EventQuery::new().kind("core/usage").oldest_first();
        if let Some(from) = from {
            // An interval that started a little before the window may reach into it.
            query = query.from(from.minus(TimeMs::HOUR));
        }
        if let Some(to) = to {
            query = query.to(to);
        }
        let mut out = Vec::new();
        for event in st.store.query_events(&query)? {
            let own_detail = st.facts.streams.get(&event.stream).is_some_and(|s| {
                s.class == StreamClass::Detail && s.owner.as_ref() == Some(&event.sender)
            });
            if !own_detail {
                continue;
            }
            let Ok(Some(CoreEvent::Usage(usage))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            let start = event.body.time;
            let end = start.plus(i64::from(usage.seconds) * 1000);
            let start_in = from.map_or(start, |f| start.max(f));
            let end_in = to.map_or(end, |t| end.min(t));
            let seconds = end_in.since(start_in).max(0) / 1000;
            if seconds > 0 {
                out.push((event, usage, u32::try_from(seconds).unwrap_or(u32::MAX)));
            }
        }
        Ok(out)
    }

    /// `GET /usage/summary`: seconds of use grouped by category, service, app
    /// or device, across every device this one has data for.
    pub async fn usage_summary(&self, query: UsageSummaryQuery) -> Result<Vec<UsageGroup>> {
        let st = self.state()?;
        let mut groups: BTreeMap<Option<String>, u64> = BTreeMap::new();
        for (event, usage, seconds) in self.usage_in(&st, Some(query.from), Some(query.to))? {
            let key = match query.group_by {
                GroupBy::Category => usage.category,
                GroupBy::Service => usage.service,
                GroupBy::App => usage.app.or(usage.domain),
                GroupBy::Device => Some(event.sender.to_string()),
            };
            *groups.entry(key).or_default() += u64::from(seconds);
        }
        let mut out: Vec<UsageGroup> = groups
            .into_iter()
            .map(|(key, seconds)| UsageGroup { key, seconds })
            .collect();
        out.sort_by(|a, b| b.seconds.cmp(&a.seconds).then(a.key.cmp(&b.key)));
        Ok(out)
    }

    /// `GET /usage/detail`: individual foreground intervals, oldest first.
    pub async fn usage_detail(&self, query: UsageDetailQuery) -> Result<Vec<UsageInterval>> {
        let st = self.state()?;
        let limit = query.limit.unwrap_or(1000);
        Ok(self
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
            .take(limit)
            .map(|(event, usage, _)| UsageInterval {
                event: event.id,
                device: event.sender,
                time: event.body.time,
                seconds: usage.seconds,
                app: usage.app,
                domain: usage.domain,
                service: usage.service,
                category: usage.category,
                section: usage.section,
            })
            .collect())
    }

    /// `GET /events`: stored events, decoded.
    pub async fn query_events(&self, query: EventsQuery) -> Result<Vec<EventView>> {
        let st = self.state()?;
        let mut store_query = EventQuery::new().order(match query.order {
            Order::Oldest => StoreOrder::OldestFirst,
            Order::Newest => StoreOrder::NewestFirst,
        });
        if let Some(kind) = &query.kind {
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
        let shared = match query.stream_class {
            Some(class @ (StreamClass::Summary | StreamClass::Rules | StreamClass::State)) => {
                Some(st.account.stream(class, None))
            }
            _ => None,
        };
        if let Some(stream) = &shared {
            store_query = store_query.stream(stream.clone());
        }
        if query.stream_class.is_none() || shared.is_some() {
            if let Some(limit) = query.limit {
                store_query = store_query.limit(limit);
            }
        }
        let limit = query.limit.unwrap_or(usize::MAX);
        Ok(st
            .store
            .query_events(&store_query)?
            .iter()
            .map(|event| st.view(event))
            .filter(|view| query.stream_class.is_none() || view.stream_class == query.stream_class)
            .take(limit)
            .collect())
    }

    /// `GET /watch`: every stored event as it arrives, plus decision and rule
    /// change notices.
    pub fn watch(&self) -> broadcast::Receiver<WatchEvent> {
        self.inner.events.subscribe()
    }

    /// `GET /decide`: what the engine would do about this activity now.
    pub async fn decide(&self, query: DecideQuery) -> Result<DecisionView> {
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
        let supported: BTreeSet<String> = st.capabilities.enforce.iter().cloned().collect();
        Ok(decision_view(
            &activity,
            &decision,
            &supported,
            &st.rule_names(),
        ))
    }

    /// `GET /rules`: every rule with its state.
    pub async fn rules(&self) -> Result<Vec<RuleView>> {
        let st = self.state()?;
        let rules_stream = st.account.stream(StreamClass::Rules, None);
        let retires = st.store.query_events(
            &EventQuery::new()
                .kind("core/retire")
                .stream(rules_stream.clone())
                .oldest_first(),
        )?;
        let retirements = |rule: &RuleId| -> Vec<RetirementView> {
            retires
                .iter()
                .filter(|e| {
                    matches!(CoreEvent::from_body(&e.body),
                        Ok(Some(CoreEvent::Retire(x))) if &x.rule == rule)
                })
                .map(|e| RetirementView {
                    event: e.id.clone(),
                    received: e.received,
                })
                .collect()
        };
        let now = st.engine_now();
        let mut out: Vec<RuleView> = st
            .engine
            .rules(&st.facts, &now)
            .into_iter()
            .map(|r| RuleView {
                retirements: retirements(&r.rule.id),
                rule: r.rule,
                event: r.event,
                received: Some(r.received),
                unreadable: r.unreadable,
                applies_here: r.applies_here,
                in_force: r.in_force,
                lifted: r.lifted,
                lifted_until: r.lifted_until,
                retiring_at: r.retiring_at,
                retired: r.retired,
                wins_against: r.wins_against,
            })
            .collect();
        // The engine places an allow only once the relay has given it a
        // `received` time; until then it is listed as waiting, not in force.
        let unsent = st.store.query_events(
            &EventQuery::new()
                .kind("core/rule")
                .stream(rules_stream)
                .oldest_first(),
        )?;
        for event in unsent.into_iter().filter(|e| e.received.is_none()) {
            let Ok(Some(CoreEvent::Rule(rule))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            if out.iter().any(|r| r.rule.id == rule.id) {
                continue;
            }
            out.push(RuleView {
                retirements: retirements(&rule.id),
                applies_here: rule.subject == st.account.person,
                rule,
                event: event.id,
                received: None,
                unreadable: false,
                in_force: false,
                lifted: false,
                lifted_until: None,
                retiring_at: None,
                retired: false,
                wins_against: Vec::new(),
            });
        }
        Ok(out)
    }

    async fn rule_view(&self, id: &RuleId) -> Result<RuleView> {
        self.rules()
            .await?
            .into_iter()
            .find(|r| &r.rule.id == id)
            .ok_or_else(|| NodeError::Internal("the new rule did not take".into()))
    }

    // ---- writing ----------------------------------------------------------

    /// `POST /rules`: adds a rule. `id`, `owner` and `subject` default to a
    /// new id and this device's person. Blocks apply at once.
    pub async fn add_rule(&self, rule: NewRule) -> Result<RuleView> {
        let serde_json::Value::Object(mut fields) = rule else {
            return Err(NodeError::bad("a rule is a JSON object"));
        };
        let person = self.state()?.account.person.clone();
        fields
            .entry("id")
            .or_insert_with(|| serde_json::Value::String(new_rule_id().to_string()));
        for key in ["owner", "subject"] {
            fields
                .entry(key)
                .or_insert_with(|| serde_json::Value::String(person.to_string()));
        }
        let rule: Rule = serde_json::from_value(serde_json::Value::Object(fields))
            .map_err(|e| NodeError::bad(format!("not a rule: {e}")))?;
        self.add_parsed_rule(rule).await
    }

    async fn add_parsed_rule(&self, rule: Rule) -> Result<RuleView> {
        rule.validate()?;
        let id = rule.id.clone();
        if self.rules().await?.iter().any(|r| r.rule.id == id) {
            return Err(NodeError::Conflict(format!("rule {id} already exists")));
        }
        {
            let mut st = self.state()?;
            if rule.owner != st.account.person {
                return Err(NodeError::bad(
                    "a rule's owner must be this device's person; nothing else would honour it",
                ));
            }
            let now = st.now();
            st.record_core(To::Rules, CoreEvent::Rule(rule), now, None)?;
        }
        self.evaluate().await?;
        // Send it at once so an allow's delay starts counting; if the relay
        // can't be reached the send loop tries again.
        if let Err(error) = self.flush_outbox().await {
            self.note_error(&error);
        }
        self.rule_view(&id).await
    }

    /// `POST /rules/from-template`.
    pub async fn add_rule_from_template(&self, request: TemplateRequest) -> Result<RuleView> {
        let (person, now) = {
            let st = self.state()?;
            (st.account.person.clone(), st.now())
        };
        let day = mast_model::RetireTerms {
            delay_ms: TimeMs::DAY as u64,
            ..Default::default()
        };
        let basics =
            |terms: &TemplateTerms, default_retire: mast_model::RetireTerms| templates::Basics {
                id: new_rule_id(),
                person: person.clone(),
                time: terms.time.clone().unwrap_or_default(),
                retire: terms.retire.clone().unwrap_or(default_retire),
            };
        let minutes = |m: u32| i64::from(m) * TimeMs::MINUTE;
        let (mut rule, terms) = match request {
            TemplateRequest::DailyLimit {
                target,
                limit_seconds,
                action,
                terms,
            } => (
                templates::daily_limit(
                    basics(&terms, day.clone()),
                    target,
                    limit_seconds,
                    action.unwrap_or_else(|| vec![mast_model::Action::Block { close: true }]),
                ),
                terms,
            ),
            TemplateRequest::Bedtime {
                days,
                start,
                end,
                allow,
                terms,
            } => (
                templates::bedtime(basics(&terms, day.clone()), days, start, end, allow),
                terms,
            ),
            TemplateRequest::FocusSession {
                target,
                from,
                minutes: length,
                terms,
            } => {
                let from = from.unwrap_or(now);
                (
                    templates::focus_session(
                        basics(&terms, Default::default()),
                        target,
                        from,
                        from.plus(minutes(length)),
                    ),
                    terms,
                )
            }
            TemplateRequest::BreakTheLoop {
                target,
                opens,
                within_ms,
                action,
                terms,
            } => (
                templates::break_the_loop(
                    basics(&terms, day.clone()),
                    target,
                    opens,
                    within_ms,
                    action.unwrap_or_else(|| vec![mast_model::Action::Block { close: true }]),
                ),
                terms,
            ),
            TemplateRequest::EarnIt {
                target,
                limit_seconds,
                earned,
                at_least,
                grants_ms,
                terms,
            } => (
                templates::earn_it(
                    basics(&terms, day.clone()),
                    target,
                    limit_seconds,
                    earned,
                    at_least,
                    grants_ms,
                ),
                terms,
            ),
            TemplateRequest::LockNow {
                minutes: length,
                allow,
                terms,
            } => (
                templates::lock_now(
                    basics(&terms, Default::default()),
                    now,
                    u64::try_from(minutes(length)).unwrap_or(0),
                    allow,
                ),
                terms,
            ),
        };
        if let Some(name) = terms.name {
            rule.name = name;
        }
        self.add_parsed_rule(rule).await
    }

    /// `POST /rules/{id}/retire`: asks to retire a rule this device's person
    /// owns. Returns when it should take effect, counted from now.
    pub async fn retire_rule(&self, rule: RuleId) -> Result<Retirement> {
        let mut st = self.state()?;
        let now = st.engine_now();
        let state = st
            .engine
            .rules(&st.facts, &now)
            .into_iter()
            .find(|r| r.rule.id == rule)
            .ok_or_else(|| NodeError::NotFound(format!("rule {rule}")))?;
        if state.rule.owner != st.account.person {
            return Err(NodeError::bad("only the rule's owner can retire it"));
        }
        if state.retired {
            return Err(NodeError::Conflict(format!(
                "rule {rule} has already retired"
            )));
        }
        let terms = &state.rule.retire;
        let takes_effect_at = match state.rule.kind {
            RuleKind::Allow => Some(now.time),
            RuleKind::Block if terms.approver.is_some() => None,
            RuleKind::Block => {
                let at = now
                    .time
                    .plus(i64::try_from(terms.delay_ms).unwrap_or(i64::MAX));
                Some(terms.not_before.map_or(at, |nb| nb.max(at)))
            }
        };
        let event = st.record_core(
            To::Rules,
            CoreEvent::Retire(Retire { rule: rule.clone() }),
            now.time,
            None,
        )?;
        Ok(Retirement {
            event: event.id,
            rule,
            takes_effect_at,
        })
    }

    /// `POST /retirements/{event}/cancel`: cancels a pending retirement.
    pub async fn cancel_retirement(&self, retire: EventId) -> Result<EventView> {
        let event = {
            let mut st = self.state()?;
            let known = st.store.get_event(&retire)?;
            if known.is_none_or(|e| e.body.kind != "core/retire") {
                return Err(NodeError::NotFound(format!("retirement {retire}")));
            }
            let now = st.now();
            let event =
                st.record_core(To::Rules, CoreEvent::Cancel(Cancel { retire }), now, None)?;
            st.view(&event)
        };
        self.evaluate().await?;
        Ok(event)
    }

    /// `POST /mappings`: adds or removes a member under a category or service.
    pub async fn change_mapping(&self, change: MappingChange) -> Result<EventView> {
        let event = {
            let mut st = self.state()?;
            let now = st.now();
            let event = st.record_core(
                To::Rules,
                CoreEvent::Mapping(Mapping {
                    op: change.op,
                    member: change.member,
                    label: change.label,
                }),
                now,
                None,
            )?;
            st.view(&event)
        };
        self.evaluate().await?;
        Ok(event)
    }

    /// `POST /events`: adds an `app.*` event to this device's `ext` stream.
    pub async fn add_event(&self, event: AddEvent) -> Result<EventView> {
        if !event.kind.starts_with("app.") || !event.kind.contains('/') {
            return Err(NodeError::bad(
                "only app.<name>/<type> events can be added here",
            ));
        }
        let view = {
            let mut st = self.state()?;
            let time = event.time.unwrap_or_else(|| st.now());
            let decoded = st.record(
                To::Ext,
                Body {
                    kind: event.kind,
                    time,
                    data: event.data,
                },
                None,
            )?;
            st.view(&decoded)
        };
        self.evaluate().await?;
        Ok(view)
    }

    /// `POST /attestations`: records that something happened on this device.
    pub async fn add_attestation(&self, attestation: AddAttestation) -> Result<EventView> {
        let view = {
            let mut st = self.state()?;
            let now = st.now();
            let event = st.record_core(
                To::State,
                CoreEvent::Attestation(Attestation {
                    kind: attestation.kind,
                    subject: attestation.subject,
                    value: attestation.value,
                    detail: None,
                }),
                now,
                None,
            )?;
            st.view(&event)
        };
        self.evaluate().await?;
        Ok(view)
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

fn decision_view(
    activity: &mast_engine::Activity,
    decision: &mast_engine::Decision,
    supported: &BTreeSet<String>,
    names: &BTreeMap<RuleId, String>,
) -> DecisionView {
    DecisionView {
        app: activity.app.clone(),
        domain: activity.domain.clone(),
        service: activity.service.clone(),
        category: activity.category.clone(),
        allowed: decision.is_allowed(),
        restrictions: decision
            .restrictions
            .iter()
            .map(|r| RestrictionView {
                rule: r.rule.clone(),
                name: names.get(&r.rule).cloned().unwrap_or_default(),
                action: r.action.clone(),
                enforced_with: first_supported(&r.action, supported).cloned(),
            })
            .collect(),
    }
}

#[cfg(test)]
#[path = "node_tests.rs"]
mod tests;
