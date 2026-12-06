//! Turning the blocks in force into platform directives.
//!
//! For each block in force the node picks the first action in the rule's list
//! that the platform says it can enforce. Device-wide actions (lock out,
//! grayscale, held notifications, a slowed network) are held while any block
//! needs them and lifted when none does: a block on everything except some
//! things needs them throughout, a block on particular things only while one
//! of them is in front and not freed by an allow. The others act on the app in front,
//! and only when [`mast_engine::Engine::decide`] says a block restricts it,
//! so allows are honoured.
//!
//! [`plan`] is pure. [`Enforcement`] remembers what was sent, so a directive
//! goes out only when something changed.

use std::collections::{BTreeMap, BTreeSet};

use mast_engine::{ActiveBlock, Decision};
use mast_model::{Action, Matcher, Receipt, ReceiptKind, RuleId, Target};
use mast_platform::{DeviceState, Directive, Outcome};

use crate::tracker::Foreground;

/// The kinds of device-wide state, one held value each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum DeviceKind {
    LockOut,
    Grayscale,
    HoldNotifications,
    SlowNetwork,
}

impl DeviceKind {
    fn of(action: &Action) -> Option<Self> {
        match action {
            Action::LockOut { .. } => Some(Self::LockOut),
            Action::Grayscale => Some(Self::Grayscale),
            Action::HoldNotifications => Some(Self::HoldNotifications),
            Action::SlowNetwork { .. } => Some(Self::SlowNetwork),
            _ => None,
        }
    }

    /// The state that lifts this kind.
    fn released(self) -> DeviceState {
        match self {
            Self::LockOut => DeviceState::LockOut {
                active: false,
                allow: Vec::new(),
                screen_off: false,
            },
            Self::Grayscale => DeviceState::Grayscale(false),
            Self::HoldNotifications => DeviceState::HoldNotifications(false),
            Self::SlowNetwork => DeviceState::SlowNetwork { kbps: None },
        }
    }
}

/// The first action of `actions` the platform can enforce.
pub(crate) fn first_supported<'a>(
    actions: &'a [Action],
    supported: &BTreeSet<String>,
) -> Option<&'a Action> {
    actions.iter().find(|a| supported.contains(a.name()))
}

/// What should be in force on the device now.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Plan {
    /// Each device-wide state wanted, with the rules that want it.
    pub device: BTreeMap<DeviceKind, (DeviceState, Vec<RuleId>)>,
    /// Actions on the app in front: rule and action.
    pub app: Vec<(RuleId, Action)>,
    /// Blocks in force with no action the platform can enforce.
    pub unenforceable: Vec<RuleId>,
}

/// Works out the plan from the blocks in force, the decision about the
/// activity in front (if anything is in front) and the actions the platform
/// supports.
pub(crate) fn plan(
    blocks: &[ActiveBlock],
    front: Option<(&Foreground, &Decision)>,
    supported: &BTreeSet<String>,
    delegated_to_browser: &BTreeSet<RuleId>,
) -> Plan {
    let mut out = Plan::default();
    let restricting: BTreeSet<&RuleId> = front
        .map(|(_, decision)| decision.restrictions.iter().map(|r| &r.rule).collect())
        .unwrap_or_default();
    let front_app = front.and_then(|(fg, _)| fg.app.clone());

    for block in blocks {
        if delegated_to_browser.contains(&block.rule) {
            continue;
        }
        let Some(action) = first_supported(&block.action, supported) else {
            out.unenforceable.push(block.rule.clone());
            continue;
        };
        // A device-wide action of a block on everything (but some exceptions)
        // holds throughout; one of a block on particular things holds only
        // while one of them is in front, as the engine asks.
        let everything = matches!(block.target, Target::AllExcept(_));
        match DeviceKind::of(action) {
            Some(_) if !everything && !restricting.contains(&block.rule) => {}
            Some(kind) => {
                let state = match action {
                    Action::LockOut { allow, screen_off } => {
                        let mut allow = allow.clone();
                        // What the block excepts stays usable too.
                        if let Target::AllExcept(except) = &block.target {
                            for matcher in except {
                                if !allow.contains(matcher) {
                                    allow.push(matcher.clone());
                                }
                            }
                        }
                        // An allow that wins against this block frees what
                        // is in front; tell the platform so it isn't closed.
                        if let Some(app) = &front_app {
                            let matcher = Matcher::App(app.clone());
                            if !restricting.contains(&block.rule) && !allow.contains(&matcher) {
                                allow.push(matcher);
                            }
                        }
                        DeviceState::LockOut {
                            active: true,
                            allow,
                            screen_off: *screen_off,
                        }
                    }
                    Action::Grayscale => DeviceState::Grayscale(true),
                    Action::HoldNotifications => DeviceState::HoldNotifications(true),
                    Action::SlowNetwork { kbps } => DeviceState::SlowNetwork { kbps: Some(*kbps) },
                    _ => continue,
                };
                match out.device.get_mut(&kind) {
                    None => {
                        out.device.insert(kind, (state, vec![block.rule.clone()]));
                    }
                    Some((held, rules)) => {
                        *held = merge(held, &state);
                        rules.push(block.rule.clone());
                    }
                }
            }
            None => {
                if restricting.contains(&block.rule) && front_app.is_some() {
                    out.app.push((block.rule.clone(), action.clone()));
                }
            }
        }
    }
    out
}

