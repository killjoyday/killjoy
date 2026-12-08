//! The local API's read views, computed from a client's events, its roster
//! and the engine: rules with their state and progress, usage, devices and
//! events. A device node serves these from its store; the web app computes
//! them in the browser from what its grant lets it read.

use std::collections::{BTreeMap, BTreeSet};

use killjoy_api::{
    AggregateExplanation, CountedPiece, DeviceContribution, DeviceInfo, Devices, Events,
    EventsQuery, GroupBy, Interval, MappingEffect, NamedRule, Order, ProposalItem, Proposals,
    Retirement, RuleExplanation, RuleProgress, RuleState, Rules, StoredEvent, UsageDetail,
    UsageDetailQuery, UsageGroup, UsageSummary, UsageSummaryQuery,
};
use killjoy_engine::{Activity, Engine, Facts, Now};
use killjoy_model::observe::Interval as ObservedInterval;
use killjoy_model::summary;
use killjoy_model::{
    Aggregate, ClientId, ClientKind, Condition, CoreEvent, Decoded, EventId, Front, Mapping,
    Matcher, Rule, RuleId, RuleKind, RuleTime, Scope, SessionKind, Source, StreamClass, TimeMs,
    Window,
};

use crate::history::{History, Query};
use crate::labels::{Labeler, Labels};
use crate::roster::Roster;
use crate::usage::{self, Used};
use crate::ViewError;

/// What a view reads.
pub struct Reader<'a> {
    pub history: &'a dyn History,
    pub roster: &'a Roster,
    pub facts: &'a Facts,
    pub labeler: &'a Labeler,
    /// The zone this client reckons days and weeks in.
    pub zone: &'a str,
    /// This client's name, if its grant doesn't give one.
    pub name: &'a str,
    /// Events this client shows its engine but hasn't stored yet: the
    /// intervals a device is still growing. They count towards usage up to
    /// now.
    pub open: Vec<Decoded>,
}

