//! Events as the engine keeps them: the envelope fields it needs, the body
//! (for snapshots and for `events` aggregate sources) and the body read once
//! into the few shapes evaluation uses.

use killjoy_model::observe::Playing;
use killjoy_model::{
    Action, Attestation, Body, Cancel, ClientId, Condition, Context, Contribution, Decoded,
    EventId, Floating, Foreground, Front, Heartbeat, Location, Mapping, PersonId, Place, Presence,
    PresenceState, Receipt, ReceiptKind, Release, Retire, RetireTerms, Rule, RuleId, RuleKind,
    RuleTime, Session, SessionKind, Silence, StreamId, Target, TimeMs, UnlockAnswer, UnlockRequest,
    Usage, MODEL_VERSION,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone)]
pub(crate) struct Stored {
    pub id: EventId,
    pub stream: StreamId,
    pub sender: ClientId,
    pub received: Option<TimeMs>,
    pub body: Body,
    pub parsed: Parsed,
}

impl Stored {
    pub fn of(event: &Decoded) -> Self {
        Self {
            id: event.id.clone(),
            stream: event.stream.clone(),
            sender: event.sender.clone(),
            received: event.received,
            parsed: Parsed::of(&event.body),
            body: event.body.clone(),
        }
    }
}

/// The identity of an activity, as usage and session events report it.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ActOwned {
    pub app: Option<String>,
    pub domain: Option<String>,
    pub service: Option<String>,
    pub category: Option<String>,
    pub section: Option<String>,
}

impl From<Front> for ActOwned {
    fn from(f: Front) -> Self {
        Self {
            app: f.app,
            domain: f.domain,
            service: f.service,
            category: f.category,
            section: f.section,
        }
    }
}

/// What a body means to the engine. A core body that doesn't parse, a core
/// type evaluation never looks at and every `app.*` type are all `Other`:
/// only `events` aggregate sources can see those.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Parsed {
    /// A `core/rule`, read as far as this build can. `None` if unusable.
    Rule(Option<Box<ReadRule>>),
    Retire(Retire),
    Cancel(Cancel),
    Mapping(Mapping),
    Place(Place),
    Location(Location),
    Release(Release),
    /// A `core/attestation` of kind `approval`.
    Approval {
        subject: Option<String>,
    },
    /// A `core/attestation` of kind `accept`, naming a `core/rule` event.
    Accept {
        rule_event: Option<String>,
    },
    /// A `core/unlock_request` in `rules`.
    UnlockRequest(UnlockRequest),
    /// A `core/unlock_answer` in an approver's `ext` stream.
    UnlockAnswer(UnlockAnswer),
    /// A `core/receipt` of kind `exit_used`.
    ExitReceipt {
        rule: Option<RuleId>,
    },
    Heartbeat {
        platform: String,
    },
    Contribution(Contribution),
    Usage {
        seconds: u32,
        items: u32,
        act: ActOwned,
    },
    /// What was in front, for `duration_ms`.
    Foreground {
        duration_ms: u64,
        playing: Playing,
        items: u32,
        act: ActOwned,
    },
    /// What was in a floating mini viewer for `duration_ms`, and what was
    /// in front of the person meanwhile. `over` is boxed for the same reason
    /// as an open's `from`.
    Floating {
        duration_ms: u64,
        act: ActOwned,
        over: Option<Box<ActOwned>>,
    },
    /// Whether the person was there, for `duration_ms`.
    Presence {
        duration_ms: u64,
        state: PresenceState,
    },
    /// What came to the front, and what was in front before it. `from` is
    /// boxed: every stored event carries a `Parsed`, so the largest variant
    /// sets the size of all of them.
    Open {
        act: ActOwned,
        from: Option<Box<ActOwned>>,
    },
    Unlock,
    Context(Context),
    Other,
}

