//! Approval unlock grants (`docs/node.md`, "Approval ways through").
//!
//! A person bound by a block with [`WayHow::Approval`] asks its approver with
//! [`Node::request_unlock`] (`core/unlock_request` in `rules`). The named
//! approver (another person's device via [`Node::answer_unlock_request`], or a
//! paired `agent`/`app` client via the relay directly) answers with
//! `core/unlock_answer` in its own `ext` stream.

use killjoy_api::{
    AnswerUnlock, RequestUnlock, UnlockAnswered, UnlockRequestCreated, UnlockRequestStatus,
    UnlockRequests, UnlockRequestsQuery, WayHow, WayPer, WayState, DEFAULT_UNLOCK_REQUEST_TTL_MS,
    MAX_UNLOCK_REQUEST_TTL_MS, MIN_UNLOCK_REQUEST_TTL_MS,
};
use killjoy_model::{
    CoreEvent, EventId, RuleId, TimeMs, UnlockAnswer, UnlockDecision, UnlockRequest,
    MAX_UNLOCK_NOTE_CHARS,
};
use killjoy_view::unlock::approver_matches;
use killjoy_view::Reader;

use super::{rules_of, Node, StoreHistory};
use crate::error::{NodeError, Result};
use crate::state::{State, To};

fn normalize_note(note: Option<String>) -> Result<Option<String>> {
    let note = note.and_then(|s| {
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_owned())
    });
    if note
        .as_deref()
        .is_some_and(|n| n.chars().count() > MAX_UNLOCK_NOTE_CHARS)
    {
        return Err(NodeError::BadRequest(format!(
            "Note must be at most {MAX_UNLOCK_NOTE_CHARS} characters."
        )));
    }
    Ok(note)
}

fn unlock_requests_of(st: &State, query: UnlockRequestsQuery) -> Result<UnlockRequests> {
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
    Ok(reader.unlock_requests(&st.engine, query, now)?)
}

fn approval_way_of(st: &mut State, rule: &RuleId) -> Result<WayState> {
    let state = rules_of(st)?
        .rules
        .into_iter()
        .find(|s| s.rule.id == *rule && s.retired.is_none())
        .ok_or_else(|| NodeError::NotFound("That rule no longer applies.".into()))?;
    state
        .way_through
        .filter(|w| matches!(w.way.how, WayHow::Approval { .. }))
        .ok_or_else(|| NodeError::BadRequest("This rule does not use approval unlocks.".into()))
}

impl Node {
    /// `POST /rules/{id}/unlock-requests`: records a `core/unlock_request` in
    /// the `rules` stream for a live approval block about this device's person.
    pub async fn request_unlock(
        &self,
        rule: RuleId,
        request: RequestUnlock,
    ) -> Result<UnlockRequestCreated> {
        let ttl = request
            .expires_in_ms
            .unwrap_or(DEFAULT_UNLOCK_REQUEST_TTL_MS);
        if !(MIN_UNLOCK_REQUEST_TTL_MS..=MAX_UNLOCK_REQUEST_TTL_MS).contains(&ttl) {
            return Err(NodeError::BadRequest(
                "Unlock request lifetime must be between 1 minute and 24 hours.".into(),
            ));
        }
        let note = normalize_note(request.note)?;

        let (event_id, expires_at) = {
            let mut st = self.state()?;
            let now = st.engine_now();
            let state = rules_of(&mut st)?
                .rules
                .into_iter()
                .find(|s| s.rule.id == rule && s.retired.is_none())
                .ok_or_else(|| NodeError::NotFound("That rule no longer applies.".into()))?;
            if state.awaiting_acceptance {
                return Err(NodeError::Conflict("Accept this rule first.".into()));
            }
            if state.rule.subject != st.account.person {
                return Err(NodeError::Forbidden(
                    "Only a device of the person this rule is about can request an unlock.".into(),
                ));
            }
            if state.lifted {
                return Err(NodeError::Conflict("This rule is already open.".into()));
            }
            let way = state
                .way_through
                .filter(|w| matches!(w.way.how, WayHow::Approval { .. }))
                .ok_or_else(|| {
                    NodeError::BadRequest("This rule does not use approval unlocks.".into())
                })?;
            if way.approver_valid == Some(false) {
                return Err(NodeError::Conflict(
                    "The approver on this rule no longer has access.".into(),
                ));
            }
            if way.open_request.is_some() {
                return Err(NodeError::Conflict(
                    "An unlock request is already open for this rule.".into(),
                ));
            }
            if way.retry_after.is_some_and(|t| t > now.time) {
                return Err(NodeError::Conflict(
                    "Wait a few minutes before asking again.".into(),
                ));
            }
            if let (Some(cap), Some(used)) = (way.way.cap, way.used) {
                if used >= cap.count {
                    let msg = match cap.per {
                        WayPer::Day => "None left today.",
                        WayPer::Week => "None left this week.",
                    };
                    return Err(NodeError::Conflict(msg.into()));
                }
            }
            let expires_at = now.time.plus(i64::try_from(ttl).unwrap_or(i64::MAX));
            let decoded = st.record_core(
                To::Rules,
                CoreEvent::UnlockRequest(UnlockRequest {
                    rule: rule.clone(),
                    note,
                    expires_at,
                }),
                now.time,
                None,
            )?;
            (decoded.id, expires_at)
        };

        self.evaluate().await?;
        self.send_now().await;
        let way = approval_way_of(&mut *self.state()?, &rule)?;
        Ok(UnlockRequestCreated {
            event: event_id,
            expires_at,
            way,
        })
    }

