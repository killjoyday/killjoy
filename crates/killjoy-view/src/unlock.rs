//! Read views for approval unlock grants (`core/unlock_request` and
//! `core/unlock_answer`), shared by the device node and the web app.
//!
//! Mirrors the engine's exact validation rules (`docs/protocol.md`, "Unlock
//! grants"): requests come from a device of `rule.subject` in the `rules`
//! stream; answers come from the rule's named approver (`from` client or any
//! device of `from_person`) in an `ext` stream; only the earliest valid answer
//! per `(rule, request)` within `[req.received, req.expires_at]` counts.

use std::collections::BTreeMap;

use killjoy_api::{
    UnlockAnswerSummary, UnlockRequestStatus, UnlockRequestView, UnlockRequests,
    UnlockRequestsQuery, WayHow, WayPer, WayState, WayThrough, UNLOCK_REQUEST_COOLDOWN_MS,
};
use killjoy_engine::{Engine, Facts, Now};
use killjoy_model::{
    Approver, ClientId, ClientKind, CoreEvent, Decoded, EventId, Matcher, Rule, StreamClass,
    Target, TimeMs, UnlockAnswer, UnlockDecision, UnlockRequest, UNLOCK_ANSWER, UNLOCK_REQUEST,
};

use crate::history::Query;
use crate::roster::Roster;
use crate::view::Reader;
use crate::ways::way_of;
use crate::ViewError;

/// Whether `sender` is allowed to answer an approval exit with `approver`.
pub fn approver_matches(facts: &Facts, approver: &Approver, sender: &ClientId) -> bool {
    match approver {
        Approver::Client { client } => sender == client,
        Approver::Person { person } => facts
            .clients
            .get(sender)
            .is_some_and(|c| c.kind == ClientKind::Device && c.person == *person),
    }
}

/// Whether `approver` currently holds a valid grant (for a client) or has at
/// least one valid device (for a person).
pub fn approver_is_valid(roster: &Roster, approver: &Approver, now: TimeMs) -> bool {
    match approver {
        Approver::Client { client } => roster.holds_grant(client, now),
        Approver::Person { person } => roster
            .clients(now)
            .into_values()
            .any(|(g, valid)| valid && g.kind == ClientKind::Device && g.person == *person),
    }
}

/// Human-readable display name for `approver`, if known from the roster.
pub fn approver_display_name(roster: &Roster, approver: &Approver, now: TimeMs) -> Option<String> {
    match approver {
        Approver::Client { client } => {
            let name = roster.name(client);
            (!name.is_empty()).then_some(name)
        }
        Approver::Person { person } => {
            // Collect names of valid devices belonging to this person; if none
            // are valid anymore, fall back to any known device of theirs.
            let clients = roster.clients(now);
            let mut names: Vec<String> = clients
                .iter()
                .filter(|(_, (g, valid))| {
                    *valid && g.kind == ClientKind::Device && g.person == *person
                })
                .map(|(id, _)| roster.name(id))
                .filter(|n| !n.is_empty())
                .collect();
            if names.is_empty() {
                names = clients
                    .iter()
                    .filter(|(_, (g, _))| g.kind == ClientKind::Device && g.person == *person)
                    .map(|(id, _)| roster.name(id))
                    .filter(|n| !n.is_empty())
                    .collect();
            }
            names.into_iter().next()
        }
    }
}

/// Short plain-text summary of a rule's target, for approvers who hold only
/// `read: [rules]`.
pub fn target_summary(target: &Target) -> String {
    let describe_list = |matchers: &[Matcher]| -> String {
        let items: Vec<String> = matchers.iter().map(describe_matcher).collect();
        match items.len() {
            0 => "nothing".into(),
            1..=4 => items.join(", "),
            n => format!("{}, +{} more", items[..3].join(", "), n - 3),
        }
    };
    match target {
        Target::Any(ms) => describe_list(ms),
        Target::AllExcept(ms) if ms.is_empty() => "everything".into(),
        Target::AllExcept(ms) => format!("everything except {}", describe_list(ms)),
    }
}

