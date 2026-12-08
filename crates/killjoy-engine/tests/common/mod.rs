//! A small world for scenario tests: two people, their devices, an agent and
//! an app, with the streams a real account would have.

#![allow(dead_code)]

use chrono::DateTime;
use killjoy_engine::{
    Activity, ClientFacts, Decision, Engine, Evaluation, Facts, Now, StreamFacts,
};
use killjoy_model::*;

pub const MIN: i64 = TimeMs::MINUTE;
pub const HOUR: i64 = TimeMs::HOUR;
pub const DAY: i64 = TimeMs::DAY;

pub fn at(rfc3339: &str) -> TimeMs {
    TimeMs(
        DateTime::parse_from_rfc3339(rfc3339)
            .unwrap()
            .timestamp_millis(),
    )
}

fn pad(prefix: &str, name: &str) -> String {
    format!("{prefix}{:a<26}", name)
}

pub fn person(name: &str) -> PersonId {
    PersonId::new_unchecked(pad("p_", name))
}
pub fn client(name: &str) -> ClientId {
    ClientId::new_unchecked(pad("c_", name))
}
pub fn stream(name: &str) -> StreamId {
    StreamId::new_unchecked(pad("s_", name))
}
pub fn rid(name: &str) -> RuleId {
    RuleId::new_unchecked(pad("r_", name))
}

pub fn me() -> PersonId {
    person("me")
}
pub fn partner() -> PersonId {
    person("partner")
}
/// This device.
pub fn phone() -> ClientId {
    client("phone")
}
/// Another device of mine.
pub fn laptop() -> ClientId {
    client("laptop")
}
pub fn partner_phone() -> ClientId {
    client("partnerphone")
}
/// An agent that may add blocks retirable within a day.
pub fn agent() -> ClientId {
    client("agent")
}
/// A focus app that may only append to its own stream.
pub fn focus_app() -> ClientId {
    client("focusapp")
}

pub fn rules_stream() -> StreamId {
    stream("rules")
}
pub fn state_stream() -> StreamId {
    stream("state")
}
pub fn detail(device: &ClientId) -> StreamId {
    stream(&format!("detail{}", &device.as_str()[2..8]))
}
pub fn ext(owner: &ClientId) -> StreamId {
    stream(&format!("ext{}", &owner.as_str()[2..8]))
}

pub fn device_caps() -> Option<RuleCaps> {
    Some(RuleCaps {
        add_block: Some(AddBlockCap {
            max_retire_ms: None,
        }),
        add_allow: true,
        retire: true,
    })
}

pub struct World {
    pub engine: Engine,
    pub facts: Facts,
    pub zone: String,
    /// When this device last heard from the relay. `None` means "at the
    /// evaluation time", the usual case of a connected device.
    pub last_heard: Option<TimeMs>,
    /// Every event applied, in order.
    pub log: Vec<Decoded>,
    next: u64,
}

