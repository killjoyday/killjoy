//! The node as a [`Backend`] of the local API: each endpoint is the node
//! method of the same name, with its error turned into an [`ApiError`].

use futures_util::stream::{self, StreamExt};
use killjoy_api::*;
use killjoy_model::{Attestation, ClientId, EventId, Mapping, Place, RuleId};
use tokio::sync::broadcast::error::RecvError;

use crate::Node;

#[async_trait::async_trait]
impl Backend for Node {
    async fn status(&self) -> Result<Status, ApiError> {
        Ok(Node::status(self).await?)
    }

    async fn create_account(&self, request: CreateAccount) -> Result<AccountCreated, ApiError> {
        Ok(Node::create_account(self, request).await?)
    }

    async fn account_sign_in_status(&self) -> Result<AccountSignInStatus, ApiError> {
        Ok(Node::account_sign_in_status(self).await?)
    }

    async fn account_link(&self) -> Result<AccountLinkState, ApiError> {
        Ok(self.account_link_state().await?)
    }

    async fn start_account_link(
        &self,
        request: StartAccountLink,
    ) -> Result<AccountLinkStarted, ApiError> {
        Ok(Node::start_account_link(self, request).await?)
    }

    async fn complete_account_link(&self, request: CompleteAccountLink) -> Result<(), ApiError> {
        Ok(Node::complete_account_link(self, request).await?)
    }

    async fn cancel_account_link(&self) -> Result<AccountLinkCancelled, ApiError> {
        Ok(Node::cancel_account_link(self).await?)
    }

    async fn detach_account(&self) -> Result<AccountDetached, ApiError> {
        Ok(Node::detach_account(self).await?)
    }

    async fn start_pairing(&self, request: StartPairing) -> Result<PairingStarted, ApiError> {
        Ok(Node::start_pairing(self, request).await?)
    }

    async fn join_as_person(&self, request: JoinAsPerson) -> Result<PairingStarted, ApiError> {
        Ok(Node::join_as_person(self, request).await?)
    }

    async fn invite_person(&self) -> Result<PairingStarted, ApiError> {
        Ok(Node::invite_person(self).await?)
    }

    async fn admit_person(&self, request: AdmitPerson) -> Result<PairingAccepted, ApiError> {
        Ok(Node::admit_person(self, request).await?)
    }

    async fn pairing(&self) -> Result<PairingState, ApiError> {
        Ok(self.pairing_state().await?)
    }

    async fn cancel_pairing(&self) -> Result<PairingCancelled, ApiError> {
        Ok(Node::cancel_pairing(self).await?)
    }

    async fn set_time_relay(&self, request: SetTimeRelay) -> Result<ClockStatus, ApiError> {
        Ok(Node::set_time_relay(self, request.relay).await?)
    }

    async fn accept_pairing(&self, request: AcceptPairing) -> Result<PairingAccepted, ApiError> {
        Ok(Node::accept_pairing(self, request).await?)
    }

    async fn devices(&self) -> Result<Devices, ApiError> {
        Ok(Node::devices(self).await?)
    }

    async fn revoke_device(&self, device: ClientId) -> Result<DeviceRevoked, ApiError> {
        Ok(Node::revoke_device(self, device, None).await?)
    }

    async fn usage_summary(&self, query: UsageSummaryQuery) -> Result<UsageSummary, ApiError> {
        Ok(Node::usage_summary(self, query).await?)
    }

    async fn usage_detail(&self, query: UsageDetailQuery) -> Result<UsageDetail, ApiError> {
        Ok(Node::usage_detail(self, query).await?)
    }

    async fn events(&self, query: EventsQuery) -> Result<Events, ApiError> {
        Ok(self.query_events(query).await?)
    }

    async fn add_event(&self, event: NewEvent) -> Result<Recorded, ApiError> {
        Ok(Node::add_event(self, event).await?)
    }

    /// Every message from now on. A watcher that falls more than the
    /// channel's capacity behind skips what it missed rather than ending.
    async fn watch(&self) -> Result<WatchStream, ApiError> {
        let receiver = Node::watch(self);
        Ok(stream::unfold(receiver, |mut receiver| async move {
            loop {
                match receiver.recv().await {
                    Ok(message) => return Some((message, receiver)),
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return None,
                }
            }
        })
        .boxed())
    }

    async fn rules(&self) -> Result<Rules, ApiError> {
        Ok(Node::rules(self).await?)
    }

