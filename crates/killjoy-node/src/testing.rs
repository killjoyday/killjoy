//! A platform for tests and the end-to-end binary: observations are pushed by
//! hand, and directives are recorded instead of carried out.

use std::sync::{Arc, Mutex};

use killjoy_model::{Action, Capabilities, TimeMs};
use killjoy_platform::{
    BoxFuture, Directive, Enforcer, Foreground, HoldReport, Observation, ObservationKind,
    ObservationStream, Observer, Outcome, Platform, PlatformError, Standing,
};
use tokio::sync::{mpsc, watch};

/// A fake [`Platform`].
pub struct FakePlatform {
    capabilities: Mutex<Capabilities>,
    tx: Mutex<mpsc::Sender<Observation>>,
    rx: Mutex<Option<mpsc::Receiver<Observation>>>,
    directives: Mutex<Vec<Directive>>,
    holds: Mutex<Vec<(TimeMs, Vec<Standing>)>>,
    hold_outcomes: Mutex<Vec<Outcome>>,
    hold_tamper: Mutex<Vec<(u64, TimeMs, String)>>,
    acked: Mutex<Vec<u64>>,
}

impl FakePlatform {
    /// A platform that observes the foreground and can enforce `enforce`
    /// (action names, as in [`Action::name`]).
    pub fn new(enforce: &[&str]) -> Arc<Self> {
        let (tx, rx) = mpsc::channel(256);
        Arc::new(Self {
            capabilities: Mutex::new(Capabilities {
                platform: "fake".into(),
                observe: vec!["foreground".into(), "session".into()],
                enforce: enforce.iter().map(|s| s.to_string()).collect(),
            }),
            tx: Mutex::new(tx),
            rx: Mutex::new(Some(rx)),
            directives: Mutex::new(Vec::new()),
            holds: Mutex::new(Vec::new()),
            hold_outcomes: Mutex::new(Vec::new()),
            hold_tamper: Mutex::new(Vec::new()),
            acked: Mutex::new(Vec::new()),
        })
    }

    /// Replaces the capabilities this fake reports, for testing dynamic
    /// capability updates.
    pub fn set_capabilities(&self, capabilities: Capabilities) {
        if let Ok(mut caps) = self.capabilities.lock() {
            *caps = capabilities;
        }
    }

    /// A platform that can do everything.
    pub fn capable() -> Arc<Self> {
        let all = [
            Action::Inform,
            Action::Block { close: false },
            Action::LockOut {
                allow: Vec::new(),
                screen_off: false,
            },
            Action::Grayscale,
            Action::HoldNotifications,
        ];
        let names: Vec<&str> = all.iter().map(Action::name).collect();
        Self::new(&names)
    }

    /// Queues an observation for a running node.
    pub fn push(&self, observation: Observation) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.try_send(observation);
        }
    }

    /// An observation of `app` coming to the front at `at`.
    pub fn foreground(at: TimeMs, app: &str) -> Observation {
        Observation::new(
            at,
            ObservationKind::Foreground(Some(Foreground {
                app: app.into(),
                title: None,
                ..Default::default()
            })),
        )
    }

    /// An observation of `app` in front at `at`, playing sound or not.
    pub fn foreground_with_sound(at: TimeMs, app: &str, audible: bool) -> Observation {
        Observation::new(
            at,
            ObservationKind::Foreground(Some(Foreground {
                app: app.into(),
                audible,
                ..Default::default()
            })),
        )
    }

    /// Every directive received so far.
    pub fn directives(&self) -> Vec<Directive> {
        self.directives
            .lock()
            .map(|d| d.clone())
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut d) = self.directives.lock() {
            d.clear();
        }
        if let Ok(mut h) = self.holds.lock() {
            h.clear();
        }
        if let Ok(mut a) = self.acked.lock() {
            a.clear();
        }
    }

    /// Every `(now, standing)` passed to [`Enforcer::hold`].
    pub fn holds(&self) -> Vec<(TimeMs, Vec<Standing>)> {
        self.holds.lock().map(|h| h.clone()).unwrap_or_default()
    }

    /// Sets the outcomes returned for standing entries on future `hold` calls.
    /// If non-empty, the last entry repeats for any additional standing rules.
    pub fn set_hold_outcome(&self, outcome: Option<Outcome>) {
        if let Ok(mut o) = self.hold_outcomes.lock() {
            o.clear();
            if let Some(outcome) = outcome {
                o.push(outcome);
            }
        }
    }

    /// Queues tamper records to be returned on the next `hold` call (drained once returned).
    pub fn push_hold_tamper(&self, id: u64, at: TimeMs, detail: impl Into<String>) {
        if let Ok(mut t) = self.hold_tamper.lock() {
            t.push((id, at, detail.into()));
        }
    }

    /// Every `through` passed to [`Enforcer::tamper_recorded`].
    pub fn tamper_acked(&self) -> Vec<u64> {
        self.acked.lock().map(|a| a.clone()).unwrap_or_default()
    }
}

