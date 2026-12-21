//! A single, fixed, non-liftable interval can be enforced without giving
//! the Screen Time extension the database or the keys. Only the random
//! reference crosses devices. Apple tokens never cross this interface.

use super::*;
use killjoy_engine::{interval_phase, IntervalPhase};
use killjoy_model::{Matcher, RetireTerms, Rule, Target};
use killjoy_node::clock::SystemClock;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Plan {
    reference: Option<String>,
    start: i64,
    end: i64,
    anchor: i64,
    uptime: i64,
}

#[derive(uniffi::Enum, Debug, PartialEq, Eq)]
pub enum SelectionPhase {
    Upcoming,
    Active,
    Ended,
    Uncertain,
}

impl Plan {
    fn phase(&self, uptime: i64) -> SelectionPhase {
        if self.start >= self.end || uptime < self.uptime || self.uptime < 0 {
            return SelectionPhase::Uncertain;
        }
        let now = TimeMs(self.anchor).plus(uptime - self.uptime);
        match interval_phase(TimeMs(self.start), TimeMs(self.end), now) {
            IntervalPhase::Upcoming => SelectionPhase::Upcoming,
            IntervalPhase::Active => SelectionPhase::Active,
            IntervalPhase::Ended => SelectionPhase::Ended,
        }
    }
}

#[uniffi::export]
pub fn selection_phase(plan: Vec<u8>) -> SelectionPhase {
    serde_json::from_slice::<Plan>(&plan).map_or(SelectionPhase::Uncertain, |p| {
        p.phase(SystemClock::new().monotonic_ms())
    })
}

#[uniffi::export]
impl Device {
    /// Prepare before registering the monitor. Times come from the phone's picker.
    pub fn prepare_selection(&self, start: i64, end: i64) -> Result<Vec<u8>, DeviceError> {
        self.selection_interval(start, end, false)
    }

    /// Screen Time measures usage privately. A daily window must never be
    /// published as if the entire day were an unconditional block.
    pub fn prepare_usage_window(&self, start: i64, end: i64) -> Result<Vec<u8>, DeviceError> {
        self.selection_interval(start, end, true)
    }
}

impl Device {
    fn selection_interval(
        &self,
        start: i64,
        end: i64,
        usage: bool,
    ) -> Result<Vec<u8>, DeviceError> {
        let status = self.runtime.block_on(self.node.status())?;
        let clocks = self.clocks();
        let plan = Plan {
            reference: (!usage).then(|| new_rule_id().to_string()),
            start: clocks.node(start),
            end: clocks.node(end),
            anchor: status.now.0,
            uptime: SystemClock::new().monotonic_ms(),
        };
        let hours = if usage { 25 } else { 23 };
        if !(15 * 60_000..=hours * 3_600_000).contains(&end.saturating_sub(start))
            || plan.start < status.now.0.saturating_sub(60_000)
        {
            return Err(DeviceError::Invalid(format!(
                "Choose a future interval of 15 minutes to {hours} hours."
            )));
        }
        serde_json::to_vec(&plan).map_err(|e| DeviceError::Invalid(e.to_string()))
    }
}

#[uniffi::export]
impl Device {
    /// Refresh after a reboot or a relay clock correction. No device identity,
    /// account secrets or other rules need to be shared with the monitor.
    pub fn refresh_selection(&self, plan: Vec<u8>) -> Result<Vec<u8>, DeviceError> {
        let mut p: Plan =
            serde_json::from_slice(&plan).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let status = self.runtime.block_on(self.node.status())?;
        let uptime = SystemClock::new().monotonic_ms();
        let projected = p.anchor.saturating_add(uptime.saturating_sub(p.uptime));
        if uptime >= p.uptime && projected.abs_diff(status.now.0) < 1000 {
            return Ok(plan);
        }
        p.anchor = status.now.0;
        p.uptime = uptime;
        serde_json::to_vec(&p).map_err(|e| DeviceError::Invalid(e.to_string()))
    }

    pub fn commit_selection(&self, plan: Vec<u8>) -> Result<String, DeviceError> {
        let plan: Plan =
            serde_json::from_slice(&plan).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let status = self.runtime.block_on(self.node.status())?;
        let rule = Rule {
            id: new_rule_id(),
            name: "Selected iPhone apps".into(),
            owner: status.person.clone(),
            subject: status.person,
            kind: RuleKind::Block,
            target: Target::Any(vec![Matcher::Local {
                device: status.device,
                token: plan
                    .reference
                    .ok_or_else(|| DeviceError::Invalid("Usage windows stay local".into()))?,
            }]),
            when: Condition::Between {
                from: TimeMs(plan.start),
                to: TimeMs(plan.end),
            },
            unless: None,
            action: vec![Action::Block { close: false }],
            retire: RetireTerms {
                not_before: Some(TimeMs(plan.end)),
                ..Default::default()
            },
            time: RuleTime::default(),
            on_silence: Default::default(),
            min_version: 1,
        };
        let added = self
            .runtime
            .block_on(self.node.add_rule(NewRule::from_rule(&rule)))?;
        Ok(added.rule.id.to_string())
    }
}

#[test]
fn monitor_uses_elapsed_time_and_holds_on_lost_anchor() {
    let plan = Plan {
        reference: None,
        start: 20,
        end: 30,
        anchor: 10,
        uptime: 100,
    };
    assert_eq!(plan.phase(99), SelectionPhase::Uncertain);
    assert_eq!(plan.phase(109), SelectionPhase::Upcoming);
    assert_eq!(plan.phase(110), SelectionPhase::Active);
    assert_eq!(plan.phase(120), SelectionPhase::Ended);
    assert_eq!(selection_phase(vec![]), SelectionPhase::Uncertain);
}
