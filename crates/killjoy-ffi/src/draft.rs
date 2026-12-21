//! Rules as an app's rule editor sees them.
//!
//! A [`RuleDraft`] is the subset of the rule model an editor screen can show
//! as a handful of choices: what it covers, a limit, hours, a one-off end,
//! what happens, a way through, and what removing it takes.
//! [`rule_from_draft`] builds the real [`Rule`]; [`draft_from_rule`] reads one
//! back, and says when the rule holds something a draft can't express.

use std::collections::BTreeMap;

use killjoy_model::{
    Action, Aggregate, Approver, ClientId, Cmp, Condition, ContextIs, DeviceMatch, Matcher,
    PersonId, PlaceCondition, RetireTerms, Rule, RuleId, RuleKind, RuleTime, Schedule, Scope,
    Silence, Source, Target, TimeMs, Window, Zone,
};
use killjoy_node::api::{WayCap, WayHow, WayPer, WayThrough};
use killjoy_view::ways::{exit_of, way_of};

use crate::site::site;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RuleDraft {
    pub name: String,
    /// An allow rather than a block.
    pub allow: bool,
    /// Package names.
    pub apps: Vec<String>,
    /// Category names from the catalogue, such as `social`.
    pub categories: Vec<String>,
    /// Sites, as [`crate::site_of`] names them: `reddit.com`. A site covers
    /// the hosts under it. A rule is built only from sites in that form; an
    /// address in any other form is put into it first.
    pub sites: Vec<String>,
    /// The rule covers everything except `apps`, `categories` and `sites`.
    pub everything_except: bool,
    pub limit: Option<Limit>,
    /// A limit per day, week or hour counts this device alone, where it
    /// would otherwise add up every device on the account.
    pub limit_here_only: bool,
    /// The hours the rule holds in: it is in force during any of them.
    /// Empty when the rule doesn't go by the clock.
    pub schedules: Vec<DraftSchedule>,
    /// A one-off rule: in force from when it is added until this time, and
    /// not removable before then.
    pub until: Option<i64>,
    pub action: DraftAction,
    /// How long after asking the rule keeps applying.
    pub retire_delay_ms: u64,
    /// The rule can't be removed before this time, however long the delay.
    pub keep_until: Option<i64>,
    /// The minute of the day at which the rule's day starts again.
    pub day_starts: u16,
    /// A way through a block that the rule itself allows.
    pub exit: Option<DraftExit>,
    /// Limit the rule to one specific device or platform.
    #[uniffi(default = None)]
    pub only_device: Option<DraftDevice>,
    /// Limit the rule to when at (or away from) a named place.
    #[uniffi(default = None)]
    pub only_place: Option<DraftPlace>,
    /// Limit the rule to when on (or away from) a specific Wi-Fi network.
    #[uniffi(default = None)]
    pub only_network: Option<DraftNetwork>,
    /// Limit the rule to a Do Not Disturb / focus mode state.
    #[uniffi(default = None)]
    pub only_focus: Option<DraftFocus>,
}

/// Restricts a rule to one device or one platform (`Condition::Device`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DraftDevice {
    Client { client_id: String },
    Platform { platform: String },
}

/// Restricts a rule to when at or away from a named place (`Condition::Place`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftPlace {
    pub name: String,
    /// When true, applies when away from the place (`Not(Place)`).
    pub away: bool,
    /// When true, uses any of this person's devices' location (`Scope::Shared`).
    pub shared: bool,
}

/// Restricts a rule to when on or away from a Wi-Fi network (`network` context).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftNetwork {
    pub ssid: String,
    /// When true, applies when not on this Wi-Fi network.
    pub away: bool,
}

/// Restricts a rule by Do Not Disturb / focus mode (`focus_mode` context).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DraftFocus {
    Dnd,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Limit {
    /// More than `minutes` of use in the window.
    Time { minutes: u32, per: Per },
    /// More than `count` opens in the window.
    Opens { count: u32, per: Per },
    /// More than `count` unlocks, in the window, of the device that made
    /// the rule.
    Unlocks { count: u32, per: Per },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Per {
    Day,
    Week,
    Hour,
    /// The last `minutes` minutes.
    Rolling {
        minutes: u32,
    },
    /// Since the device was last unlocked.
    Sitting,
}

/// Minutes of the day on ISO weekdays (1 is Monday; empty means every day).
/// An end that isn't after the start runs past midnight.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftSchedule {
    pub days: Vec<u8>,
    pub start: u16,
    pub end: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DraftAction {
    Block {
        close: bool,
    },
    /// A pause before the app opens.
    Wait {
        seconds: u32,
    },
    /// Ask why before the app opens.
    Intent,
    /// Say that the rule is in force, and stop nothing.
    Inform,
    /// Lock the whole device apart from `allow` (package names).
    LockOut {
        allow: Vec<String>,
        screen_off: bool,
    },
    /// An action this editor doesn't offer, by its name in the model.
    Other {
        name: String,
    },
}

/// A way through a block: something the person does that opens the rule for
/// a while. Each use is recorded, so it counts against `cap` on every device.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftExit {
    pub how: ExitHow,
    /// How long the rule stays open each time.
    pub opens_minutes: u32,
    /// The most times it can be used in each day or week.
    pub cap: Option<ExitCap>,
}

