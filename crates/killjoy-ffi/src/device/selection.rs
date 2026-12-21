//! A fixed or repeating interval can be enforced without giving
//! the Screen Time extension the database or the keys. Only the random
//! reference crosses devices. Apple tokens never cross this interface.

use super::*;
use crate::{DraftExit, DraftSchedule};
use killjoy_engine::{interval_phase, IntervalPhase};
use killjoy_model::{Matcher, RetireTerms, Rule, Schedule, Target, Zone};
use killjoy_node::clock::SystemClock;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Plan {
    reference: Option<String>,
    repeat: Option<(Schedule, String)>,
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
            IntervalPhase::Active => {
                if let Some((schedule, zone)) = &self.repeat {
                    let Ok(tz) = zone.parse::<Tz>() else {
                        return SelectionPhase::Uncertain;
                    };
                    if !killjoy_engine::schedule_holds(tz, schedule, now, |_| {}) {
                        return SelectionPhase::Upcoming;
                    }
                }
                SelectionPhase::Active
            }
            IntervalPhase::Ended => SelectionPhase::Ended,
        }
    }
}

/// A schedule that can run independently in the Screen Time extension.
#[derive(uniffi::Record)]
pub struct SelectionLink {
    pub rule_id: String,
    pub schedule: DraftSchedule,
    pub zone: String,
    pub plan: Vec<u8>,
}