impl Observer for FakePlatform {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
        Box::pin(async move {
            let rx = match self.rx.lock().ok().and_then(|mut rx| rx.take()) {
                Some(rx) => rx,
                None => {
                    let (tx, rx) = mpsc::channel(256);
                    if let Ok(mut slot) = self.tx.lock() {
                        *slot = tx;
                    }
                    rx
                }
            };
            let (stop, _) = watch::channel(false);
            Ok(ObservationStream::new(rx, stop))
        })
    }
}

impl Enforcer for FakePlatform {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            if let Ok(mut d) = self.directives.lock() {
                d.push(directive.clone());
            }
            let supported = self
                .capabilities
                .lock()
                .map(|caps| {
                    caps.enforce
                        .iter()
                        .any(|name| name == directive.action_name())
                })
                .unwrap_or(false);
            if supported {
                Outcome::enforced()
            } else {
                Outcome::unsupported("the fake platform can't do that")
            }
        })
    }

    fn hold<'a>(&'a self, now: TimeMs, standing: &'a [Standing]) -> BoxFuture<'a, HoldReport> {
        let standing_owned = standing.to_vec();
        Box::pin(async move {
            if let Ok(mut h) = self.holds.lock() {
                h.push((now, standing_owned.clone()));
            }
            let outcomes = self
                .hold_outcomes
                .lock()
                .ok()
                .and_then(|o| o.last().cloned())
                .map(|outcome| {
                    standing_owned
                        .iter()
                        .map(|s| (s.rule.clone(), outcome.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let tamper = self
                .hold_tamper
                .lock()
                .map(|mut t| std::mem::take(&mut *t))
                .unwrap_or_default();
            HoldReport { outcomes, tamper }
        })
    }

    fn tamper_recorded(&self, through: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Ok(mut a) = self.acked.lock() {
                a.push(through);
            }
        })
    }
}

impl Platform for FakePlatform {
    fn capabilities(&self) -> Capabilities {
        self.capabilities
            .lock()
            .map(|caps| caps.clone())
            .unwrap_or(Capabilities {
                platform: "fake".into(),
                observe: Vec::new(),
                enforce: Vec::new(),
            })
    }
}

/// For tests of what wraps a node, such as `killjoy-ffi`: admits a second
/// person to `node`'s account, with one device, and has that person add a
/// block on `target` about `node`'s own person, as the relay would hand it
/// over (stamped at `node`'s now). No relay is involved: the grant and the
/// event go straight into the node's store. Returns the rule.
pub fn another_persons_rule_about_me(
    node: &crate::Node,
    target: killjoy_model::Target,
) -> crate::Result<killjoy_model::Rule> {
    use killjoy_crypto::{new_event_id, new_rule_id, sign_grant, Identity, PersonKey};
    use killjoy_model::{
        ClientKind, CoreEvent, Decoded, GrantPayload, Rule, RuleKind, StreamClass,
    };

    let partner_key = PersonKey::generate();
    let partner_phone = Identity::generate();
    let mut st = node.state()?;
    let now = st.now();
    // The root admits the partner's first device, with their signature.
    let grant = sign_grant(
        &st.account.identity,
        &GrantPayload {
            v: killjoy_model::GRANT_VERSION,
            account: st.account.id.clone(),
            client: partner_phone.client_id().clone(),
            sign_key: partner_phone.sign_key().to_b64(),
            enc_key: partner_phone.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: partner_key.person_id(),
            person_key: Some(partner_key.public_key().to_b64()),
            streams: crate::account::device_streams(),
            rules: Some(crate::account::device_rule_caps()),
            issue: true,
            issued_at: now,
            expires_at: None,
            issuer: st.me().clone(),
        },
        Some(&partner_key),
    );
    st.account.add_grants(&[killjoy_store::StoredGrant {
        grant,
        registered_at: now,
    }])?;
    st.refresh_facts();
    let rule = Rule {
        id: new_rule_id(),
        kind: RuleKind::Block,
        owner: partner_key.person_id(),
        subject: st.account.person.clone(),
        name: String::new(),
        target,
        when: killjoy_model::Condition::Always,
        unless: None,
        action: vec![Action::Block { close: false }],
        time: Default::default(),
        on_silence: Default::default(),
        min_version: 1,
        retire: Default::default(),
    };
    let event = Decoded {
        id: new_event_id(now),
        stream: st.account.stream(StreamClass::Rules, None),
        sender: partner_phone.client_id().clone(),
        seq: Some(1_000_000),
        received: Some(now),
        body: CoreEvent::Rule(rule.clone()).to_body(now),
    };
    st.store.put_event(&event, None)?;
    st.after_store(&event, false);
    Ok(rule)
}
