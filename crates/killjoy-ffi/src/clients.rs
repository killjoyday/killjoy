//! Apps, agents and proposals as the phone shows them: what a client may do
//! in plain words, the choices for admitting one, and the proposals inbox.
//!
//! The words come from [`GrantSummary::describe_capabilities`] in `killjoy-api`,
//! the same sentences the desktop dashboard shows, so the phone never restates
//! them. Expiry times are left to the app, which formats them in local time.

use killjoy_model::{
    AddBlockCap, ClientKind, Label, Mapping, MappingOp, Matcher, Rule, RuleCaps, RuleKind,
    StreamClass, TimeMs,
};
use killjoy_node::api::{
    GrantSpec, GrantSummary, MappingEffect, NamedRule, ProposalItem, RuleState,
};

use crate::draft::{draft_from_rule, RuleDraft};
use crate::types::{DeviceError, PlaceZoneInput, RetireEventView};

/// The access chosen for an app or agent before admitting it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GrantChoice {
    /// Kinds of data it may read: `summary`, `rules`, `detail`, `state`, `ext`.
    pub read: Vec<String>,
    /// It may add blocks.
    pub add_block: bool,
    /// With `add_block`: the longest retirement delay its blocks may carry.
    /// `None` means any delay.
    pub block_max_retire_ms: Option<u64>,
    /// It may add allows.
    pub add_allow: bool,
    /// It may start removing rules.
    pub retire: bool,
    /// When its access ends, or `None` for never.
    pub expires_at: Option<i64>,
}

/// What a waiting pairing code belongs to, read before admitting it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingPreviewView {
    pub client_id: String,
    pub name: String,
    /// `"device"`, `"app"` or `"agent"`, as the waiting client claims.
    pub kind: String,
}

/// How removing a rule works: how long it keeps holding, and what else it waits for.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RetireTermsView {
    pub delay_ms: u64,
    /// It can't stop applying before this time.
    pub not_before: Option<i64>,
    /// Removing it also waits for someone's approval.
    pub needs_approval: bool,
    /// An alternative signed app event that retires the rule immediately.
    #[uniffi(default = None)]
    pub or_event: Option<RetireEventView>,
}

/// A rule named in a proposal, ready to read out.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProposedRule {
    pub id: String,
    pub name: String,
    pub allow: bool,
    pub draft: RuleDraft,
    /// The rule holds something `draft` can't express; `json` has all of it.
    pub custom: bool,
    pub json: String,
    pub retire: RetireTermsView,
    /// For a rule this phone holds: removal has already been asked for and
    /// takes effect at this time.
    pub retiring_at: Option<i64>,
    /// Human-readable description of a custom exit (`unless.label`).
    #[uniffi(default = None)]
    pub exit_label: Option<String>,
    /// Validated `https://` URL for an external exit (`unless.url`).
    #[uniffi(default = None)]
    pub exit_url: Option<String>,
}

/// One open proposal from an app or agent.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProposalView {
    /// The `core/proposal` event, for accepting or declining it.
    pub event_id: String,
    pub sender_id: String,
    pub sender_name: Option<String>,
    /// `"app"`, `"agent"` or `"device"`, when known.
    pub sender_kind: Option<String>,
    /// When the sender made it.
    pub time: i64,
    /// When the relay received it.
    pub received: Option<i64>,
    pub reason: String,
    /// A rule it would add.
    pub add: Option<ProposedRule>,
    /// The id of a rule it would start removing.
    pub retire_id: Option<String>,
    /// That rule, if this phone still holds it.
    pub retire_rule: Option<ProposedRule>,
    /// A change to what something counts as, such as "this app is a game".
    /// Accepting makes it as this device's own mapping.
    #[uniffi(default = None)]
    pub mapping: Option<ProposedMapping>,
    /// What that mapping would do if accepted now, worked out when the inbox
    /// was read. Present with `mapping`.
    #[uniffi(default = None)]
    pub mapping_effect: Option<MappingEffectView>,
    /// A proposed change to a named place's zones.
    #[uniffi(default = None)]
    pub place: Option<ProposedPlace>,
}

/// A proposed addition or removal of one zone on a named place.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProposedPlace {
    pub add: bool,
    pub name: String,
    pub zone: PlaceZoneInput,
}

/// A proposed change to what something counts as.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProposedMapping {
    /// Put the member under the label; `false` takes it out.
    pub add: bool,
    pub member: MemberView,
    pub label: LabelView,
}

/// What a mapping names: an app, a domain, a service or a section of one.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum MemberView {
    /// A platform app id, such as an Android package name.
    App { app: String },
    /// A domain and its subdomains.
    Domain { domain: String },
    /// A catalogue service id, such as `youtube`.
    Service { service: String },
    /// A section of a service, such as YouTube's `shorts`.
    Section { service: String, section: String },
}

/// What a mapping puts something under: a category path or a service id.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum LabelView {
    Category { path: String },
    Service { service: String },
}