/// Combines two wants of one kind into the stricter.
fn merge(a: &DeviceState, b: &DeviceState) -> DeviceState {
    match (a, b) {
        (
            DeviceState::LockOut {
                allow: a_allow,
                screen_off: a_off,
                ..
            },
            DeviceState::LockOut {
                allow: b_allow,
                screen_off: b_off,
                ..
            },
        ) => DeviceState::LockOut {
            active: true,
            allow: a_allow
                .iter()
                .filter(|m| b_allow.contains(m))
                .cloned()
                .collect(),
            screen_off: *a_off || *b_off,
        },
        (
            DeviceState::SlowNetwork { kbps: Some(a) },
            DeviceState::SlowNetwork { kbps: Some(b) },
        ) => DeviceState::SlowNetwork {
            kbps: Some((*a).min(*b)),
        },
        _ => a.clone(),
    }
}

/// One thing to send to the platform, and the receipts to record for it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Send {
    pub directive: Directive,
    /// The rules the directive acts for. Empty for a lift, which records no receipt.
    pub rules: Vec<RuleId>,
    /// Optional note appended to recorded receipts (for example, browser silence fallback).
    pub detail_note: Option<String>,
}

impl Send {
    /// The receipts for its outcome, one per rule.
    pub fn receipts(&self, outcome: &Outcome) -> Vec<Receipt> {
        self.rules
            .iter()
            .map(|rule| {
                let mut receipt = self.directive.to_receipt(outcome);
                receipt.rule = Some(rule.clone());
                if let Some(note) = &self.detail_note {
                    receipt.detail = Some(match receipt.detail {
                        Some(existing) if !existing.is_empty() => format!("{existing}; {note}"),
                        _ => note.clone(),
                    });
                }
                receipt
            })
            .collect()
    }
}