    async fn add_rule(&self, rule: NewRule) -> Result<RuleAdded, ApiError> {
        Ok(Node::add_rule(self, rule).await?)
    }

    async fn add_from_template(&self, template: Template) -> Result<RuleAdded, ApiError> {
        Ok(self.add_rule_from_template(template).await?)
    }

    async fn accept_rule(&self, rule: RuleId) -> Result<RuleAccepted, ApiError> {
        Ok(Node::accept_rule(self, rule).await?)
    }

    async fn use_way(&self, rule: RuleId, use_: WayUse) -> Result<WayUsed, ApiError> {
        Ok(Node::use_way(self, rule, use_).await?)
    }

    async fn request_unlock(
        &self,
        rule: RuleId,
        request: RequestUnlock,
    ) -> Result<UnlockRequestCreated, ApiError> {
        Ok(Node::request_unlock(self, rule, request).await?)
    }

    async fn unlock_requests(
        &self,
        query: UnlockRequestsQuery,
    ) -> Result<UnlockRequests, ApiError> {
        Ok(Node::unlock_requests(self, query).await?)
    }

    async fn answer_unlock_request(
        &self,
        event: EventId,
        answer: AnswerUnlock,
    ) -> Result<UnlockAnswered, ApiError> {
        Ok(Node::answer_unlock_request(self, event, answer).await?)
    }

    async fn retire_rule(&self, rule: RuleId) -> Result<RetireStarted, ApiError> {
        Ok(Node::retire_rule(self, rule).await?)
    }

    async fn explain_rule(&self, rule: RuleId) -> Result<RuleExplanation, ApiError> {
        Ok(Node::explain_rule(self, rule).await?)
    }

    async fn releases(&self) -> Result<Releases, ApiError> {
        Ok(Node::releases(self).await?)
    }

    async fn release_device(&self, device: ClientId) -> Result<ReleaseStarted, ApiError> {
        Ok(Node::release_device(self, device).await?)
    }

    async fn cancel_release(&self, event: EventId) -> Result<Recorded, ApiError> {
        Ok(Node::cancel_release(self, event).await?)
    }

    async fn cancel_retirement(&self, event: EventId) -> Result<Recorded, ApiError> {
        Ok(Node::cancel_retirement(self, event).await?)
    }

    async fn change_mapping(&self, mapping: Mapping) -> Result<Recorded, ApiError> {
        Ok(Node::change_mapping(self, mapping).await?)
    }

    async fn places(&self) -> Result<Places, ApiError> {
        Ok(Node::places(self).await?)
    }

    async fn change_place(&self, place: Place) -> Result<Recorded, ApiError> {
        Ok(Node::change_place(self, place).await?)
    }

    async fn context(&self) -> Result<ContextResponse, ApiError> {
        Ok(Node::context(self).await?)
    }

    async fn decide(&self, query: DecideQuery) -> Result<Decision, ApiError> {
        Ok(Node::decide(self, query).await?)
    }

    async fn attest(&self, attestation: Attestation) -> Result<Recorded, ApiError> {
        Ok(self.add_attestation(attestation).await?)
    }

    async fn browser_observation(
        &self,
        observation: BrowserObservation,
    ) -> Result<BrowserDecision, ApiError> {
        Ok(Node::browser_observation(self, observation).await?)
    }

    async fn browser_decide(
        &self,
        observation: BrowserObservation,
    ) -> Result<BrowserDecision, ApiError> {
        Ok(Node::browser_decide(self, &observation).await?)
    }

    async fn browser_heartbeat(
        &self,
        heartbeat: BrowserHeartbeat,
    ) -> Result<BrowserHeartbeatAck, ApiError> {
        Ok(Node::browser_heartbeat(self, heartbeat).await?)
    }

    async fn inspect_pairing(&self, request: InspectPairing) -> Result<PairingPreview, ApiError> {
        Ok(Node::inspect_pairing(self, request).await?)
    }

    async fn proposals(&self) -> Result<Proposals, ApiError> {
        Ok(Node::proposals(self).await?)
    }

    async fn accept_proposal(&self, event: EventId) -> Result<ProposalAccepted, ApiError> {
        Ok(Node::accept_proposal(self, event).await?)
    }

    async fn decline_proposal(
        &self,
        event: EventId,
        request: DeclineProposal,
    ) -> Result<Recorded, ApiError> {
        Ok(Node::decline_proposal(self, event, request).await?)
    }
}
