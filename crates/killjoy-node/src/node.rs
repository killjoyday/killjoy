//! The [`Node`] handle: opening, the loops that drive it, and every
//! operation of the local API.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::{stream, StreamExt, TryStreamExt};
use killjoy_api::*;
use killjoy_crypto::{
    countersign_grant, encode_payload, ext_stream_for, new_rule_id, rules_log, sign_payload,
    wrap_stream_key, EncPublicKey, Identity, PairingSecret, PersonKey, SignPublicKey, Signed,
};
use killjoy_engine::{ActiveBlock, Engine, Facts, Restriction};
use killjoy_model::{
    AccountId, Attestation, Body, Cancel, ClientId, ClientKind, CoreEvent, Decoded, EventId,
    GrantPayload, Mapping, PairingRequest, PairingResponse, PersonAdmitted, PersonAnswer,
    PersonInvite, Receipt, ReceiptKind, Release, Report, Retire, RevocationPayload, Rule, RuleId,
    RuleKind, SilencePolicy, StreamClass, StreamId, StreamOp, TimeMs, GRANT_VERSION, MODEL_VERSION,
};
use killjoy_platform::{Observation, ObservationKind, ObservationStream, Outcome, Platform};
use killjoy_store::{
    DeliveredEvent, EventQuery, RejectedEvent, SecretStore, Store, StoredGrant, StoredRevocation,
    StoredStreamKey,
};
use killjoy_sync::runtime::{self, Interval, MonotonicInstant};
use killjoy_sync::{
    default_transport, AccountsClient, FetchEventsParams, RelayClient, RelayErrorCode,
    SubscribeConfig, SubscribeMessage, SyncError, Transport, DEFAULT_CONNECT_TIMEOUT,
    DEFAULT_READ_TIMEOUT,
};
use tokio::sync::{broadcast, watch, Notify};

use crate::account::{device_rule_caps, device_streams, first_device_grant, Account};
use crate::browser;
use crate::clock::{Clock, Jump, SavedTime, SystemClock, TimeKeeper, JUMP_LIMIT_MS};
use crate::enforce::{self, Enforcement};
use crate::error::{NodeError, Result};
use crate::state::{
    Accept, PruneReport, Published, State, StoreHistory, To, CLOCK_KEY, PRUNED_AT_KEY, REVOKED_KEY,
    REVOKED_MESSAGE, UNREADABLE_KEY,
};
use crate::tracker::{self, Signal, Tracker};
use killjoy_view::Labeler;
use killjoy_view::Reader;

/// How often the run loop ticks when nothing else wakes it.
const TICK: Duration = Duration::from_secs(15);
/// How often a heartbeat and the daily totals go out.
const HEARTBEAT_MS: i64 = 5 * TimeMs::MINUTE;
/// How often grants and stream keys are fetched again without a reason.
const REFRESH_EVERY: Duration = Duration::from_secs(15 * 60);
/// How often a device missing another's `rules` events (decision D), which
/// blocks everything meanwhile, reads the `rules` stream again to catch up.
const CATCH_UP_EVERY: Duration = Duration::from_secs(30);
/// How often the node prunes the engine and trims old history from the store.
const PRUNE_EVERY_MS: i64 = TimeMs::DAY;
/// How long after open before the first automatic prune runs, giving initial
/// sync and clock estimation a chance to settle.
const INITIAL_PRUNE_DELAY_MS: i64 = 30 * TimeMs::SECOND;
/// The relay accepts at most this many events per append.
const BATCH: usize = 256;
/// Give a newly opened exit a brief chance to take effect before enforcing.
const EXIT_RECEIPT_WAIT: Duration = Duration::from_secs(1);
/// How long a pairing mailbox lives on the relay.
const PAIRING_LIFETIME: Duration = Duration::from_secs(10 * 60);
const PAIRING_POLL: Duration = Duration::from_secs(2);
/// Where the node keeps the person's choice of time relay, once made.
const TIME_RELAY_KEY: &str = "node/time_relay";
/// How often a device with no account measures its time relay's clock, or
/// the time the system has from the network.
const TIME_CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
/// The first and longest waits before measuring again after a time relay
/// failed, or while there is nothing to measure.
const TIME_RETRY_MIN: Duration = Duration::from_secs(5);
const TIME_RETRY_MAX: Duration = Duration::from_secs(10 * 60);

/// Maximum number of concurrent HTTP requests for stream-key announcements,
/// key wraps, and wrapped-key fetches so large accounts don't serialize
/// hundreds of round-trips one by one.
const KEY_CONCURRENCY: usize = 16;

/// The relay a device with no account keeps time with until the person
/// chooses (`NodeConfig::time_relay`, `POST /clock/relay`). `None` keeps
/// the default of a device with no account: nothing leaves it. Set to a
/// relay's address to keep time with that relay by default.
pub const DEFAULT_TIME_RELAY: Option<&str> = None;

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
    /// Optional storage for sensitive key bytes (device identity key, account
    /// secret, stream private keys). When `None`, keys are kept in the SQLite
    /// store's `secrets` table.
    pub secrets: Option<Arc<dyn SecretStore>>,
    /// Optional HTTP/WebSocket transport for relay and accounts calls. When
    /// `None`, uses the platform default (`NativeTransport` natively,
    /// `BrowserTransport` on `wasm32`).
    pub transport: Option<Arc<dyn Transport>>,
    /// The relay a device with no account asks for the time, until the
    /// person chooses otherwise. Defaults to [`DEFAULT_TIME_RELAY`].
    pub time_relay: Option<String>,
    /// The accounts service address used for sign-in, attach and new-account
    /// links. Defaults to [`killjoy_sync::DEFAULT_ACCOUNTS_URL`].
    pub accounts_url: String,
    /// How long a release of a revoked device's missing rules waits:
    /// [`killjoy_model::RELEASE_DELAY_MS`]. Only a debug build can shorten it,
    /// for end-to-end tests, with `with_release_delay`.
    release_delay_ms: i64,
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
            secrets: None,
            transport: None,
            time_relay: DEFAULT_TIME_RELAY.map(str::to_owned),
            accounts_url: killjoy_sync::DEFAULT_ACCOUNTS_URL.to_owned(),
            release_delay_ms: killjoy_model::RELEASE_DELAY_MS,
        }
    }

    /// Shortens the wait before a release of a revoked device's missing
    /// rules takes effect, so an end-to-end test can see it happen. Every
    /// device of the account must use the same wait. Only in debug builds:
    /// a release build always waits [`killjoy_model::RELEASE_DELAY_MS`], and
    /// nothing a client sends can change it.
    #[cfg(debug_assertions)]
    pub fn with_release_delay(mut self, ms: i64) -> Self {
        self.release_delay_ms = ms;
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Sets the relay a device with no account keeps time with until the
    /// person chooses, or `None` for none. The person's choice, once made
    /// through [`Node::set_time_relay`], wins.
    pub fn with_time_relay(mut self, relay: Option<String>) -> Self {
        self.time_relay = relay;
        self
    }

    /// Sets the accounts service address used for sign-in and attach links.
    pub fn with_accounts_url(mut self, url: impl Into<String>) -> Self {
        self.accounts_url = url.into();
        self
    }

    /// Stores device private keys, the account secret and stream private keys
    /// in `secrets` (for example an OS keystore) instead of SQLite. Any
    /// secrets already present in SQLite's `secrets` table are migrated over
    /// on open and deleted from SQLite.
    pub fn with_secrets(mut self, secrets: Arc<dyn SecretStore>) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// Uses a caller-supplied [`Transport`] for relay and accounts HTTP/WebSocket
    /// calls instead of the platform default.
    pub fn with_transport(mut self, transport: Arc<dyn Transport>) -> Self {
        self.transport = Some(transport);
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
    transport: Arc<dyn Transport>,
    state: Mutex<State>,
    /// The relay client and account, when there is an account.
    relay: Mutex<Option<(RelayClient, AccountId)>>,
    /// The relay a device with no account keeps time with, if any.
    time_relay: Mutex<Option<(String, RelayClient)>>,
    /// When a relay's clock was last measured.
    measured_at: Mutex<Option<TimeMs>>,
    /// Whether the last look at the time the system has from the network
    /// (`Clock::network_time`) found one. Only looked at with no account and
    /// no time relay.
    network_time_read: AtomicBool,
    enforcer: tokio::sync::Mutex<Enforcer>,
    events: broadcast::Sender<WatchMessage>,
    outbox: Arc<Notify>,
    wake: Notify,
    account_changed: watch::Sender<u64>,
    shutdown: watch::Sender<bool>,
    /// The pairing this device started, if any.
    pairing: Mutex<Option<PairingState>>,
    /// The pairing still waiting, which `cancel_pairing` can stop.
    waiting: Mutex<Option<Waiting>>,
    /// Configured accounts service address (default `https://accounts.killjoy.day`).
    accounts_url: String,
    /// The account link this device started, if any.
    account_link: Mutex<Option<AccountLinkState>>,
    /// The account link still waiting, which `cancel_account_link` can stop.
    account_link_waiting: Mutex<Option<account_link::AccountLinkWaiting>>,
    /// When the run loop must next wake, as the last evaluation planned it.
    /// Evaluations also run outside the loop (an observation passed to
    /// [`Node::observe`], events arriving from the relay, a request), and
    /// the loop watches this so it never sleeps past a wake-up one of them
    /// brought forward.
    next_change: watch::Sender<Option<TimeMs>>,
    run_lock: tokio::sync::Mutex<()>,
    send_lock: tokio::sync::Mutex<()>,
    refresh_lock: tokio::sync::Mutex<()>,
    setup_lock: tokio::sync::Mutex<()>,
}

/// A pairing this device started that is still waiting for the other
/// device, as `cancel_pairing` needs it.
struct Waiting {
    code: String,
    /// Set to stop the waiting task. The task checks it again under the
    /// setup lock before it joins, so a cancelled pairing never joins.
    stop: watch::Sender<bool>,
    client: RelayClient,
    /// The mailbox and side the other device would answer in, and the
    /// withdrawal to write there.
    mailbox: String,
    side: MailboxSide,
    withdrawal: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MailboxSide {
    Request,
    Response,
}

/// Digest of rule states watched for transitions (entering/leaving force,
/// lifts, retirements, allows winning against blocks).
type RulesDigest = Vec<(RuleId, bool, bool, bool, Vec<RuleId>)>;

/// What enforcement remembers between evaluations.
#[derive(Default)]
struct Enforcer {
    enforcement: Enforcement,
    decision: Option<Decision>,
    rules_digest: Option<RulesDigest>,
    hold_outcomes: BTreeMap<RuleId, Outcome>,
}

fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| NodeError::Internal("a node lock was poisoned".into()))
}

fn not_found(error: &SyncError) -> bool {
    error.relay_code() == Some(RelayErrorCode::NotFound)
}

fn sync_retry_after(error: &NodeError) -> Option<Duration> {
    match error {
        NodeError::Sync(err) => err.retry_after(),
        _ => None,
    }
}

fn is_rate_limited(error: &NodeError) -> bool {
    matches!(
        error,
        NodeError::Sync(err) if err.relay_code() == Some(RelayErrorCode::RateLimited)
    )
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|&stopped| stopped).await;
}

/// A client for asking a relay the time and nothing else. It holds a key
/// made for it and thrown away, not this device's, so even a mistake can't
/// sign a request as this device; `GET /v1/time` isn't signed anyway.
fn time_relay_client(url: String, transport: Arc<dyn Transport>) -> Result<(String, RelayClient)> {
    let url = url.trim().to_owned();
    let client = RelayClient::with_transport(&url, transport, Arc::new(Identity::generate()))
        .map_err(|e| NodeError::BadRequest(format!("not a relay address: {e}")))?;
    Ok((url, client))
}

impl Node {
    /// Opens the node in `config.data_dir`, creating a standalone identity on
    /// first use. Reopening resumes with the same identity, account, keys,
    /// cursor and rules; the engine is rebuilt by replaying the store.
    pub fn open(config: NodeConfig) -> Result<Node> {
        std::fs::create_dir_all(&config.data_dir)?;
        let db_path = config.data_dir.join("node.db");
        let store = match &config.secrets {
            Some(secrets) => {
                let store = Store::open_with_secrets(db_path, Arc::clone(secrets))?;
                store.migrate_sqlite_secrets()?;
                store
            }
            None => Store::open(db_path)?,
        };
        Self::open_with_store(config, store)
    }

    /// Opens the node over an already-opened [`Store`] (for example an
    /// in-memory SQLite database restored from a serialized snapshot in
    /// WebAssembly, or a test store).
    pub fn open_with_store(config: NodeConfig, store: Store) -> Result<Node> {
        let transport = match config.transport {
            Some(transport) => transport,
            None => default_transport(DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT)?,
        };
        let clock = config.clock.clone();
        let saved: Option<SavedTime> = store.kv_get_json(CLOCK_KEY)?;
        let now = TimeKeeper::new(clock.as_ref(), true, saved.clone()).now(clock.as_ref());
        let account = match Account::load(&store, now)? {
            Some(account) => account,
            None => {
                let identity = match store.get_identity_key()? {
                    Some(bytes) => Identity::from_bytes(&bytes)?,
                    None => Identity::generate(),
                };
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
        let time = TimeKeeper::new(clock.as_ref(), account.standalone(), saved);
        let (events, _) = broadcast::channel(1024);
        let outbox = Arc::new(Notify::new());
        let capabilities = config.platform.capabilities();
        let relay = match &account.settings.relay {
            Some(url) => Some((
                RelayClient::with_transport(
                    url,
                    Arc::clone(&transport),
                    Arc::new(account.identity.clone()),
                )?,
                account.id.clone(),
            )),
            None => None,
        };
        let chosen: Option<Option<String>> = store.kv_get_json(TIME_RELAY_KEY)?;
        let time_relay = match chosen.unwrap_or(config.time_relay) {
            Some(url) => Some(time_relay_client(url, Arc::clone(&transport))?),
            None => None,
        };
        let revoked: bool =
            store.kv_get_json(REVOKED_KEY)?.unwrap_or(false) && !account.standalone();
        let pruned_at: Option<TimeMs> = store.kv_get_json(PRUNED_AT_KEY)?;
        let opened_at = time.now(clock.as_ref());
        let mut facts = account.facts(opened_at);
        facts.release_delay_ms = config.release_delay_ms;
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
            revoked,
            relay_error: revoked.then(|| REVOKED_MESSAGE.to_owned()),
            dropped: 0,
            key_requests: false,
            directory_refresh: false,
            keys_answered: BTreeSet::new(),
            keeper_keys_verified: BTreeSet::new(),
            published: Published::default(),
            desktop_foreground: None,
            desktop_active: true,
            foreground: None,
            foreground_instance: 0,
            browsers: BTreeMap::new(),
            silent_usage: Vec::new(),
            open: Vec::new(),
            silent_attributed: None,
            pruned_at,
            opened_at,
            pruned_since_open: false,
            events: events.clone(),
            outbox: outbox.clone(),
            release_delay_ms: config.release_delay_ms,
        };
        state.rebuild_engine()?;
        state.recover_open()?;
        Ok(Node {
            inner: Arc::new(Inner {
                platform: config.platform,
                clock,
                transport,
                state: Mutex::new(state),
                relay: Mutex::new(relay),
                time_relay: Mutex::new(time_relay),
                measured_at: Mutex::new(None),
                network_time_read: AtomicBool::new(false),
                enforcer: tokio::sync::Mutex::new(Enforcer::default()),
                events,
                outbox,
                wake: Notify::new(),
                account_changed: watch::channel(0).0,
                shutdown: watch::channel(false).0,
                pairing: Mutex::new(None),
                waiting: Mutex::new(None),
                accounts_url: config.accounts_url,
                account_link: Mutex::new(None),
                account_link_waiting: Mutex::new(None),
                next_change: watch::Sender::new(None),
                run_lock: tokio::sync::Mutex::new(()),
                send_lock: tokio::sync::Mutex::new(()),
                refresh_lock: tokio::sync::Mutex::new(()),
                setup_lock: tokio::sync::Mutex::new(()),
            }),
        })
    }

    /// Serializes the underlying SQLite store together with its cumulative
    /// change count so hosts without a local filesystem (such as the browser
    /// extension) can persist snapshots atomically.
    pub fn snapshot_store(&self) -> Result<(u64, Vec<u8>)> {
        let st = self.state()?;
        Ok(st.store.to_bytes_with_changes()?)
    }

    /// Returns the cumulative number of row modifications on the underlying
    /// SQLite store since it was opened.
    pub fn store_change_count(&self) -> Result<u64> {
        Ok(self.state()?.store.change_count()?)
    }

    /// Returns `true` when this node has joined or created a synced account
    /// (as opposed to running standalone with no relay).
    pub fn has_account(&self) -> Result<bool> {
        Ok(!self.state()?.account.standalone())
    }

    pub(crate) fn relay_client(
        &self,
        url: &str,
        signer: Arc<dyn killjoy_model::Signer>,
    ) -> Result<RelayClient> {
        Ok(RelayClient::with_transport(
            url,
            Arc::clone(&self.inner.transport),
            signer,
        )?)
    }

    pub(crate) fn accounts_client(
        &self,
        url: &str,
    ) -> std::result::Result<AccountsClient, SyncError> {
        AccountsClient::with_transport(url, Arc::clone(&self.inner.transport))
    }

    pub(crate) fn state(&self) -> Result<MutexGuard<'_, State>> {
        lock(&self.inner.state)
    }