impl Reader<'_> {
    pub(crate) fn me(&self) -> &ClientId {
        &self.roster.me
    }

    /// Whether an attestation is `person`'s own act, as the engine counts
    /// one in an `events` source: from a device of theirs, in the `rules` or
    /// `state` stream.
    pub fn is_own_act(&self, event: &Decoded, person: &killjoy_model::PersonId) -> bool {
        matches!(
            self.facts.streams.get(&event.stream).map(|s| s.class),
            Some(StreamClass::Rules | StreamClass::State)
        ) && self
            .facts
            .clients
            .get(&event.sender)
            .is_some_and(|c| c.kind == ClientKind::Device && c.person == *person)
    }

    /// The event as the local API shows it. `None` for an event in a stream
    /// this client can't place, which doesn't count.
    pub fn view(&self, event: &Decoded) -> Option<StoredEvent> {
        let class = self.facts.streams.get(&event.stream)?.class;
        Some(StoredEvent::new(event.clone(), class))
    }

    /// `GET /places`: named places, their zones, and live match state.
    pub fn places(&self, engine: &Engine, now: &Now) -> Result<killjoy_api::Places, ViewError> {
        crate::places::places(self.history, self.roster, self.facts, engine, now)
    }

    /// `GET /context`: current device context entries, known locations, and
    /// matched places.
    pub fn context(
        &self,
        engine: &Engine,
        now: &Now,
    ) -> Result<killjoy_api::ContextResponse, ViewError> {
        crate::places::context(self.history, self.roster, self.facts, engine, now)
    }

    /// `GET /devices`: every client of the account.
    pub fn devices(&self, now: TimeMs) -> Result<Devices, ViewError> {
        let state_stream = self.roster.stream(StreamClass::State, None);
        let latest = |kind: &str| -> Result<BTreeMap<ClientId, Decoded>, ViewError> {
            let mut out = BTreeMap::new();
            for event in self.history.query(
                &Query::new()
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
        let devices = self
            .roster
            .clients(now)
            .into_iter()
            .filter(|(client, _)| !self.roster.is_keeper(client))
            .map(|(client, (grant, valid))| {
                let summary = self.roster.grant_summary(&grant, now);
                DeviceInfo {
                    this_device: &client == self.me(),
                    valid,
                    last_heartbeat: heartbeats.get(&client).and_then(|e| e.received),
                    capabilities: capabilities.get(&client).and_then(
                        |e| match CoreEvent::from_body(&e.body) {
                            Ok(Some(CoreEvent::Capabilities(c))) => Some(c),
                            _ => None,
                        },
                    ),
                    name: self.roster.name(&client),
                    id: client,
                    kind: grant.kind,
                    person: grant.person,
                    grant: Some(summary),
                }
            })
            .collect();
        Ok(Devices { devices })
    }

    /// `GET /usage/summary`: seconds of use grouped by category, service,
    /// app, domain, section or device, across every device this client has
    /// data for, longest first.
    pub fn usage_summary(
        &self,
        query: UsageSummaryQuery,
        now: TimeMs,
    ) -> Result<UsageSummary, ViewError> {
        if query.to < query.from {
            return Err(ViewError::BadRequest("to is before from".into()));
        }
        let names: BTreeMap<String, String> = self
            .roster
            .clients(now)
            .into_keys()
            .map(|client| (client.to_string(), self.roster.name(&client)))
            .collect();
        // Merged by key in milliseconds, so pieces shorter than a second
        // count, then the longest first.
        let used = self.used_in(query.from, query.to, query.active)?;
        let merged = |counts: &dyn Fn(&Used) -> bool| {
            summary::merge_by_key(used.iter().filter(|used| counts(used)).map(|used| {
                ObservedInterval {
                    start: used.start,
                    end: used.end,
                    data: query.group_by.key(&used.usage, &used.device),
                }
            }))
        };
        let seconds = |ms: i64| u64::try_from(ms / TimeMs::SECOND).unwrap_or(0);
        // Time in a mini viewer adds to its own group unless what was in
        // front is in that group too (grouped by device, it always is). The
        // total counts each minute of a device once, so it leaves out a
        // viewer beside something in front and can be less than the groups
        // add up to.
        let mut totals =
            merged(&|used| used.counts_under(|usage| query.group_by.key(usage, &used.device)));
        let total_seconds = merged(&|used| !used.beside())
            .into_iter()
            .map(|total| seconds(total.ms))
            .sum();
        summary::sort_by_duration(&mut totals);
        let groups: Vec<UsageGroup> = totals
            .into_iter()
            .map(|total| UsageGroup {
                name: match query.group_by {
                    GroupBy::Device => total.key.as_ref().and_then(|k| names.get(k).cloned()),
                    _ => None,
                },
                key: total.key,
                seconds: seconds(total.ms),
            })
            .collect();
        Ok(UsageSummary {
            from: query.from,
            to: query.to,
            group_by: query.group_by,
            total_seconds,
            groups,
        })
    }

    /// `GET /usage/detail`: the stretches of use, oldest first: pieces of
    /// foreground intervals that counted, with why. With a limit, the latest
    /// ones are kept.
    pub fn usage_detail(&self, query: UsageDetailQuery) -> Result<UsageDetail, ViewError> {
        if query.to < query.from {
            return Err(ViewError::BadRequest("to is before from".into()));
        }
        let limit = query.limit.map_or(1000, |l| l as usize);
        let mut used = self.used_in(query.from, query.to, query.active)?;
        if query.flood {
            used = usage::flood(used);
        }
        let mut intervals: Vec<Interval> = used
            .into_iter()
            .filter(|Used { device, usage, .. }| {
                query.device.as_ref().is_none_or(|d| d == device)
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
            .map(|used| Interval {
                event: used.event,
                device: used.device,
                start: used.start,
                end: used.end,
                basis: used.basis,
                usage: used.usage,
                over: used.over,
            })
            .collect();
        let excess = intervals.len().saturating_sub(limit);
        intervals.drain(..excess);
        Ok(UsageDetail { intervals })
    }

    /// `GET /rules/{id}/explain`: what the rule's aggregates over its target
    /// count now, piece by piece, as the engine counts them. `None` if the
    /// engine has no such rule in force.
    ///
    /// `engine` must hold the same events as the history.
    pub fn explain_rule(
        &self,
        engine: &Engine,
        now: &Now,
        rule: RuleId,
    ) -> Result<Option<RuleExplanation>, ViewError> {
        let Some(explanation) = engine.explain(self.facts, now, &rule) else {
            return Ok(None);
        };
        // Whose usage the engine counted as its own: the facts' device, which
        // is this client unless a caller asks as another device would.
        let me = self.facts.this_device.clone();
        let names: BTreeMap<ClientId, String> = self
            .roster
            .clients(now.time)
            .into_keys()
            .map(|client| {
                let name = self.roster.name(&client);
                (client, name)
            })
            .collect();
        let mut aggregates = Vec::new();
        for a in explanation.aggregates {
            let end = a.window_end.unwrap_or(now.time);
            // The summaries' pieces come from the same intervals by the same
            // rule, so they carry the labels and basis of the engine's.
            let all_used = self.used_in(a.window_start, end, false)?;
            let used: BTreeMap<(EventId, TimeMs), &Used> = all_used
                .iter()
                .filter(|u| u.device == me)
                .map(|u| ((u.event.clone(), u.start), u))
                .collect();
            let mut counted = Vec::new();
            for c in a.counted {
                let mut piece = CountedPiece {
                    event: c.event.clone(),
                    device: None,
                    start: c.start,
                    end: c.end,
                    items: c.items,
                    basis: None,
                    app: None,
                    domain: None,
                    service: None,
                    category: None,
                    section: None,
                };
                if let Some(u) = used.get(&(c.event.clone(), c.start)) {
                    piece.basis = u.basis;
                    piece.app = u.usage.app.clone();
                    piece.domain = u.usage.domain.clone();
                    piece.service = u.usage.service.clone();
                    piece.category = u.usage.category.clone();
                    piece.section = u.usage.section.clone();
                } else if let Some(event) = self.history.get(&c.event)? {
                    if let Ok(Some(CoreEvent::Session(s))) = CoreEvent::from_body(&event.body) {
                        piece.app = s.app;
                        piece.domain = s.domain;
                        piece.service = s.service;
                        piece.category = s.category;
                        piece.section = s.section;
                    }
                }
                counted.push(piece);
            }
            let contrib_devices: BTreeSet<ClientId> = a
                .contributions
                .iter()
                .map(|(device, _)| device.clone())
                .collect();
            let mut other_counted = Vec::new();
            if !contrib_devices.is_empty() {
                match a.source {
                    Source::TargetSeconds | Source::TargetItems => {
                        let items_only = a.source == Source::TargetItems;
                        for u in &all_used {
                            if !contrib_devices.contains(&u.device) {
                                continue;
                            }
                            if items_only && u.usage.items.unwrap_or(0) == 0 {
                                continue;
                            }
                            let own_labels = self
                                .labeler
                                .own(u.usage.app.as_deref(), u.usage.domain.as_deref());
                            let activity = killjoy_engine::Activity {
                                app: u.usage.app.clone(),
                                domain: u.usage.domain.clone(),
                                service: own_labels.service.or_else(|| u.usage.service.clone()),
                                category: own_labels.category.or_else(|| u.usage.category.clone()),
                                section: u.usage.section.clone(),
                                local: None,
                            };
                            if engine.aggregate_matches_activity(
                                self.facts, now, &rule, a.index, &u.device, &activity,
                            ) {
                                other_counted.push(CountedPiece {
                                    event: u.event.clone(),
                                    device: Some(u.device.clone()),
                                    start: u.start,
                                    end: u.end,
                                    items: u.usage.items.unwrap_or(0),
                                    basis: u.basis,
                                    app: u.usage.app.clone(),
                                    domain: u.usage.domain.clone(),
                                    service: u.usage.service.clone(),
                                    category: u.usage.category.clone(),
                                    section: u.usage.section.clone(),
                                });
                            }
                        }
                    }
                    Source::TargetOpens => {
                        for event in self.history.query(
                            &Query::new()
                                .kind("core/session")
                                .from(a.window_start)
                                .to(end)
                                .oldest_first(),
                        )? {
                            if !contrib_devices.contains(&event.sender) {
                                continue;
                            }
                            let Ok(Some(CoreEvent::Session(s))) = CoreEvent::from_body(&event.body)
                            else {
                                continue;
                            };
                            if s.kind != SessionKind::Open {
                                continue;
                            }
                            // As the engine counts this device's opens: the
                            // front moved into the target.
                            let matches = |front: &Front| {
                                let own_labels = self
                                    .labeler
                                    .own(front.app.as_deref(), front.domain.as_deref());
                                let activity = killjoy_engine::Activity {
                                    app: front.app.clone(),
                                    domain: front.domain.clone(),
                                    service: own_labels.service.or_else(|| front.service.clone()),
                                    category: own_labels
                                        .category
                                        .or_else(|| front.category.clone()),
                                    section: front.section.clone(),
                                    local: None,
                                };
                                engine.aggregate_matches_activity(
                                    self.facts,
                                    now,
                                    &rule,
                                    a.index,
                                    &event.sender,
                                    &activity,
                                )
                            };
                            if matches(&s.front()) && !s.from.as_ref().is_some_and(matches) {
                                let labels = self.labeler.labels(
                                    s.app.as_deref(),
                                    s.domain.as_deref(),
                                    s.section.as_deref(),
                                );
                                other_counted.push(CountedPiece {
                                    event: event.id.clone(),
                                    device: Some(event.sender.clone()),
                                    start: event.body.time,
                                    end: event.body.time,
                                    items: 0,
                                    basis: None,
                                    app: s.app,
                                    domain: s.domain,
                                    service: labels.service.or(s.service),
                                    category: labels.category.or(s.category),
                                    section: s.section,
                                });
                            }
                        }
                    }
                    Source::Events { .. } => {}
                }
            }
            let contributions: Vec<DeviceContribution> = a
                .contributions
                .into_iter()
                .map(|(device, value)| DeviceContribution {
                    name: names.get(&device).cloned(),
                    this_device: false,
                    device,
                    value,
                })
                .collect();
            aggregates.push(AggregateExplanation {
                index: a.index,
                source: a.source,
                limit: a.limit,
                window_start: a.window_start,
                window_end: a.window_end,
                value: a.own + contributions.iter().map(|c| c.value).sum::<f64>(),
                own: a.own,
                contributions,
                counted,
                other_counted,
            });
        }
        Ok(Some(RuleExplanation {
            rule,
            at: now.time,
            aggregates,
        }))
    }

    /// The proposals a device has answered: those named by a
    /// `proposal_accepted` or `proposal_declined` attestation from a device
    /// in the `state` stream.
    pub fn answered_proposals(&self) -> Result<BTreeSet<EventId>, ViewError> {
        let state_stream = self.roster.stream(StreamClass::State, None);
        let mut answered = BTreeSet::new();
        for event in self.history.query(
            &Query::new()
                .kind("core/attestation")
                .stream(state_stream)
                .oldest_first(),
        )? {
            if self
                .facts
                .clients
                .get(&event.sender)
                .is_none_or(|c| c.kind != ClientKind::Device)
            {
                continue;
            }
            let Ok(Some(CoreEvent::Attestation(a))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            if !matches!(a.kind.as_str(), "proposal_accepted" | "proposal_declined") {
                continue;
            }
            if let Some(subject) = a.subject.and_then(|s| EventId::parse(s).ok()) {
                answered.insert(subject);
            }
        }
        Ok(answered)
    }

    /// `GET /proposals`: proposals no device has answered yet from clients
    /// that still hold a valid grant, oldest first,
    /// with what each proposed mapping would do to `engine`'s rules.
    pub fn proposals(&self, engine: &Engine, now: &Now) -> Result<Proposals, ViewError> {
        let answered = self.answered_proposals()?;
        let clients = self.roster.clients(now.time);
        let mut items = Vec::new();
        for event in self
            .history
            .query(&Query::new().kind("core/proposal").oldest_first())?
        {
            if self.view(&event).is_none() || answered.contains(&event.id) {
                continue;
            }
            let Ok(Some(CoreEvent::Proposal(proposal))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            if proposal.is_empty() {
                continue;
            }
            // A proposal goes with its sender: once a device removes the
            // app or agent (or its grant runs out), what it asked for and
            // nobody answered is no longer offered. Devices that joined
            // after its stream was cleared never see it, so every device
            // agrees.
            if !clients.get(&event.sender).is_some_and(|(_, valid)| *valid) {
                continue;
            }
            let sender_info = clients.get(&event.sender);
            let sender_name = sender_info.map(|_| self.roster.name(&event.sender));
            items.push(ProposalItem {
                event: event.id,
                sender: event.sender,
                sender_name,
                sender_kind: sender_info.map(|(g, _)| g.kind),
                time: event.body.time,
                received: event.received,
                mapping_effect: proposal
                    .mapping
                    .as_ref()
                    .map(|m| self.mapping_effect(engine, now, m)),
                proposal,
            });
        }
        Ok(Proposals { proposals: items })
    }

    /// What `mapping` would do if a device of the account made it now, as
    /// accepting a proposal does: which blocks the engine would count the
    /// member towards that it doesn't now, and which it would stop counting
    /// it towards once their terms allow.
    ///
    /// Both are read at a time far enough ahead that every loosening change
    /// has waited out its block's delay, on a copy of the engine with the
    /// mapping and one without, so changes already waiting don't show as
    /// this one's. Only blocks that haven't retired are listed.
    pub fn mapping_effect(&self, engine: &Engine, now: &Now, mapping: &Mapping) -> MappingEffect {
        let (labels, activity) = self.member_activity(&mapping.member);
        let mut effect = MappingEffect {
            service: labels.service,
            category: labels.category,
            ..MappingEffect::default()
        };
        let Some(activity) = activity else {
            return effect;
        };
        // A device's own mapping, as the accepting device would make it.
        let devices = || {
            self.facts
                .clients
                .iter()
                .filter(|(_, c)| c.kind == ClientKind::Device && !c.keeper)
                .map(|(id, _)| id)
        };
        let Some(device) = devices()
            .find(|id| *id == self.me())
            .or_else(|| devices().next())
        else {
            return effect;
        };
        let blocks: Vec<killjoy_engine::RuleState> = engine
            .rules(self.facts, now)
            .into_iter()
            .filter(|r| r.rule.kind == RuleKind::Block && !r.retired && !r.awaiting_acceptance)
            .collect();
        let delay = |r: &Rule| i64::try_from(r.retire.delay_ms).unwrap_or(i64::MAX);
        let ahead = blocks
            .iter()
            .map(|r| {
                let after_delay = now.time.plus(delay(&r.rule));
                r.rule
                    .retire
                    .not_before
                    .map_or(after_delay, |t| t.max(after_delay))
            })
            .max()
            .unwrap_or(now.time)
            .plus(1);
        let later = Now {
            time: ahead,
            ..now.clone()
        };
        let mut with = engine.clone();
        with.apply(&Decoded {
            // After every real event id, so it is the latest at its time.
            id: EventId::new_unchecked("7ZZZZZZZZZZZZZZZZZZZZZZZZZ"),
            stream: self.roster.stream(StreamClass::Rules, None),
            sender: device.clone(),
            seq: None,
            received: Some(now.time),
            body: CoreEvent::Mapping(mapping.clone()).to_body(now.time),
        });
        let me = &self.facts.this_device;
        for r in blocks {
            let before =
                engine.rule_matches_activity(self.facts, &later, &r.rule.id, me, &activity);
            let after = with.rule_matches_activity(self.facts, &later, &r.rule.id, me, &activity);
            let named = || NamedRule {
                id: r.rule.id.clone(),
                name: r.rule.name.clone(),
                delay_ms: r.rule.retire.delay_ms,
            };
            match (before, after) {
                (false, true) => effect.brings_under.push(named()),
                (true, false) => effect.takes_out_of.push(named()),
                _ => {}
            }
        }
        effect
    }

    /// The labels people see on a mapping's member now (for an app or a
    /// domain), and the activity the engine would match it as, labelled
    /// from the catalogue as every activity it decides about is.
    fn member_activity(&self, member: &Matcher) -> (Labels, Option<Activity>) {
        let catalog = killjoy_catalog::Catalog::builtin();
        let of_service = |service: &str| catalog.category_of_service(service).map(str::to_owned);
        match member {
            Matcher::App(app) => {
                let own = self.labeler.own(Some(app), None);
                let activity = Activity {
                    app: Some(app.clone()),
                    service: own.service,
                    category: own.category,
                    ..Activity::default()
                };
                (self.labeler.labels(Some(app), None, None), Some(activity))
            }
            Matcher::Domain(domain) => {
                let own = self.labeler.own(None, Some(domain));
                let activity = Activity {
                    domain: Some(domain.clone()),
                    service: own.service,
                    category: own.category,
                    ..Activity::default()
                };
                (
                    self.labeler.labels(None, Some(domain), None),
                    Some(activity),
                )
            }
            Matcher::Service(service) => {
                let activity = Activity {
                    service: Some(service.clone()),
                    category: of_service(service),
                    ..Activity::default()
                };
                (Labels::default(), Some(activity))
            }
            Matcher::Section { service, section } => {
                let activity = Activity {
                    service: Some(service.clone()),
                    category: of_service(service),
                    section: Some(section.clone()),
                    ..Activity::default()
                };
                (Labels::default(), Some(activity))
            }
            _ => (Labels::default(), None),
        }
    }

    /// `GET /events`: stored events, decoded. Events in streams this client
    /// can't place (such as those a device made standalone before joining an
    /// account) no longer count and aren't listed.
    pub fn events(&self, query: EventsQuery) -> Result<Events, ViewError> {
        let mut history_query = Query::new();
        history_query.newest_first = matches!(query.order.unwrap_or_default(), Order::Desc);
        if let Some(kind) = query.kind.as_ref().filter(|k| !k.ends_with('*')) {
            history_query = history_query.kind(kind.clone());
        }
        if let Some(sender) = &query.sender {
            history_query = history_query.sender(sender.clone());
        }
        if let Some(from) = query.from {
            history_query = history_query.from(from);
        }
        if let Some(to) = query.to {
            history_query = history_query.to(to);
        }
        if let Some(class @ (StreamClass::Summary | StreamClass::Rules | StreamClass::State)) =
            query.stream_class
        {
            history_query = history_query.stream(self.roster.stream(class, None));
        }
        let events = self
            .history
            .query(&history_query)?
            .iter()
            .filter_map(|event| self.view(event))
            .filter(|event| query.matches(event))
            .take(query.effective_limit())
            .collect();
        Ok(Events { events })
    }

    /// `GET /rules`: every rule with its state, ordered by rule id. A rule
    /// this client made that the relay hasn't received yet is listed with no
    /// `received` time; an allow isn't in force until it has one.
    ///
    /// `engine` must hold the same events as the history.
    pub fn rules(&self, engine: &mut Engine, now: &Now) -> Result<Rules, ViewError> {
        let now = now.clone();
        let rules_stream = self.roster.stream(StreamClass::Rules, None);
        let of_kind = |kind: &str| {
            self.history.query(
                &Query::new()
                    .kind(kind)
                    .stream(rules_stream.clone())
                    .oldest_first(),
            )
        };
        let rule_events = of_kind("core/rule")?;
        let sender_by_event: BTreeMap<EventId, ClientId> = rule_events
            .iter()
            .map(|e| (e.id.clone(), e.sender.clone()))
            .collect();
        let retires = of_kind("core/retire")?;
        let cancelled: BTreeSet<EventId> = of_kind("core/cancel")?
            .iter()
            .filter_map(|e| match CoreEvent::from_body(&e.body) {
                Ok(Some(CoreEvent::Cancel(c))) => Some(c.retire),
                _ => None,
            })
            .collect();
        // As the engine counts them: from a device, in the `state` stream.
        let state_stream = self.roster.stream(StreamClass::State, None);
        let approvals: Vec<(String, killjoy_model::PersonId, TimeMs)> = self
            .history
            .query(
                &Query::new()
                    .kind("core/attestation")
                    .stream(state_stream.clone())
                    .oldest_first(),
            )?
            .into_iter()
            .filter_map(|e| {
                let Ok(Some(CoreEvent::Attestation(a))) = CoreEvent::from_body(&e.body) else {
                    return None;
                };
                let client = self.facts.clients.get(&e.sender)?;
                if client.kind != ClientKind::Device {
                    return None;
                }
                let person = client.person.clone();
                (a.kind == "approval")
                    .then(|| Some((a.subject?, person, e.received?)))
                    .flatten()
            })
            .collect();

        // Contributions for progress reporting: own values directly from the
        // engine, plus other valid devices' latest contributions from `state`.
        let facts = self.facts;
        let evaluation = engine.evaluate(facts, &now);
        let own_contributions: BTreeMap<(RuleId, u32), (TimeMs, f64)> = evaluation
            .contributions
            .into_iter()
            .map(|c| ((c.rule, c.aggregate), (c.window_start, c.value.max(0.0))))
            .collect();
        let mut other_contributions: BTreeMap<(ClientId, RuleId), (TimeMs, f64)> = BTreeMap::new();
        for ev in self.history.query(
            &Query::new()
                .kind("core/contribution")
                .stream(state_stream)
                .oldest_first(),
        )? {
            if let Ok(Some(CoreEvent::Contribution(c))) = CoreEvent::from_body(&ev.body) {
                if c.aggregate == 0 && c.value.is_finite() {
                    other_contributions
                        .insert((ev.sender, c.rule), (c.window_start, c.value.max(0.0)));
                }
            }
        }
        let clients: BTreeMap<ClientId, (String, bool)> = self
            .roster
            .clients(now.time)
            .into_iter()
            .map(|(id, (_, valid))| {
                let name = self.roster.name(&id);
                (id, (name, valid))
            })
            .collect();

        // When each retirement takes effect: `None` while it waits for the
        // relay's time or an approval.
        let effective = |rule: &Rule, event: &Decoded| -> (Option<TimeMs>, bool) {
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
        for r in engine.rules(facts, &now) {
            let mut pending = Vec::new();
            let mut retired = None;
            for event in &retires {
                let counts = matches!(CoreEvent::from_body(&event.body),
                    Ok(Some(CoreEvent::Retire(x))) if x.rule == r.rule.id)
                    && facts.clients.get(&event.sender).is_some_and(|c| {
                        c.person == r.rule.owner
                            && c.rules_at(event.received).is_some_and(|rc| rc.retire)
                    })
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
            let in_force = r.in_force && retired.is_none();
            let waiting = r.awaiting_acceptance;
            let in_force_until = if in_force && r.rule.kind == RuleKind::Block {
                let mut until = block_ends(engine, &r.rule.id, facts, &now);
                if let Some(end) = one_off_end(&r.rule.when).filter(|t| *t > now.time) {
                    until = Some(until.map_or(end, |u| u.min(end)));
                }
                if let Some(retire_at) =
                    pending.first().and_then(|p| p.at).filter(|t| *t > now.time)
                {
                    until = Some(until.map_or(retire_at, |u| u.min(retire_at)));
                }
                until
            } else {
                None
            };
            let next_start =
                if !in_force && !waiting && retired.is_none() && r.rule.kind == RuleKind::Block {
                    block_next_start(engine, &r.rule, facts, &now)
                } else {
                    None
                };
            let progress = if retired.is_none() && !waiting {
                self.rule_progress(
                    engine,
                    &r.rule,
                    &now,
                    &own_contributions,
                    &other_contributions,
                    &clients,
                )?
            } else {
                None
            };
            let way_through = match crate::ways::way_of(&r.rule) {
                Some(way) if retired.is_none() && !waiting => {
                    Some(self.way_state(&r.rule, way, now.time)?)
                }
                _ => None,
            };
            let sender = sender_by_event.get(&r.event).cloned();
            // Of several events waiting under one rule id, the first is listed.
            if waiting && by_id.contains_key(&r.rule.id) {
                continue;
            }
            by_id.insert(
                r.rule.id.clone(),
                RuleState {
                    awaiting_acceptance: waiting,
                    accepted: r.accepted,
                    way_through,
                    in_force,
                    in_force_until,
                    next_start,
                    progress,
                    lifted: r.lifted,
                    lifted_until: r.lifted_until,
                    retiring: pending,
                    retired,
                    wins_against: r.wins_against,
                    unreadable: r.unreadable,
                    event: r.event,
                    sender,
                    received: Some(r.received),
                    rule: r.rule,
                },
            );
        }
        // The engine places an allow only once the relay has given it a
        // `received` time, and an unsent block it treats as received now.
        for event in rule_events {
            if event.received.is_some() {
                continue;
            }
            let Ok(Some(CoreEvent::Rule(rule))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            match by_id.get_mut(&rule.id) {
                Some(state) => {
                    state.received = None;
                    if state.sender.is_none() {
                        state.sender = Some(event.sender);
                    }
                }
                None => {
                    // An allow about someone else waits for them as well.
                    let waiting = rule.owner != rule.subject;
                    by_id.insert(
                        rule.id.clone(),
                        RuleState {
                            rule,
                            event: event.id,
                            sender: Some(event.sender),
                            received: None,
                            in_force: false,
                            in_force_until: None,
                            next_start: None,
                            progress: None,
                            lifted: false,
                            lifted_until: None,
                            retiring: Vec::new(),
                            retired: None,
                            wins_against: Vec::new(),
                            unreadable: false,
                            awaiting_acceptance: waiting,
                            accepted: None,
                            way_through: None,
                        },
                    );
                }
            }
        }
        Ok(Rules {
            rules: by_id.into_values().collect(),
        })
    }

    /// Computes progress toward `rule`'s first aggregate condition (if any) in
    /// its current window. Shared aggregates use `own_contributions` from the
    /// engine plus other valid devices' latest contributions in the store;
    /// local / rolling / session aggregates over the rule's target are what
    /// the engine counts ([`Reader::explain_rule`]), and those over events
    /// are counted from the history.
    pub fn rule_progress(
        &self,
        engine: &Engine,
        rule: &Rule,
        now: &Now,
        own_contributions: &BTreeMap<(RuleId, u32), (TimeMs, f64)>,
        other_contributions: &BTreeMap<(ClientId, RuleId), (TimeMs, f64)>,
        clients: &BTreeMap<ClientId, (String, bool)>,
    ) -> Result<Option<RuleProgress>, ViewError> {
        let Some(limit) = first_aggregate(&rule.when) else {
            return Ok(None);
        };
        let shared = is_shared_aggregate(limit);
        if shared {
            let Some((win_start, own_value)) =
                own_contributions.get(&(rule.id.clone(), 0)).copied()
            else {
                return Ok(None);
            };
            let me = self.me();
            let mut total = own_value;
            let mut by_device = Vec::new();
            if own_value > 0.0 {
                by_device.push(DeviceContribution {
                    device: me.clone(),
                    name: clients
                        .get(me)
                        .map(|(name, _)| name.clone())
                        .or_else(|| Some(self.name.to_owned())),
                    this_device: true,
                    value: own_value,
                });
            }
            for ((sender, rule_id), (ws, value)) in other_contributions {
                if rule_id != &rule.id || *ws != win_start || sender == me {
                    continue;
                }
                let Some((name, valid)) = clients.get(sender) else {
                    continue;
                };
                if !*valid {
                    continue;
                }
                total += *value;
                if *value > 0.0 {
                    by_device.push(DeviceContribution {
                        device: sender.clone(),
                        name: Some(name.clone()),
                        this_device: false,
                        value: *value,
                    });
                }
            }
            by_device.sort_by(|a, b| {
                b.value
                    .total_cmp(&a.value)
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.device.cmp(&b.device))
            });
            return Ok(Some(RuleProgress {
                value: total,
                limit: limit.value,
                shared: true,
                by_device,
            }));
        }

        let value = if let Source::Events { .. } = limit.source {
            let Some((win_start, win_end)) =
                self.aggregate_window(&rule.time, limit.window, now.time)?
            else {
                return Ok(None);
            };
            self.events_value(rule, limit, win_start, win_end)?
        } else {
            // What the engine counts, as `GET /rules/{id}/explain` shows it.
            let Some(explained) = engine
                .explain(self.facts, now, &rule.id)
                .and_then(|e| e.aggregates.into_iter().find(|a| a.index == 0))
            else {
                return Ok(None);
            };
            explained.own
        };
        Ok(Some(RuleProgress {
            value,
            limit: limit.value,
            shared: false,
            by_device: Vec::new(),
        }))
    }

    fn aggregate_window(
        &self,
        time: &RuleTime,
        window: Window,
        now: TimeMs,
    ) -> Result<Option<(TimeMs, TimeMs)>, ViewError> {
        Ok(match window {
            Window::Day => {
                let Ok(start) = killjoy_engine::day_start(time, self.zone, now) else {
                    return Ok(None);
                };
                let end = killjoy_engine::day_start(time, self.zone, start.plus(25 * TimeMs::HOUR))
                    .unwrap_or_else(|_| start.plus(TimeMs::DAY));
                Some((start, end))
            }
            Window::Week => {
                let Ok(start) = killjoy_engine::week_start(time, self.zone, now) else {
                    return Ok(None);
                };
                let end = killjoy_engine::week_start(time, self.zone, start.plus(8 * TimeMs::DAY))
                    .unwrap_or_else(|_| start.plus(7 * TimeMs::DAY));
                Some((start, end))
            }
            Window::Hour => {
                let start = TimeMs(now.0 - now.0.rem_euclid(TimeMs::HOUR));
                Some((start, start.plus(TimeMs::HOUR)))
            }
            Window::RollingMs(ms) => {
                let len = i64::try_from(ms).unwrap_or(i64::MAX);
                Some((now.minus(len), now))
            }
            Window::Session => {
                let unlocks = self.history.query(
                    &Query::new()
                        .kind("core/session")
                        .sender(self.me().clone())
                        .stream(self.roster.stream(StreamClass::Detail, Some(self.me())))
                        .to(now.plus(1))
                        .newest_first(),
                )?;
                let start = unlocks
                    .into_iter()
                    .find_map(|e| match CoreEvent::from_body(&e.body) {
                        Ok(Some(CoreEvent::Session(s))) if s.kind == SessionKind::Unlock => {
                            Some(e.body.time)
                        }
                        _ => None,
                    })
                    .unwrap_or(TimeMs(0));
                Some((start, now.plus(1)))
            }
        })
    }

    /// What an aggregate over events counts in `[win_start, win_end)`.
    fn events_value(
        &self,
        rule: &Rule,
        limit: &Aggregate,
        win_start: TimeMs,
        win_end: TimeMs,
    ) -> Result<f64, ViewError> {
        match &limit.source {
            Source::Events {
                kind,
                from,
                from_person,
                field,
                matching,
            } => {
                let mut query = Query::new().kind(kind.clone()).oldest_first();
                if let Some(sender) = from {
                    query = query.sender(sender.clone());
                }
                let mut total = 0.0;
                for event in self.history.query(&query)? {
                    let Some(received) = event.received else {
                        continue;
                    };
                    if received < win_start || received >= win_end {
                        continue;
                    }
                    let Some(client) = self.facts.clients.get(&event.sender) else {
                        continue;
                    };
                    if let Some(person) = from_person {
                        if client.kind != ClientKind::Device || &client.person != person {
                            continue;
                        }
                    }
                    if kind == "core/attestation" && !self.is_own_act(&event, &rule.subject) {
                        continue;
                    }
                    if !matching.is_empty() {
                        let matches = event.body.data.as_object().is_some_and(|obj| {
                            matching.iter().all(|(k, v)| {
                                obj.get(k).and_then(serde_json::Value::as_str) == Some(v.as_str())
                            })
                        });
                        if !matches {
                            continue;
                        }
                    }
                    match field {
                        None => total += 1.0,
                        Some(name) => {
                            if let Some(v) = event
                                .body
                                .data
                                .get(name)
                                .and_then(serde_json::Value::as_f64)
                                .filter(|v| v.is_finite())
                            {
                                total += v;
                            }
                        }
                    }
                }
                Ok(total)
            }
            _ => Ok(0.0),
        }
    }
}

/// When the block `rule` is expected to stop being in force if no new
/// events arrive, for telling the person how long it lasts: the engine is
/// stepped through its own `next_change` times on a copy, up to a week
/// ahead. `None` if it would still be in force then.
pub fn block_ends(
    engine: &Engine,
    rule: &killjoy_model::RuleId,
    facts: &Facts,
    now: &Now,
) -> Option<TimeMs> {
    const STEPS: usize = 200;
    let horizon = now.time.plus(7 * TimeMs::DAY);
    let mut engine = engine.clone();
    let mut at = now.clone();
    for _ in 0..STEPS {
        let evaluation = engine.evaluate(facts, &at);
        if !evaluation.blocks.iter().any(|b| &b.rule == rule) {
            return Some(at.time);
        }
        match evaluation.next_change {
            Some(next) if next > at.time && next <= horizon => at.time = next,
            _ => return None,
        }
    }
    None
}

/// When a block that is not currently in force is expected to next start
/// applying if no new events arrive (for schedules and future one-offs):
/// steps a copy of the engine through its `next_change` times up to eight
/// days ahead.
pub fn block_next_start(engine: &Engine, rule: &Rule, facts: &Facts, now: &Now) -> Option<TimeMs> {
    if !has_timed_start(&rule.when) {
        return None;
    }
    const STEPS: usize = 200;
    let horizon = now.time.plus(8 * TimeMs::DAY);
    let mut engine = engine.clone();
    let mut at = now.clone();
    for _ in 0..STEPS {
        let evaluation = engine.evaluate(facts, &at);
        if evaluation.blocks.iter().any(|b| b.rule == rule.id) {
            return (at.time > now.time).then_some(at.time);
        }
        match evaluation.next_change {
            Some(next) if next > at.time && next <= horizon => at.time = next,
            _ => return None,
        }
    }
    None
}

/// When a one-off block (`between`) stops, if it is one.
pub fn one_off_end(when: &Condition) -> Option<TimeMs> {
    match when {
        Condition::Between { to, .. } => Some(*to),
        Condition::All(parts) => parts.iter().filter_map(one_off_end).min(),
        _ => None,
    }
}

fn has_timed_start(when: &Condition) -> bool {
    match when {
        Condition::Schedule(_) | Condition::Between { .. } => true,
        Condition::All(parts) | Condition::Any(parts) => parts.iter().any(has_timed_start),
        _ => false,
    }
}

/// The aggregate a rule's progress is reported for: its first.
pub fn first_aggregate(when: &Condition) -> Option<&Aggregate> {
    match when {
        Condition::Aggregate(agg) => Some(agg),
        Condition::All(parts) | Condition::Any(parts) => parts.iter().find_map(first_aggregate),
        Condition::Not(inner) => first_aggregate(inner),
        _ => None,
    }
}

/// Whether an aggregate is summed across devices through contributions.
/// Otherwise each device counts it from its own events alone.
pub fn is_shared_aggregate(aggregate: &Aggregate) -> bool {
    aggregate.scope == Scope::Shared
        && matches!(aggregate.window, Window::Day | Window::Week | Window::Hour)
        && !matches!(aggregate.source, Source::Events { .. })
}
