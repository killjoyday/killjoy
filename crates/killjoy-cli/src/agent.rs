//! Paired agent identity: pairs directly with a Killjoy relay as a `ClientKind::Agent`
//! (with its own Ed25519/X25519 keys stored in `<dir>/agent.json`) and speaks to
//! the relay using only the streams its grant permits.
//!
//! Used by `killjoy agent pair`, `killjoy agent status`, and `killjoy mcp --agent <dir>`.
//! An approver agent paired with `--read rules` can list and answer
//! `core/unlock_request`s (writing `core/unlock_answer` to its own `ext` stream
//! and reading its own `ext` stream back across restarts) while remaining
//! cryptographically isolated from `summary`, `detail.*`, `state`, and other
//! clients' `ext.*` streams.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use data_encoding::BASE64URL_NOPAD;
use killjoy_api::{
    AnswerUnlock, GrantSummary, NewEvent, NewRule, Recorded, RuleAdded, Rules, UnlockAnswered,
    UnlockRequestStatus, UnlockRequests, UnlockRequestsQuery,
};
use killjoy_catalog::Catalog;
use killjoy_crypto::{
    ext_stream_for, new_event_id, new_rule_id, open_event, seal_event, unwrap_stream_key,
    AccountSecret, EncKeyPair, EncPublicKey, Identity, PairingSecret, SignPublicKey,
};
use killjoy_engine::{Engine, Now};
use killjoy_model::{
    AccountId, Body, ClientId, ClientKind, CoreEvent, Decoded, EventId, GrantPayload,
    PairingRequest, PersonId, Proposal, RuleKind, StreamClass, StreamId, StreamOp, TimeMs,
    UnlockAnswer, UnlockDecision, MAX_UNLOCK_NOTE_CHARS, MODEL_VERSION,
};
use killjoy_sync::{FetchEventsParams, RelayClient, RelayErrorCode, SyncError};
use killjoy_view::ingest::check_rules_stream_capability;
use killjoy_view::unlock::approver_matches;
use killjoy_view::{Labeler, MemoryHistory, Reader, Roster};
use serde::{Deserialize, Serialize};

const STATE_FILE: &str = "agent.json";
const PAIRING_POLL_INTERVAL: Duration = Duration::from_secs(2);
const PAIRING_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Default state directory for a paired agent: `$XDG_CONFIG_HOME/killjoy/agent`
/// (or `~/.config/killjoy/agent`).
pub fn default_agent_dir() -> Result<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(xdg).join("killjoy").join("agent"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(home)
            .join(".config")
            .join("killjoy")
            .join("agent"));
    }
    bail!("cannot determine default agent directory: pass --dir")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentState {
    pub relay: String,
    pub name: String,
    /// `Identity::to_bytes()` encoded as base64url without padding.
    pub identity: String,
    pub account: AccountId,
    pub person: PersonId,
    pub roots: Vec<String>,
    pub account_secret: String,
    pub ext_stream: StreamId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_v2: Option<TimeMs>,
}

/// Summary returned by `killjoy agent status` and the `status` MCP tool in agent mode.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStatus {
    pub client: ClientId,
    pub name: String,
    pub account: AccountId,
    pub person: PersonId,
    pub relay: String,
    pub now: TimeMs,
    pub model_version: u32,
    pub valid: bool,
    pub ext_stream: StreamId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<GrantSummary>,
    pub readable_streams: Vec<StreamId>,
}