    fn relay(&self) -> Result<Option<(RelayClient, AccountId)>> {
        Ok(lock(&self.inner.relay)?.clone())
    }

    fn require_relay(&self) -> Result<(RelayClient, AccountId)> {
        if self.state()?.revoked {
            return Err(NodeError::Forbidden(REVOKED_MESSAGE.into()));
        }
        self.relay()?
            .ok_or_else(|| NodeError::Unavailable("this device has no account".into()))
    }

    // ---- running ----------------------------------------------------------

    /// Drives the node until [`Node::shutdown`]: observes the platform,
    /// evaluates and enforces, sends the outbox, holds the relay
    /// subscription and publishes state. On shutdown the tracker is flushed
    /// and the outbox sent once more.
    ///
    /// Safe to call again on the same [`Node`] after a previous run stopped.
    pub async fn run(&self) -> Result<()> {
        let _run_guard = self.inner.run_lock.lock().await;
        // Reset `shutdown` whenever this run finishes so the same `Node` can
        // be started again later without reopening.
        struct ResetShutdown<'a>(&'a watch::Sender<bool>);
        impl Drop for ResetShutdown<'_> {
            fn drop(&mut self) {
                self.0.send_replace(false);
            }
        }
        let _reset = ResetShutdown(&self.inner.shutdown);

        let mut shutdown = self.inner.shutdown.subscribe();
        if *shutdown.borrow() {
            return Ok(());
        }
        let mut observations: Option<ObservationStream> = Some(self.inner.platform.start().await?);
        {
            let mut st = self.state()?;
            st.capabilities = self.inner.platform.capabilities();
            st.publish_capabilities()?;
            st.publish_heartbeat()?;
            st.publish_totals()?;
        }
        let sender = runtime::spawn({
            let node = self.clone();
            async move { node.send_loop().await }
        });
        let sync = runtime::spawn({
            let node = self.clone();
            async move { node.sync_loop().await }
        });
        self.evaluate().await?;

        let mut next_change = self.inner.next_change.subscribe();
        let mut tick_due = MonotonicInstant::now()
            .checked_add(TICK)
            .unwrap_or_else(MonotonicInstant::now);
        loop {
            // Copied out first: the borrow holds the channel's lock, which
            // `evaluate` takes to plan while it holds the state.
            let next = *next_change.borrow_and_update();
            let pause = self.pause(next, tick_due)?;
            tokio::select! {
                _ = wait_shutdown(&mut shutdown) => break,
                // Planned again while sleeping: sleep to the new plan.
                _ = next_change.changed() => {}
                observation = async {
                    match observations.as_mut() {
                        Some(stream) => stream.next().await,
                        None => std::future::pending().await,
                    }
                } => match observation {
                    Some(observation) => self.observe(observation).await?,
                    None => observations = None,
                },
                _ = runtime::sleep(pause) => {
                    self.tick().await?;
                    tick_due = MonotonicInstant::now()
                        .checked_add(TICK)
                        .unwrap_or_else(MonotonicInstant::now);
                }
                _ = self.inner.wake.notified() => self.evaluate().await?,
            }
        }

        if let Some(stream) = observations {
            stream.stop();
        }
        {
            let mut st = self.state()?;
            let at = st.now();
            let events = st.tracker.stop(at);
            st.record_tracked(events)?;
            st.save_exit_memory()?;
        }
        let _ = runtime::timeout(Duration::from_secs(5), self.flush_outbox()).await;
        sender.abort();
        sync.abort();
        Ok(())
    }

    /// Asks [`Node::run`] to stop. Once `run` returns, calling `run` again
    /// starts a fresh run on the same node.
    pub fn shutdown(&self) {
        let _ = self.inner.shutdown.send(true);
    }

    /// Updates this device's IANA time zone without restarting the node,
    /// re-evaluating rules immediately in the new zone.
    pub async fn set_zone(&self, zone: impl Into<String>) -> Result<()> {
        let zone = zone.into();
        let changed = {
            let mut st = self.state()?;
            if st.zone == zone {
                false
            } else {
                st.zone = zone;
                true
            }
        };
        if changed {
            self.evaluate().await?;
            let _ = self.inner.events.send(WatchMessage::Rules);
        }
        Ok(())
    }

    /// Re-reads the platform's capabilities. If they changed (for example,
    /// Accessibility was turned on or off on Android), updates the node,
    /// publishes a fresh `core/capabilities` event, re-evaluates rules and
    /// flushes the outbox. Returns whether capabilities changed.
    pub async fn refresh_capabilities(&self) -> Result<bool> {
        let current = self.inner.platform.capabilities();
        let changed = {
            let mut st = self.state()?;
            if st.capabilities == current {
                false
            } else {
                st.capabilities = current;
                st.publish_capabilities()?;
                true
            }
        };
        if changed {
            self.evaluate().await?;
            self.send_now().await;
        }
        Ok(changed)
    }

    /// Records a platform-supplied `core/receipt` (such as a tamper or
    /// friction receipt) in this device's `detail` stream.
    pub async fn record_receipt(&self, receipt: Receipt, at: Option<TimeMs>) -> Result<Recorded> {
        let event = {
            let mut st = self.state()?;
            let time = at.unwrap_or_else(|| st.now());
            st.record_core(To::Detail, CoreEvent::Receipt(receipt), time, None)?
        };
        self.evaluate().await?;
        Ok(Recorded { event: event.id })
    }

    /// Records a `core/report` (such as a stated intent or "worth it?" rating)
    /// in this device's `detail` stream.
    pub async fn record_report(&self, report: Report, at: Option<TimeMs>) -> Result<Recorded> {
        let event = {
            let mut st = self.state()?;
            let time = at.unwrap_or_else(|| st.now());
            st.record_core(To::Detail, CoreEvent::Report(report), time, None)?
        };
        Ok(Recorded { event: event.id })
    }

    /// Imports historical platform observations strictly earlier than `before`
    /// (for example pre-install Android UsageStats), turning them into
    /// labelled `core/foreground` / `core/presence` / `core/session` /
    /// `core/notification` events in
    /// this device's `detail` stream without queuing them to the relay outbox.
    /// Returns how many events were imported.
    pub async fn import_observations(
        &self,
        observations: Vec<Observation>,
        before: TimeMs,
    ) -> Result<usize> {
        let mut tracker = Tracker::new(State::catalog());
        let mut tracked = Vec::new();
        let mut last = None;
        for obs in observations.into_iter().filter(|o| o.at < before) {
            // Observations are changes; between them the state held. Time
            // passes in steps well inside the merge window so it joins up.
            if let Some(mut at) = last {
                while obs.at.since(at) > tracker::IMPORT_STEP_MS {
                    at = at.plus(tracker::IMPORT_STEP_MS);
                    tracked.extend(tracker.on(at, Signal::Tick));
                }
            }
            let signal = match obs.kind {
                ObservationKind::Foreground(fg) => {
                    Signal::Foreground(fg.map(|fg| tracker::Foreground {
                        app: (!fg.app.is_empty()).then_some(fg.app),
                        domain: fg.domain,
                        section: fg.section,
                        title: fg.title,
                        audible: fg.audible,
                        video: fg.video,
                    }))
                }
                ObservationKind::Floating(viewer) => Signal::Floating(viewer.map(in_viewer)),
                ObservationKind::Idle => Signal::Idle,
                ObservationKind::Active => Signal::Active,
                ObservationKind::Locked => Signal::Locked,
                ObservationKind::Unlocked => Signal::Unlocked,
                ObservationKind::Notification { app } => Signal::Notification { app },
                ObservationKind::Context { .. } | ObservationKind::Location(_) => continue,
            };
            tracked.extend(tracker.on(obs.at, signal));
            last = Some(obs.at);
        }
        if let Some(last) = last {
            tracked.extend(tracker.stop(last));
        }

        let imported = {
            let mut st = self.state()?;
            let detail = st.account.detail_stream();
            let me = st.me().clone();
            let mut count = 0usize;
            for (time, event) in tracked {
                let event = st.relabel(event);
                let decoded = Decoded {
                    id: killjoy_crypto::new_event_id(time),
                    stream: detail.clone(),
                    sender: me.clone(),
                    seq: None,
                    received: Some(time),
                    body: event.to_body(time),
                };
                st.store.put_event(&decoded, None)?;
                st.engine.apply(&decoded);
                count += 1;
            }
            count
        };
        if imported > 0 {
            self.evaluate().await?;
        }
        Ok(imported)
    }

    /// How long the run loop may sleep: until the tick that is due or the
    /// planned wake-up `next`, whichever is sooner.
    fn pause(&self, next: Option<TimeMs>, tick_due: MonotonicInstant) -> Result<Duration> {
        let now = self.state()?.now();
        let tick = tick_due.saturating_duration_since(MonotonicInstant::now());
        let tick = i64::try_from(tick.as_millis()).unwrap_or(i64::MAX);
        let until = next.map_or(tick, |t| t.since(now).clamp(0, tick));
        Ok(Duration::from_millis(u64::try_from(until).unwrap_or(0) + 1))
    }

    /// Handles one observation from the platform. [`Node::run`] calls this for
    /// each; drivers and tests may call it directly.
    pub async fn observe(&self, observation: Observation) -> Result<()> {
        let mut send_now = false;
        match observation.kind {
            ObservationKind::Context { key, value } => {
                let recorded = {
                    let mut st = self.state()?;
                    let at = st.now();
                    let should_record = !matches!(
                        st.published.context.get(&key),
                        Some((prev, prev_at))
                            if prev == &value && at.since(*prev_at) < 4 * TimeMs::MINUTE
                    );
                    if should_record {
                        st.record_core(
                            To::Detail,
                            CoreEvent::Context(killjoy_model::Context {
                                key: key.clone(),
                                value: value.clone(),
                            }),
                            at,
                            None,
                        )?;
                        st.published.context.insert(key, (value, at));
                        true
                    } else {
                        false
                    }
                };
                if !recorded {
                    return Ok(());
                }
                send_now = true;
            }
            ObservationKind::Location(fix) => {
                let recorded = {
                    let mut st = self.state()?;
                    let at = st.now();
                    let next_coords = fix.map(|f| (f.lat, f.lon));
                    let should_record = match st.published.location {
                        Some((prev_coords, prev_at)) if at.since(prev_at) < 3 * TimeMs::MINUTE => {
                            match (prev_coords, next_coords) {
                                (None, None) => false,
                                (Some((la1, lo1)), Some((la2, lo2))) => {
                                    killjoy_model::haversine_m(la1, lo1, la2, lo2) >= 10.0
                                }
                                _ => true,
                            }
                        }
                        _ => true,
                    };
                    if should_record {
                        let loc = match fix {
                            Some(f) => killjoy_model::Location::fix(f.lat, f.lon, f.accuracy_m),
                            None => killjoy_model::Location::unavailable(),
                        };
                        st.record_core(
                            To::State,
                            CoreEvent::Location(loc),
                            at,
                            Some("location".into()),
                        )?;
                        st.published.location = Some((next_coords, at));
                        true
                    } else {
                        false
                    }
                };
                if !recorded {
                    return Ok(());
                }
                send_now = true;
            }
            other => {
                let mut st = self.state()?;
                let signal = match other {
                    ObservationKind::Foreground(fg) => {
                        let prev_browser = st
                            .desktop_foreground
                            .as_ref()
                            .and_then(|f| f.app.as_deref())
                            .filter(|a| browser::is_browser(State::catalog(), a))
                            .map(browser::canonical_browser);
                        // The platform's word on sound stands for a native app;
                        // for a browser, `enrich_foreground` puts the extension's
                        // report of the tab in its place while it is reporting.
                        let desktop_fg = fg.map(|fg| tracker::Foreground {
                            app: (!fg.app.is_empty()).then_some(fg.app),
                            domain: fg.domain,
                            section: fg.section,
                            title: fg.title,
                            audible: fg.audible,
                            video: fg.video,
                        });
                        let next_browser = desktop_fg
                            .as_ref()
                            .and_then(|f| f.app.as_deref())
                            .filter(|a| browser::is_browser(State::catalog(), a))
                            .map(browser::canonical_browser);
                        if prev_browser != next_browser {
                            if let Some(prev) = prev_browser {
                                if let Some(bstate) = st.browsers.get_mut(&prev) {
                                    bstate.last_silence_receipt = None;
                                }
                            }
                        }
                        st.desktop_foreground = desktop_fg.clone();
                        let effective = st.enrich_foreground(desktop_fg);
                        st.set_effective_foreground(effective.clone());
                        Signal::Foreground(effective)
                    }
                    ObservationKind::Floating(viewer) => Signal::Floating(viewer.map(in_viewer)),
                    ObservationKind::Idle => {
                        st.desktop_active = false;
                        Signal::Idle
                    }
                    ObservationKind::Active => {
                        st.desktop_active = true;
                        Signal::Active
                    }
                    ObservationKind::Locked => {
                        st.desktop_active = false;
                        Signal::Locked
                    }
                    ObservationKind::Unlocked => {
                        st.desktop_active = true;
                        Signal::Unlocked
                    }
                    ObservationKind::Notification { app } => Signal::Notification { app },
                    ObservationKind::Context { .. } | ObservationKind::Location(_) => {
                        unreachable!("handled above")
                    }
                };
                // The node's guarded clock, not the platform's report: intervals
                // are measured on the same time as everything else.
                let at = st.now();
                let events = st.tracker.on(at, signal);
                st.record_tracked(events)?;
            }
        }
        self.evaluate().await?;
        if send_now {
            self.send_now().await;
        }
        Ok(())
    }

    /// The periodic work: time passes for the tracker, the clock is checked,
    /// heartbeat and totals go out when due, and rules are evaluated.
    /// [`Node::run`] calls this every 15 seconds and when the engine says an
    /// answer could change.
    pub async fn tick(&self) -> Result<()> {
        let (reestimate, pruned) = {
            let mut st = self.state()?;
            // If a focused browser's extension stopped heartbeating or was
            // disabled, clear its stale domain/section so subsequent time is
            // tracked under the browser app (and triggers on_silence policies).
            // Skip when this node *is* a browser device (`platform == "browser"`).
            if st.capabilities.platform != "browser"
                && st.foreground.as_ref().is_some_and(|f| f.domain.is_some())
            {
                if let Some(desktop_fg) = st.desktop_foreground.clone() {
                    if desktop_fg.domain.is_none() {
                        if let Some(app) = desktop_fg.app.as_deref() {
                            if browser::is_browser(State::catalog(), app) {
                                let canon = browser::canonical_browser(app);
                                let bstate = st.browsers.get(&canon);
                                let now = st.now();
                                let disabled = bstate
                                    .and_then(|b| b.last_heartbeat.as_ref())
                                    .is_some_and(|hb| !hb.enabled);
                                let stale_obs =
                                    bstate.and_then(|b| b.last_observation_at).is_none_or(|at| {
                                        now.since(at) > browser::DEFAULT_BROWSER_SILENCE_MS
                                    });
                                if disabled
                                    || (!browser::heartbeat_healthy(bstate, now) && stale_obs)
                                {
                                    st.set_effective_foreground(Some(desktop_fg.clone()));
                                    let at = st.now();
                                    let evs =
                                        st.tracker.on(at, Signal::Foreground(Some(desktop_fg)));
                                    st.record_tracked(evs)?;
                                }
                            }
                        }
                    }
                }
            }
            let at = st.now();
            let events = st.tracker.on(at, Signal::Tick);
            st.record_tracked(events)?;

            let standalone = st.account.standalone();
            let jump = st.time.check(self.inner.clock.as_ref());
            let reestimate = jump != Jump::None;
            if let (true, Jump::Backward(ms)) = (standalone, jump) {
                let now = st.now();
                st.record_core(
                    To::Detail,
                    CoreEvent::Receipt(tamper(format!("the clock moved back by {} s", ms / 1000))),
                    now,
                    None,
                )?;
            }
            st.save_time()?;

            let now = st.now();
            let current_caps = self.inner.platform.capabilities();
            if st.capabilities != current_caps {
                st.capabilities = current_caps;
                st.publish_capabilities()?;
            }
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
            let should_prune = if !st.pruned_since_open {
                now.since(st.opened_at) >= INITIAL_PRUNE_DELAY_MS
            } else {
                st.pruned_at
                    .is_none_or(|last| now.since(last) >= PRUNE_EVERY_MS)
            };
            if should_prune {
                st.prune()?;
            }
            (reestimate, should_prune)
        };
        if reestimate {
            let _ = self.measure_time().await;
        }
        if pruned {
            // What this device just deleted from its own store may go from
            // the relay too. A relay that can't be reached now gets the next
            // day's watermark, which covers this one.
            let _ = self.send_prune_watermark().await;
            // A revoked app's or agent's stream that wasn't cleared when it
            // was revoked (the relay couldn't be reached) is cleared now.
            let _ = self.clear_revoked_streams().await;
        }
        self.evaluate().await
    }

    /// Evaluates the rules now and enforces the result: records exit
    /// receipts and contributions, sends the directives that changed and
    /// records their receipts.
    pub async fn evaluate(&self) -> Result<()> {
        let mut enforcer = self.inner.enforcer.lock().await;
        let (sends, standing, standing_actions, now) = {
            let mut tried_sending = false;
            let (mut st, now, facts, evaluation) = loop {
                let receipts = {
                    let mut st = self.state()?;
                    let now = st.engine_now();
                    let facts = st.facts.clone();
                    let evaluation = st.engine.evaluate(&facts, &now);
                    let mut receipts = Vec::new();
                    for rule in &evaluation.exits_used {
                        let receipt = st.record_core(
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
                        receipts.push(receipt.id);
                    }
                    if receipts.is_empty() || tried_sending {
                        break (st, now, facts, evaluation);
                    }
                    receipts
                };
                // The engine still sees a block until the receipt counts.
                // Reevaluate after a bounded send attempt so a timely stamp
                // lifts the block before the platform sees a directive.
                tried_sending = true;
                let _ =
                    runtime::timeout(EXIT_RECEIPT_WAIT, self.send_exit_receipts(&receipts)).await;
            };
            let all_rules = st.engine.rules(&facts, &now);
            let contribution_wake =
                st.publish_contributions(evaluation.contributions.clone(), &all_rules, &now)?;

            let mut front = st.foreground.clone().map(|fg| {
                let activity = st.activity(&fg);
                let decision = st.engine.decide(&facts, &now, &activity);
                (fg, activity, decision)
            });
            let supported: BTreeSet<String> = st.capabilities.enforce.iter().cloned().collect();

            let mut effective_blocks = evaluation.blocks.clone();
            let mut delegated_to_browser = BTreeSet::new();
            let mut silence_notes: BTreeMap<RuleId, String> = BTreeMap::new();
            // A contribution held back, or this device's count reaching a
            // shared limit, wakes the run loop, which ticks so the count is
            // measured up to then.
            let mut next_change = match (evaluation.next_change, contribution_wake) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            // A hold running out changes what counts with nothing to report
            // it: a sound hold may stop counting, and a site hold moves the
            // count from the site to the browser. Tick then, so the count
            // changes there and goes out as it does when counting stops.
            if let Some(until) = st.tracker.held_until() {
                next_change = Some(next_change.map_or(until, |c| c.min(until)));
            }

            // When a browser window is in front on the desktop, coordinate
            // between the browser extension and the desktop platform enforcer.
            // A platform that names the site itself (a phone reading the
            // address bar, or the browser extension running as its own device)
            // needs no separate extension, so there is none to be silent or to
            // hand a block to.
            if st.desktop_active && st.capabilities.platform != "browser" {
                if let Some(desktop_app) = st
                    .desktop_foreground
                    .as_ref()
                    .filter(|fg| fg.domain.is_none())
                    .and_then(|fg| fg.app.clone())
                    .filter(|a| browser::is_browser(State::catalog(), a))
                {
                    let canon = browser::canonical_browser(&desktop_app);
                    let bstate = st.browsers.get(&canon).cloned();
                    if let Some(deadline) = browser::next_silence_deadline(
                        bstate.as_ref(),
                        now.time,
                        &all_rules,
                        &desktop_app,
                        &st.labeler,
                    ) {
                        next_change = Some(next_change.map_or(deadline, |c| c.min(deadline)));
                    }

                    let browser_only_fg = tracker::Foreground {
                        app: Some(desktop_app.clone()),
                        ..Default::default()
                    };
                    let browser_only_act = st.activity(&browser_only_fg);
                    let browser_only_dec = st.engine.decide(&facts, &now, &browser_only_act);
                    let app_level_blocks: BTreeSet<RuleId> = browser_only_dec
                        .restrictions
                        .iter()
                        .map(|r| r.rule.clone())
                        .collect();

                    // If the extension is healthy, let it enforce domain/section
                    // blocks in the page rather than closing the whole browser.
                    if browser::heartbeat_healthy(bstate.as_ref(), now.time) {
                        if let Some((_, _, dec)) = &front {
                            for res in &dec.restrictions {
                                if app_level_blocks.contains(&res.rule) {
                                    continue;
                                }
                                let first_usable = res.action.iter().find(|a| {
                                    supported.contains(a.name()) || browser::browser_can_enforce(a)
                                });
                                if let Some(act) = first_usable {
                                    if !browser::is_device_wide(act)
                                        && browser::browser_can_enforce(act)
                                    {
                                        delegated_to_browser.insert(res.rule.clone());
                                    }
                                }
                            }
                        }
                        // Also treat browser-only actions (such as hide_section)
                        // on browser-reachable active blocks as handled by the
                        // healthy extension so they aren't receipted as unenforced.
                        for block in &effective_blocks {
                            if app_level_blocks.contains(&block.rule) {
                                continue;
                            }
                            if browser::target_reachable_via_browser(
                                &block.target,
                                &desktop_app,
                                &st.labeler,
                            ) && enforce::first_supported(&block.action, &supported).is_none()
                                && block.action.iter().any(browser::browser_can_enforce)
                            {
                                delegated_to_browser.insert(block.rule.clone());
                            }
                        }
                    }

                    // Apply `on_silence: enforce` for live browser-reachable
                    // blocks when this focused browser is extension-silent.
                    let mut triggered_silence: Option<browser::SilenceReason> = None;
                    for rs in &all_rules {
                        if rs.rule.kind != RuleKind::Block
                            || rs.retired
                            || rs.lifted
                            || !rs.applies_here
                            || rs.rule.on_silence.policy != SilencePolicy::Enforce
                            || !browser::target_reachable_via_browser(
                                &rs.rule.target,
                                &desktop_app,
                                &st.labeler,
                            )
                        {
                            continue;
                        }
                        let threshold = browser::silence_threshold_ms(rs.rule.on_silence.after_ms);
                        if let Some(reason) =
                            browser::silence_reason(bstate.as_ref(), now.time, threshold)
                        {
                            delegated_to_browser.remove(&rs.rule.id);
                            if !effective_blocks.iter().any(|b| b.rule == rs.rule.id) {
                                effective_blocks.push(ActiveBlock {
                                    rule: rs.rule.id.clone(),
                                    target: rs.rule.target.clone(),
                                    action: rs.rule.action.clone(),
                                    unreadable: rs.unreadable,
                                    holds_until: None,
                                });
                            }
                            if let Some((_, _, dec)) = &mut front {
                                if !dec.restrictions.iter().any(|r| r.rule == rs.rule.id) {
                                    dec.restrictions.push(Restriction {
                                        rule: rs.rule.id.clone(),
                                        action: rs.rule.action.clone(),
                                    });
                                }
                            }
                            silence_notes
                                .insert(rs.rule.id.clone(), reason.description().to_owned());
                            triggered_silence = Some(reason);
                        }
                    }
                    if let Some(reason) = triggered_silence {
                        let entry = st.browsers.entry(canon).or_default();
                        if entry.last_silence_receipt != Some(reason) {
                            entry.last_silence_receipt = Some(reason);
                            st.record_core(
                                To::Detail,
                                CoreEvent::Receipt(Receipt {
                                    kind: ReceiptKind::Tamper,
                                    rule: None,
                                    action: None,
                                    app: Some(desktop_app),
                                    detail: Some(reason.description().to_owned()),
                                }),
                                now.time,
                                None,
                            )?;
                        }
                    }
                }
            }

            let plan = enforce::plan(
                &effective_blocks,
                front.as_ref().map(|(fg, _, d)| (fg, d)),
                &supported,
                &delegated_to_browser,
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
                        if let Some(note) = silence_notes.get(&rule) {
                            send.detail_note = Some(note.clone());
                        }
                    }
                    send
                })
                .collect();

            let has_label_matcher = |ms: &[killjoy_model::Matcher]| {
                ms.iter().any(|m| {
                    matches!(
                        m,
                        killjoy_model::Matcher::Service(_) | killjoy_model::Matcher::Category(_)
                    )
                })
            };
            let needs_mappings = evaluation.blocks.iter().any(|b| {
                let target_has = match &b.target {
                    killjoy_model::Target::Any(ms) | killjoy_model::Target::AllExcept(ms) => {
                        has_label_matcher(ms)
                    }
                };
                let allow_has = b.action.iter().any(|a| match a {
                    killjoy_model::Action::LockOut { allow, .. } => has_label_matcher(allow),
                    _ => false,
                });
                target_has || allow_has
            }) || all_rules.iter().any(|r| {
                r.rule.kind == RuleKind::Allow
                    && r.in_force
                    && !r.wins_against.is_empty()
                    && matches!(&r.rule.target, killjoy_model::Target::Any(ms) if has_label_matcher(ms))
            });
            let mappings: Vec<Mapping> = if needs_mappings {
                st.store
                    .query_events(
                        &EventQuery::new()
                            .kind("core/mapping")
                            .stream(st.account.stream(StreamClass::Rules, None)),
                    )?
                    .into_iter()
                    .filter_map(|e| match CoreEvent::from_body(&e.body) {
                        // Only candidates: each is put to the engine below,
                        // which applies its own terms to mappings.
                        Ok(Some(CoreEvent::Mapping(m))) if st.shows_mapping(&e.sender, m.op) => {
                            Some(m)
                        }
                        _ => None,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let standing = enforce::standing(
                &evaluation.blocks,
                front.as_ref().map(|(_, _, d)| d),
                &supported,
                |matcher| {
                    enforce::candidate_domains_for_label(State::catalog(), &mappings, matcher)
                },
                |rule, domain| {
                    // Catalogue labels only, as on every activity the engine
                    // decides about; it applies the account's mappings itself.
                    let labels = st.labeler.own(None, Some(domain));
                    let act = killjoy_engine::Activity {
                        domain: Some(domain.to_owned()),
                        service: labels.service,
                        category: labels.category,
                        ..killjoy_engine::Activity::default()
                    };
                    st.engine
                        .decide(&facts, &now, &act)
                        .restrictions
                        .iter()
                        .any(|r| &r.rule == rule)
                },
                |rule, matcher, domain| {
                    let labels = st.labeler.own(None, Some(domain));
                    let act = killjoy_engine::Activity {
                        domain: Some(domain.to_owned()),
                        service: labels.service,
                        category: labels.category,
                        ..killjoy_engine::Activity::default()
                    };
                    st.engine.lock_out_lets_through(
                        &facts,
                        &now,
                        rule,
                        std::slice::from_ref(matcher),
                        &act,
                    )
                },
                |rule| {
                    let mut out = Vec::new();
                    for rs in &all_rules {
                        if rs.rule.kind == RuleKind::Allow
                            && rs.in_force
                            && rs.wins_against.contains(rule)
                        {
                            if let killjoy_model::Target::Any(ms) = &rs.rule.target {
                                out.extend(ms.iter().cloned());
                            }
                        }
                    }
                    out
                },
            );
            let standing_actions: BTreeMap<RuleId, &'static str> = standing
                .iter()
                .map(|s| (s.rule.clone(), s.state.action_name()))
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
            let rules_digest: RulesDigest = all_rules
                .iter()
                .map(|r| {
                    (
                        r.rule.id.clone(),
                        r.in_force,
                        r.lifted,
                        r.retired,
                        r.wins_against.clone(),
                    )
                })
                .collect();
            if enforcer
                .rules_digest
                .as_ref()
                .is_some_and(|prev| prev != &rules_digest)
            {
                let _ = self.inner.events.send(WatchMessage::Rules);
            }
            enforcer.rules_digest = Some(rules_digest);
            self.inner.next_change.send_if_modified(|planned| {
                let changed = *planned != next_change;
                *planned = next_change;
                changed
            });
            (sends, standing, standing_actions, now.time)
        };

        let hold_report = self.inner.platform.hold(now, &standing).await;
        let mut hold_answered_slow = BTreeSet::new();
        let max_tamper_id = hold_report
            .tamper
            .iter()
            .map(|(id, _, _)| *id)
            .filter(|id| *id > 0)
            .max();
        if !hold_report.outcomes.is_empty()
            || !hold_report.tamper.is_empty()
            || !enforcer.hold_outcomes.is_empty()
        {
            let mut next_outcomes = BTreeMap::new();
            let mut new_receipts: Vec<(TimeMs, Receipt)> = Vec::new();
            for (rule, outcome) in hold_report.outcomes {
                let action = standing_actions.get(&rule).copied();
                if action == Some("slow_network") {
                    hold_answered_slow.insert(rule.clone());
                }
                if enforcer.hold_outcomes.get(&rule) != Some(&outcome) {
                    let (kind, detail) = match &outcome {
                        Outcome::Enforced { detail } => (ReceiptKind::Enforced, detail.clone()),
                        Outcome::Unsupported { reason } => {
                            (ReceiptKind::Unenforced, Some(reason.clone()))
                        }
                        Outcome::Failed { reason } => {
                            (ReceiptKind::Unenforced, Some(format!("failed: {reason}")))
                        }
                    };
                    new_receipts.push((
                        now,
                        Receipt {
                            kind,
                            rule: Some(rule.clone()),
                            action: action.map(str::to_owned),
                            app: None,
                            detail,
                        },
                    ));
                }
                next_outcomes.insert(rule, outcome);
            }
            enforcer.hold_outcomes = next_outcomes;
            for (_, at, detail) in hold_report.tamper {
                new_receipts.push((at, tamper(detail)));
            }
            if !new_receipts.is_empty() {
                let mut st = self.state()?;
                for (at, receipt) in new_receipts {
                    st.record_core(To::Detail, CoreEvent::Receipt(receipt), at, None)?;
                }
            }
        }
        if let Some(through) = max_tamper_id {
            self.inner.platform.tamper_recorded(through).await;
        }

        for send in sends {
            let outcome = self.inner.platform.apply(&send.directive).await;
            if matches!(outcome, Outcome::Unsupported { .. })
                && send.directive.action_name() == "slow_network"
                && send.rules.iter().all(|r| hold_answered_slow.contains(r))
            {
                continue;
            }
            let mut st = self.state()?;
            for receipt in send.receipts(&outcome) {
                st.record_core(To::Detail, CoreEvent::Receipt(receipt), now, None)?;
            }
        }
        Ok(())
    }

    // ---- sending ----------------------------------------------------------

    async fn send_exit_receipts(&self, receipts: &[EventId]) -> Result<()> {
        self.send_pending_events().await?;
        let delay_ms = {
            let st = self.state()?;
            let now = st.engine_now().time;
            let mut delay_ms = 0;
            for receipt in receipts {
                if let Some(received) = st.store.get_event(receipt)?.and_then(|e| e.received) {
                    delay_ms = delay_ms.max(received.since(now));
                }
            }
            delay_ms
        };
        // The guarded clock can be just behind the relay. Let it reach the
        // stamp naturally within the same time budget.
        if delay_ms > 0 {
            runtime::sleep(Duration::from_millis(delay_ms as u64)).await;
        }
        Ok(())
    }

    async fn send_loop(&self) {
        let mut shutdown = self.inner.shutdown.subscribe();
        let mut account_changed = self.inner.account_changed.subscribe();
        let mut backoff = Duration::from_secs(1);
        loop {
            if self.state().is_ok_and(|st| st.revoked) {
                tokio::select! {
                    _ = wait_shutdown(&mut shutdown) => return,
                    _ = account_changed.changed() => continue,
                }
            }
            let (wait, wait_out_rate_limit) = match self.flush_outbox().await {
                Ok(_) => {
                    backoff = Duration::from_secs(1);
                    (Duration::from_secs(30), false)
                }
                Err(error) => {
                    if self.state().is_ok_and(|st| st.revoked) {
                        continue;
                    }
                    if let Ok(mut st) = self.state() {
                        st.relay_error = Some(error.to_string());
                    }
                    self.prune_after_quota_refusal(&error).await;
                    let retry_after = sync_retry_after(&error);
                    let wait = retry_after.map_or(backoff, |ra| backoff.max(ra));
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                    (wait, retry_after.is_some() || is_rate_limited(&error))
                }
            };
            if wait_out_rate_limit {
                // Honour Retry-After even when new observations enter the outbox.
                tokio::select! {
                    _ = wait_shutdown(&mut shutdown) => return,
                    _ = account_changed.changed() => {}
                    _ = runtime::sleep(wait) => {}
                }
            } else {
                tokio::select! {
                    _ = wait_shutdown(&mut shutdown) => return,
                    _ = account_changed.changed() => {}
                    _ = self.inner.outbox.notified() => {}
                    _ = runtime::sleep(wait) => {}
                }
            }
        }
    }

    /// Sends everything in the outbox now, in batches: to the relay, or
    /// standalone to the loopback. Each event is marked delivered with the
    /// `seq` and `received` it was given and applied again to the engine;
    /// events the relay refuses are marked rejected. Returns how many were
    /// accepted. The send loop calls this; tests may too.
    pub async fn flush_outbox(&self) -> Result<usize> {
        let sent = self.send_pending_events().await;
        if let Err(NodeError::Sync(error)) = &sent {
            if self.confirm_revocation(error).await {
                return Err(NodeError::Forbidden(REVOKED_MESSAGE.into()));
            }
        }
        let total = sent?;
        if total > 0 {
            self.evaluate().await?;
        }
        Ok(total)
    }

    /// The transport step alone. Release `send_lock` before any call that
    /// can evaluate rules, since evaluation can send an exit receipt.
    async fn send_pending_events(&self) -> Result<usize> {
        let _guard = self.inner.send_lock.lock().await;
        if self.state()?.revoked {
            return Err(NodeError::Forbidden(REVOKED_MESSAGE.into()));
        }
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
        Ok(total)
    }

    /// Checks whether an `Unauthenticated` or `Forbidden` relay error means
    /// this device's grant was revoked. Refreshes grants first; if the relay
    /// refuses even the grant refresh while our clock is within the relay's
    /// window, confirms revocation, stops sync loops and keeps enforcing
    /// existing rules.
    async fn confirm_revocation(&self, trigger: &SyncError) -> bool {
        if !matches!(
            trigger.relay_code(),
            Some(RelayErrorCode::Unauthenticated | RelayErrorCode::Forbidden)
        ) {
            return false;
        }
        if self.state().is_ok_and(|st| st.revoked) {
            return true;
        }
        let Some((client, _)) = self.relay().ok().flatten() else {
            return false;
        };
        match self.refresh_account().await {
            Ok(()) => self.state().is_ok_and(|st| st.revoked),
            Err(NodeError::Sync(err))
                if matches!(
                    err.relay_code(),
                    Some(RelayErrorCode::Unauthenticated | RelayErrorCode::Forbidden)
                ) =>
            {
                // Distinguish revocation from clock skew (`Killjoy-Time` > 5m off)
                // by querying the unauthenticated `/v1/time` endpoint.
                let Ok(time) = client.get_time().await else {
                    return false;
                };
                let skew = time.now.since(killjoy_platform::now_ms()).abs();
                if skew >= 4 * TimeMs::MINUTE {
                    return false;
                }
                if let Ok(mut st) = self.state() {
                    let _ = st.mark_revoked();
                }
                self.inner.account_changed.send_modify(|n| *n += 1);
                true
            }
            Err(_) => false,
        }
    }

    // ---- receiving --------------------------------------------------------

    async fn sync_loop(&self) {
        let mut shutdown = self.inner.shutdown.subscribe();
        let mut account_changed = self.inner.account_changed.subscribe();
        loop {
            if self.state().is_ok_and(|st| st.revoked) {
                tokio::select! {
                    _ = wait_shutdown(&mut shutdown) => return,
                    _ = account_changed.changed() => continue,
                }
            }
            let relay = self.relay().ok().flatten();
            let Some((client, account)) = relay else {
                if self.keep_time(&mut shutdown, &mut account_changed).await {
                    return;
                }
                continue;
            };
            let _ = self.estimate_clock(&client).await;
            if let Err(error) = self.refresh_and_rotate().await {
                if let NodeError::Sync(ref sync_err) = error {
                    if self.confirm_revocation(sync_err).await {
                        continue;
                    }
                }
                let retry_after = sync_retry_after(&error);
                self.note_error(&error);
                if let Some(wait) = retry_after {
                    tokio::select! {
                        _ = wait_shutdown(&mut shutdown) => return,
                        _ = account_changed.changed() => continue,
                        _ = runtime::sleep(wait) => {}
                    }
                }
            }
            if self.state().is_ok_and(|st| st.revoked) {
                continue;
            }
            let cursor = self.state().map(|st| st.store.get_sync_cursor());
            let Ok(Ok(cursor)) = cursor else {
                return;
            };
            #[cfg(target_arch = "wasm32")]
            let sub_config = SubscribeConfig {
                // Keep MV3 service workers alive while connected by pinging
                // below Chrome's 30-second idle termination timeout.
                ping_interval: Duration::from_secs(20),
                ..SubscribeConfig::default()
            };
            #[cfg(not(target_arch = "wasm32"))]
            let sub_config = SubscribeConfig::default();
            let mut subscription = client.subscribe_resuming(account.clone(), cursor, sub_config);
            let mut first = true;
            let mut refresh = Interval::new(REFRESH_EVERY);
            refresh.tick().await;
            let mut catch_up = Interval::new(CATCH_UP_EVERY);
            catch_up.tick().await;
            loop {
                tokio::select! {
                    _ = wait_shutdown(&mut shutdown) => return,
                    _ = account_changed.changed() => break,
                    _ = catch_up.tick() => {
                        // The relay held an event back and may hand it over
                        // now; don't wait for the next refresh to ask.
                        if let Err(error) = self.catch_up_if_behind(&client, &account).await {
                            self.note_error(&error);
                        }
                    }
                    _ = refresh.tick() => {
                        if let Err(error) = self.refresh_and_rotate().await {
                            if let NodeError::Sync(ref sync_err) = error {
                                if self.confirm_revocation(sync_err).await {
                                    break;
                                }
                            }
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
                                if let Err(error) = self.refresh_and_rotate().await {
                                    if let NodeError::Sync(ref sync_err) = error {
                                        if self.confirm_revocation(sync_err).await {
                                            break;
                                        }
                                    }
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
                        Some(Ok(SubscribeMessage::Disconnected { reason })) => {
                            if let Ok(mut st) = self.state() {
                                st.connected = false;
                                st.relay_error = Some(reason);
                            }
                            // Browser WebSockets hide HTTP 401/403 handshake
                            // rejections behind a generic close event; probe
                            // grants over HTTP so revocation is caught promptly.
                            #[cfg(target_arch = "wasm32")]
                            if let Err(NodeError::Sync(sync_err)) = self.refresh_account().await {
                                if self.confirm_revocation(&sync_err).await {
                                    break;
                                }
                            }
                        }
                        Some(Err(error)) => {
                            if let Ok(mut st) = self.state() {
                                st.connected = false;
                            }
                            if self.confirm_revocation(&error).await {
                                break;
                            }
                            self.note_error(&NodeError::Sync(error));
                            tokio::select! {
                                _ = wait_shutdown(&mut shutdown) => return,
                                _ = account_changed.changed() => break,
                                _ = runtime::sleep(Duration::from_secs(60)) => break,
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
    pub(crate) async fn receive(&self, envelopes: Vec<killjoy_model::Envelope>) -> Result<()> {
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
        let needs_dir_refresh = {
            let mut st = self.state()?;
            std::mem::take(&mut st.directory_refresh)
        };
        if needs_dir_refresh {
            if let Err(error) = self.refresh_account().await {
                self.note_error(&error);
            }
        }
        if let Err(error) = self.answer_key_requests().await {
            self.note_error(&error);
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
        let self_revoked = {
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
            st.note_grant_order()?;
            let revoked = st.account.add_revocations(&revocations)?;
            st.note_prunes(&listed.prunes)?;
            st.refresh_facts();
            if !revoked.is_empty() {
                st.purge(&revoked)?;
            }
            let check_at = st.now().max(latest(&grants));
            let self_invalid = !st.account.standalone()
                && st
                    .account
                    .roster
                    .grants
                    .grant_at(st.me(), check_at)
                    .is_none();
            if self_invalid {
                st.mark_revoked()?;
            }
            self_invalid
        };
        if self_revoked {
            self.inner.account_changed.send_modify(|n| *n += 1);
            return Err(NodeError::Forbidden(REVOKED_MESSAGE.into()));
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
            // Records this device listed before: events sealed to one of
            // them may have come and been dropped while it had no key.
            let known: BTreeSet<(StreamId, u32)> = st
                .store
                .list_stream_keys(None)?
                .into_iter()
                .map(|k| (k.stream, k.epoch))
                .collect();
            st.store.put_stream_keys(&records)?;
            let missing: Vec<(StoredStreamKey, bool)> = records
                .iter()
                .filter(|r| {
                    !st.account
                        .private
                        .contains_key(&(r.stream.clone(), r.epoch))
                })
                .map(|r| (r.clone(), known.contains(&(r.stream.clone(), r.epoch))))
                .collect();
            (missing, st.me().clone())
        };
        // Streams to read again from the start because a key for one of
        // their epochs arrived late: a device that joined before this build,
        // which refused the keys of a revoked device, recovers this way.
        let fetched: Vec<(StoredStreamKey, bool, Option<String>)> = stream::iter(missing)
            .map(|(record, known)| {
                let client = client.clone();
                let account = account.clone();
                let me = me.clone();
                async move {
                    match client
                        .get_wrapped_key(&account, &record.stream, record.epoch, &me)
                        .await
                    {
                        Ok(wrapped) => Ok((record, known, Some(wrapped.wrapped))),
                        Err(error) if not_found(&error) => Ok((record, known, None)),
                        Err(error) => Err(NodeError::from(error)),
                    }
                }
            })
            .buffer_unordered(KEY_CONCURRENCY)
            .try_collect()
            .await?;
        let mut reread = BTreeSet::new();
        for (record, known, wrapped) in fetched {
            let Some(wrapped) = wrapped else {
                continue;
            };
            let mut st = self.state()?;
            // A key that doesn't unwrap or isn't the one announced is
            // asked for again at the next refresh. Until then what
            // was sealed to it is dropped and noted as unreadable,
            // which `GET /releases` tells the person.
            if let Ok(pair) = st.account.unwrap_key(&record, &wrapped) {
                st.store.set_stream_private_key(
                    &record.stream,
                    record.epoch,
                    pair.to_bytes().as_ref(),
                )?;
                if known {
                    reread.insert(record.stream);
                }
            }
        }
        let behind = {
            let mut st = self.state()?;
            let now = st.now();
            st.account.refresh_public(&records, now);
            // Notes of keys that have arrived go before working out who is
            // missing rules; reading again notes again what still fails.
            st.forget_readable()?;
            st.refresh_facts();
            !st.facts.rules_missing.is_empty()
        };
        let rules = self.state()?.account.stream(StreamClass::Rules, None);
        if behind {
            reread.insert(rules);
        }
        if !reread.is_empty() {
            let before = self.state()?.facts.rules_missing.clone();
            self.catch_up(&client, &account, &reread).await?;
            if self.state()?.facts.rules_missing != before {
                let _ = self.inner.events.send(WatchMessage::Rules);
                self.evaluate().await?;
            }
        }
        // Ask for the keys this device still lacks at once, rather than at
        // the next heartbeat, when what it asks for has changed.
        let mut st = self.state()?;
        if st.wanted_keys()? != st.published.wants_keys {
            st.publish_heartbeat()?;
        }
        Ok(())
    }

    /// Wraps the stream keys other clients ask for in their heartbeats
    /// (`Heartbeat::wants_keys`) to them, if this device holds them and the
    /// client's grant lets it read the stream now. Each key goes to each
    /// client once per run of the node. The client fetches it at its next
    /// refresh, which it makes every 30 seconds while it is missing rules.
    pub(crate) async fn answer_key_requests(&self) -> Result<()> {
        let (client, account) = self.require_relay()?;
        let wraps = {
            let mut st = self.state()?;
            if !std::mem::take(&mut st.key_requests) {
                return Ok(());
            }
            let now = st.now();
            let at = st.account.roster.check_time(now);
            let heartbeats = st.store.query_events(
                &EventQuery::new()
                    .kind("core/heartbeat")
                    .stream(st.account.stream(StreamClass::State, None)),
            )?;
            let mut wraps = Vec::new();
            for event in heartbeats {
                let Ok(Some(CoreEvent::Heartbeat(heartbeat))) = CoreEvent::from_body(&event.body)
                else {
                    continue;
                };
                if event.sender == *st.me() || heartbeat.wants_keys.is_empty() {
                    continue;
                }
                let Some(grant) = st
                    .account
                    .roster
                    .grants
                    .grant_at(&event.sender, at)
                    .cloned()
                else {
                    continue;
                };
                let Ok(reader_key) = EncPublicKey::from_b64(&grant.enc_key) else {
                    continue;
                };
                for wanted in heartbeat.wants_keys {
                    let asked = (event.sender.clone(), wanted.stream.clone(), wanted.epoch);
                    if st.keys_answered.contains(&asked)
                        || !grant.allows(&wanted.stream, StreamOp::Read)
                    {
                        continue;
                    }
                    let Some(pair) = st
                        .account
                        .private
                        .get(&(wanted.stream.clone(), wanted.epoch))
                    else {
                        continue;
                    };
                    let wrapped = wrap_stream_key(
                        pair,
                        &wanted.stream,
                        wanted.epoch,
                        &event.sender,
                        &reader_key,
                    )?;
                    wraps.push((asked, wrapped));
                }
            }
            wraps
        };
        for ((reader, stream, epoch), wrapped) in wraps {
            if let Err(error) = client
                .put_wrapped_key(&account, &stream, epoch, &reader, &wrapped)
                .await
            {
                // Leave the flag set so the next refresh or receive retries
                // any wraps that didn't reach the relay.
                if let Ok(mut st) = self.state() {
                    st.key_requests = true;
                }
                return Err(error.into());
            }
            self.state()?.keys_answered.insert((reader, stream, epoch));
        }
        Ok(())
    }

    /// Refreshes the account, then rotates any stream whose key a removed
    /// client could hold ([`Node::rotate_stale_keys`]), answers key requests,
    /// and repairs any stream-key wraps missing for valid keepers.
    async fn refresh_and_rotate(&self) -> Result<()> {
        self.refresh_account().await?;
        self.rotate_stale_keys().await?;
        self.answer_key_requests().await?;
        let _ = self.repair_keeper_keys().await?;
        Ok(())
    }

    /// Catches up if this device is missing another device's `rules`
    /// events, and evaluates if that changed anything.
    async fn catch_up_if_behind(&self, client: &RelayClient, account: &AccountId) -> Result<()> {
        let (missing, lacks_keys) = {
            let st = self.state()?;
            (
                st.facts.rules_missing.clone(),
                !st.published.wants_keys.is_empty(),
            )
        };
        if lacks_keys {
            // Another device may have wrapped a key this device asked for:
            // a refresh fetches it, reads again what was sealed to it, and
            // catches up on the `rules` stream if still behind.
            return self.refresh_account().await;
        }
        if missing.is_empty() {
            return Ok(());
        }
        let rules = self.state()?.account.stream(StreamClass::Rules, None);
        self.catch_up(client, account, &BTreeSet::from([rules]))
            .await?;
        if self.state()?.facts.rules_missing != missing {
            let _ = self.inner.events.send(WatchMessage::Rules);
            self.evaluate().await?;
        }
        Ok(())
    }

    /// Reads `streams` again from the start and takes in what this device
    /// doesn't hold. A device missing another's rules events (decision D)
    /// may be missing them because the relay held them back, or because
    /// their key arrived late; this is how it catches up. A relay that hands
    /// over a backdated copy gains nothing: the sender's rules log covers
    /// `received`, so the device stays behind, and the store refuses a
    /// late event stamped outside the events around it.
    async fn catch_up(
        &self,
        client: &RelayClient,
        account: &AccountId,
        streams: &BTreeSet<StreamId>,
    ) -> Result<()> {
        let streams: Vec<StreamId> = streams.iter().cloned().collect();
        let mut after = 0;
        loop {
            let page = client
                .fetch_events(
                    account,
                    &FetchEventsParams {
                        after,
                        limit: Some(1000),
                        streams: streams.clone(),
                    },
                )
                .await?;
            {
                let mut st = self.state()?;
                for envelope in &page.events {
                    if !st.holds(&envelope.id)? {
                        if let Accept::Dropped(_) = st.accept(envelope, true) {
                            st.dropped += 1;
                        }
                    }
                }
            }
            if !page.more || page.next <= after {
                return Ok(());
            }
            after = page.next;
        }
    }

    /// Measures the relay's clock. See [`Node::take_measurement`] for what
    /// the estimate does with it.
    async fn estimate_clock(&self, client: &RelayClient) -> Result<()> {
        let started = MonotonicInstant::now();
        let relay = client.get_time().await?.now;
        let rtt = i64::try_from(started.elapsed().as_millis()).unwrap_or(0);
        self.take_measurement(relay.plus(rtt / 2), "the relay's clock")
    }

    /// Measures the time from what this device keeps time with: the
    /// account's relay; with no account, the time relay if the person turned
    /// that on, and otherwise the time the system has itself fetched from
    /// the network, where it has one (`Clock::network_time`). `false` if
    /// there was nothing to measure.
    ///
    /// The system's network time is asked of the device, not of a server, so
    /// a device with no account still sends nothing. It is used only with no
    /// account and no time relay: an account's delays run on its relay's
    /// clock, and a time relay is what the person chose.
    async fn measure_time(&self) -> Result<bool> {
        if let Some(client) = self.clock_client()? {
            self.estimate_clock(&client).await?;
            return Ok(true);
        }
        if !self.state()?.account.standalone() {
            return Ok(false);
        }
        let time = self.inner.clock.network_time();
        self.inner
            .network_time_read
            .store(time.is_some(), Ordering::SeqCst);
        match time {
            Some(time) => {
                self.take_measurement(time, "this device's network time")?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Takes a measurement of the time: `time` is what `source` ("the
    /// relay's clock") says it is now. The estimate follows it back, and
    /// forward only as far as the running clock and the time this device
    /// couldn't count allow (see `clock.rs`). A source more than two minutes
    /// behind the estimate, or ahead of it by more than can be followed, is
    /// recorded as a tamper receipt.
    ///
    /// A device with no account that holds no block has nothing to protect,
    /// so it takes the measurement whole, as a new account's first one is.
    fn take_measurement(&self, time: TimeMs, source: &str) -> Result<()> {
        let mut st = self.state()?;
        let standalone = st.account.standalone();
        if standalone && !st.has_unretired_blocks() {
            st.time.trust_next();
        }
        let measured = st.time.measure(self.inner.clock.as_ref(), time);
        let now = st.now();
        *lock(&self.inner.measured_at)? = Some(now);
        if !standalone {
            st.last_heard = Some(now);
        }
        let note = if measured.refused > JUMP_LIMIT_MS {
            Some(format!(
                "{source} is {} s ahead of what this device can count; not followed",
                measured.refused / 1000
            ))
        } else if measured.gap < -JUMP_LIMIT_MS {
            Some(format!(
                "{source} is {} s behind this device's estimate",
                -measured.gap / 1000
            ))
        } else {
            None
        };
        if let Some(note) = note {
            st.record_core(To::Detail, CoreEvent::Receipt(tamper(note)), now, None)?;
        }
        st.save_time()?;
        drop(st);
        if measured.gap.abs() >= TimeMs::SECOND {
            // The estimate moved: evaluate at the new time now, not at the
            // next tick.
            self.inner.wake.notify_one();
        }
        Ok(())
    }

    /// The relay whose clock this device measures: the account's, or with
    /// no account the time relay, if the person turned that on.
    fn clock_client(&self) -> Result<Option<RelayClient>> {
        if let Some((client, _)) = self.relay()? {
            return Ok(Some(client));
        }
        Ok(lock(&self.inner.time_relay)?
            .as_ref()
            .map(|(_, client)| client.clone()))
    }

    /// With no account: measures the time ([`Node::measure_time`]) every
    /// [`TIME_CHECK_EVERY`], and with backoff while the time relay fails or
    /// there is nothing to measure yet (a phone just started has no time
    /// from the network until it has been online), until the account or the
    /// setting changes (`false`) or the node shuts down (`true`).
    async fn keep_time(
        &self,
        shutdown: &mut watch::Receiver<bool>,
        account_changed: &mut watch::Receiver<u64>,
    ) -> bool {
        let mut retry = TIME_RETRY_MIN;
        loop {
            let wait = if self.measure_time().await.unwrap_or(false) {
                retry = TIME_RETRY_MIN;
                TIME_CHECK_EVERY
            } else {
                let wait = retry;
                retry = (retry * 2).min(TIME_RETRY_MAX);
                wait
            };
            tokio::select! {
                _ = wait_shutdown(shutdown) => return true,
                _ = account_changed.changed() => return false,
                _ = runtime::sleep(wait) => {}
            }
        }
    }

    /// Turns keeping time with a relay on (an address) or off (`None`) for a
    /// device with no account, and remembers the choice. Only `GET /v1/time`
    /// is asked, without authentication; nothing about the device is sent.
    /// A device with an account keeps time with its account's relay and
    /// ignores this until it has none.
    pub async fn set_time_relay(&self, relay: Option<String>) -> Result<ClockStatus> {
        let relay = relay.filter(|url| !url.trim().is_empty());
        let client = relay
            .map(|url| time_relay_client(url, Arc::clone(&self.inner.transport)))
            .transpose()?;
        {
            let st = self.state()?;
            let chosen = client.as_ref().map(|(url, _)| url.clone());
            st.store.kv_set_json(TIME_RELAY_KEY, &chosen)?;
        }
        *lock(&self.inner.time_relay)? = client;
        // The sync loop starts over and measures the new relay at once.
        self.inner.account_changed.send_modify(|n| *n += 1);
        self.clock_status()
    }

    /// How the node keeps time, for `status`, and for a host that restates
    /// the node's times by the device's own clock when it shows them.
    pub fn clock_status(&self) -> Result<ClockStatus> {
        let time_relay = lock(&self.inner.time_relay)?
            .as_ref()
            .map(|(url, _)| url.clone());
        let measured_at = *lock(&self.inner.measured_at)?;
        let st = self.state()?;
        let corrected = if st.account.standalone() {
            time_relay.is_some() || self.inner.network_time_read.load(Ordering::SeqCst)
        } else {
            !st.revoked
        };
        Ok(ClockStatus {
            ahead_ms: st.time.wall_ahead(st.clock.as_ref()),
            corrected,
            measured_at,
            time_relay,
        })
    }

    // ---- account setup ----------------------------------------------------

    /// Refuses creating an account on a device that already has an active
    /// account, or whose unretired blocks would be left behind.
    fn check_can_create_account(&self) -> Result<()> {
        let st = self.state()?;
        if !st.account.standalone() && !st.revoked {
            return Err(NodeError::Conflict(
                "this device already has an account".into(),
            ));
        }
        if st.has_unretired_blocks() {
            return Err(NodeError::Conflict(
                "this device has blocks that haven't retired; moving it onto a new \
                 account would leave them behind"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Refuses starting pairing on a device that already has a valid account,
    /// or a standalone device with unretired blocks. A revoked device may
    /// start pairing again with a fresh identity (rejoining the same account
    /// keeps all its rules; joining a different account is refused if it has
    /// unretired blocks).
    fn check_can_start_pairing(&self) -> Result<bool> {
        let st = self.state()?;
        if st.revoked {
            return Ok(true);
        }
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
        Ok(false)
    }

    /// `POST /account`: creates an account on a relay with this device as its
    /// root, and announces a key for `summary`, `rules`, `state` and this
    /// device's `detail` and `ext` streams. Events made standalone stay in the
    /// store but no longer count.
    pub async fn create_account(&self, request: CreateAccount) -> Result<AccountCreated> {
        let _setup = self.inner.setup_lock.lock().await;
        self.check_can_create_account()?;
        let (identity, name) = self.identity_and_name(&request.device_name)?;
        let client = self.relay_client(&request.relay, Arc::new(identity.clone()))?;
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
            // Clear any stale pending outbox entries from a previous revoked
            // identity so the new client never tries to send them.
            if st.revoked {
                loop {
                    let stale = st.store.take_outbox_batch(BATCH)?;
                    if stale.is_empty() {
                        break;
                    }
                    let rejected: Vec<_> = stale
                        .into_iter()
                        .map(|e| RejectedEvent {
                            id: e.id,
                            code: "revoked".into(),
                        })
                        .collect();
                    st.store.mark_outbox_results(&[], &rejected)?;
                }
                st.store.kv_delete(REVOKED_KEY)?;
            }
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
            st.time.use_relay();
            st.published = Published::default();
            st.keys_answered.clear();
            st.keeper_keys_verified.clear();
            st.revoked = false;
            st.relay_error = None;
            st.pruned_at = None;
            st.pruned_since_open = false;
            st.opened_at = st.now();
            st.store.kv_delete(PRUNED_AT_KEY)?;
            st.store.kv_delete(UNREADABLE_KEY)?;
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
        let rejoining = self.check_can_start_pairing()?;
        if matches!(
            *lock(&self.inner.pairing)?,
            Some(PairingState::Waiting { .. })
        ) {
            return Err(NodeError::Conflict("a pairing is already waiting".into()));
        }
        let (existing_identity, name) = self.identity_and_name(&request.device_name)?;
        // A revoked client id is permanently rejected on its old account, so
        // rejoining generates a fresh key pair and replaces the stored
        // identity only once the pairing succeeds.
        let identity = if rejoining {
            Identity::generate()
        } else {
            existing_identity
        };
        let client = self.relay_client(&request.relay, Arc::new(identity.clone()))?;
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
        let stop = self.wait_for(Waiting {
            code: code.clone(),
            stop: watch::channel(false).0,
            client: client.clone(),
            mailbox: secret.id(),
            side: MailboxSide::Response,
            withdrawal: secret.seal_withdrawn_pairing(),
        })?;
        *lock(&self.inner.pairing)? = Some(PairingState::Waiting {
            code: code.clone(),
            expires_at,
        });
        let node = self.clone();
        let relay = request.relay.clone();
        let stopped = stop.clone();
        self.finish_pairing_in_background(code.clone(), stopped, async move {
            node.wait_for_pairing(client, secret, identity, name, relay, stop)
                .await
        });
        Ok(PairingStarted { code, expires_at })
    }

    /// Notes the pairing now waiting and returns what tells its task to stop.
    fn wait_for(&self, waiting: Waiting) -> Result<watch::Receiver<bool>> {
        let stop = waiting.stop.subscribe();
        *lock(&self.inner.waiting)? = Some(waiting);
        Ok(stop)
    }

    /// `POST /pairing/cancel`: stops the pairing or invitation this device is
    /// waiting on, so another can start. It closes the relay's mailbox where
    /// the other device would answer, so that device refuses to go on, and
    /// leaves this device as it was: a pairing that is already joining
    /// finishes first, and then there is nothing to cancel. Refused if the
    /// other device has answered already, since then this device is joining.
    pub async fn cancel_pairing(&self) -> Result<PairingCancelled> {
        let _setup = self.inner.setup_lock.lock().await;
        let Some(waiting) = lock(&self.inner.waiting)?.take() else {
            return Err(NodeError::NotFound("no pairing is waiting".into()));
        };
        let closed = match waiting.side {
            MailboxSide::Response => {
                waiting
                    .client
                    .put_pairing_response(&waiting.mailbox, &waiting.withdrawal)
                    .await
            }
            MailboxSide::Request => {
                waiting
                    .client
                    .put_pairing_request(&waiting.mailbox, &waiting.withdrawal)
                    .await
            }
        };
        let withdrawn = match closed {
            Ok(()) => true,
            Err(error) if error.relay_code() == Some(RelayErrorCode::Conflict) => {
                // The other device answered first; the waiting task will
                // join with that answer.
                let code = waiting.code.clone();
                *lock(&self.inner.waiting)? = Some(waiting);
                return Err(NodeError::Conflict(format!(
                    "the other device already answered pairing {code}; this device is joining"
                )));
            }
            // An unreachable relay (perhaps the wrong one) can't be told, but
            // this device stops all the same: it never takes up an answer.
            Err(_) => false,
        };
        let _ = waiting.stop.send(true);
        *lock(&self.inner.pairing)? = None;
        Ok(PairingCancelled {
            code: waiting.code,
            withdrawn,
        })
    }

    /// Runs the waiting half of a pairing, then records how it went for
    /// [`Node::pairing_state`].
    fn finish_pairing_in_background(
        &self,
        code: String,
        stop: watch::Receiver<bool>,
        waiting: impl std::future::Future<Output = Result<()>> + Send + 'static,
    ) {
        let node = self.clone();
        runtime::spawn(async move {
            let result = waiting.await;
            // A cancelled pairing leaves no state behind: `cancel_pairing`
            // cleared it, and another pairing may have started since.
            if *stop.borrow() {
                return;
            }
            if let Ok(mut waiting) = lock(&node.inner.waiting) {
                if waiting.as_ref().is_some_and(|w| w.code == code) {
                    *waiting = None;
                }
            }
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
    }

    /// `POST /pairing/join`: on a new person's first device, answers the
    /// invitation a root made (`POST /persons/invite`) and waits for the root
    /// to admit it. The device makes the person's key, signs its own grant
    /// with it, and drops it. See "Adding a person" in `docs/protocol.md`.
    pub async fn join_as_person(&self, request: JoinAsPerson) -> Result<PairingStarted> {
        let _setup = self.inner.setup_lock.lock().await;
        self.check_can_start_pairing()?;
        if matches!(
            *lock(&self.inner.pairing)?,
            Some(PairingState::Waiting { .. })
        ) {
            return Err(NodeError::Conflict("a pairing is already waiting".into()));
        }
        let (_, name) = self.identity_and_name(&request.device_name)?;
        // Every answer gets a key pair of its own, which replaces the stored
        // identity only once the join succeeds. Each admission makes a new
        // person, and no device takes a second grant giving a client another
        // person (`Roster::add_grants`). So if a join failed after the root
        // admitted it, as one refused on the cut-off does, a retry with the
        // same key would join as a person the account doesn't hold it as.
        let identity = Identity::generate();
        let client = self.relay_client(&request.relay, Arc::new(identity.clone()))?;
        let secret = PairingSecret::from_code(&request.code)
            .map_err(|_| NodeError::bad("that is not an invitation code"))?;
        let invite = match client.get_pairing_request(&secret.invite_id()).await {
            Ok(boxed) => secret.open_invite(&boxed.data)?,
            Err(error) if not_found(&error) => {
                return Err(NodeError::NotFound(
                    "no invitation is waiting with that code".into(),
                ))
            }
            Err(error) => return Err(error.into()),
        };
        // A root that withdrew the invitation closed the side it would admit in.
        match client.get_pairing_request(&secret.invite_grant_id()).await {
            Ok(boxed) if secret.is_withdrawn_admission(&boxed.data) => {
                return Err(withdrawn_invitation());
            }
            Ok(_) => {}
            Err(error) if not_found(&error) => {}
            Err(error) => return Err(error.into()),
        }
        let now = client.get_time().await?.now;
        let payload_b64 = {
            let person_key = PersonKey::generate();
            let payload =
                first_device_grant(&identity, &invite.account, &person_key, &invite.issuer, now);
            let payload_b64 = encode_payload(&payload);
            let answer = PersonAnswer {
                name: name.clone(),
                person_sig: person_key.sign_grant(&payload_b64),
                payload: payload_b64.clone(),
            };
            client
                .put_pairing_response(&secret.invite_id(), &secret.seal_answer(&answer))
                .await?;
            payload_b64
            // The person key is dropped, and zeroized, here.
        };
        let code = secret.code().to_string();
        let lifetime = i64::try_from(PAIRING_LIFETIME.as_millis()).unwrap_or(i64::MAX);
        let expires_at = self.state()?.now().plus(lifetime);
        let stop = self.wait_for(Waiting {
            code: code.clone(),
            stop: watch::channel(false).0,
            client: client.clone(),
            mailbox: secret.invite_grant_id(),
            side: MailboxSide::Request,
            withdrawal: secret.seal_withdrawn_admission(),
        })?;
        *lock(&self.inner.pairing)? = Some(PairingState::Waiting {
            code: code.clone(),
            expires_at,
        });
        let node = self.clone();
        let relay = request.relay.clone();
        let stopped = stop.clone();
        self.finish_pairing_in_background(code.clone(), stopped, async move {
            node.wait_for_admission(
                client,
                secret,
                invite,
                payload_b64,
                identity,
                name,
                relay,
                stop,
            )
            .await
        });
        Ok(PairingStarted { code, expires_at })
    }

    #[allow(clippy::too_many_arguments)]
    async fn wait_for_admission(
        &self,
        client: RelayClient,
        secret: PairingSecret,
        invite: PersonInvite,
        payload_b64: String,
        identity: Identity,
        name: String,
        relay: String,
        mut stop: watch::Receiver<bool>,
    ) -> Result<()> {
        let deadline = MonotonicInstant::now()
            .checked_add(PAIRING_LIFETIME)
            .unwrap_or_else(MonotonicInstant::now);
        let mut shutdown = self.inner.shutdown.subscribe();
        let admitted = loop {
            match client.get_pairing_request(&secret.invite_grant_id()).await {
                Ok(boxed) if secret.is_withdrawn_admission(&boxed.data) => {
                    return Err(withdrawn_invitation())
                }
                Ok(boxed) => break secret.open_admitted(&boxed.data)?,
                Err(error) if not_found(&error) || error.is_retryable() => {}
                Err(error) => return Err(error.into()),
            }
            if MonotonicInstant::now() >= deadline {
                return Err(NodeError::Conflict(
                    "the root didn't admit this device in time".into(),
                ));
            }
            tokio::select! {
                _ = wait_shutdown(&mut shutdown) => return Err(NodeError::Internal("shutting down".into())),
                _ = stop.wait_for(|stop| *stop) => return Err(cancelled()),
                _ = runtime::sleep(PAIRING_POLL) => {}
            }
        };
        // The grant must be the payload this device built and its person
        // signed; `join` then checks that the relay lists it as valid.
        let signed = Signed::<GrantPayload>::parse(&admitted.grant, &invite.account)?;
        if signed.payload_b64() != payload_b64 || !signed.person_signed() {
            return Err(NodeError::Conflict(
                "the root answered with a grant this device didn't ask for".into(),
            ));
        }
        let response = PairingResponse {
            relay: invite.relay,
            account: invite.account,
            person: signed.payload.person.clone(),
            grant: admitted.grant,
            roots: invite.roots,
            account_secret: invite.account_secret,
            ext_stream: None,
            first_v2: admitted.first_v2,
        };
        let _setup = self.inner.setup_lock.lock().await;
        if *stop.borrow() {
            return Err(cancelled());
        }
        self.join(client, response, identity, name, relay).await
    }

    /// `POST /persons/invite`: on a root, invites a new person to the
    /// account. Puts the invitation in the relay's mailbox and returns the
    /// code to give them; they enter it with `POST /pairing/join`, and this
    /// device then admits them with `POST /persons/admit`.
    pub async fn invite_person(&self) -> Result<PairingStarted> {
        let (client, account) = self.require_relay()?;
        let (invite, now) = {
            let st = self.state()?;
            if !st.account.is_root() {
                return Err(NodeError::Forbidden(
                    "only a root device can add a person".into(),
                ));
            }
            let invite = PersonInvite {
                relay: st.account.settings.relay.clone().unwrap_or_default(),
                account,
                roots: st.account.roots.clone(),
                account_secret: st.account.roster.secret.to_b64().to_string(),
                issuer: st.me().clone(),
            };
            (invite, st.now())
        };
        let secret = PairingSecret::generate();
        client
            .put_pairing_request(&secret.invite_id(), &secret.seal_invite(&invite))
            .await?;
        let lifetime = i64::try_from(PAIRING_LIFETIME.as_millis()).unwrap_or(i64::MAX);
        Ok(PairingStarted {
            code: secret.code().to_string(),
            expires_at: now.plus(lifetime),
        })
    }

    /// On the root that made an invitation, withdraws it: writes the side it
    /// would admit in with a withdrawal, so a device that answers, or has
    /// answered, is never admitted and stops waiting. `withdrawn` is false
    /// when the relay couldn't be reached; the root admits nobody all the
    /// same unless asked to. `Conflict` if the person has been admitted.
    pub async fn withdraw_invitation(&self, code: &str) -> Result<PairingCancelled> {
        let (client, _) = self.require_relay()?;
        let secret = PairingSecret::from_code(code)
            .map_err(|_| NodeError::bad("that is not an invitation code"))?;
        let withdrawn = match client
            .put_pairing_request(
                &secret.invite_grant_id(),
                &secret.seal_withdrawn_admission(),
            )
            .await
        {
            Ok(()) => true,
            Err(error) if error.relay_code() == Some(RelayErrorCode::Conflict) => {
                // Written already: by the new device cancelling, which is as
                // good, or by this root admitting them.
                let boxed = client
                    .get_pairing_request(&secret.invite_grant_id())
                    .await?;
                if !secret.is_withdrawn_admission(&boxed.data) {
                    return Err(NodeError::Conflict(
                        "that person has already been admitted".into(),
                    ));
                }
                true
            }
            Err(_) => false,
        };
        Ok(PairingCancelled {
            code: secret.code().to_string(),
            withdrawn,
        })
    }

    /// `POST /persons/admit`: on the root that made the invitation, admits
    /// the device that answered it as the first device of a new person:
    /// checks that it asked for exactly that and that its person signed it,
    /// adds this device's signature, registers the grant, wraps the stream
    /// keys to the device and answers in the grant mailbox.
    pub async fn admit_person(&self, request: AdmitPerson) -> Result<PairingAccepted> {
        let (client, account) = self.require_relay()?;
        let secret = PairingSecret::from_code(&request.code)
            .map_err(|_| NodeError::bad("that is not an invitation code"))?;
        let answer = match client.get_pairing_response(&secret.invite_id()).await {
            Ok(boxed) => secret.open_answer(&boxed.data)?,
            Err(error) if not_found(&error) => {
                return Err(NodeError::NotFound(
                    "nobody has answered that invitation yet".into(),
                ))
            }
            Err(error) => return Err(error.into()),
        };
        // A new device that cancelled closed the side this root answers in.
        match client.get_pairing_request(&secret.invite_grant_id()).await {
            Ok(boxed) => return Err(answered(secret.is_withdrawn_admission(&boxed.data))),
            Err(error) if not_found(&error) => {}
            Err(error) => return Err(error.into()),
        }
        let (grant, new_client, client_wraps, summary) = {
            let st = self.state()?;
            if !st.account.is_root() {
                return Err(NodeError::Forbidden(
                    "only a root device can add a person".into(),
                ));
            }
            // Checks the account, the issuer, the client and person ids
            // against their keys, and the person's signature.
            let signed = countersign_grant(
                &st.account.identity,
                &account,
                &answer.payload,
                &answer.person_sig,
            )?;
            let payload = &signed.payload;
            if payload.v != GRANT_VERSION
                || !payload.has_every_right()
                || !payload.issue
                || payload.expires_at.is_some()
                || payload.person_key.is_none()
                || payload.person == st.account.person
            {
                return Err(NodeError::bad(
                    "the answer doesn't ask for a new person's first device",
                ));
            }
            let new_client = payload.client.clone();
            let enc_key = EncPublicKey::from_b64(&payload.enc_key)?;
            let now = st.now();
            let client_wraps: Vec<_> = st
                .account
                .wrap_allowed_to(&new_client, &enc_key, payload)?
                .into_iter()
                .filter(|(stream, _, _)| st.facts.streams.contains_key(stream))
                .collect();
            let summary = st.account.grant_summary(payload, now);
            (signed.to_wire(), new_client, client_wraps, summary)
        };
        client.register_grant(&account, &grant).await?;
        let wraps: Vec<_> = client_wraps
            .into_iter()
            .map(|(stream, epoch, wrapped)| (stream, epoch, new_client.clone(), wrapped))
            .collect();
        put_wrapped_keys(&client, &account, wraps).await?;
        let first_v2 = self.cut_off_to_hand_over().await?;
        if let Err(error) = client
            .put_pairing_request(
                &secret.invite_grant_id(),
                &secret.seal_admitted(&PersonAdmitted { grant, first_v2 }),
            )
            .await
        {
            if error.relay_code() == Some(RelayErrorCode::Conflict) {
                return Err(self.take_back(new_client).await);
            }
            return Err(error.into());
        }
        self.refresh_account().await?;
        Ok(PairingAccepted {
            device: new_client,
            name: answer.name,
            kind: Some(ClientKind::Device),
            grant: Some(summary),
        })
    }

    /// The cut-off for version 1 grants to hand a client this device has just
    /// registered a grant for, in the pairing answer (`docs/protocol.md`,
    /// "Pairing mailbox"): this device's own pinned one. A device with none
    /// is in an account none of whose version 2 grants it has seen, so the
    /// grant it just registered may be the account's first: it lists the
    /// grants again, which pins the cut-off here as on any listing, and hands
    /// over that. `None` if the relay doesn't list one even then; the new
    /// client then learns it from its own listing, as before.
    async fn cut_off_to_hand_over(&self) -> Result<Option<TimeMs>> {
        let pinned = self.state()?.account.roster.grants.first_v2();
        if pinned.is_some() {
            return Ok(pinned);
        }
        self.refresh_account().await?;
        Ok(self.state()?.account.roster.grants.first_v2())
    }

    /// Revokes a client this device has just registered a grant for, when
    /// the new device cancelled between the check and the answer: nobody
    /// will use that grant. Returns the error to report.
    async fn take_back(&self, client: ClientId) -> NodeError {
        let revoked = match self.refresh_account().await {
            Ok(()) => self.revoke_device(client.clone(), None).await.map(|_| ()),
            Err(error) => Err(error),
        };
        match revoked {
            Ok(()) => NodeError::Conflict(
                "the new device cancelled the pairing; its grant was revoked again".into(),
            ),
            Err(error) => NodeError::Conflict(format!(
                "the new device cancelled the pairing, and revoking the grant made for it \
                 ({client}) failed: {error}; revoke it from the device list"
            )),
        }
    }

    async fn wait_for_pairing(
        &self,
        client: RelayClient,
        secret: PairingSecret,
        identity: Identity,
        name: String,
        relay: String,
        mut stop: watch::Receiver<bool>,
    ) -> Result<()> {
        let deadline = MonotonicInstant::now()
            .checked_add(PAIRING_LIFETIME)
            .unwrap_or_else(MonotonicInstant::now);
        let mut shutdown = self.inner.shutdown.subscribe();
        let response = loop {
            let wait = match client.get_pairing_response(&secret.id()).await {
                Ok(boxed) => break secret.open_response(&boxed.data)?,
                Err(error) if not_found(&error) || error.is_retryable() => error
                    .retry_after()
                    .map_or(PAIRING_POLL, |ra| PAIRING_POLL.max(ra)),
                Err(error) => return Err(error.into()),
            };
            let now = MonotonicInstant::now();
            if now >= deadline {
                return Err(NodeError::Conflict(
                    "no device answered the pairing in time".into(),
                ));
            }
            let sleep_for = wait.min(deadline.saturating_duration_since(now));
            tokio::select! {
                _ = wait_shutdown(&mut shutdown) => return Err(NodeError::Internal("shutting down".into())),
                _ = stop.wait_for(|stop| *stop) => return Err(cancelled()),
                _ = runtime::sleep(sleep_for) => {}
            }
        };
        let _setup = self.inner.setup_lock.lock().await;
        if *stop.borrow() {
            return Err(cancelled());
        }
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
        self.join_inner(client, response, identity, name, relay, None)
            .await
    }

    async fn join_inner(
        &self,
        client: RelayClient,
        response: PairingResponse,
        identity: Identity,
        name: String,
        relay: String,
        pinned_keeper: Option<ClientId>,
    ) -> Result<()> {
        {
            let st = self.state()?;
            if st.revoked && st.has_unretired_blocks() && response.account != st.account.id {
                return Err(NodeError::Conflict(
                    "this device has unretired blocks; rejoin the same account or wait for them to retire"
                        .into(),
                ));
            }
        }
        let mut account = Account::joined(identity, &response, name, relay)?;
        if let Some(keeper) = pinned_keeper {
            account.roster.pin_keeper(keeper);
        }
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
        if response.first_v2.is_some() {
            account.refuse_contradicted_cut_off()?;
        }
        account.add_revocations(&revocations)?;
        let now = client.get_time().await?.now;
        if account
            .roster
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
        let fetched: Vec<(StoredStreamKey, Option<String>)> = stream::iter(records.clone())
            .map(|record| {
                let client = client.clone();
                let account_id = account.id.clone();
                let me = me.clone();
                async move {
                    match client
                        .get_wrapped_key(&account_id, &record.stream, record.epoch, &me)
                        .await
                    {
                        Ok(wrapped) => Ok((record, Some(wrapped.wrapped))),
                        Err(error) if not_found(&error) => Ok((record, None)),
                        Err(error) => Err(NodeError::from(error)),
                    }
                }
            })
            .buffer_unordered(KEY_CONCURRENCY)
            .try_collect()
            .await?;
        for (record, wrapped) in fetched {
            if let Some(wrapped) = wrapped {
                // A key this device can't use doesn't stop it joining:
                // it asks again at every refresh, drops what was sealed
                // to the key until then (blocking everything if that
                // includes a device's rules), and notes which device's
                // events it couldn't read, which `GET /releases` shows.
                let _ = account.unwrap_key(&record, &wrapped);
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
            let wraps: Vec<_> = account
                .readers(&stream, now)
                .into_iter()
                .map(|(reader, reader_key)| {
                    let wrapped = wrap_stream_key(&key.pair, &stream, epoch, &reader, &reader_key)?;
                    Ok((stream.clone(), epoch, reader, wrapped))
                })
                .collect::<Result<_>>()?;
            put_wrapped_keys(&client, &account.id, wraps).await?;
            keys.push(key);
        }
        {
            let st = self.state()?;
            st.store.put_stream_keys(&records)?;
            st.store.put_grants_and_revocations(&[], &revocations)?;
        }
        self.switch_account(account, &keys, &grants, client).await
    }

    /// Whether this device is one of the account's roots, which alone may
    /// invite a person. A standalone device is the root of its own account.
    pub fn is_root(&self) -> Result<bool> {
        Ok(self.state()?.account.is_root())
    }

    /// Whether the relay would take this device's revocation of `client`:
    /// only a root may revoke a root (`docs/protocol.md`, "Grants"). So a
    /// screen offers removing a device, or giving up its missing rules, only
    /// where that can work.
    pub fn may_revoke(&self, client: &ClientId) -> Result<bool> {
        let st = self.state()?;
        Ok(st.account.is_root() || !st.account.roster.grants.is_root_client(client))
    }

    /// `GET /pairing`: how the pairing this device started is going.
    pub async fn pairing_state(&self) -> Result<PairingState> {
        lock(&self.inner.pairing)?
            .clone()
            .ok_or_else(|| NodeError::NotFound("this device hasn't started a pairing".into()))
    }

    /// `POST /pairing/inspect`: reads a waiting pairing request without
    /// admitting it, so a caller or CLI can show the client's claimed kind
    /// and name before accepting.
    pub async fn inspect_pairing(&self, request: InspectPairing) -> Result<PairingPreview> {
        let (client, _) = self.require_relay()?;
        let secret = PairingSecret::from_code(&request.code)
            .map_err(|_| NodeError::bad("that is not a pairing code"))?;
        let boxed = match client.get_pairing_request(&secret.id()).await {
            Ok(boxed) => boxed,
            Err(error) if not_found(&error) => {
                return Err(NodeError::NotFound(
                    "no client is waiting with that code".into(),
                ))
            }
            Err(error) => return Err(error.into()),
        };
        let pairing = secret.open_request(&boxed.data)?;
        let sign_key = SignPublicKey::from_b64(&pairing.sign_key)?;
        Ok(PairingPreview {
            client: sign_key.client_id(),
            name: pairing.name,
            kind: pairing.kind,
        })
    }

    /// `POST /pairing/accept`: on an existing device, admits the device, app
    /// or agent showing `code`: issues and registers its grant, creates and
    /// announces an `ext` stream key for non-device clients, wraps only the
    /// stream keys its grant allows it to read, and answers the mailbox.
    pub async fn accept_pairing(&self, request: AcceptPairing) -> Result<PairingAccepted> {
        let (client, account) = self.require_relay()?;
        let secret = PairingSecret::from_code(&request.code)
            .map_err(|_| NodeError::bad("that is not a pairing code"))?;
        let boxed = match client.get_pairing_request(&secret.id()).await {
            Ok(boxed) => boxed,
            Err(error) if not_found(&error) => {
                return Err(NodeError::NotFound(
                    "no client is waiting with that code".into(),
                ))
            }
            Err(error) => return Err(error.into()),
        };
        let pairing = secret.open_request(&boxed.data)?;
        // A new device that cancelled closed the side this device answers in.
        match client.get_pairing_response(&secret.id()).await {
            Ok(boxed) => return Err(answered(secret.is_withdrawn_pairing(&boxed.data))),
            Err(error) if not_found(&error) => {}
            Err(error) => return Err(error.into()),
        }
        let kind = request.kind.unwrap_or(ClientKind::Device);
        if kind != pairing.kind {
            return Err(NodeError::bad(format!(
                "pairing request is for {} {:?}, not {}",
                kind_label(pairing.kind),
                pairing.name,
                kind_label(kind),
            )));
        }
        if kind == ClientKind::Device && request.grant.is_some() {
            return Err(NodeError::bad(
                "device grants always have full access; omit grant for devices",
            ));
        }
        let sign_key = SignPublicKey::from_b64(&pairing.sign_key)?;
        let enc_key = EncPublicKey::from_b64(&pairing.enc_key)?;
        let new_client = sign_key.client_id();

        let (grant, new_ext_key, extra_wraps, client_wraps, response, summary) = {
            let st = self.state()?;
            let now = st.now();
            let (streams, rules, issue, expires_at, new_ext_key, extra_wraps) = match kind {
                ClientKind::Device => (
                    device_streams(),
                    Some(device_rule_caps()),
                    true,
                    None,
                    None,
                    Vec::new(),
                ),
                ClientKind::App | ClientKind::Agent => {
                    let spec = request.grant.unwrap_or_default();
                    if let Some(exp) = spec.expires_at {
                        if exp <= now {
                            return Err(NodeError::bad("grant expiry must be in the future"));
                        }
                    }
                    // Derived from the client, so that once it is revoked
                    // the relay can tell the stream a device may clear.
                    let ext_stream = ext_stream_for(&account, &new_client);
                    let streams = st.account.build_limited_streams(&spec, &ext_stream, now)?;
                    let ext_key = st.account.make_key(ext_stream.clone(), 1, now);
                    // Wrap the new ext stream key to every valid device (and any
                    // existing reader with `*` read), plus the new client so it
                    // can read its own `ext` stream across restarts.
                    let mut extra = Vec::new();
                    for (reader, reader_key) in st.account.readers(&ext_stream, now) {
                        let wrapped = wrap_stream_key(
                            &ext_key.pair,
                            &ext_stream,
                            ext_key.epoch,
                            &reader,
                            &reader_key,
                        )?;
                        extra.push((ext_stream.clone(), ext_key.epoch, reader, wrapped));
                    }
                    let wrapped = wrap_stream_key(
                        &ext_key.pair,
                        &ext_stream,
                        ext_key.epoch,
                        &new_client,
                        &enc_key,
                    )?;
                    extra.push((
                        ext_stream.clone(),
                        ext_key.epoch,
                        new_client.clone(),
                        wrapped,
                    ));
                    (
                        streams,
                        spec.rules,
                        false,
                        spec.expires_at,
                        Some(ext_key),
                        extra,
                    )
                }
            };
            // A client of this device's own person, under the same person
            // key: the grant needs no person signature. Its name goes in
            // the directory, not the grant.
            let payload = GrantPayload {
                v: GRANT_VERSION,
                account: account.clone(),
                client: new_client.clone(),
                sign_key: pairing.sign_key.clone(),
                enc_key: pairing.enc_key.clone(),
                kind,
                person: st.account.person.clone(),
                person_key: st.account.person_key()?,
                streams,
                rules,
                issue,
                issued_at: now,
                expires_at,
                issuer: st.me().clone(),
            };
            let grant = sign_payload(&st.account.identity, &payload);
            let client_wraps: Vec<_> = st
                .account
                .wrap_allowed_to(&new_client, &enc_key, &payload)?
                .into_iter()
                .filter(|(stream, _, _)| st.facts.streams.contains_key(stream))
                .collect();
            let summary = st.account.grant_summary(&payload, now);
            let response = PairingResponse {
                relay: st.account.settings.relay.clone().unwrap_or_default(),
                account: account.clone(),
                person: st.account.person.clone(),
                grant: grant.clone(),
                roots: st.account.roots.clone(),
                account_secret: st.account.roster.secret.to_b64().to_string(),
                ext_stream: new_ext_key.as_ref().map(|key| key.stream.clone()),
                // Set once the grant is registered: see below.
                first_v2: None,
            };
            (
                grant,
                new_ext_key,
                extra_wraps,
                client_wraps,
                response,
                summary,
            )
        };
        client.register_grant(&account, &grant).await?;
        if let Some(ext_key) = new_ext_key {
            client
                .put_stream_key(&account, &ext_key.stream, ext_key.epoch, &ext_key.record)
                .await?;
            let mut st = self.state()?;
            Account::save_key(&st.store, &ext_key)?;
            st.account.keep_key(&ext_key);
        }
        let mut wraps = extra_wraps;
        for (stream, epoch, wrapped) in client_wraps {
            wraps.push((stream, epoch, new_client.clone(), wrapped));
        }
        put_wrapped_keys(&client, &account, wraps).await?;
        let response = PairingResponse {
            first_v2: self.cut_off_to_hand_over().await?,
            ..response
        };
        if let Err(error) = client
            .put_pairing_response(&secret.id(), &secret.seal_response(&response))
            .await
        {
            if error.relay_code() == Some(RelayErrorCode::Conflict) {
                return Err(self.take_back(new_client).await);
            }
            return Err(error.into());
        }
        self.refresh_account().await?;
        if kind != ClientKind::Device {
            {
                let mut st = self.state()?;
                st.account
                    .roster
                    .names
                    .insert(new_client.clone(), pairing.name.clone());
                st.publish_directory()?;
            }
            self.send_now().await;
        }
        Ok(PairingAccepted {
            device: new_client,
            name: pairing.name,
            kind: Some(kind),
            grant: Some(summary),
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
        self.rotate_keys_for(&device).await?;
        self.state()?.publish_heartbeat()?;
        self.evaluate().await?;
        // What a revoked app or agent stored in its own stream stops counting
        // against the share of apps and agents. A failure here is tried
        // again after the next daily prune; the revocation stands either way.
        let _ = self.clear_revoked_streams().await;
        Ok(DeviceRevoked { device, revoked_at })
    }

    /// Announces a new epoch for every active stream the revoked `client`
    /// could read (plus any stream left stale by an earlier unfinished
    /// rotation) and wraps it to every client that may still read the stream.
    /// Dead per-client streams whose sole owner is already revoked are skipped.
    async fn rotate_keys_for(&self, client: &ClientId) -> Result<()> {
        let streams: Vec<StreamId> = {
            let st = self.state()?;
            let mut set: BTreeSet<StreamId> = st.stale_streams()?.into_iter().collect();
            let now = st.now();
            let revoked_grant = st.account.clients(now).remove(client).map(|(g, _)| g);
            for stream in st.account.public.keys() {
                if st.is_revoked_clients_stream(stream) {
                    continue;
                }
                if revoked_grant
                    .as_ref()
                    .is_none_or(|g| g.allows(stream, StreamOp::Read))
                {
                    set.insert(stream.clone());
                }
            }
            set.into_iter().collect()
        };
        if streams.is_empty() {
            return Ok(());
        }
        self.rotate(&streams).await
    }

    /// Rotates every stream whose key a removed reader could hold: the
    /// epoch this device seals to was announced no later than the
    /// revocation of a client that could read the stream. The device that
    /// revokes rotates at once (`revoke_device`); this catches what that
    /// missed, because it was cut off half way or ran an older build, so
    /// that no device keeps sealing to a key a removed device has. Only a
    /// device that may issue can announce a key.
    async fn rotate_stale_keys(&self) -> Result<()> {
        let stale = self.state()?.stale_streams()?;
        if stale.is_empty() {
            return Ok(());
        }
        self.rotate(&stale).await
    }

    /// Announces a new epoch for each of `streams` above every epoch listed
    /// for it, and wraps it to every client that may still read the stream,
    /// using bounded concurrency ([`KEY_CONCURRENCY`]) so large accounts don't
    /// serialize hundreds of round-trips. If another device announced that
    /// epoch first, its key is left to [`Node::rotate_stale_keys`] to judge at
    /// the next refresh.
    async fn rotate(&self, streams: &[StreamId]) -> Result<()> {
        let (client, account) = self.require_relay()?;
        let plan: Vec<_> = {
            let st = self.state()?;
            let at = st.key_time();
            let listed = st.store.list_stream_keys(None)?;
            streams
                .iter()
                .map(|stream| {
                    let newest = listed
                        .iter()
                        .filter(|k| &k.stream == stream)
                        .map(|k| k.epoch)
                        .chain(st.account.public.get(stream).map(|(e, _)| *e))
                        .max()
                        .unwrap_or(0);
                    (
                        st.account.make_key(stream.clone(), newest + 1, at),
                        st.account.readers(stream, at),
                    )
                })
                .collect()
        };
        let permits = Arc::new(tokio::sync::Semaphore::new(KEY_CONCURRENCY));
        stream::iter(plan)
            .map(|(key, readers)| {
                let client = client.clone();
                let account = account.clone();
                let permits = Arc::clone(&permits);
                async move {
                    let announced = {
                        let _permit = permits
                            .acquire()
                            .await
                            .map_err(|_| NodeError::Internal("key semaphore closed".into()))?;
                        client
                            .put_stream_key(&account, &key.stream, key.epoch, &key.record)
                            .await
                    };
                    match announced {
                        Ok(()) => {}
                        // Another device announced this epoch first.
                        Err(error) if error.relay_code() == Some(RelayErrorCode::Conflict) => {
                            return Ok(());
                        }
                        Err(error) => return Err(NodeError::from(error)),
                    }
                    let wraps: Vec<(ClientId, String)> = readers
                        .into_iter()
                        .map(|(reader, reader_key)| {
                            let wrapped = wrap_stream_key(
                                &key.pair,
                                &key.stream,
                                key.epoch,
                                &reader,
                                &reader_key,
                            )?;
                            Ok((reader, wrapped))
                        })
                        .collect::<Result<_>>()?;
                    stream::iter(wraps)
                        .map(|(reader, wrapped)| {
                            let client = client.clone();
                            let account = account.clone();
                            let stream_id = key.stream.clone();
                            let epoch = key.epoch;
                            let permits = Arc::clone(&permits);
                            async move {
                                let _permit = permits.acquire().await.map_err(|_| {
                                    NodeError::Internal("key semaphore closed".into())
                                })?;
                                client
                                    .put_wrapped_key(&account, &stream_id, epoch, &reader, &wrapped)
                                    .await
                                    .map_err(NodeError::from)
                            }
                        })
                        .buffer_unordered(KEY_CONCURRENCY)
                        .try_collect::<Vec<()>>()
                        .await?;
                    let mut st = self.state()?;
                    Account::save_key(&st.store, &key)?;
                    st.account.keep_key(&key);
                    Ok(())
                }
            })
            .buffer_unordered(KEY_CONCURRENCY)
            .try_collect::<Vec<()>>()
            .await?;
        self.refresh_account().await
    }

    // ---- reading ----------------------------------------------------------

    /// `GET /status`.
    pub async fn status(&self) -> Result<Status> {
        let clock = self.clock_status()?;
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
            clock_offset_ms: now.since(st.clock.now()),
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
                    revoked: st.revoked,
                }),
            outbox: st.store.pending_outbox_count()? as u64,
            rejected: st.store.list_rejected_outbox()?.len() as u64,
            dropped: st.dropped,
            relay_error: st.relay_error.clone(),
            clock,
        })
    }

    /// `GET /devices`: every client of the account.
    pub async fn devices(&self) -> Result<Devices> {
        let st = self.state()?;
        let history = StoreHistory(&st.store);
        Ok(st.reader(&history).devices(st.now())?)
    }

    /// `GET /usage/summary`: seconds of use grouped by category, service, app
    /// or device, across every device this one has data for.
    pub async fn usage_summary(&self, query: UsageSummaryQuery) -> Result<UsageSummary> {
        let st = self.state()?;
        let history = StoreHistory(&st.store);
        Ok(st.reader(&history).usage_summary(query, st.now())?)
    }

    /// `GET /usage/detail`: the stretches of use, oldest first: pieces of
    /// foreground intervals that counted, with why.
    /// With a limit, the latest ones are kept.
    pub async fn usage_detail(&self, query: UsageDetailQuery) -> Result<UsageDetail> {
        let st = self.state()?;
        let history = StoreHistory(&st.store);
        Ok(st.reader(&history).usage_detail(query)?)
    }

    /// `GET /events`: stored events, decoded.
    pub async fn query_events(&self, query: EventsQuery) -> Result<Events> {
        let st = self.state()?;
        let history = StoreHistory(&st.store);
        Ok(st.reader(&history).events(query)?)
    }

    /// `GET /watch`: every stored event as it arrives, plus decision and rule
    /// change notices.
    pub fn watch(&self) -> broadcast::Receiver<WatchMessage> {
        self.inner.events.subscribe()
    }

    /// `GET /rules/{id}/explain`: what the rule's aggregates over its target
    /// count now, piece by piece, as the engine counts them.
    pub async fn explain_rule(&self, rule: RuleId) -> Result<RuleExplanation> {
        let st = self.state()?;
        let now = st.engine_now();
        let history = StoreHistory(&st.store);
        st.reader(&history)
            .explain_rule(&st.engine, &now, rule.clone())?
            .ok_or_else(|| NodeError::NotFound(format!("no rule {rule}")))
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
            audible: false,
            video: false,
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
        let mut guard = self.state()?;
        rules_of(&mut guard)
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

    /// `POST /rules/{id}/accept`: accepts a rule about this device's person
    /// that someone else owns, so that it counts (`docs/protocol.md`,
    /// "Accepting a rule about you"). The acceptance goes to the `rules`
    /// stream and names the rule's event. A block applies here at once; an
    /// allow once the relay has stamped the acceptance.
    pub async fn accept_rule(&self, rule: RuleId) -> Result<RuleAccepted> {
        let accepted = {
            let mut st = self.state()?;
            let now = st.engine_now();
            let person = st.account.person.clone();
            let state = st
                .engine
                .rules(&st.facts, &now)
                .into_iter()
                .find(|r| r.rule.id == rule && r.awaiting_acceptance && r.rule.subject == person)
                .ok_or_else(|| {
                    NodeError::NotFound(format!("no rule {rule} is waiting for you to accept it"))
                })?;
            // An acceptance counts only if this device could have added the
            // rule itself; say so rather than send one that counts for nothing.
            let rights = st
                .facts
                .clients
                .get(st.account.me())
                .and_then(|me| me.rules_at(None));
            let may = rights.is_some_and(|rights| match state.rule.kind {
                RuleKind::Allow => rights.add_allow,
                RuleKind::Block => rights.add_block.as_ref().is_some_and(|cap| {
                    let terms = &state.rule.retire;
                    cap.max_retire_ms.is_none_or(|max| {
                        !state.unreadable
                            && terms.delay_ms <= max
                            && terms.not_before.is_none()
                            && terms.approver.is_none()
                    })
                }),
            });
            if !may {
                return Err(NodeError::Forbidden(
                    "this device's grant doesn't let it add this rule, so it can't accept it"
                        .into(),
                ));
            }
            let event = st.record_core(
                To::Rules,
                CoreEvent::Attestation(Attestation::accept(&state.event)),
                now.time,
                None,
            )?;
            RuleAccepted {
                event: event.id,
                rule_event: state.event,
            }
        };
        self.evaluate().await?;
        self.send_now().await;
        Ok(accepted)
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

    /// `GET /releases`: the devices this device is missing `rules` events
    /// from, and every release of a revoked device's missing rules.
    pub async fn releases(&self) -> Result<Releases> {
        let st = self.state()?;
        let now = st.engine_now();
        let pruned = st.misused_prune_clients();
        let unreadable = st.unreadable_rules_senders();
        let history = StoreHistory(&st.store);
        let reader = Reader {
            history: &history,
            roster: &st.account.roster,
            facts: &st.facts,
            labeler: &st.labeler,
            zone: &st.zone,
            name: &st.account.settings.device_name,
            open: st.open_events(),
        };
        Ok(reader.releases(&st.engine, &now, &pruned, &unreadable)?)
    }

    /// `POST /devices/{id}/release`: gives up the `rules` events of another
    /// device of the account that this account's devices don't hold
    /// (`docs/protocol.md`, "Giving up a revoked device's missing rules").
    /// Revokes the device first if it isn't revoked yet, then records a
    /// `core/release` naming every one of its counted events this device
    /// holds. It takes effect a week after the relay receives it, on the
    /// devices it covers that hold those events.
    pub async fn release_device(&self, device: ClientId) -> Result<ReleaseStarted> {
        let revoked_at = {
            let st = self.state()?;
            if &device == st.me() {
                return Err(NodeError::bad(
                    "a device can't give up its own rules: do it from another device",
                ));
            }
            match st.account.clients(st.now()).get(&device) {
                None => {
                    return Err(NodeError::NotFound(format!(
                        "no client {device} on this account"
                    )))
                }
                Some((grant, _)) if grant.kind != ClientKind::Device => {
                    return Err(NodeError::bad(
                        "only a device's missing rules can be given up; an app or agent sends no rules log",
                    ))
                }
                Some(_) => {}
            }
            st.account.roster.grants.revoked_at(&device)
        };
        let revoked_at = match revoked_at {
            Some(at) => {
                if self.state()?.revoked {
                    return Err(NodeError::Forbidden(REVOKED_MESSAGE.into()));
                }
                at
            }
            None => self.revoke_device(device.clone(), None).await?.revoked_at,
        };
        let event = {
            let mut st = self.state()?;
            let held = st.rules_sent_by(&device)?;
            let now = st.now();
            st.record_core(
                To::Rules,
                CoreEvent::Release(Release {
                    client: device.clone(),
                    rules: rules_log(&held),
                }),
                now,
                None,
            )?
        };
        // The week counts from the relay's `received` time: send it now.
        self.send_now().await;
        self.evaluate().await?;
        let at = {
            let st = self.state()?;
            st.store
                .get_event(&event.id)?
                .and_then(|e| e.received)
                .map(|received| received.plus(st.facts.release_delay_ms))
        };
        Ok(ReleaseStarted {
            event: event.id,
            device,
            revoked_at,
            at,
        })
    }

    /// `POST /releases/{event}/cancel`: cancels a release that hasn't taken
    /// effect. Whether the cancellation counts, and on which devices, is
    /// for each device to judge: the release's signer's person can cancel
    /// it everywhere, the released device's person and a root everywhere but
    /// on the signer's person's own devices.
    pub async fn cancel_release(&self, release: EventId) -> Result<Recorded> {
        let event = {
            let mut st = self.state()?;
            let known = st
                .store
                .get_event(&release)?
                .filter(|e| e.body.kind == "core/release");
            let Some(known) = known else {
                return Err(NodeError::NotFound(format!("no release {release}")));
            };
            let now = st.now();
            if known
                .received
                .is_some_and(|received| received.plus(st.facts.release_delay_ms) <= now)
            {
                return Err(NodeError::Conflict(format!(
                    "release {release} has already taken effect"
                )));
            }
            st.record_core(
                To::Rules,
                CoreEvent::Cancel(Cancel { retire: release }),
                now,
                None,
            )?
        };
        self.evaluate().await?;
        self.send_now().await;
        Ok(Recorded { event: event.id })
    }

    /// An app's or a domain's service and category as people see them: the
    /// catalogue with the account's mappings (`docs/node.md`, "Labels").
    /// For screens only; rules apply mappings in the engine, on each
    /// rule's terms.
    pub fn labels(&self, app: Option<&str>, domain: Option<&str>) -> Result<killjoy_view::Labels> {
        Ok(self.state()?.labeler.labels(app, domain, None))
    }

    /// The categories the account's mappings add things to that the
    /// catalogue doesn't have.
    pub fn mapped_categories(&self) -> Result<Vec<String>> {
        Ok(self.state()?.labeler.mapped_categories())
    }

    /// `POST /mappings`: adds or removes a member under a category or service.
    pub async fn change_mapping(&self, mapping: Mapping) -> Result<Recorded> {
        mapping.validate()?;
        let event = {
            let mut st = self.state()?;
            let now = st.now();
            st.record_core(To::Rules, CoreEvent::Mapping(mapping), now, None)?
        };
        self.evaluate().await?;
        self.send_now().await;
        Ok(Recorded { event: event.id })
    }

    /// `GET /places`: named places, their zones, and live match status.
    pub async fn places(&self) -> Result<Places> {
        let st = self.state()?;
        let now = st.engine_now();
        let history = StoreHistory(&st.store);
        Ok(st.reader(&history).places(&st.engine, &now)?)
    }

    /// `POST /places`: adds or removes a zone from a named place.
    pub async fn change_place(&self, place: killjoy_model::Place) -> Result<Recorded> {
        place.validate()?;
        let event = {
            let mut st = self.state()?;
            let now = st.now();
            st.record_core(To::Rules, CoreEvent::Place(place), now, None)?
        };
        self.evaluate().await?;
        self.send_now().await;
        let _ = self.state()?.events.send(WatchMessage::Rules);
        Ok(Recorded { event: event.id })
    }

    /// `GET /context`: current device context, latest locations, and matched places.
    pub async fn context(&self) -> Result<ContextResponse> {
        let st = self.state()?;
        let now = st.engine_now();
        let history = StoreHistory(&st.store);
        Ok(st.reader(&history).context(&st.engine, &now)?)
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
    /// The kinds a way through counts are refused: they are recorded only
    /// by [`Node::use_way`] and [`Node::scan_tag`], which check them.
    pub async fn add_attestation(&self, attestation: Attestation) -> Result<Recorded> {
        if Attestation::WAYS_THROUGH.contains(&attestation.kind.as_str()) {
            return Err(NodeError::BadRequest(format!(
                "a {:?} attestation is the use of a way through: use POST /rules/{{id}}/way",
                attestation.kind
            )));
        }
        let event = {
            let mut st = self.state()?;
            let now = st.now();
            st.record_core(To::State, CoreEvent::Attestation(attestation), now, None)?
        };
        self.evaluate().await?;
        Ok(Recorded { event: event.id })
    }

    // ---- proposals inbox --------------------------------------------------

    /// `GET /proposals`: lists open `core/proposal` events that have not yet
    /// been accepted or declined by a device of this account.
    pub async fn proposals(&self) -> Result<Proposals> {
        let st = self.state()?;
        let history = StoreHistory(&st.store);
        Ok(st
            .reader(&history)
            .proposals(&st.engine, &st.engine_now())?)
    }

    /// `POST /proposals/{event}/accept`: performs the proposed rule add,
    /// retirement and mapping with this device's own rights and normal
    /// timing, and records a `proposal_accepted` attestation in the `state`
    /// stream. The mapping is this device's own `core/mapping`, so it counts
    /// from when the relay receives it, as one made here would.
    pub async fn accept_proposal(&self, event_id: EventId) -> Result<ProposalAccepted> {
        let (rule_to_add, rule_to_retire, mapping, place) = {
            let st = self.state()?;
            let proposal = load_open_proposal(&st, &event_id)?;
            let now = st.engine_now();

            // Pre-validate all parts before mutating anything.
            let rule_to_add = match proposal.add {
                None => None,
                Some(mut rule) => {
                    rule.owner = st.account.person.clone();
                    rule.validate()?;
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
                    Some(rule)
                }
            };
            if let Some(retire_id) = &proposal.retire {
                let state = st
                    .engine
                    .rules(&st.facts, &now)
                    .into_iter()
                    .find(|r| &r.rule.id == retire_id)
                    .ok_or_else(|| NodeError::NotFound(format!("no rule {retire_id}")))?;
                if state.rule.owner != st.account.person {
                    return Err(NodeError::Forbidden(
                        "only the rule's owner can retire it".into(),
                    ));
                }
                if state.retired {
                    return Err(NodeError::Conflict(format!(
                        "rule {retire_id} has already retired"
                    )));
                }
            }
            if let Some(mapping) = &proposal.mapping {
                mapping.validate()?;
            }
            if let Some(place) = &proposal.place {
                place.validate()?;
            }
            (
                rule_to_add,
                proposal.retire,
                proposal.mapping,
                proposal.place,
            )
        };

        let added = match rule_to_add {
            Some(rule) => Some(self.add_parsed_rule(rule).await?),
            None => None,
        };
        let retired = match rule_to_retire {
            Some(rule_id) => Some(self.retire_rule(rule_id).await?),
            None => None,
        };
        let mapped = match mapping {
            Some(mapping) => Some(self.change_mapping(mapping).await?),
            None => None,
        };
        let placed = match place {
            Some(place) => Some(self.change_place(place).await?),
            None => None,
        };
        let att_event = {
            let mut st = self.state()?;
            let now = st.now();
            let mut parts = Vec::new();
            if let Some(a) = &added {
                parts.push(format!("added {}", a.rule.id));
            }
            if let Some(r) = &retired {
                parts.push(format!("retire {}", r.event));
            }
            if let Some(m) = &mapped {
                parts.push(format!("mapping {}", m.event));
            }
            if let Some(p) = &placed {
                parts.push(format!("place {}", p.event));
            }
            st.record_core(
                To::State,
                CoreEvent::Attestation(Attestation {
                    kind: "proposal_accepted".into(),
                    subject: Some(event_id.to_string()),
                    value: None,
                    detail: (!parts.is_empty()).then(|| parts.join(", ")),
                    day: None,
                }),
                now,
                None,
            )?
        };
        self.send_now().await;
        Ok(ProposalAccepted {
            proposal: event_id,
            event: att_event.id,
            added,
            retired,
            mapped,
            placed,
        })
    }

    /// `POST /proposals/{event}/decline`: marks a proposal declined by
    /// recording a `proposal_declined` attestation in the `state` stream.
    pub async fn decline_proposal(
        &self,
        event_id: EventId,
        request: DeclineProposal,
    ) -> Result<Recorded> {
        let att_event = {
            let mut st = self.state()?;
            let _ = load_open_proposal(&st, &event_id)?;
            let now = st.now();
            st.record_core(
                To::State,
                CoreEvent::Attestation(Attestation {
                    kind: "proposal_declined".into(),
                    subject: Some(event_id.to_string()),
                    value: None,
                    detail: request.reason.filter(|r| !r.trim().is_empty()),
                    day: None,
                }),
                now,
                None,
            )?
        };
        self.send_now().await;
        Ok(Recorded {
            event: att_event.id,
        })
    }

    // ---- browser extension ------------------------------------------------

    /// Computes the [`BrowserDecision`] (active restrictions with names,
    /// reasons, end times, and hidden sections) for a browser tab without
    /// mutating desktop-extension sensor state. Used when the browser
    /// extension runs `Node` itself as a standalone device.
    pub async fn browser_decide(
        &self,
        observation: &BrowserObservation,
    ) -> Result<BrowserDecision> {
        observation.check()?;
        let st = self.state()?;
        let engine_now = st.engine_now();
        let facts = st.facts.clone();
        Ok(browser::build_decision(
            &st.engine,
            &facts,
            &engine_now,
            &st.labeler,
            observation,
            |rule| st.block_ends(rule, &facts, &engine_now),
        ))
    }

    /// `POST /browser/observation`: records the active site/section inside a
    /// browser, enriches the tracker while that browser is focused on the
    /// desktop, and returns the enforcement decision in one round trip.
    pub async fn browser_observation(
        &self,
        observation: BrowserObservation,
    ) -> Result<BrowserDecision> {
        observation.check()?;
        let in_front = {
            let mut st = self.state()?;
            let now = st.now();
            let canon = browser::canonical_browser(&observation.browser);
            {
                let entry = st.browsers.entry(canon.clone()).or_default();
                entry.last_observation = Some(observation.clone());
                entry.last_observation_at = Some(now);
            }
            let matching_desktop = st
                .desktop_foreground
                .as_ref()
                .filter(|fg| {
                    fg.app
                        .as_deref()
                        .is_some_and(|app| browser::canonical_browser(app) == canon)
                })
                .cloned();
            if let Some(desktop_fg) = matching_desktop {
                let title = if observation.incognito {
                    None
                } else {
                    observation.title.clone().or(desktop_fg.title)
                };
                let fg = tracker::Foreground {
                    app: desktop_fg.app,
                    domain: observation.domain.clone(),
                    section: observation.section.clone(),
                    title,
                    audible: observation.audible,
                    video: observation.video,
                };
                st.set_effective_foreground(Some(fg.clone()));
                let events = st.tracker.on(now, Signal::Foreground(Some(fg)));
                st.record_tracked(events)?;
                true
            } else {
                false
            }
        };
        if in_front {
            self.evaluate().await?;
        }
        let st = self.state()?;
        let engine_now = st.engine_now();
        let facts = st.facts.clone();
        Ok(browser::build_decision(
            &st.engine,
            &facts,
            &engine_now,
            &st.labeler,
            &observation,
            |rule| st.block_ends(rule, &facts, &engine_now),
        ))
    }

    /// `POST /browser/heartbeat`: notes that the Killjoy browser extension is
    /// running and whether it is enabled and allowed in private windows.
    pub async fn browser_heartbeat(
        &self,
        heartbeat: BrowserHeartbeat,
    ) -> Result<BrowserHeartbeatAck> {
        heartbeat.check()?;
        let now = {
            let mut st = self.state()?;
            let now = st.now();
            let canon = browser::canonical_browser(&heartbeat.browser);
            let diag = if !heartbeat.enabled {
                Some(format!(
                    "browser extension disabled in {}",
                    heartbeat.browser
                ))
            } else if !heartbeat.incognito_allowed {
                Some(format!(
                    "browser extension in {} is not permitted in private windows",
                    heartbeat.browser
                ))
            } else {
                None
            };
            let emit_diag = {
                let entry = st.browsers.entry(canon).or_default();
                entry.last_heartbeat = Some(heartbeat.clone());
                entry.last_heartbeat_at = Some(now);
                if heartbeat.enabled {
                    entry.last_silence_receipt = None;
                }
                if entry.last_diagnostic != diag {
                    entry.last_diagnostic = diag.clone();
                    diag
                } else {
                    None
                }
            };
            if let Some(detail) = emit_diag {
                let kind = if !heartbeat.enabled {
                    ReceiptKind::Tamper
                } else {
                    ReceiptKind::Unenforced
                };
                st.record_core(
                    To::Detail,
                    CoreEvent::Receipt(Receipt {
                        kind,
                        rule: None,
                        action: None,
                        app: Some(heartbeat.browser.clone()),
                        detail: Some(detail),
                    }),
                    now,
                    None,
                )?;
            }
            now
        };
        self.evaluate().await?;
        Ok(BrowserHeartbeatAck { now })
    }

    /// Prunes the rule engine and cleans up old history from the store now.
    /// [`Node::tick`] calls this automatically shortly after start and once a
    /// day; drivers and tests may also invoke it directly.
    pub async fn prune(&self) -> Result<PruneReport> {
        self.state()?.prune()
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

/// Uploads a batch of wrapped stream keys with bounded concurrency.
async fn put_wrapped_keys(
    client: &RelayClient,
    account: &AccountId,
    wraps: Vec<(StreamId, u32, ClientId, String)>,
) -> Result<()> {
    stream::iter(wraps)
        .map(|(stream, epoch, reader, wrapped)| async move {
            client
                .put_wrapped_key(account, &stream, epoch, &reader, &wrapped)
                .await
                .map_err(NodeError::from)
        })
        .buffer_unordered(KEY_CONCURRENCY)
        .try_collect::<Vec<()>>()
        .await?;
    Ok(())
}

/// What a platform says is in the floating mini viewer, for the tracker.
/// Sound and titles aren't recorded for a viewer.
fn in_viewer(viewer: killjoy_platform::Foreground) -> tracker::Foreground {
    tracker::Foreground {
        app: (!viewer.app.is_empty()).then_some(viewer.app),
        domain: viewer.domain,
        ..tracker::Foreground::default()
    }
}

fn kind_label(kind: ClientKind) -> &'static str {
    match kind {
        ClientKind::Device => "device",
        ClientKind::App => "app",
        ClientKind::Agent => "agent",
    }
}

/// Proposal event ids that a device of this account has already accepted or
/// declined via a `core/attestation` in the `state` stream.
pub(crate) fn answered_proposals(st: &State) -> Result<BTreeSet<EventId>> {
    let history = StoreHistory(&st.store);
    Ok(st.reader(&history).answered_proposals()?)
}

fn load_open_proposal(st: &State, event_id: &EventId) -> Result<killjoy_model::Proposal> {
    let event = st
        .store
        .get_event(event_id)?
        .filter(|e| st.view(e).is_some() && e.body.kind == "core/proposal")
        .ok_or_else(|| NodeError::NotFound(format!("no proposal {event_id}")))?;
    if answered_proposals(st)?.contains(event_id) {
        return Err(NodeError::Conflict(format!(
            "proposal {event_id} has already been answered"
        )));
    }
    if !st.account.roster.holds_grant(&event.sender, st.now()) {
        return Err(NodeError::Conflict(format!(
            "proposal {event_id} was sent by a client that was removed from the account"
        )));
    }
    match CoreEvent::from_body(&event.body)? {
        Some(CoreEvent::Proposal(proposal)) if !proposal.is_empty() => Ok(proposal),
        _ => Err(NodeError::NotFound(format!("no proposal {event_id}"))),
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

/// Why a pairing whose answer side is already written can't be answered.
fn answered(withdrawn: bool) -> NodeError {
    NodeError::Conflict(if withdrawn {
        "the new device cancelled this pairing".into()
    } else {
        "this pairing has already been answered".into()
    })
}

fn withdrawn_invitation() -> NodeError {
    NodeError::Conflict("the invitation was withdrawn".into())
}

fn cancelled() -> NodeError {
    NodeError::Conflict("the pairing was cancelled".into())
}

impl State {
    /// Saves the cut-off for version 1 grants once known, and records as
    /// tampering each listing that contradicted the registration order this
    /// device already held (`killjoy_crypto::CutOffDispute`), which it didn't
    /// follow.
    fn note_grant_order(&mut self) -> Result<()> {
        self.account.save_first_v2(&self.store)?;
        let now = self.now();
        for dispute in self.account.roster.grants.take_disputes() {
            let note = dispute.to_string();
            self.record_core(To::Detail, CoreEvent::Receipt(tamper(note)), now, None)?;
        }
        Ok(())
    }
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

#[path = "account_link.rs"]
mod account_link;

#[path = "retention.rs"]
mod retention;

#[path = "unlock.rs"]
mod unlock;

#[path = "ways.rs"]
mod ways;

#[cfg(test)]
#[path = "account_link_tests.rs"]
mod account_link_tests;

#[cfg(test)]
#[path = "release_tests.rs"]
mod release_tests;

#[cfg(test)]
#[path = "node_tests.rs"]
mod tests;

/// Every rule with its state, as `GET /rules` lists them.
pub(crate) fn rules_of(st: &mut State) -> Result<Rules> {
    let now = st.engine_now();
    let history = StoreHistory(&st.store);
    let reader = Reader {
        history: &history,
        roster: &st.account.roster,
        facts: &st.facts,
        labeler: &st.labeler,
        zone: &st.zone,
        name: &st.account.settings.device_name,
        open: st.open_events(),
    };
    Ok(reader.rules(&mut st.engine, &now)?)
}