/// What the node has told the platform.
#[derive(Debug, Default)]
pub(crate) struct Enforcement {
    /// Each device-wide state sent and not lifted, with the rule it was sent for.
    held: BTreeMap<DeviceKind, (DeviceState, RuleId)>,
    /// The foreground instance app actions were sent for, and what was sent.
    app_sent: Option<(u64, BTreeSet<(RuleId, &'static str)>)>,
    /// Blocks already reported as unenforceable while they stay in force.
    unenforced: BTreeSet<RuleId>,
}

impl Enforcement {
    /// The directives that bring the platform from what was sent to `plan`,
    /// and the receipts for blocks nothing can enforce. `front` numbers the
    /// current foreground, so an app action is sent again when the app comes
    /// back to the front. `names` gives rule names for the platform to show.
    pub fn update(
        &mut self,
        plan: &Plan,
        front: Option<(u64, &Foreground)>,
        names: &BTreeMap<RuleId, String>,
    ) -> (Vec<Send>, Vec<Receipt>) {
        let name = |rule: &RuleId| names.get(rule).cloned().unwrap_or_default();
        let mut sends = Vec::new();

        let kinds: BTreeSet<DeviceKind> = self
            .held
            .keys()
            .chain(plan.device.keys())
            .copied()
            .collect();
        for kind in kinds {
            match (self.held.get(&kind), plan.device.get(&kind)) {
                (held, Some((wanted, rules))) if held.map(|(state, _)| state) != Some(wanted) => {
                    sends.push(Send {
                        directive: Directive::device(rules[0].clone(), wanted.clone())
                            .with_rule_name(name(&rules[0])),
                        rules: rules.clone(),
                        detail_note: None,
                    });
                    self.held.insert(kind, (wanted.clone(), rules[0].clone()));
                }
                (Some((_, rule)), None) => {
                    sends.push(Send {
                        directive: Directive::device(rule.clone(), kind.released()),
                        rules: Vec::new(),
                        detail_note: None,
                    });
                    self.held.remove(&kind);
                }
                _ => {}
            }
        }

        match front {
            Some((instance, fg)) => {
                if self
                    .app_sent
                    .as_ref()
                    .is_none_or(|(known, _)| *known != instance)
                {
                    self.app_sent = Some((instance, BTreeSet::new()));
                }
                if let (Some((_, sent)), Some(app)) = (&mut self.app_sent, &fg.app) {
                    for (rule, action) in &plan.app {
                        if !sent.insert((rule.clone(), action.name())) {
                            continue;
                        }
                        let mut directive =
                            Directive::app(rule.clone(), app.clone(), action.clone())
                                .with_rule_name(name(rule));
                        // A site is one window of a browser: close that one.
                        if fg.domain.is_some() {
                            if let Some(title) = &fg.title {
                                directive = directive.with_title(title.clone());
                            }
                        }
                        sends.push(Send {
                            directive,
                            rules: vec![rule.clone()],
                            detail_note: None,
                        });
                    }
                }
            }
            None => self.app_sent = None,
        }

        let mut receipts = Vec::new();
        let unenforceable: BTreeSet<RuleId> = plan.unenforceable.iter().cloned().collect();
        for rule in unenforceable.difference(&self.unenforced) {
            receipts.push(Receipt {
                kind: ReceiptKind::Unenforced,
                rule: Some(rule.clone()),
                action: None,
                app: None,
                detail: Some("this device can enforce none of the rule's actions".into()),
            });
        }
        self.unenforced = unenforceable;
        (sends, receipts)
    }

    /// Forgets what was sent, so everything is sent again. Used after the
    /// platform is restarted.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use mast_engine::Restriction;
    use mast_platform::DirectiveKind;

    use super::*;

    fn rule(name: &str) -> RuleId {
        RuleId::new_unchecked(format!("r_{name:a<26}"))
    }

    fn block(name: &str, action: Vec<Action>) -> ActiveBlock {
        ActiveBlock {
            rule: rule(name),
            target: Target::AllExcept(Vec::new()),
            action,
            unreadable: false,
            holds_until: None,
        }
    }

    fn supported(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn front(app: &str) -> Foreground {
        Foreground {
            app: Some(app.into()),
            ..Foreground::default()
        }
    }

    fn restricted_by(rules: &[&str], action: Vec<Action>) -> Decision {
        Decision {
            restrictions: rules
                .iter()
                .map(|r| Restriction {
                    rule: rule(r),
                    action: action.clone(),
                })
                .collect(),
        }
    }

    #[test]
    fn picks_the_first_supported_action() {
        let blocks = [block(
            "a",
            vec![
                Action::SlowNetwork { kbps: 10 },
                Action::Block { close: true },
            ],
        )];
        let fg = front("game");
        let decision = restricted_by(&["a"], blocks[0].action.clone());
        let plan = plan(
            &blocks,
            Some((&fg, &decision)),
            &supported(&["block"]),
            &BTreeSet::new(),
        );
        assert_eq!(plan.app, vec![(rule("a"), Action::Block { close: true })]);
        assert!(plan.device.is_empty());

        let none = plan_without_support(&blocks);
        assert_eq!(none.unenforceable, vec![rule("a")]);
    }

    fn plan_without_support(blocks: &[ActiveBlock]) -> Plan {
        plan(blocks, None, &supported(&[]), &BTreeSet::new())
    }

    #[test]
    fn app_actions_only_act_on_what_a_block_restricts() {
        let blocks = [block("a", vec![Action::Block { close: false }])];
        let fg = front("notes");
        let allowed = Decision::default();
        let plan = plan(
            &blocks,
            Some((&fg, &allowed)),
            &supported(&["block"]),
            &BTreeSet::new(),
        );
        assert!(plan.app.is_empty());
        assert!(plan.unenforceable.is_empty());
    }

    #[test]
    fn a_targeted_device_wide_action_holds_only_while_its_target_is_in_front() {
        let blocks = [ActiveBlock {
            target: Target::Any(vec![Matcher::Category("social".into())]),
            ..block("a", vec![Action::Grayscale])
        }];
        let can = supported(&["grayscale"]);
        let fg = front("feed");
        let restricted = restricted_by(&["a"], vec![Action::Grayscale]);
        let on = plan(&blocks, Some((&fg, &restricted)), &can, &BTreeSet::new());
        assert!(on.device.contains_key(&DeviceKind::Grayscale));
        let other = front("notes");
        let off = plan(
            &blocks,
            Some((&other, &Decision::default())),
            &can,
            &BTreeSet::new(),
        );
        assert!(off.device.is_empty());
        assert!(plan(&blocks, None, &can, &BTreeSet::new())
            .device
            .is_empty());
    }

    #[test]
    fn device_states_are_held_merged_and_lifted() {
        let lock = |allow: Vec<Matcher>| Action::LockOut {
            allow,
            screen_off: false,
        };
        let phone = Matcher::App("dialer".into());
        let maps = Matcher::App("maps".into());
        let blocks = [
            block("a", vec![lock(vec![phone.clone(), maps.clone()])]),
            block("b", vec![lock(vec![phone.clone()])]),
        ];
        let caps = supported(&["lock_out"]);
        let fg = front("dialer");
        let decision = restricted_by(&["a", "b"], blocks[0].action.clone());
        let wanted = plan(&blocks, Some((&fg, &decision)), &caps, &BTreeSet::new());
        let (state, rules) = &wanted.device[&DeviceKind::LockOut];
        assert_eq!(rules, &vec![rule("a"), rule("b")]);
        assert_eq!(
            state,
            &DeviceState::LockOut {
                active: true,
                allow: vec![phone.clone()],
                screen_off: false
            }
        );

        let mut enforcement = Enforcement::default();
        let names = BTreeMap::new();
        let (sends, _) = enforcement.update(&wanted, Some((1, &fg)), &names);
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0].rules.len(), 2);
        // Nothing changed: nothing is sent again.
        let (sends, _) = enforcement.update(&wanted, Some((2, &fg)), &names);
        assert!(sends.is_empty());

        // The blocks end: the lock is lifted.
        let (sends, _) = enforcement.update(&Plan::default(), Some((2, &fg)), &names);
        assert_eq!(sends.len(), 1);
        assert!(matches!(
            sends[0].directive.kind,
            DirectiveKind::Device(DeviceState::LockOut { active: false, .. })
        ));
        assert!(sends[0].rules.is_empty());
    }

    #[test]
    fn an_allowed_app_in_front_is_kept_out_of_a_lock_out() {
        let blocks = [block(
            "a",
            vec![Action::LockOut {
                allow: Vec::new(),
                screen_off: false,
            }],
        )];
        let fg = front("dialer");
        let wanted = plan(
            &blocks,
            Some((&fg, &Decision::default())),
            &supported(&["lock_out"]),
            &BTreeSet::new(),
        );
        assert_eq!(
            wanted.device[&DeviceKind::LockOut].0,
            DeviceState::LockOut {
                active: true,
                allow: vec![Matcher::App("dialer".into())],
                screen_off: false
            }
        );
    }

    #[test]
    fn app_actions_go_once_per_foreground_and_unenforceable_once_per_spell() {
        let blocks = [
            block("a", vec![Action::Block { close: true }]),
            block("b", vec![Action::HideSection]),
        ];
        let fg = front("game");
        let decision = restricted_by(&["a", "b"], vec![Action::Block { close: true }]);
        let wanted = plan(
            &blocks,
            Some((&fg, &decision)),
            &supported(&["block"]),
            &BTreeSet::new(),
        );
        let mut enforcement = Enforcement::default();
        let names = BTreeMap::new();
        let (sends, receipts) = enforcement.update(&wanted, Some((1, &fg)), &names);
        assert_eq!(sends.len(), 1);
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].kind, ReceiptKind::Unenforced);
        let (sends, receipts) = enforcement.update(&wanted, Some((1, &fg)), &names);
        assert!(sends.is_empty() && receipts.is_empty());
        // The app comes back to the front: the block is applied again.
        let (sends, _) = enforcement.update(&wanted, Some((2, &fg)), &names);
        assert_eq!(sends.len(), 1);
        assert_eq!(
            sends[0].receipts(&Outcome::enforced())[0].kind,
            ReceiptKind::Enforced
        );
    }
}
