//! Types that cross the UniFFI boundary between Rust and Kotlin/Swift.

use killjoy_node::api::ErrorCode;
use killjoy_node::NodeError;

use crate::draft::{ApproverView, CapPer, DraftAction, ExitCap, RuleDraft};

/// Errors returned by [`crate::Device`]. Flat, so Kotlin sees the message
/// directly on each subclass of `DeviceException`.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum DeviceError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("Killjoy couldn't read or write its data: {0}")]
    Storage(String),
}

impl From<std::io::Error> for DeviceError {
    fn from(error: std::io::Error) -> Self {
        Self::Storage(error.to_string())
    }
}

impl From<killjoy_store::StoreError> for DeviceError {
    fn from(error: killjoy_store::StoreError) -> Self {
        Self::Storage(error.to_string())
    }
}

impl From<NodeError> for DeviceError {
    fn from(error: NodeError) -> Self {
        let message = error.to_string();
        match error.code() {
            ErrorCode::BadRequest => Self::Invalid(message),
            ErrorCode::Forbidden => Self::Forbidden(message),
            ErrorCode::NotFound => Self::NotFound(message),
            ErrorCode::Conflict => Self::Conflict(message),
            ErrorCode::Unavailable => Self::Unavailable(message),
            ErrorCode::Internal => Self::Storage(message),
        }
    }
}

/// One block that restricts an app right now.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Restriction {
    pub rule_id: String,
    pub rule_name: String,
    /// In order of preference: use the first one the platform can enforce.
    pub actions: Vec<DraftAction>,
    /// When the rule stops being in force, if that can be known ahead.
    pub until: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct Progress {
    /// Seconds or opens so far in the limit's window (across devices when shared).
    pub value: f64,
    pub limit: f64,
}

/// One device's share of a day's or rule's usage.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceUsage {
    pub device_id: String,
    pub device_name: String,
    pub this_device: bool,
    pub seconds: u32,
}

/// A rule and where it stands now.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RuleView {
    pub id: String,
    pub draft: RuleDraft,
    /// The rule holds something `draft` can't express.
    pub custom: bool,
    pub json: String,
    pub added_at: i64,
    pub in_force: bool,
    /// While in force: when it stops, if that can be known ahead.
    pub in_force_until: Option<i64>,
    /// For a scheduled rule not in force: when its next window starts.
    pub next_start: Option<i64>,
    pub progress: Option<Progress>,
    /// Removal has been asked for and takes effect at this time.
    pub retiring_at: Option<i64>,
    /// The client that added this rule, if known.
    pub sender_id: Option<String>,
    /// The name of the device that added this rule, if known.
    pub sender_name: Option<String>,
    /// True when this device added the rule.
    pub from_this_device: bool,
    /// True when the rule's limit counts across devices.
    pub shared: bool,
    /// Per-device usage contributing to a shared limit, largest first.
    pub contributions: Vec<DeviceUsage>,
    /// True when this rule was added locally and hasn't reached the relay yet.
    pub pending_sync: bool,
    /// True when a removal request is waiting to reach the relay.
    pub retiring_pending_sync: bool,
    /// True when removal also waits for an approver.
    pub retiring_needs_approval: bool,
    /// True when an exit condition currently lifts the block.
    pub lifted: bool,
    /// When a granted exit's lift ends, if applicable.
    pub lifted_until: Option<i64>,
    /// Where the rule's way through stands, when `draft.exit` describes it.
    pub exit: Option<ExitState>,
    /// True when the rule needs a newer model or unknown time zone.
    pub unreadable: bool,
    /// Someone else made this rule about another person, and no device of
    /// that person has accepted it, so it doesn't count yet.
    #[uniffi(default = false)]
    pub awaiting_acceptance: bool,
    /// With `awaiting_acceptance`: the rule is about this device's person,
    /// who can accept it with `Device::accept_rule`. Otherwise it waits for
    /// the other person.
    #[uniffi(default = false)]
    pub awaiting_you: bool,
    /// The person who owns the rule and alone can retire it, when that isn't
    /// this device's person.
    #[uniffi(default = None)]
    pub owner_id: Option<String>,
    /// The person the rule is about, when that isn't this device's person.
    #[uniffi(default = None)]
    pub subject_id: Option<String>,
    /// This isn't a rule anyone made: it is the block on everything that
    /// stands for the rules this phone is missing from another device. The
    /// device's name (empty if nobody named it). Only giving up that
    /// device's missing rules, or their arrival, ends it; it can't be
    /// removed or copied like a rule.
    #[uniffi(default = None)]
    pub missing_from: Option<String>,
    /// Human-readable description of a rule's exit condition (`unless.label`),
    /// for blocks whose way through is external or custom.
    #[uniffi(default = None)]
    pub exit_label: Option<String>,
    /// Validated `https://` URL for an external exit (`unless.url`), offered
    /// as a link on the block screen and rule detail.
    #[uniffi(default = None)]
    pub exit_url: Option<String>,
    /// Alternative signed app event that retires this rule immediately
    /// (`retire.or_event`), when configured.
    #[uniffi(default = None)]
    pub retire_or_event: Option<RetireEventView>,
}