    /// `GET /unlock-requests`: lists unlock requests on live approval rules.
    pub async fn unlock_requests(&self, query: UnlockRequestsQuery) -> Result<UnlockRequests> {
        let st = self.state()?;
        unlock_requests_of(&st, query)
    }

    /// `POST /unlock-requests/{event}/answer`: grants or declines an open
    /// unlock request, recording `core/unlock_answer` in this device's `ext`
    /// stream.
    pub async fn answer_unlock_request(
        &self,
        request_event: EventId,
        answer: AnswerUnlock,
    ) -> Result<UnlockAnswered> {
        let note = normalize_note(answer.note)?;

        let (event_id, rule_id, opens_minutes, recorded_at) = {
            let mut st = self.state()?;
            let now = st.engine_now();
            let req = unlock_requests_of(&st, UnlockRequestsQuery::default())?
                .requests
                .into_iter()
                .find(|r| r.event == request_event)
                .ok_or_else(|| {
                    NodeError::NotFound(format!("No unlock request {request_event}."))
                })?;
            if !approver_matches(&st.facts, &req.approver, st.me()) {
                return Err(NodeError::Forbidden(
                    "You are not the approver for this rule.".into(),
                ));
            }
            if !req.approver_valid {
                return Err(NodeError::Forbidden(
                    "Your grant is no longer valid.".into(),
                ));
            }
            match req.status {
                UnlockRequestStatus::Open => {}
                UnlockRequestStatus::PendingSync => {
                    return Err(NodeError::Conflict(
                        "This request hasn't reached the relay yet.".into(),
                    ));
                }
                UnlockRequestStatus::Granted | UnlockRequestStatus::Declined => {
                    return Err(NodeError::Conflict(
                        "This unlock request has already been answered.".into(),
                    ));
                }
                UnlockRequestStatus::Expired => {
                    return Err(NodeError::Conflict(
                        "This unlock request has expired.".into(),
                    ));
                }
            }
            if answer.decision == UnlockDecision::Grant {
                if let (Some(cap), Some(used)) = (req.cap, req.used) {
                    if used >= cap.count {
                        return Err(NodeError::Conflict(
                            "This rule has no unlocks left in its current window.".into(),
                        ));
                    }
                }
            }
            let decoded = st.record_core(
                To::Ext,
                CoreEvent::UnlockAnswer(UnlockAnswer {
                    rule: req.rule.clone(),
                    request: Some(request_event.clone()),
                    decision: answer.decision,
                    note,
                }),
                now.time,
                None,
            )?;
            (decoded.id, req.rule, req.opens_minutes, now.time)
        };

        self.evaluate().await?;
        self.send_now().await;

        let lifted_until = if answer.decision == UnlockDecision::Grant {
            let mut st = self.state()?;
            rules_of(&mut st)?
                .rules
                .into_iter()
                .find(|r| r.rule.id == rule_id)
                .and_then(|r| r.lifted_until)
                .or_else(|| Some(recorded_at.plus(i64::from(opens_minutes) * TimeMs::MINUTE)))
        } else {
            None
        };

        Ok(UnlockAnswered {
            event: event_id,
            request: request_event,
            decision: answer.decision,
            lifted_until,
        })
    }
}