/// Use the same anchored day as the monitor, including on a DST transition.
#[uniffi::export]
pub fn selection_day(plan: Vec<u8>) -> Option<i64> {
    let p: Plan = serde_json::from_slice(&plan).ok()?;
    let uptime = SystemClock::new().monotonic_ms();
    if p.phase(uptime) == SelectionPhase::Uncertain {
        return None;
    }
    let (_, zone) = p.repeat?;
    let now = TimeMs(p.anchor).plus(uptime - p.uptime);
    killjoy_engine::day_start(
        &RuleTime {
            zone: Zone::Fixed(zone),
            day_resets: 0,
        },
        "UTC",
        now,
    )
    .ok()
    .map(|t| t.0)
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
            repeat: None,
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
        self.commit_selection_with_exit(plan, None)
    }

    pub fn prepare_repeating_selection(
        &self,
        first: i64,
        schedule: DraftSchedule,
        zone: String,
    ) -> Result<Vec<u8>, DeviceError> {
        let duration =
            (1440 + u32::from(schedule.end) - u32::from(schedule.start.min(1440))) % 1440;
        if schedule.start >= 1440
            || schedule.end >= 1440
            || !(15..=1380).contains(&duration)
            || schedule.days.iter().any(|d| !(1..=7).contains(d))
            || zone.parse::<Tz>().is_err()
        {
            return Err(DeviceError::Invalid("Invalid repeating schedule".into()));
        }
        let data =
            self.prepare_selection(first, first.saturating_add(i64::from(duration) * 60_000))?;
        let mut plan: Plan =
            serde_json::from_slice(&data).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        plan.end = 253_402_300_799_000; // End of year 9999.
        plan.repeat = Some((
            Schedule {
                days: schedule.days,
                start: schedule.start,
                end: schedule.end,
            },
            zone,
        ));
        serde_json::to_vec(&plan).map_err(|e| DeviceError::Invalid(e.to_string()))
    }

    /// Unlike a scheduled block, a usage allowance never publishes a rule.
    pub fn repeating_allowance(
        &self,
        first: i64,
        weekdays: bool,
        zone: String,
    ) -> Result<Vec<u8>, DeviceError> {
        let mut plan: Plan = serde_json::from_slice(
            &self.prepare_usage_window(first, first.saturating_add(86_400_000))?,
        )
        .map_err(|e| DeviceError::Invalid(e.to_string()))?;
        if zone.parse::<Tz>().is_err() {
            return Err(DeviceError::Invalid("Unknown time zone".into()));
        }
        plan.end = 253_402_300_799_000;
        plan.repeat = Some((
            Schedule {
                days: if weekdays {
                    vec![1, 2, 3, 4, 5]
                } else {
                    vec![]
                },
                start: 0,
                end: 0,
            },
            zone,
        ));
        serde_json::to_vec(&plan).map_err(|e| DeviceError::Invalid(e.to_string()))
    }

    /// Never approximate a complex condition by extracting just its schedule.
    /// The user explicitly chooses the corresponding opaque targets on iPhone.
    pub fn linkable_selections(&self) -> Result<Vec<SelectionLink>, DeviceError> {
        let status = self.runtime.block_on(self.node.status())?;
        let mut links = Vec::new();
        for state in self.runtime.block_on(self.node.rules())?.rules {
            let rule = state.rule;
            if state.retired.is_some()
                || state.unreadable
                || state.awaiting_acceptance
                || rule.subject != status.person
                || rule.kind != RuleKind::Block
                || !matches!(rule.action.as_slice(), [Action::Block { .. }])
                || !matches!(&rule.target, Target::Any(items) if items.iter().all(|m| !matches!(m, Matcher::Local{..})))
            {
                continue;
            }
            let Condition::Schedule(schedule) = rule.when else {
                continue;
            };
            let zone = match rule.time.zone {
                Zone::Fixed(zone) => zone,
                Zone::Device => {
                    let Some(zone) = status.zone.clone() else {
                        continue;
                    };
                    zone
                }
            };
            let draft = DraftSchedule {
                days: schedule.days.clone(),
                start: schedule.start,
                end: schedule.end,
            };
            let duration = (1440 + schedule.end - schedule.start) % 1440;
            if !(15..=1380).contains(&duration) || zone.parse::<Tz>().is_err() {
                continue;
            }
            let plan = Plan {
                reference: None,
                repeat: Some((schedule, zone.clone())),
                start: status.now.0,
                end: 253_402_300_799_000,
                anchor: status.now.0,
                uptime: SystemClock::new().monotonic_ms(),
            };
            links.push(SelectionLink {
                rule_id: rule.id.to_string(),
                schedule: draft,
                zone,
                plan: serde_json::to_vec(&plan).map_err(|e| DeviceError::Invalid(e.to_string()))?,
            });
        }
        Ok(links)
    }

    /// Only a positive retirement record may release an ongoing commitment.
    pub fn retired_selections(&self) -> Result<Vec<String>, DeviceError> {
        Ok(self
            .runtime
            .block_on(self.node.rules())?
            .rules
            .into_iter()
            .filter(|r| r.retired.is_some() && !r.unreadable)
            .map(|r| r.rule.id.to_string())
            .collect())
    }

    /// A bounded grant from the engine, anchored to elapsed time for the monitor.
    pub fn selection_lift(&self, rule_id: String) -> Result<Option<Vec<u8>>, DeviceError> {
        let Some(until) = self
            .runtime
            .block_on(self.node.rules())?
            .rules
            .into_iter()
            .find(|r| {
                r.rule.id.to_string() == rule_id && r.lifted && !r.unreadable && r.retired.is_none()
            })
            .and_then(|r| r.lifted_until)
        else {
            return Ok(None);
        };
        let uptime = SystemClock::new().monotonic_ms();
        let now = self.runtime.block_on(self.node.status())?.now.0;
        if until.0 <= now {
            return Ok(None);
        }
        let plan = Plan {
            reference: None,
            repeat: None,
            start: now,
            end: until.0,
            anchor: now,
            uptime,
        };
        serde_json::to_vec(&plan)
            .map(Some)
            .map_err(|e| DeviceError::Invalid(e.to_string()))
    }

    pub fn commit_selection_with_exit(
        &self,
        plan: Vec<u8>,
        exit: Option<DraftExit>,
    ) -> Result<String, DeviceError> {
        let plan: Plan =
            serde_json::from_slice(&plan).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let status = self.runtime.block_on(self.node.status())?;
        let id = new_rule_id();
        let unless = exit
            .map(|exit| {
                let way = crate::draft::way_from_draft(&exit, &status.person)?;
                killjoy_view::ways::exit_of(&way, &id, Some(&status.device))
            })
            .transpose()
            .map_err(DeviceError::Invalid)?;
        let interval = Condition::Between {
            from: TimeMs(plan.start),
            to: TimeMs(plan.end),
        };
        let (when, zone, retire) = match plan.repeat {
            Some((schedule, zone)) => (
                Condition::All(vec![interval, Condition::Schedule(schedule)]),
                Zone::Fixed(zone),
                RetireTerms {
                    delay_ms: 86_400_000,
                    ..Default::default()
                },
            ),
            None => (
                interval,
                Zone::Device,
                RetireTerms {
                    not_before: Some(TimeMs(plan.end)),
                    ..Default::default()
                },
            ),
        };
        let mut rule = Rule {
            id,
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
            when,
            unless,
            action: vec![Action::Block { close: false }],
            retire,
            time: RuleTime {
                zone,
                ..Default::default()
            },
            on_silence: Default::default(),
            min_version: 1,
        };
        rule.min_version = rule.required_version();
        let added = self
            .runtime
            .block_on(self.node.add_rule(NewRule::from_rule(&rule)))?;
        Ok(added.rule.id.to_string())
    }
}

#[test]
fn monitor_uses_elapsed_time_and_holds_on_lost_anchor() {
    let plan = Plan {
        repeat: None,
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

/// The maximum threshold wins even if callbacks arrive out of order.
/// Only a positive earning event can extend the ordinary allowance.
#[uniffi::export]
pub fn allowance_exhausted(base: bool, earned: bool, maximum: bool) -> bool {
    maximum || (base && !earned)
}

#[test]
fn earned_time_is_bounded_even_when_thresholds_arrive_out_of_order() {
    assert!(!allowance_exhausted(false, false, false));
    assert!(allowance_exhausted(true, false, false));
    assert!(!allowance_exhausted(true, true, false));
    for base in [true, false] {
        for earned in [true, false] {
            assert!(allowance_exhausted(base, earned, true));
        }
    }
}
