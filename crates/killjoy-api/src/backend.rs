use futures_util::stream::BoxStream;
use killjoy_model::{Attestation, ClientId, EventId, Mapping, Place, RuleId};

use crate::{
    AcceptPairing, AccountCreated, AccountDetached, AccountLinkCancelled, AccountLinkStarted,
    AccountLinkState, AccountSignInStatus, AdmitPerson, AnswerUnlock, ApiError, BrowserDecision,
    BrowserHeartbeat, BrowserHeartbeatAck, BrowserObservation, ClockStatus, CompleteAccountLink,
    ContextResponse, CreateAccount, DecideQuery, Decision, DeclineProposal, DeviceRevoked, Devices,
    Events, EventsQuery, InspectPairing, JoinAsPerson, NewEvent, NewRule, PairingAccepted,
    PairingCancelled, PairingPreview, PairingStarted, PairingState, Places, ProposalAccepted,
    Proposals, Recorded, ReleaseStarted, Releases, RequestUnlock, RetireStarted, RuleAccepted,
    RuleAdded, RuleExplanation, Rules, SetTimeRelay, StartAccountLink, StartPairing, Status,
    Template, UnlockAnswered, UnlockRequestCreated, UnlockRequests, UnlockRequestsQuery,
    UsageDetail, UsageDetailQuery, UsageSummary, UsageSummaryQuery, WatchMessage, WayUse, WayUsed,
};

/// Every message the node produces, from the moment of subscribing. Ends
/// when the node shuts down.
pub type WatchStream = BoxStream<'static, WatchMessage>;