/// An alternative signed app event that retires a rule immediately
/// (`retire.or_event`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RetireEventView {
    /// Event type (an `app.*` namespace), e.g. `app.pay/buyout`.
    pub kind: String,
    /// Client id that must sign the event.
    pub from_id: String,
    /// Client name, when known from the account directory.
    pub from_name: Option<String>,
}

/// Decision on an unlock request (`core/unlock_answer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UnlockDecisionView {
    Grant,
    Decline,
}

impl From<killjoy_model::UnlockDecision> for UnlockDecisionView {
    fn from(d: killjoy_model::UnlockDecision) -> Self {
        match d {
            killjoy_model::UnlockDecision::Grant => Self::Grant,
            killjoy_model::UnlockDecision::Decline => Self::Decline,
        }
    }
}

impl From<UnlockDecisionView> for killjoy_model::UnlockDecision {
    fn from(d: UnlockDecisionView) -> Self {
        match d {
            UnlockDecisionView::Grant => Self::Grant,
            UnlockDecisionView::Decline => Self::Decline,
        }
    }
}

/// Lifecycle state of an unlock request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UnlockRequestStatusView {
    PendingSync,
    Open,
    Granted,
    Declined,
    Expired,
}

impl From<killjoy_node::api::UnlockRequestStatus> for UnlockRequestStatusView {
    fn from(s: killjoy_node::api::UnlockRequestStatus) -> Self {
        match s {
            killjoy_node::api::UnlockRequestStatus::PendingSync => Self::PendingSync,
            killjoy_node::api::UnlockRequestStatus::Open => Self::Open,
            killjoy_node::api::UnlockRequestStatus::Granted => Self::Granted,
            killjoy_node::api::UnlockRequestStatus::Declined => Self::Declined,
            killjoy_node::api::UnlockRequestStatus::Expired => Self::Expired,
        }
    }
}

