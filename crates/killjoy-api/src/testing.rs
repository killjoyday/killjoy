//! An in-memory [`Backend`] for tests of the server, the CLI and the MCP
//! server. It keeps events in a list and answers plausibly; it doesn't run
//! the engine, so rule states and decisions are simplified: every block is
//! in force until retired, and a block restricts what its target names.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::stream::{self, StreamExt};
use killjoy_model::observe::{
    usage_pieces, Basis, Interval as ObservedInterval, LONGEST_INTERVAL_MS,
};
use killjoy_model::{
    AccountId, AddBlockCap, Aggregate, Approver, Attestation, Body, Capabilities, ClientId,
    ClientKind, Condition, CoreEvent, Decoded, EventId, LinkPurpose, Mapping, MappingOp, Matcher,
    PersonId, Place, PlaceZone, PlaceZoneKey, PresenceState, Retire, Rule, RuleCaps, RuleId,
    RuleKind, Scope, SessionKind, Source, StreamClass, StreamId, Target, TimeMs, UnlockAnswer,
    UnlockDecision, UnlockRequest, Usage, Window, MAX_UNLOCK_NOTE_CHARS,
};
use tokio::sync::broadcast;

use crate::{
    AcceptPairing, AccountCreated, AccountDetached, AccountLinkCancelled, AccountLinkStarted,
    AccountLinkState, AccountSignInStatus, AccountStatus, AggregateExplanation, AnswerUnlock,
    ApiError, Backend, BrowserDecision, BrowserHeartbeat, BrowserHeartbeatAck, BrowserObservation,
    BrowserRestriction, ClockStatus, CompleteAccountLink, ContextEntryView, ContextResponse,
    CountedPiece, CreateAccount, DecideQuery, Decision, DeclineProposal, DeviceContribution,
    DeviceInfo, DeviceRevoked, Devices, Events, EventsQuery, GrantSummary, GroupBy, InspectPairing,
    Interval, LocationFixView, MissingRules, NewEvent, NewRule, Order, PairingAccepted,
    PairingCancelled, PairingPreview, PairingStarted, PairingState, PlaceView, PlaceZoneView,
    Places, ProposalAccepted, ProposalItem, Proposals, Recorded, ReleaseInfo, ReleaseStarted,
    Releases, RequestUnlock, RetireStarted, Retirement, RuleAccepted, RuleAdded, RuleExplanation,
    RuleState, Rules, SetTimeRelay, StartAccountLink, StartPairing, Status, StoredEvent, Template,
    UnlockAnswerSummary, UnlockAnswered, UnlockRequestCreated, UnlockRequestStatus,
    UnlockRequestView, UnlockRequests, UnlockRequestsQuery, UsageDetail, UsageDetailQuery,
    UsageGroup, UsageSummary, UsageSummaryQuery, WatchMessage, WatchStream, WayHow, WayUse,
    WayUsed, DEFAULT_UNLOCK_REQUEST_TTL_MS, MAX_UNLOCK_REQUEST_TTL_MS, MIN_UNLOCK_REQUEST_TTL_MS,
};

pub const DEVICE: &str = "c_aaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const OTHER_DEVICE: &str = "c_bbbbbbbbbbbbbbbbbbbbbbbbbb";
pub const AGENT_CLIENT: &str = "c_cccccccccccccccccccccccccc";
pub const APP_CLIENT: &str = "c_dddddddddddddddddddddddddd";
pub const KEEPER: &str = "c_eeeeeeeeeeeeeeeeeeeeeeeeee";
pub const PERSON: &str = "p_aaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const ACCOUNT: &str = "a_aaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const PAIRING_CODE: &str = "WXYZ-2345";
pub const AGENT_PAIRING_CODE: &str = "AGNT-5678";
pub const APP_PAIRING_CODE: &str = "APPP-3456";
pub const ACCOUNT_LINK_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const ACCOUNT_LINK_CHECK_CODE: &str = "ABC-DEF";
pub const DEFAULT_ACCOUNTS_URL: &str = "https://accounts.killjoy.day";

const STREAM: &str = "s_aaaaaaaaaaaaaaaaaaaaaaaaaa";

/// Every request the fake has served, by endpoint, for tests that check what
/// a client called.
pub type Calls = BTreeMap<&'static str, u32>;

#[derive(Clone)]
pub struct FakeBackend {
    inner: Arc<Mutex<Inner>>,
    watchers: broadcast::Sender<WatchMessage>,
}