/// What serves the local API: one method per endpoint. The node implements
/// it; the server only translates HTTP to these calls.
///
/// The server checks request shapes before calling (`NewEvent::check`,
/// `DecideQuery::check`), so implementations can rely on them. Everything
/// else, including filling in a new rule's defaults with
/// [`NewRule::into_rule`] and [`Template::into_rule`], is the backend's job.
#[async_trait::async_trait]
pub trait Backend: Send + Sync + 'static {
    /// `GET /status`.
    async fn status(&self) -> Result<Status, ApiError>;
    /// `POST /account`.
    async fn create_account(&self, request: CreateAccount) -> Result<AccountCreated, ApiError>;
    /// `GET /account/status`: whether this person has a sign-in attached,
    /// whether this device can attach one, and any link in flight.
    async fn account_sign_in_status(&self) -> Result<AccountSignInStatus, ApiError> {
        Err(ApiError::unavailable("account sign-in not implemented"))
    }
    /// `GET /account/link`: state of the account link started on this device.
    async fn account_link(&self) -> Result<AccountLinkState, ApiError> {
        Err(ApiError::unavailable("account sign-in not implemented"))
    }
    /// `POST /account/link/start`: start a `join` or `attach` link against
    /// the accounts service.
    async fn start_account_link(
        &self,
        _request: StartAccountLink,
    ) -> Result<AccountLinkStarted, ApiError> {
        Err(ApiError::unavailable("account sign-in not implemented"))
    }
    /// `POST /account/link/complete`: deliver the one-time return code for a
    /// waiting same-device link.
    async fn complete_account_link(&self, _request: CompleteAccountLink) -> Result<(), ApiError> {
        Err(ApiError::unavailable("account sign-in not implemented"))
    }
    /// `POST /account/link/cancel`: cancel a waiting account link.
    async fn cancel_account_link(&self) -> Result<AccountLinkCancelled, ApiError> {
        Err(ApiError::unavailable("account sign-in not implemented"))
    }
    /// `POST /account/detach`: revoke the active keeper for this person.
    async fn detach_account(&self) -> Result<AccountDetached, ApiError> {
        Err(ApiError::unavailable("account sign-in not implemented"))
    }
    /// `POST /pairing/start`.
    async fn start_pairing(&self, request: StartPairing) -> Result<PairingStarted, ApiError>;
    /// `GET /pairing`. `not_found` if this device never started one.
    async fn pairing(&self) -> Result<PairingState, ApiError>;
    /// `POST /pairing/accept`.
    async fn accept_pairing(&self, request: AcceptPairing) -> Result<PairingAccepted, ApiError>;
    /// `GET /devices`.
    async fn devices(&self) -> Result<Devices, ApiError>;
    /// `POST /devices/{id}/revoke`: revoke another client of the account now.
    async fn revoke_device(&self, device: ClientId) -> Result<DeviceRevoked, ApiError>;
    /// `GET /usage/summary`.
    /// `GET /releases`.
    async fn releases(&self) -> Result<Releases, ApiError> {
        Err(ApiError::unavailable("releases not implemented"))
    }

    /// `POST /devices/{id}/release`.
    async fn release_device(&self, _device: ClientId) -> Result<ReleaseStarted, ApiError> {
        Err(ApiError::unavailable("releases not implemented"))
    }

    /// `POST /releases/{event}/cancel`.
    async fn cancel_release(&self, _event: EventId) -> Result<Recorded, ApiError> {
        Err(ApiError::unavailable("releases not implemented"))
    }

    async fn usage_summary(&self, query: UsageSummaryQuery) -> Result<UsageSummary, ApiError>;
    /// `GET /usage/detail`.
    async fn usage_detail(&self, query: UsageDetailQuery) -> Result<UsageDetail, ApiError>;
    /// `GET /events`.
    async fn events(&self, query: EventsQuery) -> Result<Events, ApiError>;
    /// `POST /events`. The event goes to this client's `ext` stream.
    async fn add_event(&self, event: NewEvent) -> Result<Recorded, ApiError>;
    /// `GET /watch`. Every message; the server applies the type filter.
    async fn watch(&self) -> Result<WatchStream, ApiError>;
    /// `GET /rules`.
    async fn rules(&self) -> Result<Rules, ApiError>;
    /// `POST /rules`.
    async fn add_rule(&self, rule: NewRule) -> Result<RuleAdded, ApiError>;
    /// `POST /rules/from-template`.
    async fn add_from_template(&self, template: Template) -> Result<RuleAdded, ApiError>;
    /// `POST /rules/{id}/accept`: accepts a rule about this device's person
    /// whose owner is someone else.
    async fn accept_rule(&self, rule: RuleId) -> Result<RuleAccepted, ApiError>;
    /// `POST /rules/{id}/way`: uses the rule's way through, after checking
    /// it as the rule would count it.
    async fn use_way(&self, _rule: RuleId, _use: WayUse) -> Result<WayUsed, ApiError> {
        Err(ApiError::unavailable("ways through not implemented"))
    }
    /// `POST /rules/{id}/unlock-requests`: asks the rule's approver for a
    /// temporary unlock.
    async fn request_unlock(
        &self,
        _rule: RuleId,
        _request: RequestUnlock,
    ) -> Result<UnlockRequestCreated, ApiError> {
        Err(ApiError::unavailable("unlock grants not implemented"))
    }
    /// `GET /unlock-requests`: lists unlock requests visible to this device.
    async fn unlock_requests(
        &self,
        _query: UnlockRequestsQuery,
    ) -> Result<UnlockRequests, ApiError> {
        Err(ApiError::unavailable("unlock grants not implemented"))
    }
    /// `POST /unlock-requests/{event}/answer`: grants or declines an open
    /// unlock request.
    async fn answer_unlock_request(
        &self,
        _event: EventId,
        _answer: AnswerUnlock,
    ) -> Result<UnlockAnswered, ApiError> {
        Err(ApiError::unavailable("unlock grants not implemented"))
    }
    /// `POST /rules/{id}/retire`.
    async fn retire_rule(&self, rule: RuleId) -> Result<RetireStarted, ApiError>;
    /// `POST /retirements/{event}/cancel`. `event` is the `core/retire` event.
    async fn cancel_retirement(&self, event: EventId) -> Result<Recorded, ApiError>;
    /// `POST /mappings`.
    async fn change_mapping(&self, mapping: Mapping) -> Result<Recorded, ApiError>;
    /// `GET /places`.
    async fn places(&self) -> Result<Places, ApiError> {
        Err(ApiError::unavailable("places not implemented"))
    }
    /// `POST /places`.
    async fn change_place(&self, _place: Place) -> Result<Recorded, ApiError> {
        Err(ApiError::unavailable("places not implemented"))
    }
    /// `GET /context`.
    async fn context(&self) -> Result<ContextResponse, ApiError> {
        Err(ApiError::unavailable("context not implemented"))
    }
    /// `GET /decide`.
    async fn decide(&self, query: DecideQuery) -> Result<Decision, ApiError>;
    /// `POST /attestations`. Recorded in this device's `state` stream. The
    /// kinds a way through counts (`Attestation::WAYS_THROUGH`) are refused.
    async fn attest(&self, attestation: Attestation) -> Result<Recorded, ApiError>;
    /// `POST /browser/observation`.
    async fn browser_observation(
        &self,
        _observation: BrowserObservation,
    ) -> Result<BrowserDecision, ApiError> {
        Err(ApiError::unavailable("browser endpoint not implemented"))
    }
    /// `POST /browser/decide`.
    async fn browser_decide(
        &self,
        _observation: BrowserObservation,
    ) -> Result<BrowserDecision, ApiError> {
        Err(ApiError::unavailable("browser endpoint not implemented"))
    }
    /// `POST /browser/heartbeat`.
    async fn browser_heartbeat(
        &self,
        _heartbeat: BrowserHeartbeat,
    ) -> Result<BrowserHeartbeatAck, ApiError> {
        Err(ApiError::unavailable("browser endpoint not implemented"))
    }
    /// `GET /rules/{id}/explain`.
    async fn explain_rule(&self, _rule: RuleId) -> Result<RuleExplanation, ApiError> {
        Err(ApiError::unavailable("explain endpoint not implemented"))
    }
    /// `POST /persons/invite`: on a root, invites a new person.
    async fn invite_person(&self) -> Result<PairingStarted, ApiError> {
        Err(ApiError::unavailable("inviting a person not implemented"))
    }
    /// `POST /persons/admit`: on the root that invited them, admits the new
    /// person's first device.
    async fn admit_person(&self, _request: AdmitPerson) -> Result<PairingAccepted, ApiError> {
        Err(ApiError::unavailable("admitting a person not implemented"))
    }
    /// `POST /pairing/cancel`: stops the pairing or invitation this device
    /// is waiting on. `not_found` if none is waiting.
    async fn cancel_pairing(&self) -> Result<PairingCancelled, ApiError> {
        Err(ApiError::unavailable(
            "cancelling a pairing not implemented",
        ))
    }
    /// `POST /clock/relay`: turns keeping time with a relay on or off for a
    /// device with no account.
    async fn set_time_relay(&self, _request: SetTimeRelay) -> Result<ClockStatus, ApiError> {
        Err(ApiError::unavailable(
            "keeping time with a relay not implemented",
        ))
    }
    /// `POST /pairing/join`: joins as a new person with an invitation code.
    async fn join_as_person(&self, _request: JoinAsPerson) -> Result<PairingStarted, ApiError> {
        Err(ApiError::unavailable("joining as a person not implemented"))
    }
    /// `POST /pairing/inspect`.
    async fn inspect_pairing(&self, _request: InspectPairing) -> Result<PairingPreview, ApiError> {
        Err(ApiError::unavailable("inspect pairing not implemented"))
    }
    /// `GET /proposals`.
    async fn proposals(&self) -> Result<Proposals, ApiError> {
        Err(ApiError::unavailable("proposals endpoint not implemented"))
    }
    /// `POST /proposals/{event}/accept`.
    async fn accept_proposal(&self, _event: EventId) -> Result<ProposalAccepted, ApiError> {
        Err(ApiError::unavailable("proposals endpoint not implemented"))
    }
    /// `POST /proposals/{event}/decline`.
    async fn decline_proposal(
        &self,
        _event: EventId,
        _request: DeclineProposal,
    ) -> Result<Recorded, ApiError> {
        Err(ApiError::unavailable("proposals endpoint not implemented"))
    }
}