impl World {
    pub fn new() -> Self {
        let mut facts = Facts::new(phone());
        let mut add_client = |id: ClientId, kind, person: PersonId, rules| {
            facts
                .clients
                .insert(id, ClientFacts::new(kind, person, rules));
        };
        add_client(phone(), ClientKind::Device, me(), device_caps());
        add_client(laptop(), ClientKind::Device, me(), device_caps());
        add_client(
            partner_phone(),
            ClientKind::Device,
            partner(),
            device_caps(),
        );
        add_client(
            agent(),
            ClientKind::Agent,
            me(),
            Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: Some(DAY as u64),
                }),
                add_allow: false,
                retire: false,
            }),
        );
        add_client(focus_app(), ClientKind::App, me(), None);
        let shared = |class| StreamFacts { class, owner: None };
        facts
            .streams
            .insert(rules_stream(), shared(StreamClass::Rules));
        facts
            .streams
            .insert(state_stream(), shared(StreamClass::State));
        for device in [phone(), laptop(), partner_phone()] {
            facts.streams.insert(
                detail(&device),
                StreamFacts {
                    class: StreamClass::Detail,
                    owner: Some(device),
                },
            );
        }
        for owner in [agent(), focus_app()] {
            facts.streams.insert(
                ext(&owner),
                StreamFacts {
                    class: StreamClass::Ext,
                    owner: Some(owner),
                },
            );
        }
        Self {
            engine: Engine::new(),
            facts,
            zone: "Etc/UTC".into(),
            last_heard: None,
            log: Vec::new(),
            next: 0,
        }
    }

    /// Applies an event and logs it. Returns whether the engine changed.
    pub fn push(&mut self, event: Decoded) -> bool {
        self.log.push(event.clone());
        self.engine.apply(&event)
    }

    pub fn now(&self, time: TimeMs) -> Now {
        Now {
            time,
            zone: self.zone.clone(),
            last_heard: Some(self.last_heard.unwrap_or(time)),
        }
    }

    /// Builds an event without applying it.
    pub fn event(
        &mut self,
        sender: &ClientId,
        stream: &StreamId,
        received: Option<TimeMs>,
        time: TimeMs,
        body: CoreEvent,
    ) -> Decoded {
        self.next += 1;
        Decoded {
            id: EventId::new_unchecked(format!("01J{:023}", self.next)),
            stream: stream.clone(),
            sender: sender.clone(),
            seq: Some(self.next),
            received,
            body: body.to_body(time),
        }
    }

    pub fn send(
        &mut self,
        sender: &ClientId,
        stream: &StreamId,
        received: Option<TimeMs>,
        body: CoreEvent,
    ) -> EventId {
        let time = received.unwrap_or(TimeMs(0));
        let event = self.event(sender, stream, received, time, body);
        let id = event.id.clone();
        assert!(self.push(event));
        id
    }

    /// A rule from `sender` in the `rules` stream, received at `received`
    /// (`None` for this device's unsent rule).
    pub fn rule(&mut self, sender: &ClientId, received: Option<TimeMs>, rule: &Rule) -> EventId {
        self.send(
            sender,
            &rules_stream(),
            received,
            CoreEvent::Rule(rule.clone()),
        )
    }

    pub fn retire(
        &mut self,
        sender: &ClientId,
        received: Option<TimeMs>,
        rule: &RuleId,
    ) -> EventId {
        self.send(
            sender,
            &rules_stream(),
            received,
            CoreEvent::Retire(Retire { rule: rule.clone() }),
        )
    }

    pub fn cancel(
        &mut self,
        sender: &ClientId,
        received: Option<TimeMs>,
        retire: &EventId,
    ) -> EventId {
        self.send(
            sender,
            &rules_stream(),
            received,
            CoreEvent::Cancel(Cancel {
                retire: retire.clone(),
            }),
        )
    }

    /// A `core/release` of `device`'s missing rules from `sender`. `held`
    /// says whether this device holds the prefix it names, which the caller
    /// works out from the rules log.
    pub fn release(
        &mut self,
        sender: &ClientId,
        received: Option<TimeMs>,
        device: &ClientId,
        held: bool,
    ) -> EventId {
        let id = self.send(
            sender,
            &rules_stream(),
            received,
            CoreEvent::Release(Release {
                client: device.clone(),
                rules: RulesLog {
                    count: 0,
                    hash: String::new(),
                },
            }),
        );
        if held {
            self.facts.releases_held.insert(id.clone());
        }
        id
    }

    /// Revokes `client` as the relay registered it at `at`.
    pub fn revoke(&mut self, client: &ClientId, at: TimeMs) {
        let facts = self.facts.clients.get_mut(client).unwrap();
        facts.revoked = Some(at);
        facts.rules.push(killjoy_engine::RulesFrom {
            from: at,
            rules: None,
        });
    }

    pub fn approve(&mut self, sender: &ClientId, received: TimeMs, subject: &str) -> EventId {
        self.send(
            sender,
            &state_stream(),
            Some(received),
            CoreEvent::Attestation(Attestation {
                kind: "approval".into(),
                subject: Some(subject.into()),
                value: None,
                detail: None,
                day: None,
            }),
        )
    }

    /// An acceptance of the rule carried by `rule_event`, in the `rules`
    /// stream (`None` for this device's unsent acceptance).
    pub fn accept(
        &mut self,
        sender: &ClientId,
        received: Option<TimeMs>,
        rule_event: &EventId,
    ) -> EventId {
        self.send(
            sender,
            &rules_stream(),
            received,
            CoreEvent::Attestation(Attestation::accept(rule_event)),
        )
    }

    pub fn mapping(
        &mut self,
        sender: &ClientId,
        received: Option<TimeMs>,
        op: MappingOp,
        member: Matcher,
        label: Label,
    ) -> EventId {
        self.send(
            sender,
            &rules_stream(),
            received,
            CoreEvent::Mapping(Mapping { op, member, label }),
        )
    }

    /// `minutes` of foreground use on `device`, starting at `start` by its own
    /// clock and received a little after it ended.
    pub fn usage(
        &mut self,
        device: &ClientId,
        start: TimeMs,
        minutes: i64,
        activity: &Activity,
    ) -> EventId {
        let usage = Usage {
            seconds: u32::try_from(minutes * 60).unwrap(),
            app: activity.app.clone(),
            domain: activity.domain.clone(),
            service: activity.service.clone(),
            category: activity.category.clone(),
            section: activity.section.clone(),
            ..Usage::default()
        };
        let received = start.plus(minutes * MIN + 1000);
        let event = self.event(
            device,
            &detail(device),
            Some(received),
            start,
            CoreEvent::Usage(usage),
        );
        let id = event.id.clone();
        self.push(event);
        id
    }

    /// A foreground interval of `minutes` on `device`, received a second
    /// after it ended.
    pub fn foreground(
        &mut self,
        device: &ClientId,
        start: TimeMs,
        minutes: i64,
        activity: &Activity,
        audible: bool,
    ) -> EventId {
        self.foreground_playing(device, start, minutes, activity, audible, false)
    }

    /// [`World::foreground`], saying separately whether a video the person
    /// could see was playing in it.
    pub fn foreground_playing(
        &mut self,
        device: &ClientId,
        start: TimeMs,
        minutes: i64,
        activity: &Activity,
        audible: bool,
        video: bool,
    ) -> EventId {
        let foreground = Foreground {
            duration_ms: u64::try_from(minutes * MIN).unwrap(),
            app: activity.app.clone(),
            domain: activity.domain.clone(),
            service: activity.service.clone(),
            category: activity.category.clone(),
            section: activity.section.clone(),
            audible,
            video,
            ..Foreground::default()
        };
        let received = start.plus(minutes * MIN + 1000);
        let event = self.event(
            device,
            &detail(device),
            Some(received),
            start,
            CoreEvent::Foreground(foreground),
        );
        let id = event.id.clone();
        self.push(event);
        id
    }

    /// `minutes` of `activity` in a floating mini viewer on `device`, with
    /// `over` in front of the person meanwhile (nothing, for a home screen),
    /// received a second after it ended.
    pub fn floating(
        &mut self,
        device: &ClientId,
        start: TimeMs,
        minutes: i64,
        activity: &Activity,
        over: Option<&Activity>,
    ) -> EventId {
        let shown = front(activity);
        let floating = Floating {
            duration_ms: u64::try_from(minutes * MIN).unwrap(),
            app: shown.app,
            domain: shown.domain,
            service: shown.service,
            category: shown.category,
            section: shown.section,
            over: over.map(front),
        };
        let received = start.plus(minutes * MIN + 1000);
        let event = self.event(
            device,
            &detail(device),
            Some(received),
            start,
            CoreEvent::Floating(floating),
        );
        let id = event.id.clone();
        self.push(event);
        id
    }

    /// A presence interval of `minutes` on `device`, received a second after
    /// it ended.
    pub fn presence(
        &mut self,
        device: &ClientId,
        start: TimeMs,
        minutes: i64,
        state: PresenceState,
    ) -> EventId {
        let presence = Presence {
            duration_ms: u64::try_from(minutes * MIN).unwrap(),
            state,
        };
        let received = start.plus(minutes * MIN + 1000);
        let event = self.event(
            device,
            &detail(device),
            Some(received),
            start,
            CoreEvent::Presence(presence),
        );
        let id = event.id.clone();
        self.push(event);
        id
    }

    pub fn open(&mut self, device: &ClientId, time: TimeMs, app: &str) -> EventId {
        self.open_from(device, time, &self::app(app), None)
    }

    /// An open of `to`, from what was in front before it if anything was.
    pub fn open_from(
        &mut self,
        device: &ClientId,
        time: TimeMs,
        to: &Activity,
        from: Option<&Activity>,
    ) -> EventId {
        let session = Session::open(front(to), from.map(front), SessionCause::Unknown);
        let event = self.event(
            device,
            &detail(device),
            Some(time),
            time,
            CoreEvent::Session(session),
        );
        let id = event.id.clone();
        self.push(event);
        id
    }

    pub fn heartbeat(&mut self, device: &ClientId, received: TimeMs) -> EventId {
        self.send(
            device,
            &state_stream(),
            Some(received),
            CoreEvent::Heartbeat(Heartbeat {
                wants_keys: Vec::new(),
                version: MODEL_VERSION,
                clock: received,
                platform: "test".into(),
                rules: None,
            }),
        )
    }

    pub fn contribution(
        &mut self,
        device: &ClientId,
        received: TimeMs,
        rule: &RuleId,
        window_start: TimeMs,
        value: f64,
    ) -> EventId {
        self.send(
            device,
            &state_stream(),
            Some(received),
            CoreEvent::Contribution(Contribution {
                rule: rule.clone(),
                aggregate: 0,
                window_start,
                value,
            }),
        )
    }

    pub fn exit_receipt(
        &mut self,
        device: &ClientId,
        received: Option<TimeMs>,
        rule: &RuleId,
    ) -> EventId {
        self.send(
            device,
            &detail(device),
            received,
            CoreEvent::Receipt(Receipt {
                kind: ReceiptKind::ExitUsed,
                rule: Some(rule.clone()),
                action: None,
                app: None,
                detail: None,
            }),
        )
    }

    /// An `app.*` event in the sender's own `ext` stream.
    pub fn app_event(
        &mut self,
        sender: &ClientId,
        received: TimeMs,
        kind: &str,
        data: serde_json::Value,
    ) -> EventId {
        self.next += 1;
        let event = Decoded {
            id: EventId::new_unchecked(format!("01J{:023}", self.next)),
            stream: ext(sender),
            sender: sender.clone(),
            seq: Some(self.next),
            received: Some(received),
            body: Body {
                kind: kind.into(),
                time: received,
                data,
            },
        };
        let id = event.id.clone();
        self.push(event);
        id
    }

    pub fn eval(&mut self, time: TimeMs) -> Evaluation {
        let now = self.now(time);
        self.engine.evaluate(&self.facts, &now)
    }

    pub fn decide(&self, time: TimeMs, activity: &Activity) -> Decision {
        self.engine.decide(&self.facts, &self.now(time), activity)
    }

    pub fn blocked(&self, time: TimeMs, activity: &Activity) -> bool {
        !self.decide(time, activity).is_allowed()
    }

    /// The ids of the rules restricting `activity`.
    pub fn restricted_by(&self, time: TimeMs, activity: &Activity) -> Vec<RuleId> {
        self.decide(time, activity)
            .restrictions
            .into_iter()
            .map(|r| r.rule)
            .collect()
    }

    pub fn active(&mut self, time: TimeMs) -> Vec<RuleId> {
        self.eval(time).blocks.into_iter().map(|b| b.rule).collect()
    }
}