/// What a proposed mapping would do if accepted now: what the member counts
/// as today, and which of this person's blocks it would come under or leave.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MappingEffectView {
    /// The member's service now, for an app or a domain.
    pub service: Option<String>,
    /// The member's category now, for an app or a domain.
    pub category: Option<String>,
    /// Blocks it would come under as soon as it is accepted.
    pub brings_under: Vec<NamedRuleView>,
    /// Blocks it would leave, each once its own retirement delay has passed
    /// after accepting. A block that can't be retired that way isn't listed.
    pub takes_out_of: Vec<NamedRuleView>,
}

/// A rule named in a mapping's effect.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NamedRuleView {
    pub id: String,
    pub name: String,
    /// Its retirement delay: how long a loosening change waits against it.
    pub delay_ms: u64,
}

/// What accepting a proposal did.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProposalAcceptedView {
    pub added_rule_id: Option<String>,
    /// A removal was started.
    pub retiring: bool,
    /// When the removed rule stops applying, by the relay's clock. `None`
    /// when it also waits for an approval, or nothing was removed.
    pub retiring_at: Option<i64>,
    pub retiring_needs_approval: bool,
    /// A mapping was made.
    #[uniffi(default = false)]
    pub mapped: bool,
    /// A place zone change was made.
    #[uniffi(default = false)]
    pub placed: bool,
}

/// The plain-language statement of what `grant` lets a client of `kind` do,
/// without its expiry. The same words the dashboard and `GET /devices` use.
#[uniffi::export]
pub fn describe_grant(kind: String, grant: GrantChoice) -> Result<String, DeviceError> {
    let kind = parse_kind(&kind)?;
    let spec = grant_spec(&grant)?;
    Ok(GrantSummary::from_spec(&spec).describe_capabilities(kind))
}

/// The words for one kind of data, such as `daily totals` for `summary`.
#[uniffi::export]
pub fn data_words(class: String) -> Result<String, DeviceError> {
    Ok(killjoy_node::api::stream_class_words(parse_class(&class)?).to_owned())
}

pub(crate) fn parse_kind(kind: &str) -> Result<ClientKind, DeviceError> {
    match kind {
        "device" => Ok(ClientKind::Device),
        "app" => Ok(ClientKind::App),
        "agent" => Ok(ClientKind::Agent),
        other => Err(DeviceError::Invalid(format!(
            "unknown client kind {other:?}"
        ))),
    }
}

pub(crate) fn kind_name(kind: ClientKind) -> &'static str {
    match kind {
        ClientKind::Device => "device",
        ClientKind::App => "app",
        ClientKind::Agent => "agent",
    }
}

fn parse_class(class: &str) -> Result<StreamClass, DeviceError> {
    serde_json::from_value(serde_json::Value::String(class.to_owned()))
        .map_err(|_| DeviceError::Invalid(format!("unknown kind of data {class:?}")))
}

pub(crate) fn grant_spec(grant: &GrantChoice) -> Result<GrantSpec, DeviceError> {
    let read = grant
        .read
        .iter()
        .map(|class| parse_class(class))
        .collect::<Result<Vec<_>, _>>()?;
    let any_rule_right = grant.add_block || grant.add_allow || grant.retire;
    let rules = any_rule_right.then(|| RuleCaps {
        add_block: grant.add_block.then_some(AddBlockCap {
            max_retire_ms: grant.block_max_retire_ms,
        }),
        add_allow: grant.add_allow,
        retire: grant.retire,
    });
    Ok(GrantSpec {
        read,
        write: Vec::new(),
        rules,
        expires_at: grant.expires_at.map(TimeMs),
    })
}

pub(crate) fn retire_event_view(
    event: &killjoy_model::RetireEvent,
    device_names: &std::collections::HashMap<killjoy_model::ClientId, String>,
) -> RetireEventView {
    RetireEventView {
        kind: event.kind.clone(),
        from_id: event.from.to_string(),
        from_name: device_names
            .get(&event.from)
            .filter(|name| !name.is_empty())
            .cloned(),
    }
}

pub(crate) fn proposed_rule(
    rule: &Rule,
    device_names: &std::collections::HashMap<killjoy_model::ClientId, String>,
) -> ProposedRule {
    let (draft, custom) = draft_from_rule(rule);
    ProposedRule {
        id: rule.id.to_string(),
        name: rule.name.clone(),
        allow: rule.kind == RuleKind::Allow,
        draft,
        custom,
        json: serde_json::to_string_pretty(rule).unwrap_or_default(),
        retire: RetireTermsView {
            delay_ms: rule.retire.delay_ms,
            not_before: rule.retire.not_before.map(|t| t.0),
            needs_approval: rule.retire.approver.is_some(),
            or_event: rule
                .retire
                .or_event
                .as_ref()
                .map(|ev| retire_event_view(ev, device_names)),
        },
        retiring_at: None,
        exit_label: rule.unless.as_ref().and_then(|u| u.label.clone()),
        exit_url: rule.unless.as_ref().and_then(|u| u.url.clone()),
    }
}

