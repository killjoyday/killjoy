//! UniFFI bindings over the Killjoy device node, for Android and iOS.
//!
//! [`Device`] wraps [`killjoy_node::Node`], an owned Tokio runtime and a callback
//! bridge for the host platform's observer and enforcer (see `device.rs` and
//! `platform.rs`). [`RuleDraft`] is a rule as a rule editor sees it (see
//! `draft.rs`).

mod catalog;
mod clients;
mod device;
mod draft;
mod migrate;
mod platform;
mod secrets;
mod site;
mod types;

pub use catalog::{catalog_categories, service_name, CategoryView};
pub use clients::{
    data_words, describe_grant, GrantChoice, LabelView, MappingEffectView, MemberView,
    NamedRuleView, PairingPreviewView, ProposalAcceptedView, ProposalView, ProposedMapping,
    ProposedPlace, ProposedRule, RetireTermsView,
};
pub use device::selection::{
    allowance_exhausted, selection_day, selection_phase, SelectionLink, SelectionPhase,
};
pub use device::time::ClockStatusView;
pub use device::Device;
pub use draft::{
    ApproverView, CapPer, DraftAction, DraftDevice, DraftExit, DraftFocus, DraftNetwork,
    DraftPlace, DraftSchedule, ExitCap, ExitHow, Limit, Per, RuleDraft,
};
pub use platform::{
    ApplyOutcome, PlatformCallback, PlatformCapabilities, PlatformDirective, PlatformDirectiveKind,
};
pub use secrets::{SecretStoreCallback, SecretStoreError};
pub use site::{catalog_sites, site_of, site_shown, SiteView};
pub use types::{
    AccountCreatedView, AccountDetachedView, AccountLinkCancelledView, AccountLinkPurposeView,
    AccountLinkStartedView, AccountLinkStateView, AccountSignInStatusView, AccountStatusView,
    AppStats, AppUsageSummary, ContextEntryView, ContextStatusView, DayStats, DayTotal,
    DeviceCapabilitiesView, DeviceError, DeviceInfoView, DeviceRevokedView, DeviceStatus,
    DeviceUsage, EventView, EventsFilter, ExitState, LocationFixView, Observation, ObservationKind,
    PairingAcceptedView, PairingCancelledView, PairingStartedView, PairingStateView, PlaceView,
    PlaceZoneInput, PlaceZoneView, Progress, ReceiptOutcome, RelayWait, Restriction,
    RetireEventView, RuleView, SiteUsage, UnlockAnswerSummaryView, UnlockAnsweredView,
    UnlockDecisionView, UnlockRequestCreatedView, UnlockRequestStatusView, UnlockRequestView,
};

use killjoy_model::{PersonId, Rule, RuleId};

uniffi::setup_scaffolding!();

/// The rule model version this build understands, [`killjoy_model::MODEL_VERSION`].
#[uniffi::export]
pub fn model_version() -> u32 {
    killjoy_model::MODEL_VERSION
}

/// Crosses to Kotlin as `RuleException.Invalid`, whose `message` is the text
/// below. Flat, so Kotlin sees the message rather than a field named `message`.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum RuleError {
    /// The rule isn't valid JSON, doesn't have the rule's shape, or breaks a
    /// constraint of the model. The message says which.
    #[error("{message}")]
    Invalid { message: String },
}

/// Checks a rule's JSON (the `data` of a `core/rule` event) and returns it in
/// normal form: defaults filled in and fields in the model's order.
#[uniffi::export]
pub fn validate_rule(json: String) -> Result<String, RuleError> {
    let invalid = |message: String| RuleError::Invalid { message };
    let rule: Rule = serde_json::from_str(&json).map_err(|error| invalid(error.to_string()))?;
    // Deserializing doesn't check the form of ids, so check the ones a rule
    // must carry, as anything read from outside should be.
    RuleId::parse(rule.id.as_str()).map_err(|error| invalid(error.to_string()))?;
    PersonId::parse(rule.owner.as_str()).map_err(|error| invalid(error.to_string()))?;
    PersonId::parse(rule.subject.as_str()).map_err(|error| invalid(error.to_string()))?;
    rule.validate()
        .map_err(|error| invalid(error.to_string()))?;
    serde_json::to_string(&rule).map_err(|error| invalid(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERSON: &str = "p_abcdefghijklmnopqrstuvwxyz";

    fn block_youtube() -> serde_json::Value {
        serde_json::json!({
            "id": "r_abcdefghijklmnopqrstuvwxyz",
            "kind": "block",
            "owner": PERSON,
            "subject": PERSON,
            "target": { "any": [{ "app": "com.google.android.youtube" }] },
            "action": [{ "do": "block" }]
        })
    }

    #[test]
    fn reports_the_model_version() {
        assert_eq!(model_version(), killjoy_model::MODEL_VERSION);
    }

    #[test]
    fn normalizes_a_valid_rule() {
        let normal = validate_rule(block_youtube().to_string()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&normal).unwrap();
        assert_eq!(value["when"], "always");
        assert_eq!(value["time"]["day_resets"], 240);
        assert_eq!(
            value["action"][0],
            serde_json::json!({ "do": "block", "close": false })
        );
        // Normal form is a fixed point.
        assert_eq!(validate_rule(normal.clone()).unwrap(), normal);
    }

    #[test]
    fn rejects_bad_json_shape_ids_and_constraints() {
        assert!(validate_rule("not json".into()).is_err());

        let mut no_target = block_youtube();
        no_target.as_object_mut().unwrap().remove("target");
        assert!(validate_rule(no_target.to_string()).is_err());

        let mut bad_id = block_youtube();
        bad_id["id"] = "r_short".into();
        let RuleError::Invalid { message } = validate_rule(bad_id.to_string()).unwrap_err();
        assert!(message.contains("RuleId"), "{message}");

        let mut no_action = block_youtube();
        no_action["action"] = serde_json::json!([]);
        let RuleError::Invalid { message } = validate_rule(no_action.to_string()).unwrap_err();
        assert!(message.contains("at least one action"), "{message}");
    }
}