/// What an open says came to the front, or was in front, for `activity`.
pub fn front(activity: &Activity) -> Front {
    Front {
        app: activity.app.clone(),
        domain: activity.domain.clone(),
        service: activity.service.clone(),
        category: activity.category.clone(),
        section: activity.section.clone(),
    }
}

pub fn app(name: &str) -> Activity {
    Activity {
        app: Some(name.into()),
        ..Activity::default()
    }
}

/// An app as the platform labelled it.
pub fn labelled(name: &str, service: &str, category: &str) -> Activity {
    Activity {
        app: Some(name.into()),
        service: Some(service.into()),
        category: Some(category.into()),
        ..Activity::default()
    }
}

pub fn youtube() -> Activity {
    labelled("com.google.android.youtube", "youtube", "video")
}
pub fn dialer() -> Activity {
    labelled("com.android.dialer", "phone", "phone")
}
pub fn maps() -> Activity {
    labelled("com.google.android.apps.maps", "maps", "navigation")
}

pub fn video() -> Target {
    Target::Any(vec![Matcher::Category("video".into())])
}
pub fn everything() -> Target {
    Target::AllExcept(Vec::new())
}

/// A plain block of `target` from `owner` with a retirement delay.
pub fn block(name: &str, owner: PersonId, target: Target, when: Condition, delay_ms: i64) -> Rule {
    Rule {
        id: rid(name),
        kind: RuleKind::Block,
        owner: owner.clone(),
        subject: owner,
        name: name.into(),
        target,
        when,
        unless: None,
        action: vec![Action::Block { close: false }],
        time: RuleTime {
            zone: Zone::Fixed("Etc/UTC".into()),
            day_resets: 4 * 60,
        },
        on_silence: Silence::default(),
        min_version: 1,
        retire: RetireTerms {
            delay_ms: delay_ms as u64,
            ..RetireTerms::default()
        },
    }
}

pub fn allow(name: &str, owner: PersonId, target: Target) -> Rule {
    Rule {
        kind: RuleKind::Allow,
        action: Vec::new(),
        retire: RetireTerms::default(),
        ..block(name, owner, target, Condition::Always, 0)
    }
}

pub fn seconds_today_over(seconds: f64) -> Condition {
    Condition::Aggregate(Aggregate {
        source: Source::TargetSeconds,
        window: Window::Day,
        scope: Scope::Shared,
        cmp: Cmp::Over,
        value: seconds,
        target: None,
    })
}