pub(crate) fn proposal_view(
    item: ProposalItem,
    rules: &[RuleState],
    device_names: &std::collections::HashMap<killjoy_model::ClientId, String>,
) -> ProposalView {
    let retire_rule = item.proposal.retire.as_ref().and_then(|id| {
        rules
            .iter()
            .find(|state| &state.rule.id == id && state.retired.is_none())
            .map(|state| ProposedRule {
                retiring_at: state
                    .retiring
                    .iter()
                    .filter_map(|r| r.at)
                    .map(|t| t.0)
                    .min(),
                ..proposed_rule(&state.rule, device_names)
            })
    });
    ProposalView {
        event_id: item.event.to_string(),
        sender_id: item.sender.to_string(),
        sender_name: item.sender_name,
        sender_kind: item.sender_kind.map(|k| kind_name(k).to_owned()),
        time: item.time.0,
        received: item.received.map(|t| t.0),
        reason: item.proposal.reason,
        add: item
            .proposal
            .add
            .as_ref()
            .map(|rule| proposed_rule(rule, device_names)),
        retire_id: item.proposal.retire.map(|id| id.to_string()),
        retire_rule,
        mapping: item.proposal.mapping.as_ref().and_then(proposed_mapping),
        mapping_effect: item.mapping_effect.map(mapping_effect_view),
        place: item.proposal.place.as_ref().map(|p| ProposedPlace {
            add: p.op == MappingOp::Add,
            name: p.name.clone(),
            zone: PlaceZoneInput::from(&p.zone),
        }),
    }
}

/// A mapping as the inbox shows it. `None` for a member no mapping can name,
/// which the node would never offer: such a mapping names nothing.
fn proposed_mapping(mapping: &Mapping) -> Option<ProposedMapping> {
    let member = match &mapping.member {
        Matcher::App(app) => MemberView::App { app: app.clone() },
        Matcher::Domain(domain) => MemberView::Domain {
            domain: domain.clone(),
        },
        Matcher::Service(service) => MemberView::Service {
            service: service.clone(),
        },
        Matcher::Section { service, section } => MemberView::Section {
            service: service.clone(),
            section: section.clone(),
        },
        _ => return None,
    };
    let label = match &mapping.label {
        Label::Category(path) => LabelView::Category { path: path.clone() },
        Label::Service(service) => LabelView::Service {
            service: service.clone(),
        },
    };
    Some(ProposedMapping {
        add: mapping.op == MappingOp::Add,
        member,
        label,
    })
}

fn mapping_effect_view(effect: MappingEffect) -> MappingEffectView {
    let named = |rules: Vec<NamedRule>| {
        rules
            .into_iter()
            .map(|rule| NamedRuleView {
                id: rule.id.to_string(),
                name: rule.name,
                delay_ms: rule.delay_ms,
            })
            .collect()
    };
    MappingEffectView {
        service: effect.service,
        category: effect.category,
        brings_under: named(effect.brings_under),
        takes_out_of: named(effect.takes_out_of),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(read: &[&str]) -> GrantChoice {
        GrantChoice {
            read: read.iter().map(|s| (*s).to_owned()).collect(),
            add_block: false,
            block_max_retire_ms: None,
            add_allow: false,
            retire: false,
            expires_at: None,
        }
    }

    #[test]
    fn describes_the_dashboard_presets_in_the_api_words() {
        assert_eq!(
            describe_grant("app".into(), choice(&[])).unwrap(),
            "Can\u{2019}t read your data. Can add its own events and propose changes. Can\u{2019}t change rules directly."
        );
        assert_eq!(
            describe_grant("agent".into(), choice(&["rules", "summary"])).unwrap(),
            "Can read daily totals and rules. Can add its own events and propose changes. Can\u{2019}t change rules directly."
        );
        let coach = GrantChoice {
            add_block: true,
            block_max_retire_ms: Some(86_400_000),
            ..choice(&["summary", "rules", "detail"])
        };
        assert_eq!(
            describe_grant("agent".into(), coach).unwrap(),
            "Can read daily totals, rules and detailed usage. Can add its own events, propose changes and add blocks (up to 1 day to retire). Can\u{2019}t add allows or start removing rules."
        );
    }

    #[test]
    fn a_coach_grant_writes_rules_and_keeps_its_cap() {
        let spec = grant_spec(&GrantChoice {
            add_block: true,
            block_max_retire_ms: Some(3_600_000),
            expires_at: Some(1_900_000_000_000),
            ..choice(&["summary"])
        })
        .unwrap();
        let summary = GrantSummary::from_spec(&spec);
        assert_eq!(summary.write, vec![StreamClass::Rules, StreamClass::Ext]);
        assert_eq!(
            summary
                .rules
                .and_then(|r| r.add_block)
                .and_then(|b| b.max_retire_ms),
            Some(3_600_000)
        );
        assert_eq!(summary.expires_at, Some(TimeMs(1_900_000_000_000)));
    }

    #[test]
    fn refuses_unknown_kinds_and_data() {
        assert!(describe_grant("robot".into(), choice(&[])).is_err());
        assert!(describe_grant("app".into(), choice(&["everything"])).is_err());
        assert_eq!(data_words("detail".into()).unwrap(), "detailed usage");
    }
}
