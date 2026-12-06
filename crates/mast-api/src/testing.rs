//! An in-memory [`Backend`] for tests of the server, the CLI and the MCP
//! server. It keeps events in a list and answers plausibly; it doesn't run
//! the engine, so rule states and decisions are simplified: every block is
//! in force until retired, and a block restricts what its target names.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::stream::{self, StreamExt};
use mast_model::{
    AccountId, AddBlockCap, Attestation, Body, Capabilities, ClientId, ClientKind, CoreEvent,
    Decoded, EventId, Mapping, Matcher, PersonId, Retire, Rule, RuleCaps, RuleId, RuleKind,
    StreamClass, StreamId, Target, TimeMs, Usage,
};
use tokio::sync::broadcast;

use crate::{
    AcceptPairing, AccountCreated, AccountStatus, ApiError, Backend, BrowserDecision,
    BrowserHeartbeat, BrowserHeartbeatAck, BrowserObservation, BrowserRestriction, CreateAccount,
    DecideQuery, Decision, DeclineProposal, DeviceInfo, DeviceRevoked, Devices, Events,
    EventsQuery, GrantSummary, GroupBy, InspectPairing, Interval, NewEvent, NewRule, Order,
    PairingAccepted, PairingPreview, PairingStarted, PairingState, ProposalAccepted, ProposalItem,
    Proposals, Recorded, RetireStarted, Retirement, RuleAdded, RuleState, Rules, StartPairing,
    Status, StoredEvent, Template, UsageDetail, UsageDetailQuery, UsageGroup, UsageSummary,
    UsageSummaryQuery, WatchMessage, WatchStream,
};

pub const DEVICE: &str = "c_aaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const OTHER_DEVICE: &str = "c_bbbbbbbbbbbbbbbbbbbbbbbbbb";
pub const AGENT_CLIENT: &str = "c_cccccccccccccccccccccccccc";
pub const APP_CLIENT: &str = "c_dddddddddddddddddddddddddd";
pub const PERSON: &str = "p_aaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const ACCOUNT: &str = "a_aaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const PAIRING_CODE: &str = "WXYZ-2345";
pub const AGENT_PAIRING_CODE: &str = "AGNT-5678";
pub const APP_PAIRING_CODE: &str = "APPP-3456";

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
    calls: Calls,
    browser_observations: Vec<BrowserObservation>,
    browser_heartbeats: Vec<BrowserHeartbeat>,
    browser_decisions: BTreeMap<(Option<String>, Option<String>), BrowserDecision>,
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
                calls: Calls::new(),
                browser_observations: Vec::new(),
                browser_heartbeats: Vec::new(),
                browser_decisions: BTreeMap::new(),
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
        };
        state(&mut rule_state);
        let mut inner = self.lock();
        inner.rules.retain(|r| r.rule.id != rule_state.rule.id);
        inner.rules.push(rule_state.clone());
        drop(inner);
        self.notify(WatchMessage::Rules);
        rule_state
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
            model_version: mast_model::MODEL_VERSION,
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

    async fn usage_summary(&self, query: UsageSummaryQuery) -> Result<UsageSummary, ApiError> {
        let inner = self.called("usage_summary");
        let mut groups: BTreeMap<Option<String>, u64> = BTreeMap::new();
        for (event, usage) in usage_in(&inner.events, query.from, query.to) {
            let key = query.group_by.key(&usage, &event.sender);
            *groups.entry(key).or_default() += u64::from(usage.seconds);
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
        let mut intervals: Vec<Interval> = usage_in(&inner.events, query.from, query.to)
            .filter(|(event, usage)| {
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
            .map(|(event, usage)| Interval {
                event: event.id.clone(),
                device: event.sender.clone(),
                start: event.body.time,
                end: event
                    .body
                    .time
                    .plus(i64::from(usage.seconds) * TimeMs::SECOND),
                basis: None,
                usage,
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
            CoreEvent::Cancel(mast_model::Cancel { retire }).to_body(self.now()),
        );
        self.notify(WatchMessage::Rules);
        Ok(Recorded { event: event.id })
    }

    async fn change_mapping(&self, mapping: Mapping) -> Result<Recorded, ApiError> {
        drop(self.called("change_mapping"));
        if !matches!(
            mapping.member,
            Matcher::App(_) | Matcher::Domain(_) | Matcher::Service(_)
        ) {
            return Err(ApiError::bad_request(
                "a mapping's member is an app, a domain or a service",
            ));
        }
        let event = self.record(
            StreamClass::Rules,
            CoreEvent::Mapping(mapping).to_body(self.now()),
        );
        Ok(Recorded { event: event.id })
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
            .map(|r| mast_engine::Restriction {
                rule: r.rule.id.clone(),
                action: r.rule.action.clone(),
            })
            .collect();
        let activity = mast_engine::Activity {
            app: query.app,
            domain: query.domain,
            ..Default::default()
        };
        Ok(Decision::new(
            activity,
            mast_engine::Decision { restrictions },
        ))
    }

    async fn attest(&self, attestation: Attestation) -> Result<Recorded, ApiError> {
        drop(self.called("attest"));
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
        let mut inner = self.called("browser_observation");
        inner.browser_observations.push(observation.clone());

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

        let labels = mast_catalog::Catalog::builtin()
            .labels(Some(&observation.browser), observation.domain.as_deref());
        let activity = mast_engine::Activity {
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
                .any(|a| matches!(a, mast_model::Action::HideSection))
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
                    mast_model::Condition::Between { to, .. } => Some(*to),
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
        Ok(BrowserHeartbeatAck { now: inner.now() })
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
        let att = self.record(
            StreamClass::State,
            CoreEvent::Attestation(Attestation {
                kind: "proposal_accepted".into(),
                subject: Some(event_id.to_string()),
                value: None,
                detail: None,
            })
            .to_body(self.now()),
        );
        Ok(ProposalAccepted {
            proposal: event_id,
            event: att.id,
            added,
            retired,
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
            })
            .to_body(self.now()),
        );
        Ok(Recorded { event: att.id })
    }
}

fn matches_activity(matcher: &Matcher, activity: &mast_engine::Activity) -> bool {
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
            .is_some_and(|have| mast_model::category_covers(category, have)),
        Matcher::Section { service, section } => {
            activity.service.as_deref() == Some(service.as_str())
                && activity.section.as_deref() == Some(section.as_str())
        }
        _ => false,
    }
}

fn describe_condition(condition: &mast_model::Condition) -> String {
    match condition {
        mast_model::Condition::Always => "Blocked by rule".into(),
        mast_model::Condition::Aggregate(_) => "Usage limit reached".into(),
        mast_model::Condition::Schedule(_) => "Scheduled restriction".into(),
        mast_model::Condition::Between { .. } => "Active time block".into(),
        mast_model::Condition::Context(_) => "Context restriction".into(),
        _ => "Blocked by rule".into(),
    }
}

fn usage_in(
    events: &[StoredEvent],
    from: TimeMs,
    to: TimeMs,
) -> impl Iterator<Item = (&StoredEvent, Usage)> {
    events.iter().filter_map(move |event| {
        if event.body.kind != "core/usage" || event.body.time < from || event.body.time >= to {
            return None;
        }
        match CoreEvent::from_body(&event.body) {
            Ok(Some(CoreEvent::Usage(usage))) => Some((event, usage)),
            _ => None,
        }
    })
}