/// Starts pairing as a `ClientKind::Agent`, prints the pairing code to stderr,
/// waits until an existing device admits it, saves `<dir>/agent.json` with mode
/// 0600, and returns its live status.
pub async fn pair_agent(relay: &str, name: &str, dir: &Path) -> Result<AgentStatus> {
    let name = name.trim();
    if name.is_empty() {
        bail!("agent name cannot be empty");
    }
    let identity = Arc::new(Identity::generate());
    let secret = PairingSecret::generate();
    let code = secret.code();
    let pairing_id = secret.id();

    let request = PairingRequest {
        sign_key: identity.sign_key().to_b64(),
        enc_key: identity.enc_key().to_b64(),
        name: name.to_owned(),
        kind: ClientKind::Agent,
    };
    let boxed = secret.seal_request(&request);
    let client = RelayClient::new(relay, identity.clone())
        .with_context(|| format!("invalid relay URL {relay:?}"))?;
    client
        .put_pairing_request(&pairing_id, &boxed)
        .await
        .context("submitting pairing request to relay")?;

    eprintln!("Pairing code: {}", code.as_str());
    eprintln!(
        "Client id:    {} (waiting for admission)",
        identity.client_id()
    );
    eprintln!(
        "Admit on a device, e.g.: killjoy pair accept {} --kind agent --read rules",
        code.as_str()
    );

    let deadline = tokio::time::Instant::now() + PAIRING_TIMEOUT;
    let resp = loop {
        match client.get_pairing_response(&pairing_id).await {
            Ok(resp_box) => {
                if secret.is_withdrawn_pairing(&resp_box.data) {
                    bail!("pairing was cancelled");
                }
                break secret
                    .open_response(&resp_box.data)
                    .context("decrypting pairing response")?;
            }
            Err(SyncError::Relay {
                code: RelayErrorCode::NotFound,
                ..
            }) => {
                if tokio::time::Instant::now() >= deadline {
                    bail!("pairing timed out waiting for admission");
                }
                tokio::time::sleep(PAIRING_POLL_INTERVAL).await;
            }
            Err(e) => return Err(e).context("polling relay for pairing response"),
        }
    };

    let ext_stream = resp
        .ext_stream
        .unwrap_or_else(|| ext_stream_for(&resp.account, identity.client_id()));
    let state = AgentState {
        relay: if resp.relay.is_empty() {
            relay.to_owned()
        } else {
            resp.relay
        },
        name: name.to_owned(),
        identity: BASE64URL_NOPAD.encode(identity.to_bytes().as_ref()),
        account: resp.account,
        person: resp.person,
        roots: resp.roots,
        account_secret: resp.account_secret,
        ext_stream,
        first_v2: resp.first_v2,
    };
    save_state(dir, &state)?;

    let agent = AgentClient::from_state(state)?;
    agent.status().await
}

fn save_state(dir: &Path, state: &AgentState) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let path = dir.join(STATE_FILE);
    let json = serde_json::to_vec_pretty(state)?;
    std::fs::write(&path, &json).with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("setting permissions on {}", path.display()))?;
    }
    Ok(())
}

/// Stateless client backed by a paired `<dir>/agent.json` identity talking
/// directly to the account's relay.
#[derive(Clone)]
pub struct AgentClient {
    state: AgentState,
    identity: Arc<Identity>,
    relay: RelayClient,
}

pub struct AgentSnapshot {
    pub now: TimeMs,
    pub roster: Roster,
    pub facts: killjoy_engine::Facts,
    pub history: MemoryHistory,
    pub engine: Engine,
    pub labeler: Labeler,
    pub valid: bool,
    pub my_grant: Option<GrantPayload>,
    pub grant_summary: Option<GrantSummary>,
    pub public_keys: BTreeMap<StreamId, (u32, EncPublicKey)>,
    pub readable_streams: Vec<StreamId>,
}

