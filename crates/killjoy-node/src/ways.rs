//! Using a block's way through (`docs/node.md`, "Ways through").
//!
//! A use is a `core/attestation` the rule's exit counts. The engine counts
//! one only from a device of the rule's subject, so the node is where a use
//! is checked before it is recorded: the rule must have the way through the
//! caller means, its cap must have room, an ask mustn't already be waiting,
//! and earned time must have been earned, judged from this device's derived
//! usage (`killjoy_view::ways`). The generic attestation path refuses these
//! kinds, so these calls are the only way a device records one.

use killjoy_api::{WayHow, WayPer, WayState, WayUse, WayUsed};
use killjoy_model::{CoreEvent, Rule, RuleId};
use killjoy_view::ways::{cap_of, scanner_of, use_of};

use super::{rules_of, Node};
use crate::error::{NodeError, Result};
use crate::state::{State, To};

/// How the caller means to use a way through.
enum Using<'a> {
    /// Asking, using a pass or claiming earned time.
    Ask(WayUse),
    /// Scanning this tag.
    Scan(&'a str),
}

impl Node {
    /// `POST /rules/{id}/way`: uses `rule`'s way through, which must be the
    /// kind `use_` names. A pass opens the rule once the relay takes it; an
    /// ask opens it after its wait; a claim of earned time opens it once
    /// the time is earned on this device. Refused when the cap is used up,
    /// an ask is already waiting, or the time isn't earned yet.
    pub async fn use_way(&self, rule: RuleId, use_: WayUse) -> Result<WayUsed> {
        self.record_use(rule, Using::Ask(use_)).await
    }

    /// Records that this device scanned `tag`, which opens `rule`. Only the
    /// device that made the rule is its scanner. The Android app is the one
    /// that reads tags; the local API doesn't offer this.
    pub async fn scan_tag(&self, rule: RuleId, tag: &str) -> Result<WayUsed> {
        self.record_use(rule, Using::Scan(tag)).await
    }

    async fn record_use(&self, rule: RuleId, using: Using<'_>) -> Result<WayUsed> {
        // Checked and recorded under one lock, so two uses at once can't
        // both find room in the cap.
        let event = {
            let mut st = self.state()?;
            let (found, state) = way_state(&mut st, &rule)?;
            check_use(&st, &found, &state, &using)?;
            let now = st.engine_now();
            let Some(mut attestation) = use_of(&state.way, &rule) else {
                return Err(NodeError::BadRequest(
                    "This rule opens by approval: send an unlock request instead.".into(),
                ));
            };
            if let WayHow::Earn { .. } = state.way.how {
                // Earned time is earned for this rule-day, and the claim
                // counts only if the relay takes it within the day.
                attestation.day = Some(killjoy_engine::day_start(&found.time, &st.zone, now.time)?);
            }
            st.record_core(
                To::Rules,
                CoreEvent::Attestation(attestation),
                now.time,
                None,
            )?
        };
        self.evaluate().await?;
        self.send_now().await;
        let (_, way) = way_state(&mut *self.state()?, &rule)?;
        Ok(WayUsed {
            event: event.id,
            way,
        })
    }
}

/// `rule`'s way through and where it stands, if the rule applies and has
/// one this build can read.
fn way_state(st: &mut State, rule: &RuleId) -> Result<(Rule, WayState)> {
    let state = rules_of(st)?
        .rules
        .into_iter()
        .find(|state| state.rule.id == *rule && state.retired.is_none())
        .ok_or_else(|| NodeError::NotFound("That rule no longer applies.".into()))?;
    if state.rule.subject != st.account.person {
        return Err(NodeError::Forbidden(
            "Only a device of the person this rule is about can use its way through.".into(),
        ));
    }
    let way = state
        .way_through
        .ok_or_else(|| NodeError::BadRequest("This rule has no way through.".into()))?;
    Ok((state.rule, way))
}

/// Refuses a use the rule's way through wouldn't count, in the words a
/// person reads on the block screen.
fn check_use(st: &State, rule: &Rule, state: &WayState, using: &Using<'_>) -> Result<()> {
    let way = &state.way;
    match (using, &way.how) {
        (Using::Scan(tag), WayHow::Tag { id }) => {
            if id != tag {
                return Err(NodeError::BadRequest(
                    "That isn't the tag this rule opens with.".into(),
                ));
            }
            if scanner_of(rule).as_ref() != Some(st.account.me()) {
                return Err(NodeError::Forbidden(
                    "Only the phone that made this rule can scan its tag.".into(),
                ));
            }
        }
        (Using::Scan(_), _) => {
            return Err(NodeError::BadRequest(
                "This rule doesn't open with a tag.".into(),
            ))
        }
        (Using::Ask(wanted), how) => match WayUse::of(how) {
            Some(actual) if actual == *wanted => {}
            Some(actual) => {
                return Err(NodeError::BadRequest(format!(
                    "This rule doesn't open that way: {}.",
                    match actual {
                        WayUse::Pass => "it takes a pass",
                        WayUse::Ask => "you ask, then wait",
                        WayUse::Claim => "it opens with earned time",
                    }
                )))
            }
            None => return Err(NodeError::BadRequest(match how {
                WayHow::Approval { .. } => {
                    "This rule opens by approval: send an unlock request instead.".into()
                }
                _ => "This rule opens with an NFC tag, which only the phone that made it can scan."
                    .into(),
            })),
        },
    }
    if state.opens_at.is_some() {
        return Err(NodeError::Conflict("You've already asked.".into()));
    }
    if state.waiting_for_relay.is_some() {
        return Err(NodeError::Conflict(
            "That's already in. It opens once this device reaches the relay.".into(),
        ));
    }
    if let (Some(cap), Some(used)) = (cap_of(way), state.used) {
        if used >= cap.count {
            let message = match (&way.how, cap.per) {
                (WayHow::Earn { .. }, _) => "Today's has been used.",
                (_, WayPer::Day) => "None left today.",
                (_, WayPer::Week) => "None left this week.",
            };
            return Err(NodeError::Conflict(message.into()));
        }
    }
    if let WayHow::Earn { minutes, .. } = way.how {
        if state.earned_seconds.unwrap_or(0) < minutes.saturating_mul(60) {
            return Err(NodeError::Conflict("That isn't earned yet.".into()));
        }
    }
    Ok(())
}