impl Parsed {
    pub fn of(body: &Body) -> Self {
        fn read<'de, T: Deserialize<'de>>(data: &'de Value) -> Option<T> {
            T::deserialize(data).ok()
        }
        let data = &body.data;
        let parsed = match body.kind.as_str() {
            "core/rule" => Some(Self::Rule(read_rule(data).map(Box::new))),
            "core/retire" => read(data).map(Self::Retire),
            "core/cancel" => read(data).map(Self::Cancel),
            "core/mapping" => read(data).map(Self::Mapping),
            "core/place" => read::<Place>(data)
                .filter(|p| p.validate().is_ok())
                .map(Self::Place),
            "core/location" => read(data).map(Self::Location),
            "core/release" => read(data).map(Self::Release),
            "core/attestation" => read::<Attestation>(data).map(|a| {
                if a.kind == "approval" {
                    Self::Approval { subject: a.subject }
                } else if a.kind == Attestation::ACCEPT {
                    Self::Accept {
                        rule_event: a.subject,
                    }
                } else {
                    Self::Other
                }
            }),
            "core/unlock_request" => read(data).map(Self::UnlockRequest),
            "core/unlock_answer" => read(data).map(Self::UnlockAnswer),
            "core/receipt" => read::<Receipt>(data).map(|r| {
                if r.kind == ReceiptKind::ExitUsed {
                    Self::ExitReceipt { rule: r.rule }
                } else {
                    Self::Other
                }
            }),
            "core/heartbeat" => read::<Heartbeat>(data).map(|h| Self::Heartbeat {
                platform: h.platform,
            }),
            "core/contribution" => read(data).map(Self::Contribution),
            "core/usage" => read::<Usage>(data).map(|u| Self::Usage {
                seconds: u.seconds,
                items: u.items.unwrap_or(0),
                act: ActOwned {
                    app: u.app,
                    domain: u.domain,
                    service: u.service,
                    category: u.category,
                    section: u.section,
                },
            }),
            "core/foreground" => read::<Foreground>(data).map(|f| Self::Foreground {
                duration_ms: f.duration_ms,
                playing: f.playing(),
                items: f.items.unwrap_or(0),
                act: ActOwned {
                    app: f.app,
                    domain: f.domain,
                    service: f.service,
                    category: f.category,
                    section: f.section,
                },
            }),
            "core/floating" => read::<Floating>(data).map(|f| Self::Floating {
                duration_ms: f.duration_ms,
                act: ActOwned::from(f.front()),
                over: f.over.map(|over| Box::new(ActOwned::from(over))),
            }),
            "core/presence" => read::<Presence>(data).map(|p| Self::Presence {
                duration_ms: p.duration_ms,
                state: p.state,
            }),
            "core/session" => read::<Session>(data).map(|s| match s.kind {
                SessionKind::Open => Self::Open {
                    act: ActOwned::from(s.front()),
                    from: s.from.map(|from| Box::new(ActOwned::from(from))),
                },
                SessionKind::Unlock => Self::Unlock,
            }),
            "core/context" => read(data).map(Self::Context),
            _ => None,
        };
        parsed.unwrap_or(Self::Other)
    }
}

/// The end of an interval that starts at `start` and lasts `duration_ms`.
pub(crate) fn end_of(start: TimeMs, duration_ms: u64) -> TimeMs {
    start.plus(i64::try_from(duration_ms).unwrap_or(i64::MAX))
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ReadRule {
    pub rule: Rule,
    pub unreadable: bool,
    pub retirable: bool,
}

impl ReadRule {
    /// Whether a client whose grant allows `rights` may add this rule, or
    /// accept it if it is about them: `add_block` within its cap for a block
    /// (retirement terms readable, the delay within the cap, no end date or
    /// approver), `add_allow` for an allow.
    pub fn may_be_added_with(&self, rights: &killjoy_model::RuleCaps) -> bool {
        match self.rule.kind {
            RuleKind::Block => rights.add_block.as_ref().is_some_and(|cap| {
                let terms = &self.rule.retire;
                cap.max_retire_ms.is_none_or(|max| {
                    self.retirable
                        && terms.delay_ms <= max
                        && terms.not_before.is_none()
                        && terms.approver.is_none()
                })
            }),
            RuleKind::Allow => rights.add_allow,
        }
    }
}

/// Reads a rule body. A rule this build understands must parse and validate.
/// A rule for a newer model version is read leniently into a plain block of
/// its target, so it can fail closed.
fn read_rule(data: &Value) -> Option<ReadRule> {
    let min_version = data.get("min_version").and_then(Value::as_u64).unwrap_or(1);
    if min_version <= u64::from(MODEL_VERSION) {
        let mut rule = Rule::deserialize(data).ok()?;
        rule.validate().ok()?;
        // Earned time as an earlier Android build wrote it counted events
        // devices no longer record; read it as today's form, so the way
        // through still works (`killjoy_model::earlier_earned_exit`).
        if let Some(exit) = rule
            .unless
            .as_ref()
            .and_then(|exit| killjoy_model::earlier_earned_exit(exit, &rule.id))
        {
            rule.unless = Some(exit);
        }
        return Some(ReadRule {
            rule,
            unreadable: false,
            retirable: true,
        });
    }
    // An allow we can't read would only loosen things: ignore it.
    if data.get("kind").and_then(Value::as_str) == Some("allow") {
        return None;
    }
    let field = |name: &str| data.get(name).and_then(Value::as_str);
    let id = RuleId::parse(field("id")?).ok()?;
    let owner = PersonId::parse(field("owner")?).ok()?;
    let subject = PersonId::parse(field("subject")?).ok()?;
    // A target we can't read is everything.
    let target = data
        .get("target")
        .and_then(|t| Target::deserialize(t).ok())
        .unwrap_or(Target::AllExcept(Vec::new()));
    let (retire, retirable) = match data.get("retire") {
        None => (RetireTerms::default(), true),
        Some(terms) => match RetireTerms::deserialize(terms) {
            Ok(terms) => (terms, true),
            Err(_) => (RetireTerms::default(), false),
        },
    };
    Some(ReadRule {
        rule: plain_block(Rule {
            id,
            kind: RuleKind::Block,
            owner,
            subject,
            name: String::new(),
            target,
            when: Condition::Always,
            unless: None,
            action: Vec::new(),
            time: RuleTime::default(),
            on_silence: Silence::default(),
            min_version: u32::try_from(min_version).unwrap_or(u32::MAX),
            retire,
        }),
        unreadable: true,
        retirable,
    })
}

/// The block applied in place of a rule this device can't evaluate: its
/// target, always in force, with no exit.
pub(crate) fn plain_block(mut rule: Rule) -> Rule {
    rule.when = Condition::Always;
    rule.unless = None;
    rule.action = vec![Action::Block { close: false }];
    rule
}