/// Who approves an unlock request: one named client (`app`/`agent`), or any
/// device belonging to another person on the account.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ApproverView {
    Client { client_id: String },
    Person { person_id: String },
}

impl From<Approver> for ApproverView {
    fn from(a: Approver) -> Self {
        match a {
            Approver::Client { client } => Self::Client {
                client_id: client.to_string(),
            },
            Approver::Person { person } => Self::Person {
                person_id: person.to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ExitHow {
    /// Asking on the block screen. The rule opens `wait_minutes` later. An
    /// ask recorded during the wait would start the wait again, so the node
    /// refuses one. With no wait, a cap is required:
    /// otherwise asking would open the rule every time.
    Ask { wait_minutes: u32 },
    /// Scanning the NFC tag with this id on the device that made the rule.
    /// The id is shown in the rule and a writable tag can be given it, so a
    /// tag is a speed bump, something to go and fetch, not a lock.
    Tag { id: String },
    /// Using any one of `apps` or `categories` for `minutes` in the rule's
    /// day, on the device that claims it. Once that is done, asking on the
    /// block screen opens the rule, once in that day: the earned time waits
    /// until it is wanted. The node checks the use when it is claimed
    /// (`Node::use_way`), from the same derived usage the day's figures
    /// show, and records a claim the rule counts.
    Earn {
        apps: Vec<String>,
        categories: Vec<String>,
        minutes: u32,
    },
    /// Someone else (a named agent/app client or another person on the account)
    /// approves a temporary unlock after checking `condition`.
    Approval {
        approver: ApproverView,
        condition: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ExitCap {
    pub count: u32,
    pub per: CapPer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CapPer {
    Day,
    Week,
}

/// Builds the rule a draft describes. `now` is where a one-off rule starts,
/// and `device` is the device adding it.
pub fn rule_from_draft(
    draft: &RuleDraft,
    id: RuleId,
    person: &PersonId,
    device: &ClientId,
    now: TimeMs,
) -> Result<Rule, String> {
    let mut matchers: Vec<Matcher> = draft.apps.iter().cloned().map(Matcher::App).collect();
    matchers.extend(draft.categories.iter().cloned().map(Matcher::Category));
    for address in &draft.sites {
        let site = site(address).ok_or_else(|| format!("{address:?} isn't a site's address."))?;
        let matcher = Matcher::Domain(site);
        if !matchers.contains(&matcher) {
            matchers.push(matcher);
        }
    }
    if draft.everything_except {
        if let DraftAction::LockOut { allow, .. } = &draft.action {
            // Keep LockOut's allowlist in Target::AllExcept too so a fallback
            // block on a device without lock_out respects the same allowlist.
            for app in allow {
                let matcher = Matcher::App(app.clone());
                if !matchers.contains(&matcher) {
                    matchers.push(matcher);
                }
            }
        }
    }
    let target = if draft.everything_except {
        Target::AllExcept(matchers)
    } else if matchers.is_empty() {
        return Err("Choose at least one app, site or category.".into());
    } else {
        Target::Any(matchers)
    };

    let mut parts = Vec::new();
    let mut hours: Vec<Condition> = draft
        .schedules
        .iter()
        .map(|schedule| {
            Condition::Schedule(Schedule {
                days: schedule.days.clone(),
                start: schedule.start,
                end: schedule.end,
            })
        })
        .collect();
    match hours.len() {
        0 => {}
        1 => parts.push(hours.remove(0)),
        _ => parts.push(Condition::Any(hours)),
    }
    if let Some(limit) = draft.limit {
        parts.push(Condition::Aggregate(aggregate(
            limit,
            draft.limit_here_only,
            device,
        )?));
    }
    let mut not_before = draft.keep_until.map(TimeMs);
    if not_before.is_some_and(|t| t <= now) {
        return Err("The earliest it can be removed has already passed.".into());
    }
    if let Some(until) = draft.until {
        parts.push(Condition::Between {
            from: now,
            to: TimeMs(until),
        });
        // A timed rule can't be ended early; that is its point.
        not_before = not_before.max(Some(TimeMs(until)));
    }
    if let Some(only_device) = &draft.only_device {
        let matched = match only_device {
            DraftDevice::Client { client_id } => DeviceMatch::Client(
                ClientId::parse(client_id).map_err(|e| format!("Invalid device id: {e}"))?,
            ),
            DraftDevice::Platform { platform } => {
                let p = platform.trim().to_ascii_lowercase();
                if p.is_empty() {
                    return Err("Choose a platform name.".into());
                }
                DeviceMatch::Platform(p)
            }
        };
        parts.push(Condition::Device(matched));
    }
    if let Some(only_place) = &draft.only_place {
        let name = only_place.name.trim().to_owned();
        if name.is_empty() {
            return Err("Choose a place name.".into());
        }
        let cond = Condition::Place(PlaceCondition {
            name,
            scope: if only_place.shared {
                Scope::Shared
            } else {
                Scope::Local
            },
            max_age_ms: None,
        });
        parts.push(if only_place.away {
            Condition::Not(Box::new(cond))
        } else {
            cond
        });
    }
    if let Some(only_network) = &draft.only_network {
        let ssid = only_network.ssid.trim().to_owned();
        if ssid.is_empty() {
            return Err("Enter a Wi-Fi network name.".into());
        }
        let cond = Condition::Context(ContextIs::strict("network", ssid));
        parts.push(if only_network.away {
            Condition::Not(Box::new(cond))
        } else {
            cond
        });
    }
    if let Some(only_focus) = draft.only_focus {
        let val = match only_focus {
            DraftFocus::Dnd => "dnd",
            DraftFocus::Off => "off",
        };
        parts.push(Condition::Context(ContextIs::strict("focus_mode", val)));
    }
    let when = match parts.len() {
        0 => Condition::Always,
        1 => parts.remove(0),
        _ => Condition::All(parts),
    };

    let action = if draft.allow {
        Vec::new()
    } else {
        // Each action that stops something falls back to a plain block on a
        // device that can't do it.
        match &draft.action {
            DraftAction::Block { close } => vec![Action::Block { close: *close }],
            DraftAction::Wait { seconds } => vec![
                Action::Wait { seconds: *seconds },
                Action::Block { close: false },
            ],
            DraftAction::Intent => vec![Action::Intent, Action::Block { close: false }],
            DraftAction::Inform => vec![Action::Inform],
            DraftAction::LockOut { allow, screen_off } => vec![
                Action::LockOut {
                    allow: allow.iter().cloned().map(Matcher::App).collect(),
                    screen_off: *screen_off,
                },
                Action::Block { close: true },
            ],
            DraftAction::Other { name } => {
                return Err(format!("This app can't create a rule that does {name:?}."))
            }
        }
    };

    let unless = match &draft.exit {
        None => None,
        Some(_) if draft.allow => return Err("Only a block can have a way through.".into()),
        Some(_)
            if !matches!(
                draft.action,
                DraftAction::Block { .. } | DraftAction::LockOut { .. }
            ) =>
        {
            return Err("Only a block or a lock can have a way through.".into())
        }
        Some(exit) => {
            let way = way_from_draft(exit, person)?;
            Some(exit_of(&way, &id, Some(device))?)
        }
    };

    let mut rule = Rule {
        id,
        kind: if draft.allow {
            RuleKind::Allow
        } else {
            RuleKind::Block
        },
        owner: person.clone(),
        subject: person.clone(),
        name: draft.name.trim().to_owned(),
        target,
        when,
        unless,
        action,
        time: RuleTime {
            zone: Zone::default(),
            day_resets: draft.day_starts,
        },
        on_silence: Silence::default(),
        min_version: 1,
        retire: if draft.allow {
            RetireTerms::default()
        } else {
            RetireTerms {
                delay_ms: draft.retire_delay_ms,
                not_before,
                ..RetireTerms::default()
            }
        },
    };
    rule.min_version = rule.required_version();
    rule.validate().map_err(|error| error.to_string())?;
    Ok(rule)
}

fn aggregate(limit: Limit, here_only: bool, device: &ClientId) -> Result<Aggregate, String> {
    let (source, value, per) = match limit {
        Limit::Time { minutes, per } => (Source::TargetSeconds, f64::from(minutes) * 60.0, per),
        Limit::Opens { count, per } => (Source::TargetOpens, f64::from(count), per),
        Limit::Unlocks { count, per } => {
            if per == Per::Sitting {
                return Err("Unlocks are counted over a day, a week or an hour.".into());
            }
            let unlocks = Source::Events {
                kind: "core/session".into(),
                from: Some(device.clone()),
                from_person: None,
                field: None,
                matching: BTreeMap::from([("kind".into(), "unlock".into())]),
            };
            (unlocks, f64::from(count), per)
        }
    };
    let counted_here = here_only || matches!(source, Source::Events { .. });
    let across = if counted_here {
        Scope::Local
    } else {
        Scope::Shared
    };
    let (window, scope) = match per {
        Per::Day => (Window::Day, across),
        Per::Week => (Window::Week, across),
        Per::Hour => (Window::Hour, across),
        Per::Rolling { minutes: 0 } => return Err("A limit needs a window longer than 0.".into()),
        Per::Rolling { minutes } => (Window::RollingMs(u64::from(minutes) * 60_000), Scope::Local),
        Per::Sitting => (Window::Session, Scope::Local),
    };
    Ok(Aggregate {
        source,
        target: None,
        window,
        scope,
        cmp: Cmp::Over,
        value,
    })
}

impl From<WayThrough> for DraftExit {
    fn from(way: WayThrough) -> Self {
        Self {
            how: match way.how {
                WayHow::Ask { wait_minutes } => ExitHow::Ask { wait_minutes },
                WayHow::Tag { id } => ExitHow::Tag { id },
                WayHow::Earn {
                    apps,
                    categories,
                    minutes,
                } => ExitHow::Earn {
                    apps,
                    categories,
                    minutes,
                },
                WayHow::Approval {
                    approver,
                    condition,
                } => ExitHow::Approval {
                    approver: approver.into(),
                    condition,
                },
            },
            opens_minutes: way.opens_minutes,
            cap: way.cap.map(|cap| ExitCap {
                count: cap.count,
                per: match cap.per {
                    WayPer::Day => CapPer::Day,
                    WayPer::Week => CapPer::Week,
                },
            }),
        }
    }
}

pub(crate) fn way_from_draft(exit: &DraftExit, subject: &PersonId) -> Result<WayThrough, String> {
    let how = match &exit.how {
        ExitHow::Ask { wait_minutes } => WayHow::Ask {
            wait_minutes: *wait_minutes,
        },
        ExitHow::Tag { id } => WayHow::Tag { id: id.clone() },
        ExitHow::Earn {
            apps,
            categories,
            minutes,
        } => WayHow::Earn {
            apps: apps.clone(),
            categories: categories.clone(),
            minutes: *minutes,
        },
        ExitHow::Approval {
            approver,
            condition,
        } => {
            let approver = match approver {
                ApproverView::Client { client_id } => Approver::Client {
                    client: ClientId::parse(client_id)
                        .map_err(|e| format!("Invalid approver client id: {e}"))?,
                },
                ApproverView::Person { person_id } => {
                    let parsed = PersonId::parse(person_id)
                        .map_err(|e| format!("Invalid approver person id: {e}"))?;
                    if &parsed == subject {
                        return Err("You can't be the approver on your own unlock rule.".into());
                    }
                    Approver::Person { person: parsed }
                }
            };
            WayHow::Approval {
                approver,
                condition: condition.clone(),
            }
        }
    };
    Ok(WayThrough {
        how,
        opens_minutes: exit.opens_minutes,
        cap: exit.cap.map(|cap| WayCap {
            count: cap.count,
            per: match cap.per {
                CapPer::Day => WayPer::Day,
                CapPer::Week => WayPer::Week,
            },
        }),
    })
}

/// Reads a rule as a draft. The flag is true when the rule holds something
/// a draft can't express, so the draft is only an approximation of it.
///
/// Whose rule it is and whom it is about aren't part of a draft: `RuleView`
/// says them apart (`owner_id`, `subject_id`), so a rule someone else made
/// about this person still reads in a draft's words.
pub fn draft_from_rule(rule: &Rule) -> (RuleDraft, bool) {
    let mut custom = rule.retire.approver.is_some()
        || rule.retire.or_event.is_some()
        || rule.time.zone != Zone::default()
        || rule.on_silence != Silence::default();

    let exit = way_of(rule).map(DraftExit::from);
    let is_approval = matches!(
        exit,
        Some(DraftExit {
            how: ExitHow::Approval { .. },
            ..
        })
    );
    custom |= rule.unless.is_some() && exit.is_none();
    custom |= rule
        .unless
        .as_ref()
        .is_some_and(|u| u.url.is_some() || (!is_approval && u.label.is_some()));

    let (matchers, everything_except) = match &rule.target {
        Target::Any(matchers) => (matchers, false),
        Target::AllExcept(matchers) => (matchers, true),
    };
    let mut apps = Vec::new();
    let mut categories = Vec::new();
    let mut sites = Vec::new();
    for matcher in matchers {
        match matcher {
            Matcher::App(app) => apps.push(app.clone()),
            Matcher::Category(category) => categories.push(category.clone()),
            Matcher::Domain(domain) => sites.push(domain.clone()),
            _ => custom = true,
        }
    }

    let mut limit = None;
    let mut limit_here_only = false;
    let mut schedules = Vec::new();
    let mut until = None;
    let mut only_device = None;
    let mut only_place = None;
    let mut only_network = None;
    let mut only_focus = None;
    let parts: Vec<&Condition> = match &rule.when {
        Condition::Always => Vec::new(),
        Condition::All(parts) => parts.iter().collect(),
        other => vec![other],
    };
    let read_schedule = |s: &Schedule| DraftSchedule {
        days: s.days.clone(),
        start: s.start,
        end: s.end,
    };
    for part in parts {
        match part {
            Condition::Schedule(s) if schedules.is_empty() => schedules.push(read_schedule(s)),
            Condition::Any(hours) if schedules.is_empty() && hours.len() > 1 => {
                for hour in hours {
                    match hour {
                        Condition::Schedule(s) => schedules.push(read_schedule(s)),
                        _ => custom = true,
                    }
                }
            }
            Condition::Aggregate(a) if limit.is_none() => match read_limit(a) {
                Some((read, here_only)) => {
                    limit = Some(read);
                    limit_here_only = here_only;
                }
                None => custom = true,
            },
            Condition::Between { to, .. } if until.is_none() => until = Some(to.0),
            Condition::Device(m) if only_device.is_none() => {
                only_device = Some(match m {
                    DeviceMatch::Client(client) => DraftDevice::Client {
                        client_id: client.to_string(),
                    },
                    DeviceMatch::Platform(platform) => DraftDevice::Platform {
                        platform: platform.clone(),
                    },
                });
            }
            Condition::Place(p) if only_place.is_none() && p.max_age_ms.is_none() => {
                only_place = Some(DraftPlace {
                    name: p.name.clone(),
                    away: false,
                    shared: p.scope == Scope::Shared,
                });
            }
            Condition::Not(inner) => match inner.as_ref() {
                Condition::Place(p) if only_place.is_none() && p.max_age_ms.is_none() => {
                    only_place = Some(DraftPlace {
                        name: p.name.clone(),
                        away: true,
                        shared: p.scope == Scope::Shared,
                    });
                }
                Condition::Context(c)
                    if only_network.is_none()
                        && c.key == "network"
                        && c.fail_closed
                        && c.max_age_ms.is_none() =>
                {
                    only_network = Some(DraftNetwork {
                        ssid: c.is.clone(),
                        away: true,
                    });
                }
                _ => custom = true,
            },
            Condition::Context(c)
                if only_network.is_none()
                    && c.key == "network"
                    && c.fail_closed
                    && c.max_age_ms.is_none() =>
            {
                only_network = Some(DraftNetwork {
                    ssid: c.is.clone(),
                    away: false,
                });
            }
            Condition::Context(c)
                if only_focus.is_none()
                    && c.key == "focus_mode"
                    && c.fail_closed
                    && c.max_age_ms.is_none()
                    && matches!(c.is.as_str(), "dnd" | "off") =>
            {
                only_focus = Some(if c.is == "dnd" {
                    DraftFocus::Dnd
                } else {
                    DraftFocus::Off
                });
            }
            _ => custom = true,
        }
    }
    let not_before = rule.retire.not_before.map(|t| t.0);
    let keep_until = match (not_before, until) {
        (None, None) => None,
        (Some(not_before), None) => Some(not_before),
        (Some(not_before), Some(until)) if not_before == until => None,
        (Some(not_before), Some(until)) if not_before > until => Some(not_before),
        // A one-off rule that can be ended early.
        _ => {
            custom = true;
            None
        }
    };

    let action = match rule.action.first() {
        None | Some(Action::Block { close: false }) => DraftAction::Block { close: false },
        Some(Action::Block { close: true }) => DraftAction::Block { close: true },
        Some(Action::Wait { seconds }) => DraftAction::Wait { seconds: *seconds },
        Some(Action::Intent) => DraftAction::Intent,
        Some(Action::Inform) => DraftAction::Inform,
        Some(Action::LockOut { allow, screen_off }) => DraftAction::LockOut {
            allow: allow
                .iter()
                .filter_map(|matcher| match matcher {
                    Matcher::App(app) => Some(app.clone()),
                    _ => {
                        custom = true;
                        None
                    }
                })
                .collect(),
            screen_off: *screen_off,
        },
        Some(other) => DraftAction::Other {
            name: other.name().to_owned(),
        },
    };

    if everything_except {
        if let DraftAction::LockOut { allow, .. } = &action {
            // Mirror `rule_from_draft`: strip apps that belong to LockOut's own
            // allowlist from `draft.apps` so Android's lock editor and desktop
            // `bedtime`/`lock_now` templates round-trip cleanly.
            apps.retain(|app| !allow.contains(app));
        }
    }

    let draft = RuleDraft {
        name: rule.name.clone(),
        allow: rule.kind == RuleKind::Allow,
        apps,
        categories,
        sites,
        everything_except,
        limit,
        limit_here_only,
        schedules,
        until,
        action,
        retire_delay_ms: rule.retire.delay_ms,
        keep_until,
        day_starts: rule.time.day_resets,
        exit,
        only_device,
        only_place,
        only_network,
        only_focus,
    };
    (draft, custom)
}

/// The limit an aggregate describes, and whether it counts one device only.
fn read_limit(aggregate: &Aggregate) -> Option<(Limit, bool)> {
    let per = match aggregate.window {
        Window::Day => Per::Day,
        Window::Week => Per::Week,
        Window::Hour => Per::Hour,
        Window::RollingMs(ms) => Per::Rolling {
            minutes: u32::try_from(ms / 60_000).ok()?,
        },
        Window::Session => Per::Sitting,
    };
    if aggregate.target.is_some() || aggregate.cmp != Cmp::Over || aggregate.value < 0.0 {
        return None;
    }
    let here_only = aggregate.scope == Scope::Local
        && matches!(per, Per::Day | Per::Week | Per::Hour)
        && !matches!(aggregate.source, Source::Events { .. });
    // Thresholds are whole numbers here; `as` saturates on anything larger.
    let limit = match &aggregate.source {
        Source::TargetSeconds => Limit::Time {
            minutes: (aggregate.value / 60.0).round() as u32,
            per,
        },
        Source::TargetOpens => Limit::Opens {
            count: aggregate.value.round() as u32,
            per,
        },
        Source::Events {
            kind,
            from: Some(_),
            from_person: None,
            field: None,
            matching,
        } if kind == "core/session"
            && per != Per::Sitting
            && matching.len() == 1
            && matching.get("kind").map(String::as_str) == Some("unlock") =>
        {
            Limit::Unlocks {
                count: aggregate.value.round() as u32,
                per,
            }
        }
        _ => return None,
    };
    Some((limit, here_only))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> PersonId {
        PersonId::new_unchecked("p_abcdefghijklmnopqrstuvwxyz")
    }

    fn device() -> ClientId {
        ClientId::new_unchecked("c_abcdefghijklmnopqrstuvwxyz")
    }

    fn id() -> RuleId {
        RuleId::new_unchecked("r_abcdefghijklmnopqrstuvwxyz")
    }

    fn build(draft: &RuleDraft) -> Result<Rule, String> {
        rule_from_draft(draft, id(), &person(), &device(), TimeMs(1000))
    }

    fn draft() -> RuleDraft {
        RuleDraft {
            name: "Evenings".into(),
            allow: false,
            apps: vec!["com.example.video".into()],
            categories: vec!["social".into()],
            sites: vec!["reddit.com".into()],
            everything_except: false,
            limit: Some(Limit::Time {
                minutes: 30,
                per: Per::Day,
            }),
            limit_here_only: false,
            schedules: vec![DraftSchedule {
                days: vec![1, 2, 3, 4, 5],
                start: 18 * 60,
                end: 23 * 60,
            }],
            until: None,
            action: DraftAction::Wait { seconds: 20 },
            retire_delay_ms: 86_400_000,
            keep_until: None,
            day_starts: 240,
            exit: None,
            only_device: None,
            only_place: None,
            only_network: None,
            only_focus: None,
        }
    }

    fn blocked() -> RuleDraft {
        RuleDraft {
            action: DraftAction::Block { close: false },
            ..draft()
        }
    }

    #[test]
    fn a_draft_survives_the_round_trip() {
        let rule = build(&draft()).unwrap();
        assert_eq!(rule.action.len(), 2, "wait falls back to block");
        assert_eq!(draft_from_rule(&rule), (draft(), false));

        let mut lock = draft();
        lock.apps.clear();
        lock.categories.clear();
        lock.sites.clear();
        lock.everything_except = true;
        lock.limit = None;
        lock.schedules.clear();
        lock.until = Some(9_000_000);
        lock.action = DraftAction::LockOut {
            allow: vec!["com.example.dialer".into()],
            screen_off: true,
        };
        let rule = build(&lock).unwrap();
        assert_eq!(rule.retire.not_before, Some(TimeMs(9_000_000)));
        assert_eq!(
            rule.target,
            Target::AllExcept(vec![Matcher::App("com.example.dialer".into())])
        );
        assert_eq!(draft_from_rule(&rule), (lock, false));
    }

    #[test]
    fn a_site_is_put_in_the_form_the_core_records() {
        let mut sites = blocked();
        sites.apps.clear();
        sites.categories.clear();
        sites.sites = vec![
            "https://www.Reddit.com/r/all".into(),
            "old.reddit.com".into(),
            "news.ycombinator.com".into(),
        ];
        let rule = build(&sites).unwrap();
        assert_eq!(
            rule.target,
            Target::Any(vec![
                Matcher::Domain("reddit.com".into()),
                Matcher::Domain("news.ycombinator.com".into()),
            ])
        );
        let (read, custom) = draft_from_rule(&rule);
        assert!(!custom, "a rule on sites is one the editor can show");
        assert_eq!(read.sites, ["reddit.com", "news.ycombinator.com"]);

        sites.sites = vec!["not a site".into()];
        assert_eq!(
            build(&sites).unwrap_err(),
            "\"not a site\" isn't a site's address."
        );
    }

    #[test]
    fn the_finer_choices_survive_the_round_trip() {
        let mut fine = blocked();
        fine.schedules.push(DraftSchedule {
            days: vec![6, 7],
            start: 9 * 60,
            end: 12 * 60,
        });
        fine.limit = Some(Limit::Time {
            minutes: 20,
            per: Per::Sitting,
        });
        fine.keep_until = Some(5_000_000);
        fine.day_starts = 0;
        let rule = build(&fine).unwrap();
        assert!(
            matches!(&rule.when, Condition::All(parts) if matches!(parts[0], Condition::Any(_)))
        );
        assert_eq!(rule.retire.not_before, Some(TimeMs(5_000_000)));
        assert_eq!(rule.time.day_resets, 0);
        assert_eq!(draft_from_rule(&rule), (fine, false));

        for limit in [
            Limit::Unlocks {
                count: 40,
                per: Per::Day,
            },
            Limit::Opens {
                count: 3,
                per: Per::Sitting,
            },
        ] {
            let mut counted = blocked();
            counted.limit = Some(limit);
            assert_eq!(draft_from_rule(&build(&counted).unwrap()), (counted, false));
        }

        let mut here = blocked();
        here.limit_here_only = true;
        let rule = build(&here).unwrap();
        assert_eq!(draft_from_rule(&rule), (here, false));

        let mut told = blocked();
        told.action = DraftAction::Inform;
        let rule = build(&told).unwrap();
        assert_eq!(
            rule.action,
            vec![Action::Inform],
            "telling never becomes blocking"
        );
        assert_eq!(draft_from_rule(&rule), (told, false));
    }

    #[test]
    fn every_way_through_survives_the_round_trip() {
        let ways = [
            DraftExit {
                how: ExitHow::Ask { wait_minutes: 0 },
                opens_minutes: 15,
                cap: Some(ExitCap {
                    count: 3,
                    per: CapPer::Week,
                }),
            },
            DraftExit {
                how: ExitHow::Ask { wait_minutes: 20 },
                opens_minutes: 10,
                cap: None,
            },
            DraftExit {
                how: ExitHow::Ask { wait_minutes: 5 },
                opens_minutes: 10,
                cap: Some(ExitCap {
                    count: 2,
                    per: CapPer::Day,
                }),
            },
            DraftExit {
                how: ExitHow::Tag {
                    id: "04a1b2c3".into(),
                },
                opens_minutes: 30,
                cap: None,
            },
            DraftExit {
                how: ExitHow::Earn {
                    apps: vec!["com.example.reader".into()],
                    categories: vec!["work".into()],
                    minutes: 30,
                },
                opens_minutes: 20,
                cap: None,
            },
        ];
        for way in ways {
            let mut through = blocked();
            through.exit = Some(way);
            let rule = build(&through).unwrap();
            assert!(rule.unless.is_some());
            assert_eq!(draft_from_rule(&rule), (through, false));
        }
    }

    #[test]
    fn a_way_through_has_to_cost_something() {
        let mut through = blocked();
        through.exit = Some(DraftExit {
            how: ExitHow::Ask { wait_minutes: 0 },
            opens_minutes: 15,
            cap: None,
        });
        assert!(
            build(&through).is_err(),
            "asking with no wait and no cap is a button"
        );

        // Something that already lets you through has no use for one.
        let mut paused = draft();
        paused.exit = Some(DraftExit {
            how: ExitHow::Ask { wait_minutes: 10 },
            opens_minutes: 15,
            cap: None,
        });
        assert!(build(&paused).is_err());
    }

    #[test]
    fn a_rule_needs_something_to_cover() {
        let mut empty = draft();
        empty.apps.clear();
        empty.categories.clear();
        empty.sites.clear();
        assert!(build(&empty).is_err());
    }

    #[test]
    fn rules_beyond_a_draft_are_marked_custom() {
        let mut rule = build(&draft()).unwrap();
        rule.target = Target::Any(vec![Matcher::Service("youtube".into())]);
        assert!(draft_from_rule(&rule).1);

        // An exit this editor didn't write.
        let mut rule = build(&blocked()).unwrap();
        rule.unless = Some(killjoy_model::Exit {
            when: Condition::Always,
            grants_ms: None,
            label: None,
            url: None,
        });
        assert!(draft_from_rule(&rule).1);

        // A built-in way through with custom exit metadata is marked custom so
        // duplicating doesn't drop the label or URL.
        let mut passes = blocked();
        passes.exit = Some(DraftExit {
            how: ExitHow::Ask { wait_minutes: 0 },
            opens_minutes: 15,
            cap: Some(ExitCap {
                count: 2,
                per: CapPer::Day,
            }),
        });
        let mut with_meta = build(&passes).unwrap();
        if let Some(exit) = &mut with_meta.unless {
            exit.label = Some("Emergency pass".into());
            exit.url = Some("https://example.com/pass".into());
        }
        let (read, custom) = draft_from_rule(&with_meta);
        assert!(custom);
        assert_eq!(read.exit, None);

        // A built-in way through alongside retire.or_event stays recognized so
        // the block screen still offers passes, while marking the rule custom.
        let mut with_buyout = build(&passes).unwrap();
        with_buyout.retire.or_event = Some(killjoy_model::RetireEvent {
            kind: "app.pay/buyout".into(),
            from: device(),
            matching: BTreeMap::new(),
        });
        let (read, custom) = draft_from_rule(&with_buyout);
        assert!(custom);
        assert_eq!(read.exit, passes.exit);
    }

    #[test]
    fn approval_exit_round_trips_as_v3_without_custom_flag() {
        let mut draft = blocked();
        draft.exit = Some(DraftExit {
            how: ExitHow::Approval {
                approver: ApproverView::Client {
                    client_id: "c_bbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                },
                condition: Some("Show two finished paragraphs".into()),
            },
            opens_minutes: 20,
            cap: Some(ExitCap {
                count: 2,
                per: CapPer::Day,
            }),
        });
        let rule = build(&draft).unwrap();
        assert_eq!(rule.min_version, 3);
        let (read, custom) = draft_from_rule(&rule);
        assert!(!custom);
        assert_eq!(read.exit, draft.exit);

        // Self-approval by person is refused.
        let mut self_person = blocked();
        self_person.exit = Some(DraftExit {
            how: ExitHow::Approval {
                approver: ApproverView::Person {
                    person_id: person().to_string(),
                },
                condition: None,
            },
            opens_minutes: 15,
            cap: None,
        });
        assert!(build(&self_person).is_err());
    }

    #[test]
    fn device_place_network_and_focus_conditions_round_trip_as_v4() {
        let mut scoped = blocked();
        scoped.only_device = Some(DraftDevice::Platform {
            platform: "android".into(),
        });
        scoped.only_place = Some(DraftPlace {
            name: "Office".into(),
            away: false,
            shared: true,
        });
        scoped.only_network = Some(DraftNetwork {
            ssid: "HomeWiFi".into(),
            away: true,
        });
        scoped.only_focus = Some(DraftFocus::Dnd);
        let rule = build(&scoped).unwrap();
        assert_eq!(rule.min_version, 4);
        assert_eq!(draft_from_rule(&rule), (scoped, false));

        // Client device + away place + on-wifi + focus off also round-trip.
        let mut alt = blocked();
        alt.only_device = Some(DraftDevice::Client {
            client_id: device().to_string(),
        });
        alt.only_place = Some(DraftPlace {
            name: "Home".into(),
            away: true,
            shared: false,
        });
        alt.only_network = Some(DraftNetwork {
            ssid: "OfficeWiFi".into(),
            away: false,
        });
        alt.only_focus = Some(DraftFocus::Off);
        let rule = build(&alt).unwrap();
        assert_eq!(rule.min_version, 4);
        assert_eq!(draft_from_rule(&rule), (alt, false));
    }
}