struct Inner {
    clock: Option<TimeMs>,
    counter: u64,
    account: Option<AccountStatus>,
    keeper: Option<ClientId>,
    accounts_url: String,
    attach_blocked_reason: Option<String>,
    account_link: Option<AccountLinkState>,
    account_link_polls: u32,
    account_link_same_device: bool,
    account_link_completed: bool,
    pairing: Option<PairingState>,
    pairing_polls: u32,
    waiting_pairings: BTreeMap<String, PairingPreview>,
    devices: Vec<DeviceInfo>,
    events: Vec<StoredEvent>,
    rules: Vec<RuleState>,
    outbox: u64,
    rejected: u64,
    dropped: u64,
    relay_error: Option<String>,
    time_relay: Option<String>,
    clock_ahead: i64,
    calls: Calls,
    browser_observations: Vec<BrowserObservation>,
    browser_heartbeats: Vec<BrowserHeartbeat>,
    browser_decisions: BTreeMap<(Option<String>, Option<String>), BrowserDecision>,
    missing: Vec<MissingRules>,
    releases: Vec<ReleaseInfo>,
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

/// The current time by the system clock.
pub fn now() -> TimeMs {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    TimeMs(i64::try_from(ms).unwrap_or(i64::MAX))
}

/// `count` encoded as 26 characters of `alphabet`, for well-formed fake ids.
fn encode(mut count: u64, alphabet: &[u8; 32]) -> String {
    let mut out = vec![alphabet[0]; 26];
    for slot in out.iter_mut().rev() {
        *slot = alphabet[(count % 32) as usize];
        count /= 32;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn full_device_grant() -> GrantSummary {
    GrantSummary {
        read: vec![
            StreamClass::Summary,
            StreamClass::Rules,
            StreamClass::State,
            StreamClass::Detail,
            StreamClass::Ext,
        ],
        write: vec![
            StreamClass::Summary,
            StreamClass::Rules,
            StreamClass::State,
            StreamClass::Detail,
            StreamClass::Ext,
        ],
        rules: Some(RuleCaps {
            add_block: Some(AddBlockCap {
                max_retire_ms: None,
            }),
            add_allow: true,
            retire: true,
        }),
        issue: true,
        expires_at: None,
    }
}

impl FakeBackend {
    /// A standalone device with no events.
    pub fn new() -> Self {
        let (watchers, _) = broadcast::channel(256);
        let this = DeviceInfo {
            id: ClientId::new_unchecked(DEVICE),
            kind: ClientKind::Device,
            name: "laptop".into(),
            person: PersonId::new_unchecked(PERSON),
            this_device: true,
            valid: true,
            last_heartbeat: Some(now()),
            capabilities: Some(capabilities()),
            grant: Some(full_device_grant()),
        };
        let mut waiting_pairings = BTreeMap::new();
        waiting_pairings.insert(
            PAIRING_CODE.into(),
            PairingPreview {
                client: ClientId::new_unchecked(OTHER_DEVICE),
                name: "phone".into(),
                kind: ClientKind::Device,
            },
        );
        waiting_pairings.insert(
            APP_PAIRING_CODE.into(),
            PairingPreview {
                client: ClientId::new_unchecked(APP_CLIENT),
                name: "Strava".into(),
                kind: ClientKind::App,
            },
        );
        waiting_pairings.insert(
            AGENT_PAIRING_CODE.into(),
            PairingPreview {
                client: ClientId::new_unchecked(AGENT_CLIENT),
                name: "coach".into(),
                kind: ClientKind::Agent,
            },
        );
        Self {
            inner: Arc::new(Mutex::new(Inner {
                clock: None,
                // Starts high so fake event ids sort after any a test writes by hand.
                counter: 1 << 40,
                account: None,
                keeper: None,
                accounts_url: DEFAULT_ACCOUNTS_URL.into(),
                attach_blocked_reason: None,
                account_link: None,
                account_link_polls: 0,
                account_link_same_device: false,
                account_link_completed: false,
                pairing: None,
                pairing_polls: 0,
                waiting_pairings,
                devices: vec![this],
                events: Vec::new(),
                rules: Vec::new(),
                outbox: 0,
                rejected: 0,
                dropped: 0,
                relay_error: None,
                time_relay: None,
                clock_ahead: -12,
                calls: Calls::new(),
                browser_observations: Vec::new(),
                browser_heartbeats: Vec::new(),
                browser_decisions: BTreeMap::new(),
                missing: Vec::new(),
                releases: Vec::new(),
            })),
            watchers,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A test that panicked while holding the lock has already failed.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn called(&self, endpoint: &'static str) -> MutexGuard<'_, Inner> {
        let mut inner = self.lock();
        *inner.calls.entry(endpoint).or_default() += 1;
        inner
    }

    /// Pins the fake's clock to `at`, or returns it to the system clock with `None`.
    pub fn set_now(&self, at: Option<TimeMs>) {
        self.lock().clock = at;
    }

    /// The fake's current time: the pinned clock if set, otherwise the system clock.
    pub fn now(&self) -> TimeMs {
        self.lock().now()
    }

    /// How often each endpoint has been called.
    pub fn calls(&self) -> Calls {
        self.lock().calls.clone()
    }

    /// Sends a message to every open `/watch`.
    pub fn notify(&self, message: WatchMessage) {
        let _ = self.watchers.send(message);
    }

    /// Stores a `core/usage` interval from `device` that started at `start`.
    pub fn add_usage(&self, device: &str, start: TimeMs, usage: Usage) -> EventId {
        let mut inner = self.lock();
        let event = inner.store(
            ClientId::new_unchecked(device),
            StreamClass::Detail,
            CoreEvent::Usage(usage).to_body(start),
        );
        drop(inner);
        self.notify(WatchMessage::Event {
            event: event.clone(),
        });
        event.id
    }

    /// Adds another device to the account.
    pub fn add_device(&self, id: &str, name: &str) {
        self.lock().devices.push(DeviceInfo {
            id: ClientId::new_unchecked(id),
            kind: ClientKind::Device,
            name: name.into(),
            person: PersonId::new_unchecked(PERSON),
            this_device: false,
            valid: true,
            last_heartbeat: None,
            capabilities: None,
            grant: Some(full_device_grant()),
        });
    }

    /// Records an event the way the node would and tells watchers.
    fn record(&self, class: StreamClass, body: Body) -> StoredEvent {
        let event = self
            .lock()
            .store(ClientId::new_unchecked(DEVICE), class, body);
        self.notify(WatchMessage::Event {
            event: event.clone(),
        });
        event
    }

    fn add(&self, rule: Rule) -> Result<RuleAdded, ApiError> {
        if self.lock().rules.iter().any(|r| r.rule.id == rule.id) {
            return Err(ApiError::conflict(format!("rule {} exists", rule.id)));
        }
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Rule(rule.clone()).to_body(self.now()),
        );
        self.lock().rules.push(RuleState {
            rule: rule.clone(),
            event: event.id.clone(),
            sender: Some(event.sender.clone()),
            received: event.received,
            in_force: true,
            in_force_until: None,
            next_start: None,
            progress: None,
            lifted: false,
            lifted_until: None,
            retiring: Vec::new(),
            retired: None,
            wins_against: Vec::new(),
            unreadable: false,
            awaiting_acceptance: rule.owner != rule.subject,
            accepted: None,
            way_through: None,
        });
        self.notify(WatchMessage::Rules);
        Ok(RuleAdded {
            rule,
            event: event.id,
        })
    }

    fn new_rule_id(&self) -> RuleId {
        let mut inner = self.lock();
        inner.counter += 1;
        RuleId::new_unchecked(format!("r_{}", encode(inner.counter, BASE32)))
    }

    /// Script a fixed decision returned by `POST /v1/browser/observation` for
    /// a `(domain, section)` pair. A `(domain, None)` entry acts as a fallback
    /// for that domain when no section-specific entry matches.
    pub fn set_browser_decision(
        &self,
        domain: Option<String>,
        section: Option<String>,
        decision: BrowserDecision,
    ) {
        self.lock()
            .browser_decisions
            .insert((domain, section), decision);
    }

    /// Every `POST /v1/browser/observation` received so far, in order.
    pub fn browser_observations(&self) -> Vec<BrowserObservation> {
        self.lock().browser_observations.clone()
    }

    /// Every `POST /v1/browser/heartbeat` received so far, in order.
    pub fn browser_heartbeats(&self) -> Vec<BrowserHeartbeat> {
        self.lock().browser_heartbeats.clone()
    }
}

/// Lower-level setters for building a believable state, such as the demo
/// server's fortnight of data. Each tells open `/watch` streams what changed.
impl FakeBackend {
    /// Stores an event from `sender` with the given relay `received` time
    /// (`None` for an event still in the outbox).
    pub fn store_event(
        &self,
        sender: &str,
        class: StreamClass,
        body: Body,
        received: Option<TimeMs>,
    ) -> StoredEvent {
        let mut inner = self.lock();
        let mut event = inner.store(ClientId::new_unchecked(sender), class, body);
        event.received = received;
        if let Some(last) = inner.events.last_mut() {
            last.received = received;
        }
        drop(inner);
        self.notify(WatchMessage::Event {
            event: event.clone(),
        });
        event
    }

    /// Records `rule` as received at `received`, then lets `state` set what
    /// the engine would have worked out (lifted, retiring, retired, …). The
    /// fake doesn't evaluate rules, so this is how tests show those states.
    pub fn insert_rule(
        &self,
        rule: Rule,
        received: TimeMs,
        state: impl FnOnce(&mut RuleState),
    ) -> RuleState {
        let event = self.store_event(
            DEVICE,
            StreamClass::Rules,
            CoreEvent::Rule(rule.clone()).to_body(received),
            Some(received),
        );
        let mut rule_state = RuleState {
            in_force: true,
            rule,
            event: event.id,
            sender: Some(event.sender),
            received: Some(received),
            in_force_until: None,
            next_start: None,
            progress: None,
            lifted: false,
            lifted_until: None,
            retiring: Vec::new(),
            retired: None,
            wins_against: Vec::new(),
            unreadable: false,
            awaiting_acceptance: false,
            accepted: None,
            way_through: None,
        };
        state(&mut rule_state);
        let mut inner = self.lock();
        inner.rules.retain(|r| r.rule.id != rule_state.rule.id);
        inner.rules.push(rule_state.clone());
        drop(inner);
        self.notify(WatchMessage::Rules);
        rule_state
    }

    /// Says this device is missing `rules` events from the device `id`, which
    /// blocks everything here until they arrive or are given up.
    pub fn set_missing(&self, id: &str, pruned: bool) {
        let mut inner = self.lock();
        let Some(device) = inner.devices.iter().find(|d| d.id.as_str() == id) else {
            return;
        };
        let missing = MissingRules {
            device: device.id.clone(),
            name: device.name.clone(),
            person: device.person.clone(),
            revoked: !device.valid,
            pruned,
            unreadable: false,
            blocking: true,
            released_at: None,
        };
        inner.missing.retain(|m| m.device.as_str() != id);
        inner.missing.push(missing);
        drop(inner);
        self.notify(WatchMessage::Rules);
    }

    /// Changes a device in the account's list. Does nothing for an unknown id.
    pub fn update_device(&self, id: &str, change: impl FnOnce(&mut DeviceInfo)) {
        if let Some(device) = self.lock().devices.iter_mut().find(|d| d.id.as_str() == id) {
            change(device);
        }
    }

    /// Puts the device on an account, or makes it standalone with `None`.
    pub fn set_account(&self, account: Option<AccountStatus>) {
        self.lock().account = account;
    }

    /// Sets the active keeper (sign-in attached) or clears it with `None`.
    pub fn set_keeper(&self, keeper: Option<&str>) {
        self.lock().keeper = keeper.map(ClientId::new_unchecked);
    }

    /// Sets a plain-language reason why attaching a sign-in is refused.
    pub fn set_attach_blocked_reason(&self, reason: Option<String>) {
        self.lock().attach_blocked_reason = reason;
    }

    /// Sets the accounts service URL reported by `GET /account/status`.
    pub fn set_accounts_url(&self, url: impl Into<String>) {
        self.lock().accounts_url = url.into();
    }

    /// Sets the `outbox`, `rejected` and `dropped` counters returned by `GET /status`.
    pub fn set_status_counts(&self, outbox: u64, rejected: u64, dropped: u64) {
        let mut inner = self.lock();
        inner.outbox = outbox;
        inner.rejected = rejected;
        inner.dropped = dropped;
    }

    /// Sets the `relay_error` returned by `GET /status`.
    pub fn set_relay_error(&self, error: Option<String>) {
        self.lock().relay_error = error;
    }

    /// Sets how far the device's clock is ahead of the node's estimate in
    /// `GET /status` (default -12 ms, as `clock_offset_ms` says).
    pub fn set_clock_ahead(&self, ms: i64) {
        self.lock().clock_ahead = ms;
    }

    /// Registers or replaces a waiting pairing request for `code`.
    pub fn set_waiting_pairing(&self, code: &str, client: &str, name: &str, kind: ClientKind) {
        self.lock().waiting_pairings.insert(
            code.trim().to_ascii_uppercase(),
            PairingPreview {
                client: ClientId::new_unchecked(client),
                name: name.into(),
                kind,
            },
        );
    }
}

fn capabilities() -> Capabilities {
    Capabilities {
        platform: "linux".into(),
        observe: vec!["foreground".into()],
        enforce: vec!["block".into(), "lock_out".into()],
    }
}

impl Inner {
    fn now(&self) -> TimeMs {
        self.clock.unwrap_or_else(now)
    }

    /// Corrected by the account's relay or the time relay.
    fn clock_status(&self) -> ClockStatus {
        let corrected = self.account.is_some() || self.time_relay.is_some();
        ClockStatus {
            ahead_ms: self.clock_ahead,
            corrected,
            measured_at: corrected.then(|| self.now()),
            time_relay: self.time_relay.clone(),
        }
    }

    fn store(&mut self, sender: ClientId, class: StreamClass, body: Body) -> StoredEvent {
        self.counter += 1;
        let received = self.now();
        let event = StoredEvent::new(
            Decoded {
                id: EventId::new_unchecked(encode(self.counter, CROCKFORD)),
                stream: StreamId::new_unchecked(STREAM),
                sender,
                seq: Some(self.counter),
                received: Some(received),
                body,
            },
            class,
        );
        self.events.push(event.clone());
        event
    }
}

fn matches(matcher: &Matcher, query: &DecideQuery) -> bool {
    match matcher {
        Matcher::App(app) => query.app.as_ref() == Some(app),
        Matcher::Domain(domain) => query
            .domain
            .as_deref()
            .is_some_and(|d| d == domain || d.ends_with(&format!(".{domain}"))),
        _ => false,
    }
}

#[async_trait::async_trait]
impl Backend for FakeBackend {
    async fn status(&self) -> Result<Status, ApiError> {
        let inner = self.called("status");
        Ok(Status {
            version: env!("CARGO_PKG_VERSION").into(),
            model_version: killjoy_model::MODEL_VERSION,
            device: ClientId::new_unchecked(DEVICE),
            device_name: "laptop".into(),
            person: PersonId::new_unchecked(PERSON),
            capabilities: capabilities(),
            zone: Some("Australia/Melbourne".into()),
            now: inner.now(),
            clock_offset_ms: 12,
            account: inner.account.clone(),
            outbox: inner.outbox,
            rejected: inner.rejected,
            dropped: inner.dropped,
            relay_error: inner.relay_error.clone(),
            clock: inner.clock_status(),
        })
    }

    async fn create_account(&self, request: CreateAccount) -> Result<AccountCreated, ApiError> {
        let mut inner = self.called("create_account");
        if inner.account.is_some() {
            return Err(ApiError::conflict("this device already has an account"));
        }
        if request.signup_token.is_empty() {
            return Err(ApiError::forbidden("the relay refused the signup token"));
        }
        inner.account = Some(AccountStatus {
            account: AccountId::new_unchecked(ACCOUNT),
            relay: request.relay,
            connected: true,
            last_heard: Some(inner.now()),
            revoked: false,
        });
        Ok(AccountCreated {
            account: AccountId::new_unchecked(ACCOUNT),
            person: PersonId::new_unchecked(PERSON),
            device: ClientId::new_unchecked(DEVICE),
        })
    }

    async fn account_sign_in_status(&self) -> Result<AccountSignInStatus, ApiError> {
        let inner = self.called("account_sign_in_status");
        let has_account = inner.account.as_ref().is_some_and(|a| !a.revoked);
        let attach_blocked_reason = if !has_account {
            Some("this device has no account yet".into())
        } else {
            inner.attach_blocked_reason.clone()
        };
        Ok(AccountSignInStatus {
            has_account,
            signed_in: inner.keeper.is_some(),
            keeper: inner.keeper.clone(),
            can_attach: has_account && attach_blocked_reason.is_none(),
            attach_blocked_reason,
            accounts_url: inner.accounts_url.clone(),
            link: inner.account_link.clone(),
        })
    }

    async fn start_account_link(
        &self,
        request: StartAccountLink,
    ) -> Result<AccountLinkStarted, ApiError> {
        let mut inner = self.called("start_account_link");
        if matches!(inner.account_link, Some(AccountLinkState::Waiting { .. })) {
            return Err(ApiError::conflict("a sign-in link is already waiting"));
        }
        let has_active_account = inner.account.as_ref().is_some_and(|a| !a.revoked);
        match request.purpose {
            LinkPurpose::Join => {
                if has_active_account {
                    return Err(ApiError::conflict("this device already has an account"));
                }
            }
            LinkPurpose::Attach => {
                if has_active_account {
                    if let Some(reason) = &inner.attach_blocked_reason {
                        return Err(ApiError::forbidden(reason.clone()));
                    }
                }
            }
        }
        let base = request
            .accounts_url
            .unwrap_or_else(|| inner.accounts_url.clone());
        let base = base.trim_end_matches('/');
        let url = format!("{base}/link/{ACCOUNT_LINK_ID}");
        let expires_at = inner.now().plus(10 * TimeMs::MINUTE);
        let same_device = request
            .return_to
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty());
        let check_code = (!same_device).then(|| ACCOUNT_LINK_CHECK_CODE.into());
        inner.account_link = Some(AccountLinkState::Waiting {
            id: ACCOUNT_LINK_ID.into(),
            url: url.clone(),
            check_code: check_code.clone(),
            purpose: request.purpose,
            expires_at,
        });
        inner.account_link_polls = 0;
        inner.account_link_same_device = same_device;
        inner.account_link_completed = false;
        Ok(AccountLinkStarted {
            id: ACCOUNT_LINK_ID.into(),
            url,
            check_code,
            purpose: request.purpose,
            expires_at,
        })
    }

    async fn complete_account_link(&self, request: CompleteAccountLink) -> Result<(), ApiError> {
        let mut inner = self.called("complete_account_link");
        let Some(AccountLinkState::Waiting { id, .. }) = inner.account_link.as_ref() else {
            return Err(ApiError::not_found("no sign-in link is waiting"));
        };
        if id != &request.id {
            return Err(ApiError::not_found("no matching sign-in link is waiting"));
        }
        if !inner.account_link_same_device || inner.account_link_completed {
            return Err(ApiError::conflict(
                "this sign-in link does not accept a return code",
            ));
        }
        if request.code.trim().is_empty() {
            return Err(ApiError::bad_request("missing return code"));
        }
        inner.account_link_completed = true;
        Ok(())
    }

    /// Reports `waiting` once, then `done` (or immediately `done` once
    /// `complete_account_link` has been called for a same-device link).
    async fn account_link(&self) -> Result<AccountLinkState, ApiError> {
        let mut inner = self.called("account_link");
        let state = inner
            .account_link
            .clone()
            .ok_or_else(|| ApiError::not_found("no sign-in link started on this device"))?;
        inner.account_link_polls += 1;
        let ready = if inner.account_link_same_device {
            inner.account_link_completed
        } else {
            inner.account_link_polls > 1
        };
        let state = match state {
            AccountLinkState::Waiting { purpose, .. } if ready => {
                let keeper = ClientId::new_unchecked(KEEPER);
                inner.keeper = Some(keeper.clone());
                let account_id = inner
                    .account
                    .as_ref()
                    .map(|a| a.account.clone())
                    .unwrap_or_else(|| AccountId::new_unchecked(ACCOUNT));
                let relay = inner
                    .account
                    .as_ref()
                    .map(|a| a.relay.clone())
                    .unwrap_or_else(|| "https://relay.example".into());
                if inner.account.as_ref().is_none_or(|a| a.revoked) {
                    inner.account = Some(AccountStatus {
                        account: account_id.clone(),
                        relay,
                        connected: true,
                        last_heard: Some(inner.now()),
                        revoked: false,
                    });
                    inner.relay_error = None;
                    if let Some(me) = inner.devices.iter_mut().find(|d| d.this_device) {
                        me.valid = true;
                    }
                }
                let done = AccountLinkState::Done {
                    purpose,
                    account: account_id,
                    person: PersonId::new_unchecked(PERSON),
                    keeper: (purpose == LinkPurpose::Attach).then_some(keeper),
                };
                inner.account_link = Some(done.clone());
                done
            }
            state => state,
        };
        Ok(state)
    }

    async fn cancel_account_link(&self) -> Result<AccountLinkCancelled, ApiError> {
        let mut inner = self.called("cancel_account_link");
        match inner.account_link.take() {
            Some(AccountLinkState::Waiting { id, .. }) => {
                inner.account_link = Some(AccountLinkState::Cancelled);
                Ok(AccountLinkCancelled { id })
            }
            other => {
                inner.account_link = other;
                Err(ApiError::not_found("no sign-in link is waiting"))
            }
        }
    }

    async fn detach_account(&self) -> Result<AccountDetached, ApiError> {
        let mut inner = self.called("detach_account");
        if inner.account.as_ref().is_none_or(|a| a.revoked) {
            return Err(ApiError::unavailable("this device has no account"));
        }
        let Some(keeper) = inner.keeper.take() else {
            return Err(ApiError::not_found(
                "this account has no sign-in attached for this person",
            ));
        };
        Ok(AccountDetached {
            revoked: vec![keeper],
        })
    }

    async fn start_pairing(&self, _request: StartPairing) -> Result<PairingStarted, ApiError> {
        let mut inner = self.called("start_pairing");
        if inner.account.as_ref().is_some_and(|a| !a.revoked) {
            return Err(ApiError::conflict("this device already has an account"));
        }
        let expires_at = inner.now().plus(10 * TimeMs::MINUTE);
        inner.pairing = Some(PairingState::Waiting {
            code: PAIRING_CODE.into(),
            expires_at,
        });
        inner.pairing_polls = 0;
        Ok(PairingStarted {
            code: PAIRING_CODE.into(),
            expires_at,
        })
    }

    /// Reports `waiting` once, then `done`.
    async fn pairing(&self) -> Result<PairingState, ApiError> {
        let mut inner = self.called("pairing");
        let state = inner
            .pairing
            .clone()
            .ok_or_else(|| ApiError::not_found("no pairing started on this device"))?;
        inner.pairing_polls += 1;
        let state = match state {
            PairingState::Waiting { .. } if inner.pairing_polls > 1 => {
                let done = PairingState::Done {
                    account: AccountId::new_unchecked(ACCOUNT),
                    person: PersonId::new_unchecked(PERSON),
                };
                inner.pairing = Some(done.clone());
                let relay = inner
                    .account
                    .as_ref()
                    .map(|a| a.relay.clone())
                    .unwrap_or_else(|| "https://relay.example".into());
                inner.account = Some(AccountStatus {
                    account: AccountId::new_unchecked(ACCOUNT),
                    relay,
                    connected: true,
                    last_heard: Some(inner.now()),
                    revoked: false,
                });
                inner.relay_error = None;
                if let Some(me) = inner.devices.iter_mut().find(|d| d.this_device) {
                    me.valid = true;
                }
                done
            }
            state => state,
        };
        Ok(state)
    }

    async fn set_time_relay(&self, request: SetTimeRelay) -> Result<ClockStatus, ApiError> {
        let mut inner = self.called("set_time_relay");
        inner.time_relay = request.relay;
        Ok(inner.clock_status())
    }

    async fn cancel_pairing(&self) -> Result<PairingCancelled, ApiError> {
        let mut inner = self.called("cancel_pairing");
        match inner.pairing.take() {
            Some(PairingState::Waiting { code, .. }) => Ok(PairingCancelled {
                code,
                withdrawn: true,
            }),
            other => {
                inner.pairing = other;
                Err(ApiError::not_found("no pairing is waiting"))
            }
        }
    }

    async fn inspect_pairing(&self, request: InspectPairing) -> Result<PairingPreview, ApiError> {
        let inner = self.called("inspect_pairing");
        if inner.account.is_none() {
            return Err(ApiError::unavailable("this device has no account"));
        }
        let code = request.code.trim().to_ascii_uppercase();
        inner
            .waiting_pairings
            .get(&code)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no client is waiting with that code"))
    }

    async fn accept_pairing(&self, request: AcceptPairing) -> Result<PairingAccepted, ApiError> {
        let code = request.code.trim().to_ascii_uppercase();
        let preview = {
            let inner = self.called("accept_pairing");
            if inner.account.is_none() {
                return Err(ApiError::unavailable("this device has no account"));
            }
            inner
                .waiting_pairings
                .get(&code)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no client is waiting with that code"))?
        };
        let PairingPreview {
            client: client_id,
            name,
            kind: claimed_kind,
        } = preview;
        let kind = request.kind.unwrap_or(ClientKind::Device);
        if kind != claimed_kind {
            return Err(ApiError::bad_request(format!(
                "pairing request claims kind {claimed_kind:?}, not {kind:?}"
            )));
        }
        let grant_summary = if kind == ClientKind::Device {
            if request.grant.is_some() {
                return Err(ApiError::bad_request(
                    "device grants always have full access; omit grant for devices",
                ));
            }
            full_device_grant()
        } else {
            let spec = request.grant.unwrap_or_default();
            for class in &spec.write {
                if !matches!(class, StreamClass::Ext | StreamClass::Rules) {
                    return Err(ApiError::bad_request(format!(
                        "apps and agents may only write to ext or rules streams, not {class:?}"
                    )));
                }
            }
            if let Some(exp) = spec.expires_at {
                if exp <= self.now() {
                    return Err(ApiError::bad_request("grant expiry must be in the future"));
                }
            }
            GrantSummary::from_spec(&spec)
        };
        let mut inner = self.lock();
        inner.waiting_pairings.remove(&code);
        let info = DeviceInfo {
            id: client_id.clone(),
            kind,
            name: name.clone(),
            person: PersonId::new_unchecked(PERSON),
            this_device: false,
            valid: true,
            last_heartbeat: None,
            capabilities: None,
            grant: Some(grant_summary.clone()),
        };
        if let Some(existing) = inner.devices.iter_mut().find(|d| d.id == client_id) {
            *existing = info;
        } else {
            inner.devices.push(info);
        }
        Ok(PairingAccepted {
            device: client_id,
            name,
            kind: Some(kind),
            grant: Some(grant_summary),
        })
    }

    async fn devices(&self) -> Result<Devices, ApiError> {
        let inner = self.called("devices");
        Ok(Devices {
            devices: inner.devices.clone(),
        })
    }

    async fn revoke_device(&self, device: ClientId) -> Result<DeviceRevoked, ApiError> {
        let mut inner = self.called("revoke_device");
        if inner.account.is_none() {
            return Err(ApiError::unavailable("this device has no account"));
        }
        let entry = inner
            .devices
            .iter_mut()
            .find(|d| d.id == device)
            .ok_or_else(|| ApiError::not_found(format!("no client {device}")))?;
        if entry.this_device {
            return Err(ApiError::bad_request("a device can't revoke itself"));
        }
        entry.valid = false;
        Ok(DeviceRevoked {
            device,
            revoked_at: inner.now(),
        })
    }

    async fn releases(&self) -> Result<Releases, ApiError> {
        let mut inner = self.called("releases");
        let now = inner.now();
        for missing in &mut inner.missing {
            missing.blocking = missing.released_at.is_none_or(|at| at > now);
        }
        Ok(Releases {
            missing: inner.missing.clone(),
            releases: inner.releases.clone(),
        })
    }

    async fn release_device(&self, device: ClientId) -> Result<ReleaseStarted, ApiError> {
        let mut inner = self.called("release_device");
        if inner.account.is_none() {
            return Err(ApiError::unavailable("this device has no account"));
        }
        let now = inner.now();
        let entry = inner
            .devices
            .iter_mut()
            .find(|d| d.id == device)
            .ok_or_else(|| ApiError::not_found(format!("no client {device}")))?;
        if entry.this_device || entry.kind != ClientKind::Device {
            return Err(ApiError::bad_request(
                "only another device's missing rules can be given up",
            ));
        }
        entry.valid = false;
        let name = entry.name.clone();
        let at = now.plus(killjoy_model::RELEASE_DELAY_MS);
        for missing in inner.missing.iter_mut().filter(|m| m.device == device) {
            missing.revoked = true;
            missing.released_at = Some(missing.released_at.map_or(at, |was| was.min(at)));
        }
        drop(inner);
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Release(killjoy_model::Release {
                client: device.clone(),
                rules: killjoy_model::RulesLog {
                    count: 0,
                    hash: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into(),
                },
            })
            .to_body(now),
        );
        let mut inner = self.lock();
        let by_name = inner
            .devices
            .iter()
            .find(|d| d.this_device)
            .map(|d| d.name.clone())
            .unwrap_or_default();
        inner.releases.push(ReleaseInfo {
            event: event.id.clone(),
            device: device.clone(),
            device_name: name,
            by: ClientId::new_unchecked(DEVICE),
            by_name,
            requested: Some(now),
            at: Some(at),
            counts_here: true,
            cancelled: false,
            can_cancel: true,
        });
        drop(inner);
        self.notify(WatchMessage::Rules);
        Ok(ReleaseStarted {
            event: event.id,
            device,
            revoked_at: now,
            at: Some(at),
        })
    }

    async fn cancel_release(&self, release: EventId) -> Result<Recorded, ApiError> {
        let mut inner = self.called("cancel_release");
        let now = inner.now();
        let entry = inner
            .releases
            .iter_mut()
            .find(|r| r.event == release && r.at.is_none_or(|at| at > now))
            .ok_or_else(|| ApiError::not_found(format!("no pending release {release}")))?;
        entry.cancelled = true;
        entry.can_cancel = false;
        let device = entry.device.clone();
        let still: Option<TimeMs> = inner
            .releases
            .iter()
            .filter(|r| r.device == device && r.counts_here && !r.cancelled)
            .filter_map(|r| r.at)
            .min();
        for missing in inner.missing.iter_mut().filter(|m| m.device == device) {
            missing.released_at = still;
        }
        drop(inner);
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Cancel(killjoy_model::Cancel { retire: release }).to_body(self.now()),
        );
        self.notify(WatchMessage::Rules);
        Ok(Recorded { event: event.id })
    }

    async fn usage_summary(&self, query: UsageSummaryQuery) -> Result<UsageSummary, ApiError> {
        let inner = self.called("usage_summary");
        let mut groups: BTreeMap<Option<String>, u64> = BTreeMap::new();
        for interval in derived_usage_in(&inner.events, query.from, query.to, query.active) {
            let key = query.group_by.key(&interval.usage, &interval.device);
            *groups.entry(key).or_default() += u64::from(interval.usage.seconds);
        }
        let mut groups: Vec<UsageGroup> = groups
            .into_iter()
            .map(|(key, seconds)| UsageGroup {
                name: match query.group_by {
                    GroupBy::Device => inner
                        .devices
                        .iter()
                        .find(|d| Some(d.id.as_str()) == key.as_deref())
                        .map(|d| d.name.clone()),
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

    async fn usage_detail(&self, query: UsageDetailQuery) -> Result<UsageDetail, ApiError> {
        let inner = self.called("usage_detail");
        let mut intervals: Vec<Interval> =
            derived_usage_in(&inner.events, query.from, query.to, query.active)
                .into_iter()
                .filter(|interval| {
                    query.device.as_ref().is_none_or(|d| *d == interval.device)
                        && query
                            .app
                            .as_ref()
                            .is_none_or(|a| interval.usage.app.as_ref() == Some(a))
                        && query
                            .service
                            .as_ref()
                            .is_none_or(|s| interval.usage.service.as_ref() == Some(s))
                        && query
                            .category
                            .as_ref()
                            .is_none_or(|c| interval.usage.category.as_ref() == Some(c))
                })
                .collect();
        intervals.sort_by_key(|i| (i.start, i.event.clone()));
        let limit = query.limit.unwrap_or(1000) as usize;
        let skip = intervals.len().saturating_sub(limit);
        Ok(UsageDetail {
            intervals: intervals.split_off(skip),
        })
    }

    async fn events(&self, query: EventsQuery) -> Result<Events, ApiError> {
        let inner = self.called("events");
        let mut events: Vec<StoredEvent> = inner
            .events
            .iter()
            .filter(|e| query.matches(e))
            .cloned()
            .collect();
        events.sort_by(|a, b| a.body.time.cmp(&b.body.time).then(a.id.cmp(&b.id)));
        if query.order == Some(Order::Desc) {
            events.reverse();
        }
        events.truncate(query.effective_limit());
        Ok(Events { events })
    }

    async fn add_event(&self, event: NewEvent) -> Result<Recorded, ApiError> {
        drop(self.called("add_event"));
        let body = Body {
            kind: event.kind,
            time: event.time.unwrap_or_else(|| self.now()),
            data: event.data,
        };
        Ok(Recorded {
            event: self.record(StreamClass::Ext, body).id,
        })
    }

    async fn watch(&self) -> Result<WatchStream, ApiError> {
        drop(self.called("watch"));
        let receiver = self.watchers.subscribe();
        Ok(stream::unfold(receiver, |mut receiver| async move {
            loop {
                match receiver.recv().await {
                    Ok(message) => return Some((message, receiver)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        })
        .boxed())
    }

    async fn rules(&self) -> Result<Rules, ApiError> {
        let inner = self.called("rules");
        let mut rules = inner.rules.clone();
        rules.sort_by(|a, b| a.rule.id.cmp(&b.rule.id));
        Ok(Rules { rules })
    }

    async fn explain_rule(&self, id: RuleId) -> Result<RuleExplanation, ApiError> {
        let inner = self.called("explain_rule");
        let state = inner
            .rules
            .iter()
            .find(|r| r.rule.id == id)
            .ok_or_else(|| ApiError::not_found(format!("no rule {id}")))?;
        let at = inner.now();
        if state.unreadable {
            return Ok(RuleExplanation {
                rule: id,
                at,
                aggregates: Vec::new(),
            });
        }
        let me = ClientId::new_unchecked(DEVICE);
        let names: BTreeMap<ClientId, String> = inner
            .devices
            .iter()
            .map(|d| (d.id.clone(), d.name.clone()))
            .collect();
        let mut list = Vec::new();
        collect_aggregates(&state.rule.when, &mut list);
        if let Some(unless) = &state.rule.unless {
            collect_aggregates(&unless.when, &mut list);
        }
        let mut aggregates = Vec::new();
        for (idx, agg) in list.into_iter().enumerate() {
            if matches!(agg.source, Source::Events { .. }) {
                continue;
            }
            let (window_start, window_end) = fake_window(&state.rule.time, agg.window, at);
            let end = window_end.unwrap_or(at);
            let shared = agg.scope == Scope::Shared
                && matches!(agg.window, Window::Day | Window::Week | Window::Hour);
            let mut counted = Vec::new();
            let mut other_counted = Vec::new();
            let mut own_ms = 0i64;
            let mut own_whole = 0u64;
            let mut other_totals: BTreeMap<ClientId, f64> = BTreeMap::new();
            match agg.source {
                Source::TargetSeconds | Source::TargetItems => {
                    let seconds = agg.source == Source::TargetSeconds;
                    for iv in derived_usage_in(&inner.events, window_start, end, false) {
                        if !shared && iv.device != me {
                            continue;
                        }
                        let items = iv.usage.items.unwrap_or(0);
                        if !seconds && items == 0 {
                            continue;
                        }
                        let activity = killjoy_engine::Activity {
                            app: iv.usage.app.clone(),
                            domain: iv.usage.domain.clone(),
                            service: iv.usage.service.clone(),
                            category: iv.usage.category.clone(),
                            section: iv.usage.section.clone(),
                            local: None,
                        };
                        let matched = match &state.rule.target {
                            Target::Any(ms) => ms.iter().any(|m| matches_activity(m, &activity)),
                            Target::AllExcept(ms) => {
                                !ms.iter().any(|m| matches_activity(m, &activity))
                            }
                        };
                        if !matched {
                            continue;
                        }
                        let is_me = iv.device == me;
                        let piece = CountedPiece {
                            event: iv.event,
                            device: (!is_me).then(|| iv.device.clone()),
                            start: iv.start,
                            end: iv.end,
                            items,
                            basis: iv.basis,
                            app: iv.usage.app,
                            domain: iv.usage.domain,
                            service: iv.usage.service,
                            category: iv.usage.category,
                            section: iv.usage.section,
                        };
                        if is_me {
                            if seconds {
                                own_ms += piece.end.since(piece.start);
                            } else {
                                own_whole += u64::from(items);
                            }
                            counted.push(piece);
                        } else {
                            let delta = if seconds {
                                piece.end.since(piece.start) as f64 / 1000.0
                            } else {
                                f64::from(items)
                            };
                            *other_totals.entry(iv.device).or_default() += delta;
                            other_counted.push(piece);
                        }
                    }
                }
                Source::TargetOpens => {
                    for ev in &inner.events {
                        if ev.body.kind != "core/session"
                            || ev.body.time < window_start
                            || ev.body.time >= end
                        {
                            continue;
                        }
                        if !shared && ev.sender != me {
                            continue;
                        }
                        let Ok(Some(CoreEvent::Session(s))) = CoreEvent::from_body(&ev.body) else {
                            continue;
                        };
                        if s.kind != SessionKind::Open {
                            continue;
                        }
                        // The front moved into the target.
                        let matches = |front: &killjoy_model::Front| {
                            let activity = killjoy_engine::Activity {
                                app: front.app.clone(),
                                domain: front.domain.clone(),
                                service: front.service.clone(),
                                category: front.category.clone(),
                                section: front.section.clone(),
                                local: None,
                            };
                            match &state.rule.target {
                                Target::Any(ms) => {
                                    ms.iter().any(|m| matches_activity(m, &activity))
                                }
                                Target::AllExcept(ms) => {
                                    !ms.iter().any(|m| matches_activity(m, &activity))
                                }
                            }
                        };
                        if !matches(&s.front()) || s.from.as_ref().is_some_and(matches) {
                            continue;
                        }
                        let is_me = ev.sender == me;
                        let piece = CountedPiece {
                            event: ev.id.clone(),
                            device: (!is_me).then(|| ev.sender.clone()),
                            start: ev.body.time,
                            end: ev.body.time,
                            items: 0,
                            basis: None,
                            app: s.app,
                            domain: s.domain,
                            service: s.service,
                            category: s.category,
                            section: s.section,
                        };
                        if is_me {
                            own_whole += 1;
                            counted.push(piece);
                        } else {
                            *other_totals.entry(ev.sender.clone()).or_default() += 1.0;
                            other_counted.push(piece);
                        }
                    }
                }
                Source::Events { .. } => {}
            }
            let own = if agg.source == Source::TargetSeconds {
                own_ms as f64 / 1000.0
            } else {
                own_whole as f64
            };
            let mut contributions: Vec<DeviceContribution> = other_totals
                .into_iter()
                .filter(|(_, value)| *value > 0.0)
                .map(|(device, value)| DeviceContribution {
                    name: names.get(&device).cloned(),
                    this_device: false,
                    device,
                    value,
                })
                .collect();
            contributions.sort_by(|a, b| b.value.total_cmp(&a.value));
            let value = own + contributions.iter().map(|c| c.value).sum::<f64>();
            aggregates.push(AggregateExplanation {
                index: idx as u32,
                source: agg.source.clone(),
                limit: agg.value,
                window_start,
                window_end,
                value,
                own,
                contributions,
                counted,
                other_counted,
            });
        }
        Ok(RuleExplanation {
            rule: id,
            at,
            aggregates,
        })
    }

    async fn add_rule(&self, rule: NewRule) -> Result<RuleAdded, ApiError> {
        drop(self.called("add_rule"));
        let rule = rule.into_rule(self.new_rule_id(), &PersonId::new_unchecked(PERSON))?;
        self.add(rule)
    }

    async fn add_from_template(&self, template: Template) -> Result<RuleAdded, ApiError> {
        drop(self.called("add_from_template"));
        let rule = template.into_rule(
            self.new_rule_id(),
            PersonId::new_unchecked(PERSON),
            self.now(),
        )?;
        self.add(rule)
    }

    /// Uses a rule's way through as the node would, without the node's
    /// checks of time and earning: the use must be the rule's kind and the
    /// cap must have room. A pass or a claim opens the rule at once for its
    /// time; an ask waits.
    async fn use_way(&self, id: RuleId, use_: WayUse) -> Result<WayUsed, ApiError> {
        let inner = self.called("use_way");
        let way = inner
            .rules
            .iter()
            .find(|r| r.rule.id == id && r.retired.is_none())
            .ok_or_else(|| ApiError::not_found("That rule no longer applies."))?
            .way_through
            .clone()
            .ok_or_else(|| ApiError::bad_request("This rule has no way through."))?;
        drop(inner);
        if WayUse::of(&way.way.how) != Some(use_) {
            return Err(ApiError::bad_request("This rule doesn't open that way."));
        }
        if way.opens_at.is_some() {
            return Err(ApiError::conflict("You've already asked."));
        }
        let cap = match way.way.how {
            WayHow::Earn { .. } => Some(1),
            _ => way.way.cap.map(|cap| cap.count),
        };
        if cap.is_some_and(|cap| way.used.unwrap_or(0) >= cap) {
            return Err(ApiError::conflict("None left."));
        }
        let at = self.now();
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Attestation(Attestation {
                kind: match use_ {
                    WayUse::Claim => Attestation::EARNED,
                    _ => Attestation::PASS,
                }
                .into(),
                subject: Some(id.to_string()),
                value: None,
                detail: None,
                day: None,
            })
            .to_body(at),
        );
        let mut inner = self.lock();
        let state = inner
            .rules
            .iter_mut()
            .find(|r| r.rule.id == id)
            .ok_or_else(|| ApiError::not_found("That rule no longer applies."))?;
        let mut way = way;
        if cap.is_some() {
            way.used = Some(way.used.unwrap_or(0) + 1);
        }
        let opens = TimeMs::MINUTE * i64::from(way.way.opens_minutes);
        match way.way.how {
            WayHow::Ask { wait_minutes } if wait_minutes > 0 => {
                way.opens_at = Some(at.plus(TimeMs::MINUTE * i64::from(wait_minutes)));
            }
            _ => {
                state.in_force = false;
                state.lifted = true;
                state.lifted_until = Some(at.plus(opens));
            }
        }
        state.way_through = Some(way.clone());
        drop(inner);
        self.notify(WatchMessage::Rules);
        Ok(WayUsed {
            event: event.id,
            way,
        })
    }

    async fn accept_rule(&self, id: RuleId) -> Result<RuleAccepted, ApiError> {
        let inner = self.called("accept_rule");
        let person = PersonId::new_unchecked(PERSON);
        let state = inner
            .rules
            .iter()
            .find(|r| r.rule.id == id && r.awaiting_acceptance && r.rule.subject == person)
            .cloned()
            .ok_or_else(|| ApiError::not_found(format!("no rule {id} waits for you")))?;
        drop(inner);
        let at_now = self.now();
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Attestation(Attestation::accept(&state.event)).to_body(at_now),
        );
        let mut inner = self.lock();
        if let Some(rule) = inner.rules.iter_mut().find(|r| r.rule.id == id) {
            rule.awaiting_acceptance = false;
            rule.accepted = Some(event.received.unwrap_or(at_now));
        }
        drop(inner);
        self.notify(WatchMessage::Rules);
        Ok(RuleAccepted {
            event: event.id,
            rule_event: state.event,
        })
    }

    async fn retire_rule(&self, id: RuleId) -> Result<RetireStarted, ApiError> {
        let inner = self.called("retire_rule");
        let state = inner
            .rules
            .iter()
            .find(|r| r.rule.id == id)
            .cloned()
            .ok_or_else(|| ApiError::not_found(format!("no rule {id}")))?;
        drop(inner);
        if state.retired.is_some() {
            return Err(ApiError::conflict(format!("rule {id} is already retired")));
        }
        let at_now = self.now();
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Retire(Retire { rule: id.clone() }).to_body(at_now),
        );
        let requested = event.received.unwrap_or(at_now);
        let terms = &state.rule.retire;
        let delay = i64::try_from(terms.delay_ms).unwrap_or(i64::MAX);
        let at = match state.rule.kind {
            RuleKind::Allow => requested,
            RuleKind::Block => requested
                .plus(delay)
                .max(terms.not_before.unwrap_or(requested)),
        };
        let needs_approval = state.rule.kind == RuleKind::Block && terms.approver.is_some();
        let mut inner = self.lock();
        if let Some(rule) = inner.rules.iter_mut().find(|r| r.rule.id == id) {
            if state.rule.kind == RuleKind::Allow {
                rule.retired = Some(at);
                rule.in_force = false;
            } else {
                rule.retiring.push(Retirement {
                    event: event.id.clone(),
                    requested: Some(requested),
                    at: (!needs_approval).then_some(at),
                    needs_approval,
                });
            }
        }
        drop(inner);
        self.notify(WatchMessage::Rules);
        Ok(RetireStarted {
            event: event.id,
            at: (!needs_approval).then_some(at),
            needs_approval,
        })
    }

    async fn cancel_retirement(&self, retire: EventId) -> Result<Recorded, ApiError> {
        let mut inner = self.called("cancel_retirement");
        let rule = inner
            .rules
            .iter_mut()
            .find(|r| r.retiring.iter().any(|p| p.event == retire))
            .ok_or_else(|| ApiError::not_found(format!("no pending retirement {retire}")))?;
        rule.retiring.retain(|p| p.event != retire);
        drop(inner);
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Cancel(killjoy_model::Cancel { retire }).to_body(self.now()),
        );
        self.notify(WatchMessage::Rules);
        Ok(Recorded { event: event.id })
    }

    async fn change_mapping(&self, mapping: Mapping) -> Result<Recorded, ApiError> {
        drop(self.called("change_mapping"));
        mapping
            .validate()
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Mapping(mapping).to_body(self.now()),
        );
        Ok(Recorded { event: event.id })
    }

    async fn places(&self) -> Result<Places, ApiError> {
        let inner = self.called("places");
        let mut by_place: BTreeMap<String, BTreeMap<PlaceZoneKey, (MappingOp, PlaceZone, TimeMs)>> =
            BTreeMap::new();
        for ev in &inner.events {
            if let Ok(Some(CoreEvent::Place(p))) = CoreEvent::from_body(&ev.body) {
                let at = ev.received.unwrap_or(ev.body.time);
                by_place
                    .entry(p.name)
                    .or_default()
                    .insert(p.zone.key(), (p.op, p.zone, at));
            }
        }
        let places = by_place
            .into_iter()
            .filter_map(|(name, zones)| {
                let active: Vec<PlaceZoneView> = zones
                    .into_values()
                    .filter(|(op, _, _)| *op == MappingOp::Add)
                    .map(|(_, zone, at)| PlaceZoneView {
                        zone,
                        matched: false,
                        added_at: Some(at),
                        removing_at: None,
                    })
                    .collect();
                if active.is_empty() {
                    return None;
                }
                Some(PlaceView {
                    name,
                    zones: active,
                    inside: false,
                    rule_count: 0,
                })
            })
            .collect();
        Ok(Places { places })
    }

    async fn change_place(&self, place: Place) -> Result<Recorded, ApiError> {
        drop(self.called("change_place"));
        place
            .validate()
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Place(place).to_body(self.now()),
        );
        self.notify(WatchMessage::Rules);
        Ok(Recorded { event: event.id })
    }

    async fn context(&self) -> Result<ContextResponse, ApiError> {
        let inner = self.called("context");
        let mut entries: BTreeMap<String, ContextEntryView> = BTreeMap::new();
        let mut locations: BTreeMap<ClientId, LocationFixView> = BTreeMap::new();
        let me = ClientId::new_unchecked(DEVICE);
        for ev in &inner.events {
            match CoreEvent::from_body(&ev.body) {
                Ok(Some(CoreEvent::Context(c))) if ev.sender == me => {
                    entries.insert(
                        c.key.clone(),
                        ContextEntryView {
                            key: c.key,
                            value: c.value,
                            observed_at: ev.body.time,
                        },
                    );
                }
                Ok(Some(CoreEvent::Location(loc))) => {
                    locations.insert(
                        ev.sender.clone(),
                        LocationFixView {
                            device: ev.sender.clone(),
                            device_name: if ev.sender == me {
                                "this device".into()
                            } else {
                                String::new()
                            },
                            this_device: ev.sender == me,
                            lat: loc.lat,
                            lon: loc.lon,
                            accuracy_m: loc.accuracy_m,
                            observed_at: ev.received.unwrap_or(ev.body.time),
                        },
                    );
                }
                _ => {}
            }
        }
        Ok(ContextResponse {
            entries: entries.into_values().collect(),
            locations: locations.into_values().collect(),
            inside_places: Vec::new(),
            needs_location: false,
        })
    }

    async fn decide(&self, query: DecideQuery) -> Result<Decision, ApiError> {
        let inner = self.called("decide");
        let restrictions = inner
            .rules
            .iter()
            .filter(|r| r.rule.kind == RuleKind::Block && r.in_force && r.retired.is_none())
            .filter(|r| match &r.rule.target {
                Target::Any(matchers) => matchers.iter().any(|m| matches(m, &query)),
                Target::AllExcept(matchers) => !matchers.iter().any(|m| matches(m, &query)),
            })
            .map(|r| killjoy_engine::Restriction {
                rule: r.rule.id.clone(),
                action: r.rule.action.clone(),
            })
            .collect();
        let activity = killjoy_engine::Activity {
            app: query.app,
            domain: query.domain,
            ..Default::default()
        };
        Ok(Decision::new(
            activity,
            killjoy_engine::Decision { restrictions },
        ))
    }

    async fn attest(&self, attestation: Attestation) -> Result<Recorded, ApiError> {
        drop(self.called("attest"));
        if Attestation::WAYS_THROUGH.contains(&attestation.kind.as_str()) {
            return Err(ApiError::bad_request(
                "the use of a way through goes through POST /rules/{id}/way",
            ));
        }
        let event = self.record(
            StreamClass::State,
            CoreEvent::Attestation(attestation).to_body(self.now()),
        );
        Ok(Recorded { event: event.id })
    }

    async fn browser_observation(
        &self,
        observation: BrowserObservation,
    ) -> Result<BrowserDecision, ApiError> {
        self.called("browser_observation")
            .browser_observations
            .push(observation.clone());
        self.browser_decide(observation).await
    }

    async fn browser_decide(
        &self,
        observation: BrowserObservation,
    ) -> Result<BrowserDecision, ApiError> {
        let inner = self.called("browser_decide");

        if let Some(decision) = inner
            .browser_decisions
            .get(&(observation.domain.clone(), observation.section.clone()))
            .or_else(|| {
                inner
                    .browser_decisions
                    .get(&(observation.domain.clone(), None))
            })
        {
            return Ok(decision.clone());
        }

        let labels = killjoy_catalog::Catalog::builtin()
            .labels(Some(&observation.browser), observation.domain.as_deref());
        let activity = killjoy_engine::Activity {
            app: Some(observation.browser.clone()),
            domain: observation.domain.clone(),
            service: labels.service,
            category: labels.category,
            section: observation.section.clone(),
            local: None,
        };

        let mut restrictions = Vec::new();
        let mut hidden_sections = Vec::new();
        for state in inner
            .rules
            .iter()
            .filter(|r| r.rule.kind == RuleKind::Block && r.in_force && r.retired.is_none())
        {
            if state
                .rule
                .action
                .iter()
                .any(|a| matches!(a, killjoy_model::Action::HideSection))
            {
                if let Target::Any(matchers) = &state.rule.target {
                    for matcher in matchers {
                        if let Matcher::Section { service, section } = matcher {
                            if activity.service.as_deref() == Some(service.as_str())
                                && !hidden_sections.contains(section)
                            {
                                hidden_sections.push(section.clone());
                            }
                        }
                    }
                }
            }
            let matched = match &state.rule.target {
                Target::Any(matchers) => matchers.iter().any(|m| matches_activity(m, &activity)),
                Target::AllExcept(matchers) => {
                    !matchers.iter().any(|m| matches_activity(m, &activity))
                }
            };
            if matched {
                let ends_at = match &state.rule.when {
                    killjoy_model::Condition::Between { to, .. } => Some(*to),
                    _ => state.retiring.first().and_then(|r| r.at),
                };
                let reason = Some(describe_condition(&state.rule.when));
                restrictions.push(BrowserRestriction {
                    rule: state.rule.id.clone(),
                    name: state.rule.name.clone(),
                    reason,
                    action: state.rule.action.clone(),
                    ends_at,
                });
            }
        }
        restrictions.sort_by(|a, b| a.rule.cmp(&b.rule));

        Ok(BrowserDecision {
            allowed: restrictions.is_empty(),
            activity,
            restrictions,
            hidden_sections,
        })
    }

    async fn browser_heartbeat(
        &self,
        heartbeat: BrowserHeartbeat,
    ) -> Result<BrowserHeartbeatAck, ApiError> {
        let mut inner = self.called("browser_heartbeat");
        inner.browser_heartbeats.push(heartbeat);
        Ok(BrowserHeartbeatAck {
            now: inner.now(),
            can_decide: true,
        })
    }

    async fn proposals(&self) -> Result<Proposals, ApiError> {
        let inner = self.called("proposals");
        let answered: std::collections::BTreeSet<String> = inner
            .events
            .iter()
            .filter(|e| e.stream_class == StreamClass::State && e.body.kind == "core/attestation")
            .filter_map(|e| match CoreEvent::from_body(&e.body) {
                Ok(Some(CoreEvent::Attestation(a)))
                    if matches!(a.kind.as_str(), "proposal_accepted" | "proposal_declined") =>
                {
                    a.subject
                }
                _ => None,
            })
            .collect();
        let mut proposals = Vec::new();
        for event in &inner.events {
            if event.body.kind != "core/proposal" || answered.contains(event.id.as_str()) {
                continue;
            }
            let Ok(Some(CoreEvent::Proposal(proposal))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            let sender = inner.devices.iter().find(|d| d.id == event.sender);
            proposals.push(ProposalItem {
                event: event.id.clone(),
                sender: event.sender.clone(),
                sender_name: sender.map(|d| d.name.clone()),
                sender_kind: sender.map(|d| d.kind),
                time: event.body.time,
                received: event.received,
                mapping_effect: proposal
                    .mapping
                    .as_ref()
                    .map(|m| demo_mapping_effect(&inner.rules, m)),
                proposal,
            });
        }
        Ok(Proposals { proposals })
    }

    async fn accept_proposal(&self, event_id: EventId) -> Result<ProposalAccepted, ApiError> {
        let proposal = {
            let inner = self.called("accept_proposal");
            let ev = inner
                .events
                .iter()
                .find(|e| e.id == event_id && e.body.kind == "core/proposal")
                .cloned()
                .ok_or_else(|| ApiError::not_found(format!("no proposal {event_id}")))?;
            let already = inner.events.iter().any(|e| {
                e.stream_class == StreamClass::State
                    && matches!(
                        CoreEvent::from_body(&e.body),
                        Ok(Some(CoreEvent::Attestation(a)))
                            if matches!(a.kind.as_str(), "proposal_accepted" | "proposal_declined")
                                && a.subject.as_deref() == Some(event_id.as_str())
                    )
            });
            if already {
                return Err(ApiError::conflict(format!(
                    "proposal {event_id} has already been answered"
                )));
            }
            let Ok(Some(CoreEvent::Proposal(p))) = CoreEvent::from_body(&ev.body) else {
                return Err(ApiError::not_found(format!("no proposal {event_id}")));
            };
            p
        };
        let added = if let Some(rule) = proposal.add {
            Some(self.add(rule)?)
        } else {
            None
        };
        let retired = if let Some(rule_id) = proposal.retire {
            Some(self.retire_rule(rule_id).await?)
        } else {
            None
        };
        let mapped = if let Some(mapping) = proposal.mapping {
            Some(self.change_mapping(mapping).await?)
        } else {
            None
        };
        let att = self.record(
            StreamClass::State,
            CoreEvent::Attestation(Attestation {
                kind: "proposal_accepted".into(),
                subject: Some(event_id.to_string()),
                value: None,
                detail: None,
                day: None,
            })
            .to_body(self.now()),
        );
        Ok(ProposalAccepted {
            proposal: event_id,
            event: att.id,
            added,
            retired,
            mapped,
            placed: None,
        })
    }

    async fn decline_proposal(
        &self,
        event_id: EventId,
        request: DeclineProposal,
    ) -> Result<Recorded, ApiError> {
        {
            let inner = self.called("decline_proposal");
            if !inner
                .events
                .iter()
                .any(|e| e.id == event_id && e.body.kind == "core/proposal")
            {
                return Err(ApiError::not_found(format!("no proposal {event_id}")));
            }
            let already = inner.events.iter().any(|e| {
                e.stream_class == StreamClass::State
                    && matches!(
                        CoreEvent::from_body(&e.body),
                        Ok(Some(CoreEvent::Attestation(a)))
                            if matches!(a.kind.as_str(), "proposal_accepted" | "proposal_declined")
                                && a.subject.as_deref() == Some(event_id.as_str())
                    )
            });
            if already {
                return Err(ApiError::conflict(format!(
                    "proposal {event_id} has already been answered"
                )));
            }
        }
        let att = self.record(
            StreamClass::State,
            CoreEvent::Attestation(Attestation {
                kind: "proposal_declined".into(),
                subject: Some(event_id.to_string()),
                value: None,
                detail: request.reason,
                day: None,
            })
            .to_body(self.now()),
        );
        Ok(Recorded { event: att.id })
    }

    async fn request_unlock(
        &self,
        id: RuleId,
        request: RequestUnlock,
    ) -> Result<UnlockRequestCreated, ApiError> {
        let ttl = request
            .expires_in_ms
            .unwrap_or(DEFAULT_UNLOCK_REQUEST_TTL_MS);
        if !(MIN_UNLOCK_REQUEST_TTL_MS..=MAX_UNLOCK_REQUEST_TTL_MS).contains(&ttl) {
            return Err(ApiError::bad_request(
                "expires_in_ms must be between 1 minute and 24 hours",
            ));
        }
        let note = request.note.and_then(|s| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        });
        if note
            .as_deref()
            .is_some_and(|n| n.chars().count() > MAX_UNLOCK_NOTE_CHARS)
        {
            return Err(ApiError::bad_request(format!(
                "note must be at most {MAX_UNLOCK_NOTE_CHARS} characters"
            )));
        }
        let inner = self.called("request_unlock");
        let state = inner
            .rules
            .iter()
            .find(|r| r.rule.id == id && r.retired.is_none())
            .cloned()
            .ok_or_else(|| ApiError::not_found("That rule no longer applies."))?;
        let way = state
            .way_through
            .clone()
            .ok_or_else(|| ApiError::bad_request("This rule does not use approval unlocks."))?;
        let WayHow::Approval {
            ref approver,
            ref condition,
        } = way.way.how
        else {
            return Err(ApiError::bad_request(
                "This rule does not use approval unlocks.",
            ));
        };
        if way.open_request.is_some() {
            return Err(ApiError::conflict(
                "An unlock request is already open for this rule.",
            ));
        }
        let approver = approver.clone();
        let condition = condition.clone();
        let at = inner.now();
        let expires_at = at.plus(i64::try_from(ttl).unwrap_or(i64::MAX));
        drop(inner);

        let ev = self.record(
            StreamClass::Rules,
            CoreEvent::UnlockRequest(UnlockRequest {
                rule: id.clone(),
                note: note.clone(),
                expires_at,
            })
            .to_body(at),
        );
        let mut inner = self.lock();
        let view = UnlockRequestView {
            event: ev.id.clone(),
            rule: id.clone(),
            rule_name: state.rule.name.clone(),
            target_summary: format!("{:?}", state.rule.target),
            requester: state.rule.subject.clone(),
            requester_device: ClientId::new_unchecked(DEVICE),
            requester_device_name: Some("laptop".into()),
            approver: approver.clone(),
            approver_name: match &approver {
                Approver::Client { client } => inner
                    .devices
                    .iter()
                    .find(|d| d.id == *client)
                    .map(|d| d.name.clone()),
                Approver::Person { .. } => None,
            },
            approver_valid: true,
            condition,
            opens_minutes: way.way.opens_minutes,
            cap: way.way.cap,
            used: way.used,
            note,
            requested_at: at,
            received: ev.received,
            expires_at,
            status: UnlockRequestStatus::Open,
            answer: None,
            can_answer: false,
        };
        let mut next_way = way;
        next_way.open_request = Some(view);
        if let Some(r) = inner.rules.iter_mut().find(|r| r.rule.id == id) {
            r.way_through = Some(next_way.clone());
        }
        drop(inner);
        self.notify(WatchMessage::Rules);
        Ok(UnlockRequestCreated {
            event: ev.id,
            expires_at,
            way: next_way,
        })
    }

    async fn unlock_requests(
        &self,
        query: UnlockRequestsQuery,
    ) -> Result<UnlockRequests, ApiError> {
        let inner = self.called("unlock_requests");
        let now = inner.now();
        let me = ClientId::new_unchecked(DEVICE);
        let my_person = PersonId::new_unchecked(PERSON);

        let mut answers: BTreeMap<EventId, (EventId, ClientId, UnlockAnswer, Option<TimeMs>)> =
            BTreeMap::new();
        for ev in &inner.events {
            if let Ok(Some(CoreEvent::UnlockAnswer(ans))) = CoreEvent::from_body(&ev.body) {
                if let Some(req_id) = ans.request.clone() {
                    answers
                        .entry(req_id)
                        .or_insert_with(|| (ev.id.clone(), ev.sender.clone(), ans, ev.received));
                }
            }
        }

        let mut requests = Vec::new();
        for ev in &inner.events {
            let Ok(Some(CoreEvent::UnlockRequest(req))) = CoreEvent::from_body(&ev.body) else {
                continue;
            };
            if query.rule.as_ref().is_some_and(|r| *r != req.rule) {
                continue;
            }
            let Some(rule_state) = inner
                .rules
                .iter()
                .find(|r| r.rule.id == req.rule && r.retired.is_none())
            else {
                continue;
            };
            let Some(way) = &rule_state.way_through else {
                continue;
            };
            let WayHow::Approval {
                approver,
                condition,
            } = &way.way.how
            else {
                continue;
            };
            let answer = answers.get(&ev.id).map(|(id, by, ans, rec)| {
                let by_name = inner
                    .devices
                    .iter()
                    .find(|d| d.id == *by)
                    .map(|d| d.name.clone());
                UnlockAnswerSummary {
                    event: id.clone(),
                    by: by.clone(),
                    by_name,
                    decision: ans.decision,
                    note: ans.note.clone(),
                    received: *rec,
                }
            });
            let status = if let Some(ans) = &answer {
                match ans.decision {
                    UnlockDecision::Grant => UnlockRequestStatus::Granted,
                    UnlockDecision::Decline => UnlockRequestStatus::Declined,
                }
            } else if ev.received.is_none() {
                UnlockRequestStatus::PendingSync
            } else if now > req.expires_at {
                UnlockRequestStatus::Expired
            } else {
                UnlockRequestStatus::Open
            };
            let can_answer_rule = match approver {
                Approver::Client { client } => *client == me,
                Approver::Person { person } => *person == my_person,
            };
            let can_answer = can_answer_rule && status == UnlockRequestStatus::Open;
            if query.for_me && !can_answer_rule {
                continue;
            }
            if query.status.is_some_and(|s| s != status) {
                continue;
            }
            let requester_device_name = inner
                .devices
                .iter()
                .find(|d| d.id == ev.sender)
                .map(|d| d.name.clone());
            let approver_name = match approver {
                Approver::Client { client } => inner
                    .devices
                    .iter()
                    .find(|d| d.id == *client)
                    .map(|d| d.name.clone()),
                Approver::Person { .. } => None,
            };
            requests.push(UnlockRequestView {
                event: ev.id.clone(),
                rule: req.rule,
                rule_name: rule_state.rule.name.clone(),
                target_summary: format!("{:?}", rule_state.rule.target),
                requester: rule_state.rule.subject.clone(),
                requester_device: ev.sender.clone(),
                requester_device_name,
                approver: approver.clone(),
                approver_name,
                approver_valid: way.approver_valid.unwrap_or(true),
                condition: condition.clone(),
                opens_minutes: way.way.opens_minutes,
                cap: way.way.cap,
                used: way.used,
                note: req.note,
                requested_at: ev.body.time,
                received: ev.received,
                expires_at: req.expires_at,
                status,
                answer,
                can_answer,
            });
        }
        Ok(UnlockRequests { requests })
    }

    async fn answer_unlock_request(
        &self,
        event_id: EventId,
        answer: AnswerUnlock,
    ) -> Result<UnlockAnswered, ApiError> {
        let note = answer.note.and_then(|s| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        });
        if note
            .as_deref()
            .is_some_and(|n| n.chars().count() > MAX_UNLOCK_NOTE_CHARS)
        {
            return Err(ApiError::bad_request(format!(
                "note must be at most {MAX_UNLOCK_NOTE_CHARS} characters"
            )));
        }
        let (rule_id, opens_minutes) = {
            let inner = self.called("answer_unlock_request");
            let req_ev = inner
                .events
                .iter()
                .find(|e| e.id == event_id)
                .cloned()
                .ok_or_else(|| ApiError::not_found(format!("no unlock request {event_id}")))?;
            let Ok(Some(CoreEvent::UnlockRequest(req))) = CoreEvent::from_body(&req_ev.body) else {
                return Err(ApiError::not_found(format!("no unlock request {event_id}")));
            };
            if inner.now() > req.expires_at {
                return Err(ApiError::conflict("unlock request has expired"));
            }
            let already = inner.events.iter().any(|e| {
                matches!(
                    CoreEvent::from_body(&e.body),
                    Ok(Some(CoreEvent::UnlockAnswer(a)))
                        if a.request.as_ref() == Some(&event_id)
                )
            });
            if already {
                return Err(ApiError::conflict(
                    "unlock request has already been answered",
                ));
            }
            let opens_minutes = inner
                .rules
                .iter()
                .find(|r| r.rule.id == req.rule)
                .and_then(|r| r.way_through.as_ref())
                .map(|w| w.way.opens_minutes)
                .unwrap_or(15);
            (req.rule, opens_minutes)
        };
        let at = self.now();
        let ev = self.record(
            StreamClass::Ext,
            CoreEvent::UnlockAnswer(UnlockAnswer {
                rule: rule_id.clone(),
                request: Some(event_id.clone()),
                decision: answer.decision,
                note: note.clone(),
            })
            .to_body(at),
        );
        let lifted_until = (answer.decision == UnlockDecision::Grant)
            .then(|| at.plus(i64::from(opens_minutes) * TimeMs::MINUTE));
        let mut inner = self.lock();
        if let Some(state) = inner.rules.iter_mut().find(|r| r.rule.id == rule_id) {
            if let Some(lifted) = lifted_until {
                state.in_force = false;
                state.lifted = true;
                state.lifted_until = Some(lifted);
            }
            if let Some(way) = &mut state.way_through {
                way.open_request = None;
                way.last_answer = Some(UnlockAnswerSummary {
                    event: ev.id.clone(),
                    by: ev.sender.clone(),
                    by_name: Some("laptop".into()),
                    decision: answer.decision,
                    note,
                    received: ev.received,
                });
                if answer.decision == UnlockDecision::Grant && way.way.cap.is_some() {
                    way.used = Some(way.used.unwrap_or(0) + 1);
                }
            }
        }
        drop(inner);
        self.notify(WatchMessage::Rules);
        Ok(UnlockAnswered {
            event: ev.id,
            request: event_id,
            decision: answer.decision,
            lifted_until,
        })
    }
}

fn matches_activity(matcher: &Matcher, activity: &killjoy_engine::Activity) -> bool {
    match matcher {
        Matcher::App(app) => activity.app.as_deref() == Some(app.as_str()),
        Matcher::Domain(domain) => activity
            .domain
            .as_deref()
            .is_some_and(|d| d == domain || d.ends_with(&format!(".{domain}"))),
        Matcher::Service(service) => activity.service.as_deref() == Some(service.as_str()),
        Matcher::Category(category) => activity
            .category
            .as_deref()
            .is_some_and(|have| killjoy_model::category_covers(category, have)),
        Matcher::Section { service, section } => {
            activity.service.as_deref() == Some(service.as_str())
                && activity.section.as_deref() == Some(section.as_str())
        }
        _ => false,
    }
}

fn describe_condition(condition: &killjoy_model::Condition) -> String {
    match condition {
        killjoy_model::Condition::Always => "Blocked by rule".into(),
        killjoy_model::Condition::Aggregate(_) => "Usage limit reached".into(),
        killjoy_model::Condition::Schedule(_) => "Scheduled restriction".into(),
        killjoy_model::Condition::Between { .. } => "Active time block".into(),
        killjoy_model::Condition::Context(_) => "Context restriction".into(),
        killjoy_model::Condition::Device(_) => "Device restriction".into(),
        killjoy_model::Condition::Place(p) => format!("Blocked at {}", p.name),
        _ => "Blocked by rule".into(),
    }
}

fn collect_aggregates<'a>(condition: &'a Condition, out: &mut Vec<&'a Aggregate>) {
    match condition {
        Condition::Aggregate(a) => out.push(a),
        Condition::All(cs) | Condition::Any(cs) => {
            for c in cs {
                collect_aggregates(c, out);
            }
        }
        Condition::Not(c) => collect_aggregates(c, out),
        _ => {}
    }
}

fn fake_window(
    time: &killjoy_model::RuleTime,
    window: Window,
    now: TimeMs,
) -> (TimeMs, Option<TimeMs>) {
    let zone = "Australia/Melbourne";
    match window {
        Window::Day => {
            let start = killjoy_engine::day_start(time, zone, now)
                .unwrap_or(TimeMs(now.0 - now.0.rem_euclid(TimeMs::DAY)));
            let end = killjoy_engine::day_start(time, zone, start.plus(26 * TimeMs::HOUR))
                .unwrap_or_else(|_| start.plus(TimeMs::DAY));
            (start, Some(end))
        }
        Window::Week => {
            let start = killjoy_engine::week_start(time, zone, now)
                .unwrap_or(TimeMs(now.0 - now.0.rem_euclid(7 * TimeMs::DAY)));
            let end = killjoy_engine::week_start(time, zone, start.plus(8 * TimeMs::DAY))
                .unwrap_or_else(|_| start.plus(7 * TimeMs::DAY));
            (start, Some(end))
        }
        Window::Hour => {
            let start = TimeMs(now.0 - now.0.rem_euclid(TimeMs::HOUR));
            (start, Some(start.plus(TimeMs::HOUR)))
        }
        Window::RollingMs(ms) => {
            let ms = i64::try_from(ms).unwrap_or(i64::MAX);
            (now.minus(ms), None)
        }
        Window::Session => (now.minus(TimeMs::HOUR), None),
    }
}

fn derived_usage_in(
    events: &[StoredEvent],
    from: TimeMs,
    to: TimeMs,
    active_only: bool,
) -> Vec<Interval> {
    let earliest = from.minus(LONGEST_INTERVAL_MS);
    let mut presence: BTreeMap<ClientId, Vec<ObservedInterval<PresenceState>>> = BTreeMap::new();
    for event in events {
        if event.body.time < earliest || event.body.time >= to {
            continue;
        }
        if let Ok(Some(CoreEvent::Presence(p))) = CoreEvent::from_body(&event.body) {
            let end = event
                .body
                .time
                .plus(i64::try_from(p.duration_ms).unwrap_or(i64::MAX));
            presence
                .entry(event.sender.clone())
                .or_default()
                .push(ObservedInterval {
                    start: event.body.time,
                    end,
                    data: p.state,
                });
        }
    }

    let mut out = Vec::new();
    for event in events {
        if event.body.time < earliest || event.body.time >= to {
            continue;
        }
        match CoreEvent::from_body(&event.body) {
            Ok(Some(CoreEvent::Foreground(f))) => {
                let start = event.body.time;
                let end = start.plus(i64::try_from(f.duration_ms).unwrap_or(i64::MAX));
                let seen = presence.get(&event.sender).map_or(&[][..], Vec::as_slice);
                let items = f.items.unwrap_or(0);
                for piece in usage_pieces(start, end, f.playing(), items, seen) {
                    if active_only && piece.basis != Basis::Active {
                        continue;
                    }
                    let a = piece.start.max(from);
                    let b = piece.end.min(to);
                    let items_here = piece.items > 0 && piece.start >= from && piece.start < to;
                    if b <= a && !items_here {
                        continue;
                    }
                    let secs =
                        u32::try_from(b.since(a).max(0) / TimeMs::SECOND).unwrap_or(u32::MAX);
                    out.push(Interval {
                        event: event.id.clone(),
                        device: event.sender.clone(),
                        start: a,
                        end: b.max(a),
                        basis: Some(piece.basis),
                        usage: Usage {
                            seconds: secs,
                            app: f.app.clone(),
                            domain: f.domain.clone(),
                            service: f.service.clone(),
                            category: f.category.clone(),
                            section: f.section.clone(),
                            title: f.title.clone(),
                            items: items_here.then_some(piece.items),
                            typing: None,
                            media: f.audible.then_some(true),
                        },
                        over: None,
                    });
                }
            }
            Ok(Some(CoreEvent::Usage(usage))) if !active_only => {
                if event.body.time < from || event.body.time >= to {
                    continue;
                }
                let start = event.body.time;
                let end = start.plus(i64::from(usage.seconds) * TimeMs::SECOND);
                out.push(Interval {
                    event: event.id.clone(),
                    device: event.sender.clone(),
                    start,
                    end,
                    basis: None,
                    usage,
                    over: None,
                });
            }
            _ => {}
        }
    }
    out.sort_by_key(|i| (i.start, i.event.clone()));
    out
}

/// What a mapping would do to the fake's rules, read from their targets
/// alone: blocks naming the label (or, for a category, a category above it)
/// in an `any` target. A device asks its engine instead.
fn demo_mapping_effect(rules: &[RuleState], mapping: &Mapping) -> crate::MappingEffect {
    let covers = |m: &Matcher| match (m, &mapping.label) {
        (Matcher::Category(c), killjoy_model::Label::Category(label)) => {
            killjoy_model::category_covers(c, label)
        }
        (Matcher::Service(s), killjoy_model::Label::Service(label)) => s == label,
        _ => false,
    };
    let named: Vec<crate::NamedRule> = rules
        .iter()
        .filter(|r| r.rule.kind == RuleKind::Block && r.retired.is_none())
        .filter(|r| matches!(&r.rule.target, Target::Any(ms) if ms.iter().any(covers)))
        .map(|r| crate::NamedRule {
            id: r.rule.id.clone(),
            name: r.rule.name.clone(),
            delay_ms: r.rule.retire.delay_ms,
        })
        .collect();
    match mapping.op {
        killjoy_model::MappingOp::Add => crate::MappingEffect {
            brings_under: named,
            ..Default::default()
        },
        killjoy_model::MappingOp::Remove => crate::MappingEffect {
            takes_out_of: named,
            ..Default::default()
        },
    }
}