fn describe_matcher(m: &Matcher) -> String {
    match m {
        Matcher::App(s) | Matcher::Domain(s) | Matcher::Service(s) | Matcher::Category(s) => {
            s.clone()
        }
        Matcher::Section { service, section } => format!("{service}/{section}"),
        Matcher::Device(c) => format!("device {c}"),
        Matcher::Local { .. } => "selected apps".into(),
    }
}

struct EvaluatedRule {
    requests: Vec<UnlockRequestView>,
    used: Option<u32>,
    approver_valid: bool,
}

impl Reader<'_> {
    fn non_empty_name(&self, client: &ClientId) -> Option<String> {
        let name = self.roster.name(client);
        (!name.is_empty()).then_some(name)
    }

    fn sender_valid_at(&self, sender: &ClientId, at: Option<TimeMs>) -> bool {
        self.facts
            .clients
            .get(sender)
            .is_some_and(|c| c.revoked.is_none_or(|rev| at.is_none_or(|t| t < rev)))
    }

    /// Evaluates every unlock request and answer for one approval rule.
    fn evaluate_approval_rule(
        &self,
        rule: &Rule,
        way: &WayThrough,
        raw_requests: &[Decoded],
        raw_answers: &[Decoded],
        now: TimeMs,
    ) -> EvaluatedRule {
        let WayHow::Approval {
            approver,
            condition,
        } = &way.how
        else {
            return EvaluatedRule {
                requests: Vec::new(),
                used: None,
                approver_valid: false,
            };
        };
        let condition = condition.as_deref();
        let approver_valid = approver_is_valid(self.roster, approver, now);
        let approver_name = approver_display_name(self.roster, approver, now);
        let can_answer_rule = approver_matches(self.facts, approver, self.me());
        let target_text = target_summary(&rule.target);

        // 1. Collect valid requests for this rule from a device of `rule.subject`.
        struct ValidReq<'a> {
            event: &'a Decoded,
            body: UnlockRequest,
        }
        let mut req_by_id: BTreeMap<EventId, ValidReq<'_>> = BTreeMap::new();
        for ev in raw_requests {
            if ev.received.is_none() && ev.sender != *self.me() {
                continue;
            }
            if !self.sender_valid_at(&ev.sender, ev.received) {
                continue;
            }
            let is_subject_device = self
                .facts
                .clients
                .get(&ev.sender)
                .is_some_and(|c| c.kind == ClientKind::Device && c.person == rule.subject);
            if !is_subject_device {
                continue;
            }
            let Ok(Some(CoreEvent::UnlockRequest(req))) = CoreEvent::from_body(&ev.body) else {
                continue;
            };
            if req.rule != rule.id {
                continue;
            }
            req_by_id.insert(
                ev.id.clone(),
                ValidReq {
                    event: ev,
                    body: req,
                },
            );
        }

        // 2. Collect valid answers for this rule from a permitted approver in an
        //    `ext` stream, keeping the earliest valid answer per `request`.
        struct ValidAns<'a> {
            event: &'a Decoded,
            body: UnlockAnswer,
            sort_time: TimeMs,
        }
        let mut earliest_for_req: BTreeMap<EventId, ValidAns<'_>> = BTreeMap::new();
        let mut unsolicited_grants: Vec<TimeMs> = Vec::new();
        for ev in raw_answers {
            if !self
                .facts
                .streams
                .get(&ev.stream)
                .is_some_and(|s| s.class == StreamClass::Ext)
            {
                continue;
            }
            if ev.received.is_none() && ev.sender != *self.me() {
                continue;
            }
            if !self.sender_valid_at(&ev.sender, ev.received) {
                continue;
            }
            if !approver_matches(self.facts, approver, &ev.sender) {
                continue;
            }
            let Ok(Some(CoreEvent::UnlockAnswer(ans))) = CoreEvent::from_body(&ev.body) else {
                continue;
            };
            if ans.rule != rule.id {
                continue;
            }
            let at = ev.received.unwrap_or(now);
            match &ans.request {
                None => {
                    if ans.decision == UnlockDecision::Grant && ev.received.is_some() {
                        unsolicited_grants.push(at);
                    }
                }
                Some(req_id) => {
                    let Some(req) = req_by_id.get(req_id) else {
                        continue;
                    };
                    let Some(req_rec) = req.event.received else {
                        continue;
                    };
                    if at < req_rec || at > req.body.expires_at {
                        continue;
                    }
                    let replace = earliest_for_req
                        .get(req_id)
                        .is_none_or(|cur| (at, &ev.id) < (cur.sort_time, &cur.event.id));
                    if replace {
                        earliest_for_req.insert(
                            req_id.clone(),
                            ValidAns {
                                event: ev,
                                body: ans,
                                sort_time: at,
                            },
                        );
                    }
                }
            }
        }

        // 3. Count valid grants against `way.cap` in the current day/week.
        let used = way.cap.map(|cap| {
            let cap_start = match cap.per {
                WayPer::Day => killjoy_engine::day_start(&rule.time, self.zone, now),
                WayPer::Week => killjoy_engine::week_start(&rule.time, self.zone, now),
            }
            .unwrap_or(now.minus(TimeMs::DAY));
            let linked = earliest_for_req
                .values()
                .filter(|ans| {
                    ans.body.decision == UnlockDecision::Grant && ans.sort_time >= cap_start
                })
                .count();
            let unlinked = unsolicited_grants
                .iter()
                .filter(|&&at| at >= cap_start)
                .count();
            u32::try_from(linked + unlinked).unwrap_or(u32::MAX)
        });

        // 4. Build views, newest first.
        let mut requests: Vec<UnlockRequestView> = req_by_id
            .into_values()
            .map(|req| {
                let ans = earliest_for_req.get(&req.event.id);
                let answer = ans.map(|a| UnlockAnswerSummary {
                    event: a.event.id.clone(),
                    by: a.event.sender.clone(),
                    by_name: self.non_empty_name(&a.event.sender),
                    decision: a.body.decision,
                    note: a.body.note.clone(),
                    received: a.event.received,
                });
                let status = if let Some(a) = &answer {
                    match a.decision {
                        UnlockDecision::Grant => UnlockRequestStatus::Granted,
                        UnlockDecision::Decline => UnlockRequestStatus::Declined,
                    }
                } else if req.event.received.is_none() {
                    UnlockRequestStatus::PendingSync
                } else if now > req.body.expires_at {
                    UnlockRequestStatus::Expired
                } else {
                    UnlockRequestStatus::Open
                };
                let can_answer =
                    can_answer_rule && approver_valid && status == UnlockRequestStatus::Open;
                UnlockRequestView {
                    event: req.event.id.clone(),
                    rule: rule.id.clone(),
                    rule_name: rule.name.clone(),
                    target_summary: target_text.clone(),
                    requester: rule.subject.clone(),
                    requester_device: req.event.sender.clone(),
                    requester_device_name: self.non_empty_name(&req.event.sender),
                    approver: approver.clone(),
                    approver_name: approver_name.clone(),
                    approver_valid,
                    condition: condition.map(str::to_owned),
                    opens_minutes: way.opens_minutes,
                    cap: way.cap,
                    used,
                    note: req.body.note,
                    requested_at: req.event.body.time,
                    received: req.event.received,
                    expires_at: req.body.expires_at,
                    status,
                    answer,
                    can_answer,
                }
            })
            .collect();

        requests.sort_by(|a, b| {
            b.requested_at
                .cmp(&a.requested_at)
                .then_with(|| b.event.cmp(&a.event))
        });

        EvaluatedRule {
            requests,
            used,
            approver_valid,
        }
    }

    /// Computes [`WayState`] for a rule whose way through is [`WayHow::Approval`].
    pub(crate) fn approval_way_state(
        &self,
        rule: &Rule,
        way: WayThrough,
        now: TimeMs,
    ) -> Result<WayState, ViewError> {
        if !matches!(way.how, WayHow::Approval { .. }) {
            return Err(ViewError::BadRequest("not an approval way".into()));
        }
        let rules_stream = self.roster.stream(StreamClass::Rules, None);
        let raw_requests = self.history.query(
            &Query::new()
                .kind(UNLOCK_REQUEST)
                .stream(rules_stream)
                .oldest_first(),
        )?;
        let raw_answers = self
            .history
            .query(&Query::new().kind(UNLOCK_ANSWER).oldest_first())?;

        let eval = self.evaluate_approval_rule(rule, &way, &raw_requests, &raw_answers, now);

        let open_request = eval
            .requests
            .iter()
            .find(|r| {
                matches!(
                    r.status,
                    UnlockRequestStatus::Open | UnlockRequestStatus::PendingSync
                )
            })
            .cloned();

        let last_answer = eval
            .requests
            .iter()
            .filter_map(|r| r.answer.as_ref())
            .max_by(|a, b| {
                a.received
                    .cmp(&b.received)
                    .then_with(|| a.event.cmp(&b.event))
            })
            .cloned();

        let retry_after = if open_request.is_some() {
            None
        } else {
            eval.requests.first().and_then(|latest| {
                let until = match latest.status {
                    UnlockRequestStatus::Declined => latest
                        .answer
                        .as_ref()
                        .and_then(|a| a.received)
                        .unwrap_or(latest.requested_at)
                        .plus(UNLOCK_REQUEST_COOLDOWN_MS),
                    UnlockRequestStatus::Expired => {
                        latest.expires_at.plus(UNLOCK_REQUEST_COOLDOWN_MS)
                    }
                    _ => return None,
                };
                (until > now).then_some(until)
            })
        };

        Ok(WayState {
            way,
            used: eval.used,
            opens_at: None,
            earned_seconds: None,
            waiting_for_relay: None,
            arrived_late: false,
            open_request,
            last_answer,
            approver_valid: Some(eval.approver_valid),
            retry_after,
        })
    }

    /// `GET /unlock-requests`: every unlock request on live (non-retired,
    /// accepted) approval rules visible to this client, newest first.
    pub fn unlock_requests(
        &self,
        engine: &Engine,
        query: UnlockRequestsQuery,
        now: Now,
    ) -> Result<UnlockRequests, ViewError> {
        let rules_stream = self.roster.stream(StreamClass::Rules, None);
        let raw_requests = self.history.query(
            &Query::new()
                .kind(UNLOCK_REQUEST)
                .stream(rules_stream)
                .oldest_first(),
        )?;
        let raw_answers = self
            .history
            .query(&Query::new().kind(UNLOCK_ANSWER).oldest_first())?;

        let mut requests = Vec::new();
        for state in engine.rules(self.facts, &now) {
            if state.retired || state.awaiting_acceptance {
                continue;
            }
            if query.rule.as_ref().is_some_and(|r| *r != state.rule.id) {
                continue;
            }
            let Some(way) = way_of(&state.rule) else {
                continue;
            };
            let WayHow::Approval { approver, .. } = &way.how else {
                continue;
            };
            if query.for_me && !approver_matches(self.facts, approver, self.me()) {
                continue;
            }
            let eval = self.evaluate_approval_rule(
                &state.rule,
                &way,
                &raw_requests,
                &raw_answers,
                now.time,
            );
            for req in eval.requests {
                if query.status.is_some_and(|s| s != req.status) {
                    continue;
                }
                requests.push(req);
            }
        }

        requests.sort_by(|a, b| {
            b.requested_at
                .cmp(&a.requested_at)
                .then_with(|| b.event.cmp(&a.event))
        });

        Ok(UnlockRequests { requests })
    }
}