impl From<UnlockRequestStatusView> for killjoy_node::api::UnlockRequestStatus {
    fn from(s: UnlockRequestStatusView) -> Self {
        match s {
            UnlockRequestStatusView::PendingSync => Self::PendingSync,
            UnlockRequestStatusView::Open => Self::Open,
            UnlockRequestStatusView::Granted => Self::Granted,
            UnlockRequestStatusView::Declined => Self::Declined,
            UnlockRequestStatusView::Expired => Self::Expired,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UnlockAnswerSummaryView {
    pub event_id: String,
    pub by_id: String,
    pub by_name: Option<String>,
    pub decision: UnlockDecisionView,
    pub note: Option<String>,
    pub received: Option<i64>,
}

impl From<&killjoy_node::api::UnlockAnswerSummary> for UnlockAnswerSummaryView {
    fn from(a: &killjoy_node::api::UnlockAnswerSummary) -> Self {
        Self {
            event_id: a.event.to_string(),
            by_id: a.by.to_string(),
            by_name: a.by_name.clone(),
            decision: a.decision.into(),
            note: a.note.clone(),
            received: a.received.map(|t| t.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UnlockRequestView {
    pub event_id: String,
    pub rule_id: String,
    pub rule_name: String,
    pub target_summary: String,
    pub requester_id: String,
    pub requester_device_id: String,
    pub requester_device_name: Option<String>,
    pub approver: ApproverView,
    pub approver_name: Option<String>,
    pub approver_valid: bool,
    pub condition: Option<String>,
    pub opens_minutes: u32,
    pub cap: Option<ExitCap>,
    pub used: Option<u32>,
    pub note: Option<String>,
    pub requested_at: i64,
    pub received: Option<i64>,
    pub expires_at: i64,
    pub status: UnlockRequestStatusView,
    pub answer: Option<UnlockAnswerSummaryView>,
    pub can_answer: bool,
}

impl From<&killjoy_node::api::UnlockRequestView> for UnlockRequestView {
    fn from(r: &killjoy_node::api::UnlockRequestView) -> Self {
        Self {
            event_id: r.event.to_string(),
            rule_id: r.rule.to_string(),
            rule_name: r.rule_name.clone(),
            target_summary: r.target_summary.clone(),
            requester_id: r.requester.to_string(),
            requester_device_id: r.requester_device.to_string(),
            requester_device_name: r.requester_device_name.clone(),
            approver: r.approver.clone().into(),
            approver_name: r.approver_name.clone(),
            approver_valid: r.approver_valid,
            condition: r.condition.clone(),
            opens_minutes: r.opens_minutes,
            cap: r.cap.map(|c| ExitCap {
                count: c.count,
                per: match c.per {
                    killjoy_node::api::WayPer::Day => CapPer::Day,
                    killjoy_node::api::WayPer::Week => CapPer::Week,
                },
            }),
            used: r.used,
            note: r.note.clone(),
            requested_at: r.requested_at.0,
            received: r.received.map(|t| t.0),
            expires_at: r.expires_at.0,
            status: r.status.into(),
            answer: r.answer.as_ref().map(UnlockAnswerSummaryView::from),
            can_answer: r.can_answer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UnlockRequestCreatedView {
    pub event_id: String,
    pub expires_at: i64,
    pub exit_state: ExitState,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UnlockAnsweredView {
    pub event_id: String,
    pub request_event_id: String,
    pub decision: UnlockDecisionView,
    pub lifted_until: Option<i64>,
}

/// The numbers behind a rule's way through, for a person to read.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ExitState {
    /// Uses so far in the cap's day or week. Absent without a cap. Earned
    /// time always has one: once a day.
    pub used: Option<u32>,
    /// An ask is waiting: when it opens the rule.
    pub opens_at: Option<i64>,
    /// Seconds earned so far in the rule's day, by whichever of the exit's
    /// apps and categories is furthest along.
    pub earned_seconds: Option<u32>,
    /// The way through has been used and waits on the relay: the rule opens
    /// only once the relay has stamped what this phone recorded, so while it
    /// can't be reached the rule stays shut. Asking again then would only
    /// start the wait over, and the node refuses it.
    #[uniffi(default = None)]
    pub waiting_for_relay: Option<RelayWait>,
    /// Earned time: a claim reached the relay today after the day it was
    /// earned for, so it opened nothing. Time earned today can still be
    /// claimed.
    #[uniffi(default = false)]
    pub arrived_late: bool,
    /// Approval way through: currently open or pending-sync request, if any.
    #[uniffi(default = None)]
    pub open_request: Option<UnlockRequestView>,
    /// Approval way through: most recent answer on this rule, if any.
    #[uniffi(default = None)]
    pub last_answer: Option<UnlockAnswerSummaryView>,
    /// Approval way through: whether the named approver still holds a valid grant.
    #[uniffi(default = None)]
    pub approver_valid: Option<bool>,
    /// Approval way through: earliest time another request can be sent after a
    /// decline or expiry.
    #[uniffi(default = None)]
    pub retry_after: Option<i64>,
}

impl From<&killjoy_node::api::WayState> for ExitState {
    fn from(state: &killjoy_node::api::WayState) -> Self {
        Self {
            used: state.used,
            opens_at: state.opens_at.map(|t| t.0),
            earned_seconds: state.earned_seconds,
            waiting_for_relay: state.waiting_for_relay.map(|wait| match wait {
                killjoy_node::api::RelayWait::Ask => RelayWait::Ask,
                killjoy_node::api::RelayWait::Use => RelayWait::Use,
            }),
            arrived_late: state.arrived_late,
            open_request: state.open_request.as_ref().map(UnlockRequestView::from),
            last_answer: state
                .last_answer
                .as_ref()
                .map(UnlockAnswerSummaryView::from),
            approver_valid: state.approver_valid,
            retry_after: state.retry_after.map(|t| t.0),
        }
    }
}

/// What a used way through waits on the relay for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RelayWait {
    /// An ask that waits first hasn't reached the relay. Its wait runs from
    /// when the relay takes it, so it hasn't started.
    Ask,
    /// The ask's wait is over, or a pass, a tag or earned time was used: the
    /// rule opens once the relay has taken that use.
    Use,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AppStats {
    pub app: String,
    pub service: Option<String>,
    pub category: Option<String>,
    pub seconds: u32,
    pub opens: u32,
    pub notifications: u32,
    /// Per-device breakdown when more than one device contributed.
    pub by_device: Vec<DeviceUsage>,
    /// For a browser: the sites that were open in it, most used first. Their
    /// time is part of `seconds`, which also has the time on pages that
    /// aren't a site, such as a new tab.
    pub sites: Vec<SiteUsage>,
}

/// Time on one site, by the address rules name it by, such as
/// `wikipedia.org`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SiteUsage {
    pub domain: String,
    pub seconds: u32,
}

/// One of the device's days, which run from 04:00 to 04:00.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DayStats {
    pub start: i64,
    pub end: i64,
    /// Total seconds across all devices in the filter (all devices by default).
    pub total_seconds: u32,
    /// Total seconds on this device alone.
    pub this_device_seconds: u32,
    pub unlocks: u32,
    pub notifications: u32,
    /// Seconds of use in each hour of the day, from `start`.
    pub hours: Vec<u32>,
    /// Most used first.
    pub apps: Vec<AppStats>,
    /// Seconds per device for this day, largest first.
    pub devices: Vec<DeviceUsage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct DayTotal {
    pub start: i64,
    pub seconds: u32,
}

/// Usage for one app (and its catalogue service across devices) on its
/// detail page, or for one site in whichever browsers it was open in.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AppUsageSummary {
    /// The app, or the site's address.
    pub app: String,
    pub service: Option<String>,
    pub category: Option<String>,
    pub today_seconds: u32,
    pub this_device_today_seconds: u32,
    pub opens: u32,
    pub notifications: u32,
    pub by_device: Vec<DeviceUsage>,
    pub week: Vec<DayTotal>,
    /// For a browser: today's sites in it, most used first.
    pub sites: Vec<SiteUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ObservationKind {
    /// `None` when nothing trackable is in front, such as the home screen.
    Foreground {
        app: Option<String>,
    },
    Locked,
    Unlocked,
}

/// Something the platform saw in the past, for [`crate::Device::import`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Observation {
    pub at: i64,
    pub kind: ObservationKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReceiptOutcome {
    /// An action was applied.
    Enforced,
    /// The person tried to use something that was blocked.
    Attempt,
    /// The device could enforce none of the rule's actions.
    Unenforced,
    /// The service or its permissions were interfered with.
    Tamper,
}

// --- Node status, account, pairing, devices and events ---------------------

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountStatusView {
    pub account_id: String,
    pub relay: String,
    pub connected: bool,
    pub last_heard: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceStatus {
    pub version: String,
    pub model_version: u32,
    pub device_id: String,
    pub device_name: String,
    pub person_id: String,
    pub zone: Option<String>,
    pub now: i64,
    /// Absent when running standalone.
    pub account: Option<AccountStatusView>,
    pub outbox: u64,
    pub rejected: u64,
    pub dropped: u64,
    pub relay_error: Option<String>,
    /// True when this device's grant has been revoked on the account.
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountCreatedView {
    pub account_id: String,
    pub person_id: String,
    pub device_id: String,
}

/// Whether an account sign-in link asks for an existing account's bundle
/// (`Join`) or creates/attaches a sign-in (`Attach`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AccountLinkPurposeView {
    /// Join an existing Killjoy account (or make one if the sign-in has none yet).
    Join,
    /// Attach a sign-in to this device's existing account, or create a brand-new
    /// account on a standalone phone using a signup ticket from the accounts service.
    Attach,
}

/// Sign-in state of this device and its account (`GET /account/status`).
///
/// Use this to render Settings -> Account:
/// - If `has_account` is false, the phone is standalone (offer Sign in, Create
///   account, or Pair from another device).
/// - If `has_account` is true and `signed_in` is true, a sign-in is attached
///   (offer Detach; explain that detaching revokes the keeper and future
///   devices will need pairing unless sign-in is attached again).
/// - If `has_account` is true and `signed_in` is false, check `can_attach`:
///   if true, offer Attach sign-in; if false, display `attach_blocked_reason`
///   plainly (it names the shallowest device to attach from when blocked by
///   grant chain depth).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountSignInStatusView {
    /// True when this device belongs to an active (non-revoked) relay account.
    pub has_account: bool,
    /// True when this person currently has an active keeper (sign-in attached).
    pub signed_in: bool,
    /// The active keeper's client id when `signed_in` is true. Keepers never
    /// appear in [`crate::Device::devices`].
    pub keeper_id: Option<String>,
    /// True when this device may attach a sign-in right now (`has_account` is
    /// true, this device may issue grants, and its grant chain depth is < 3).
    pub can_attach: bool,
    /// Plain-language explanation when `can_attach` is false. When blocked by
    /// grant chain depth, this names the shallowest valid issuing device of
    /// this person to attach from instead.
    pub attach_blocked_reason: Option<String>,
    /// Default accounts service base URL (`https://accounts.killjoy.day`).
    pub accounts_url: String,
    /// Current or most recent sign-in link started on this device
    /// (`AccountLinkStateView::None` if none has been started).
    pub link: AccountLinkStateView,
}

/// Returned by [`crate::Device::start_account_sign_in`],
/// [`crate::Device::start_account_create`], and
/// [`crate::Device::start_account_attach`].
///
/// Open `url` in a Custom Tab (or browser) and display `check_code` (`ABC-DEF`)
/// prominently so the person can confirm the browser page shows the exact same
/// code before approving. Poll [`crate::Device::account_link_state`] until it
/// transitions out of `Waiting`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountLinkStartedView {
    /// Random 16-byte link id, base32-encoded.
    pub id: String,
    /// Full URL on the accounts service (`https://accounts.killjoy.day/link/{id}`).
    pub url: String,
    /// Six-character check code formatted `ABC-DEF`, present only for
    /// other-device links (`None` when `return_to` was supplied).
    pub check_code: Option<String>,
    /// The link purpose that was started.
    pub purpose: AccountLinkPurposeView,
    /// When the link expires (milliseconds since Unix epoch, node clock).
    pub expires_at: i64,
}

/// Live status of an account sign-in link (`GET /account/link`).
///
/// Poll [`crate::Device::account_link_state`] every 1-2 seconds while `Waiting`.
/// Once `Done`, the node has already joined the account or uploaded the sealed
/// bundle and erased all temporary keeper keys from memory; refresh `status()`
/// and `account_sign_in_status()` and leave the sign-in screen.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum AccountLinkStateView {
    /// No sign-in link has been started on this device in this session.
    None,
    /// Waiting for the person to finish signing in in the browser.
    /// `check_code` is present only for other-device links.
    Waiting {
        id: String,
        url: String,
        check_code: Option<String>,
        purpose: AccountLinkPurposeView,
        expires_at: i64,
    },
    /// Completed. For `Join`, this phone has joined `account_id` as `person_id`.
    /// For `Attach`, a keeper (`keeper_id`) has been created and its sealed
    /// bundle uploaded to the accounts service (and a new account created first
    /// if the phone was standalone).
    Done {
        purpose: AccountLinkPurposeView,
        account_id: String,
        person_id: String,
        keeper_id: Option<String>,
    },
    /// The link expired, the accounts service returned an error, or verifying
    /// the bundle failed. Show `reason` plainly and let the user retry.
    Failed { reason: String },
    /// Cancelled via [`crate::Device::cancel_account_link`].
    Cancelled,
}

/// Returned by [`crate::Device::cancel_account_link`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountLinkCancelledView {
    /// The cancelled link's id.
    pub id: String,
}

/// Returned by [`crate::Device::detach_account`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountDetachedView {
    /// The keeper client id(s) that were revoked. Stream keys have already been
    /// rotated so the accounts service's stored bundle can no longer read new
    /// events or admit new devices.
    pub revoked_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingStartedView {
    pub code: String,
    pub expires_at: i64,
}

/// A waiting pairing or invitation this device stopped.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingCancelledView {
    pub code: String,
    /// Whether the relay's mailbox was closed. `false` when the relay
    /// couldn't be reached: a device there could still answer until the code
    /// expires, though this device never takes the answer up.
    pub withdrawn: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PairingStateView {
    None,
    Waiting {
        code: String,
        expires_at: i64,
    },
    Done {
        account_id: String,
        person_id: String,
    },
    Failed {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingAcceptedView {
    pub device_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceCapabilitiesView {
    pub platform: String,
    pub observe: Vec<String>,
    pub enforce: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceInfoView {
    pub id: String,
    /// `"device"`, `"app"` or `"agent"`.
    pub kind: String,
    pub name: String,
    pub person_id: String,
    pub this_device: bool,
    pub valid: bool,
    pub last_heartbeat: Option<i64>,
    pub capabilities: Option<DeviceCapabilitiesView>,
    /// What its grant allows, in plain words, from the same
    /// `GrantSummary::describe_capabilities` the dashboard uses. Excludes expiry.
    pub access: Option<String>,
    /// When its access ends, if it was given an end.
    pub expires_at: Option<i64>,
    /// This phone may remove it: only a root may remove a root.
    #[uniffi(default = true)]
    pub can_remove: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceRevokedView {
    pub device_id: String,
    pub revoked_at: i64,
}

/// A device this one is missing `rules` events from (`GET /releases`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MissingRulesView {
    pub device_id: String,
    /// The id of the block on everything that stands for what is missing,
    /// as rules list it.
    pub rule_id: String,
    /// Empty if nobody named it.
    pub name: String,
    pub revoked: bool,
    /// It asked the relay to delete events it may not have.
    pub pruned: bool,
    /// Some of its rules reached this phone sealed to a key it doesn't hold.
    pub unreadable: bool,
    /// Everything is blocked here because of it now.
    pub blocking: bool,
    /// When a release lifts the block here.
    pub released_at: Option<i64>,
    /// This phone may give up its missing rules: it is revoked already, or
    /// this phone may revoke it (only a root may revoke a root).
    #[uniffi(default = true)]
    pub can_give_up: bool,
}

/// One `core/release` of a revoked device's missing rules.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReleaseView {
    pub event_id: String,
    pub device_id: String,
    pub device_name: String,
    pub by_name: String,
    /// When it takes effect; absent while unsent.
    pub at: Option<i64>,
    pub counts_here: bool,
    pub cancelled: bool,
    pub can_cancel: bool,
    /// This phone made it.
    #[uniffi(default = false)]
    pub by_this_device: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReleasesView {
    pub missing: Vec<MissingRulesView>,
    pub releases: Vec<ReleaseView>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReleaseStartedView {
    pub event_id: String,
    /// When it takes effect, if the relay has received it.
    pub at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EventView {
    pub id: String,
    pub stream: String,
    pub stream_class: String,
    pub sender: String,
    pub seq: Option<u64>,
    pub received: Option<i64>,
    pub kind: String,
    pub time: i64,
    pub data_json: String,
    pub trusted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct EventsFilter {
    pub kind: Option<String>,
    pub stream_class: Option<String>,
    pub sender: Option<String>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub limit: Option<u32>,
    pub newest_first: bool,
}

// --- Places and live device context (Model v4) -----------------------------

/// One geographic circle or Wi-Fi network zone belonging to a named place.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum PlaceZoneInput {
    Circle { lat: f64, lon: f64, radius_m: f64 },
    Wifi { ssid: String },
}

impl From<&killjoy_model::PlaceZone> for PlaceZoneInput {
    fn from(z: &killjoy_model::PlaceZone) -> Self {
        match z {
            killjoy_model::PlaceZone::Circle { lat, lon, radius_m } => Self::Circle {
                lat: *lat,
                lon: *lon,
                radius_m: *radius_m,
            },
            killjoy_model::PlaceZone::Wifi { ssid } => Self::Wifi { ssid: ssid.clone() },
        }
    }
}

impl From<PlaceZoneInput> for killjoy_model::PlaceZone {
    fn from(z: PlaceZoneInput) -> Self {
        match z {
            PlaceZoneInput::Circle { lat, lon, radius_m } => Self::Circle { lat, lon, radius_m },
            PlaceZoneInput::Wifi { ssid } => Self::Wifi { ssid },
        }
    }
}

/// One zone belonging to a named place, with live matching and pending-removal status.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PlaceZoneView {
    pub zone: PlaceZoneInput,
    /// Whether this device currently matches this zone.
    pub matched: bool,
    /// When this zone was added (phone clock ms).
    pub added_at: Option<i64>,
    /// If a removal is waiting out a block's retirement delay, when it finishes (phone clock ms).
    pub removing_at: Option<i64>,
}

/// One named place with its active zones and live match status.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PlaceView {
    pub name: String,
    pub zones: Vec<PlaceZoneView>,
    /// Whether this device (or, if none local, any fresh fix) matches any active zone.
    pub inside: bool,
    /// How many live rules reference this place.
    pub rule_count: u32,
}

/// One current context entry on this device (`network`, `focus_mode`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ContextEntryView {
    pub key: String,
    pub value: String,
    pub observed_at: i64,
}

/// One device's latest known geographic fix.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LocationFixView {
    pub device_id: String,
    pub device_name: String,
    pub this_device: bool,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub accuracy_m: Option<f64>,
    pub observed_at: i64,
}

/// Live context and location snapshot (`GET /context`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ContextStatusView {
    pub entries: Vec<ContextEntryView>,
    pub locations: Vec<LocationFixView>,
    pub inside_places: Vec<String>,
    /// True when at least one live rule for this device uses a `Place`
    /// condition with geographic circles.
    pub needs_location: bool,
}