impl AgentClient {
    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join(STATE_FILE);
        let bytes = std::fs::read(&path).with_context(|| {
            format!(
                "cannot read paired agent state at {} (run `killjoy agent pair` first)",
                path.display()
            )
        })?;
        let state: AgentState = serde_json::from_slice(&bytes)
            .with_context(|| format!("malformed {}", path.display()))?;
        Self::from_state(state)
    }

    pub fn from_state(state: AgentState) -> Result<Self> {
        let raw = BASE64URL_NOPAD
            .decode(state.identity.as_bytes())
            .context("decoding agent identity")?;
        let identity = Arc::new(Identity::from_bytes(&raw).context("parsing agent identity")?);
        let relay = RelayClient::new(&state.relay, identity.clone())
            .with_context(|| format!("invalid relay URL {:?}", state.relay))?;
        Ok(Self {
            state,
            identity,
            relay,
        })
    }

    pub fn person(&self) -> &PersonId {
        &self.state.person
    }

    /// Refreshes grants, revocations, stream keys and readable events from the
    /// relay into an in-memory snapshot.
    pub async fn sync(&self) -> Result<AgentSnapshot> {
        let now = self
            .relay
            .get_time()
            .await
            .context("getting relay time")?
            .now;
        let grants_resp = self
            .relay
            .get_grants(&self.state.account)
            .await
            .context("fetching grants from relay")?;
        let account_secret = AccountSecret::from_b64(&self.state.account_secret)
            .context("decoding account secret")?;
        let mut roster = Roster::new(
            self.state.account.clone(),
            &self.state.roots,
            self.identity.client_id().clone(),
            account_secret,
            Some(self.state.ext_stream.clone()),
        )?;
        roster.add_grants(
            grants_resp
                .grants
                .iter()
                .map(|g| (g.grant.as_str(), g.registered_at)),
        );
        roster.add_revocations(
            grants_resp
                .revocations
                .iter()
                .map(|r| (r.revocation.as_str(), r.registered_at)),
        );

        let check_at = roster.check_time(now);
        let my_grant = roster
            .grants
            .grant_at(self.identity.client_id(), check_at)
            .cloned();
        let valid = my_grant.is_some();
        let grant_summary = my_grant
            .as_ref()
            .or_else(|| {
                roster
                    .grant_list
                    .iter()
                    .rev()
                    .find(|(g, _)| &g.client == self.identity.client_id())
                    .map(|(g, _)| g)
            })
            .map(|g| roster.grant_summary(g, now));

        let streams_resp = self
            .relay
            .list_streams(&self.state.account)
            .await
            .context("listing stream keys")?;

        let mut public_keys: BTreeMap<StreamId, (u32, EncPublicKey)> = BTreeMap::new();
        let mut private_keys: BTreeMap<(StreamId, u32), EncKeyPair> = BTreeMap::new();
        for s in &streams_resp.streams {
            let Ok(verified) = roster.grants.verify_stream_key(&s.record, check_at) else {
                continue;
            };
            let Ok(pk) = EncPublicKey::from_b64(&verified.enc_key) else {
                continue;
            };
            if public_keys
                .get(&s.stream)
                .is_none_or(|(epoch, _)| s.epoch > *epoch)
            {
                public_keys.insert(s.stream.clone(), (s.epoch, pk));
            }
            if my_grant
                .as_ref()
                .is_some_and(|g| g.allows(&s.stream, StreamOp::Read))
            {
                if let Ok(wrapped) = self
                    .relay
                    .get_wrapped_key(
                        &self.state.account,
                        &s.stream,
                        s.epoch,
                        self.identity.client_id(),
                    )
                    .await
                {
                    if let Ok(pair) =
                        unwrap_stream_key(&self.identity, &wrapped.wrapped, &s.stream, s.epoch)
                    {
                        private_keys.insert((s.stream.clone(), s.epoch), pair);
                    }
                }
            }
        }

        let mut readable_streams: Vec<StreamId> =
            private_keys.keys().map(|(s, _)| s.clone()).collect();
        readable_streams.sort();
        readable_streams.dedup();

        let rules_stream = roster.stream(StreamClass::Rules, None);
        let state_stream = roster.stream(StreamClass::State, None);

        let mut raw_decoded: Vec<Decoded> = Vec::new();
        if !readable_streams.is_empty() {
            let mut after = 0u64;
            loop {
                let page = self
                    .relay
                    .fetch_events(
                        &self.state.account,
                        &FetchEventsParams {
                            after,
                            limit: Some(500),
                            streams: readable_streams.clone(),
                        },
                    )
                    .await
                    .context("fetching events from relay")?;
                if page.events.is_empty() {
                    break;
                }
                for env in &page.events {
                    if let Some(seq) = env.seq {
                        after = after.max(seq);
                    }
                    let Some(received) = env.received else {
                        continue;
                    };
                    let Some(sender_grant) = roster.grants.grant_at(&env.sender, received) else {
                        continue;
                    };
                    if !sender_grant.allows(&env.stream, StreamOp::Append) {
                        continue;
                    }
                    let Ok(sign_key) = SignPublicKey::from_b64(&sender_grant.sign_key) else {
                        continue;
                    };
                    if killjoy_crypto::verify_event(env, &sign_key).is_err() {
                        continue;
                    }
                    let Some(priv_key) = private_keys.get(&(env.stream.clone(), env.epoch)) else {
                        continue;
                    };
                    let Ok(body) = open_event(env, priv_key) else {
                        continue;
                    };
                    if env.stream == rules_stream
                        && check_rules_stream_capability(sender_grant, &body).is_err()
                    {
                        continue;
                    }
                    raw_decoded.push(Decoded {
                        id: env.id.clone(),
                        stream: env.stream.clone(),
                        sender: env.sender.clone(),
                        seq: env.seq,
                        received: env.received,
                        body,
                    });
                }
                if !page.more {
                    break;
                }
            }
        }

        // Note any `core/directory` events (if `state` was readable) before
        // computing `Facts`, so names and ext streams are populated.
        for ev in &raw_decoded {
            if ev.stream == state_stream {
                if let Ok(Some(CoreEvent::Directory(dir))) = CoreEvent::from_body(&ev.body) {
                    roster.note_directory(&ev.sender, &dir);
                }
            }
        }
        if !self.state.name.is_empty() {
            roster
                .names
                .entry(self.identity.client_id().clone())
                .or_insert_with(|| self.state.name.clone());
        }

        let facts = roster.facts(now);
        let mut history = MemoryHistory::default();
        let mut engine = Engine::new();
        let mut labeler = Labeler::new(Catalog::builtin());
        for ev in raw_decoded {
            if ev.stream == rules_stream {
                if let Ok(Some(CoreEvent::Mapping(m))) = CoreEvent::from_body(&ev.body) {
                    if killjoy_view::ingest::shows_mapping(&facts, &ev.sender, m.op) {
                        labeler.add(ev.received.unwrap_or(ev.body.time), ev.id.clone(), m);
                    }
                }
            }
            engine.apply(&ev);
            history.put(ev, None);
        }

        Ok(AgentSnapshot {
            now,
            roster,
            facts,
            history,
            engine,
            labeler,
            valid,
            my_grant,
            grant_summary,
            public_keys,
            readable_streams,
        })
    }

    pub async fn status(&self) -> Result<AgentStatus> {
        let snap = self.sync().await?;
        Ok(AgentStatus {
            client: self.identity.client_id().clone(),
            name: self.state.name.clone(),
            account: self.state.account.clone(),
            person: self.state.person.clone(),
            relay: self.state.relay.clone(),
            now: snap.now,
            model_version: MODEL_VERSION,
            valid: snap.valid,
            ext_stream: self.state.ext_stream.clone(),
            grant: snap.grant_summary,
            readable_streams: snap.readable_streams,
        })
    }

    pub async fn list_rules(&self) -> Result<Rules> {
        let mut snap = self.sync().await?;
        let now = Now {
            time: snap.now,
            zone: "Etc/UTC".into(),
            last_heard: Some(snap.now),
        };
        let reader = Reader {
            history: &snap.history,
            roster: &snap.roster,
            facts: &snap.facts,
            labeler: &snap.labeler,
            zone: "Etc/UTC",
            name: &self.state.name,
            open: Vec::new(),
        };
        Ok(reader.rules(&mut snap.engine, &now)?)
    }

    pub async fn list_unlock_requests(&self, query: UnlockRequestsQuery) -> Result<UnlockRequests> {
        let snap = self.sync().await?;
        let now = Now {
            time: snap.now,
            zone: "Etc/UTC".into(),
            last_heard: Some(snap.now),
        };
        let reader = Reader {
            history: &snap.history,
            roster: &snap.roster,
            facts: &snap.facts,
            labeler: &snap.labeler,
            zone: "Etc/UTC",
            name: &self.state.name,
            open: Vec::new(),
        };
        Ok(reader.unlock_requests(&snap.engine, query, now)?)
    }

    pub async fn answer_unlock_request(
        &self,
        request_event: &EventId,
        answer: AnswerUnlock,
    ) -> Result<UnlockAnswered> {
        let note = answer.note.and_then(|s| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        });
        if note
            .as_deref()
            .is_some_and(|n| n.chars().count() > MAX_UNLOCK_NOTE_CHARS)
        {
            bail!("note must be at most {MAX_UNLOCK_NOTE_CHARS} characters");
        }

        let snap = self.sync().await?;
        if !snap.valid {
            bail!("this agent's grant is no longer valid");
        }
        let req = {
            let now = Now {
                time: snap.now,
                zone: "Etc/UTC".into(),
                last_heard: Some(snap.now),
            };
            let reader = Reader {
                history: &snap.history,
                roster: &snap.roster,
                facts: &snap.facts,
                labeler: &snap.labeler,
                zone: "Etc/UTC",
                name: &self.state.name,
                open: Vec::new(),
            };
            reader
                .unlock_requests(&snap.engine, UnlockRequestsQuery::default(), now)?
                .requests
                .into_iter()
                .find(|r| &r.event == request_event)
                .ok_or_else(|| anyhow!("no unlock request {request_event}"))?
        };

        if !approver_matches(&snap.facts, &req.approver, self.identity.client_id()) {
            bail!("this agent is not the approver for rule {}", req.rule);
        }
        match req.status {
            UnlockRequestStatus::Open => {}
            UnlockRequestStatus::PendingSync => bail!("request has not reached the relay yet"),
            UnlockRequestStatus::Granted | UnlockRequestStatus::Declined => {
                bail!("unlock request has already been answered")
            }
            UnlockRequestStatus::Expired => bail!("unlock request has expired"),
        }
        if answer.decision == UnlockDecision::Grant {
            if let (Some(cap), Some(used)) = (req.cap, req.used) {
                if used >= cap.count {
                    bail!(
                        "rule {} has no unlocks left in its current window",
                        req.rule
                    );
                }
            }
        }

        let body = CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: req.rule,
            request: Some(request_event.clone()),
            decision: answer.decision,
            note,
        })
        .to_body(snap.now);
        let (event_id, received) = self
            .append_to_stream(&snap, &self.state.ext_stream, &body)
            .await?;
        let lifted_until = (answer.decision == UnlockDecision::Grant)
            .then(|| received.plus(i64::from(req.opens_minutes) * TimeMs::MINUTE + 1));

        Ok(UnlockAnswered {
            event: event_id,
            request: request_event.clone(),
            decision: answer.decision,
            lifted_until,
        })
    }

    pub async fn add_event(&self, event: NewEvent) -> Result<Recorded> {
        event.check().map_err(|e| anyhow!(e.message))?;
        let snap = self.sync().await?;
        if !snap.valid {
            bail!("this agent's grant is no longer valid");
        }
        let body = Body {
            kind: event.kind,
            time: event.time.unwrap_or(snap.now),
            data: event.data,
        };
        let (id, _) = self
            .append_to_stream(&snap, &self.state.ext_stream, &body)
            .await?;
        Ok(Recorded { event: id })
    }

    pub async fn propose(&self, proposal: Proposal) -> Result<Recorded> {
        let data = serde_json::to_value(&proposal)?;
        self.add_event(NewEvent {
            kind: "core/proposal".into(),
            time: None,
            data,
        })
        .await
    }

    pub async fn add_block(&self, rule: NewRule) -> Result<RuleAdded> {
        let snap = self.sync().await?;
        let Some(grant) = &snap.my_grant else {
            bail!("this agent's grant is no longer valid");
        };
        let parsed = rule
            .into_rule(new_rule_id(), &self.state.person)
            .map_err(|e| anyhow!(e.message))?;
        if parsed.kind != RuleKind::Block {
            bail!("agents can't add allows; use propose so a person can confirm it");
        }
        let Some(caps) = &grant.rules else {
            bail!("this agent's grant does not allow adding rules");
        };
        let Some(add_cap) = &caps.add_block else {
            bail!("this agent's grant does not allow adding blocks");
        };
        if let Some(max) = add_cap.max_retire_ms {
            if parsed.retire.delay_ms > max
                || parsed.retire.not_before.is_some()
                || parsed.retire.approver.is_some()
            {
                bail!(
                    "block exceeds this agent's retirement delay cap ({} ms)",
                    max
                );
            }
        }
        let rules_stream = snap.roster.stream(StreamClass::Rules, None);
        if !grant.allows(&rules_stream, StreamOp::Append) {
            bail!("this agent's grant does not allow writing to the rules stream");
        }
        let body = CoreEvent::Rule(parsed.clone()).to_body(snap.now);
        let (id, _) = self.append_to_stream(&snap, &rules_stream, &body).await?;
        Ok(RuleAdded {
            rule: parsed,
            event: id,
        })
    }

    async fn append_to_stream(
        &self,
        snap: &AgentSnapshot,
        stream: &StreamId,
        body: &Body,
    ) -> Result<(EventId, TimeMs)> {
        let (epoch, pub_key) = snap
            .public_keys
            .get(stream)
            .ok_or_else(|| anyhow!("no stream public key for {stream}"))?;
        let id = new_event_id(snap.now);
        let env = seal_event(
            &self.identity,
            stream,
            *epoch,
            pub_key,
            id.clone(),
            None,
            body,
        )?;
        let resp = self
            .relay
            .append_events(&self.state.account, &[env])
            .await
            .context("appending event to relay")?;
        if let Some(rej) = resp.rejected.first() {
            bail!("relay rejected event {}: {:?}", rej.id, rej.code);
        }
        let accepted = resp
            .accepted
            .first()
            .ok_or_else(|| anyhow!("relay returned empty append response"))?;
        Ok((accepted.id.clone(), accepted.received))
    }
}
