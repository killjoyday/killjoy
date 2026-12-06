//! The web app's account in the browser.
//!
//! The web app is a client of the account like any app or agent: it holds its
//! own key and a grant a device issued. The TypeScript SDK fetches, verifies
//! and decrypts the events the grant lets it read; they come here, are held
//! in memory and fed to the engine, and the dashboard's views are computed by
//! `mast-view`, the same code a device node serves its local API from. So the
//! page shows what a device would, from what the grant lets it see.
//!
//! Everything crosses the boundary as JSON text, in the local API's shapes
//! (`docs/local-api.md`).

use std::collections::BTreeSet;

use mast_api::{
    DecideQuery, Decision, EventsQuery, NewRule, Template, UsageDetailQuery, UsageSummaryQuery,
};
use mast_crypto::{new_rule_id, AccountSecret};
use mast_engine::{Activity, Engine, Facts, Now};
use mast_model::{
    AccountId, Body, ClientId, ClientKind, CoreEvent, Decoded, EventId, PersonId, RuleId,
    StreamClass, StreamId, TimeMs, RULES_LOG_TYPES,
};
use mast_view::ingest::{self, RefusedRule};
use mast_view::{Labeler, MemoryHistory, Reader, Roster, ViewError};
use serde::{Deserialize, Serialize};

/// What the web app knows about itself and its account, from the pairing
/// answer the SDK stored.
#[derive(Debug, Deserialize)]
struct Setup {
    account: AccountId,
    /// The web app's own client id.
    me: ClientId,
    person: PersonId,
    /// base64url Ed25519 root keys.
    roots: Vec<String>,
    /// base64url account secret. It derives stream ids and encrypts nothing.
    secret: String,
    #[serde(default)]
    own_ext: Option<StreamId>,
    name: String,
    /// The zone days and weeks are reckoned in: the browser's.
    zone: String,
}

/// The relay's list of grants and revocations, as `GET /accounts/{a}/grants`
/// returns it.
#[derive(Debug, Deserialize)]
struct Listed {
    grants: Vec<ListedGrant>,
    revocations: Vec<ListedRevocation>,
}

#[derive(Debug, Deserialize)]
struct ListedGrant {
    grant: String,
    registered_at: TimeMs,
}

#[derive(Debug, Deserialize)]
struct ListedRevocation {
    revocation: String,
    registered_at: TimeMs,
}

/// An event the SDK verified and decrypted.
#[derive(Debug, Deserialize)]
struct Verified {
    id: EventId,
    stream: StreamId,
    sender: ClientId,
    seq: u64,
    received: TimeMs,
    #[serde(default)]
    slot: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    time: TimeMs,
    data: serde_json::Value,
}

/// What became of a batch of events.
#[derive(Debug, Default, Serialize)]
struct Ingested {
    /// Events kept.
    stored: u32,
    /// Events dropped, with why: a `rules` event beyond its sender's grant,
    /// or one in a stream this client can't place.
    dropped: Vec<Dropped>,
    /// Whether the rules or what is in force may have changed.
    rules_changed: bool,
}

#[derive(Debug, Serialize)]
struct Dropped {
    id: EventId,
    reason: String,
}

/// The time an answer is for: the relay's clock as the SDK estimates it, and
/// when the web app last heard from the relay.
#[derive(Debug, Deserialize)]
struct At {
    now: TimeMs,
    #[serde(default)]
    last_heard: Option<TimeMs>,
}

fn js(error: impl std::fmt::Display) -> Fail {
    Fail(error.to_string())
}

fn bad(error: ViewError) -> Fail {
    match error {
        ViewError::BadRequest(message) => Fail(format!("bad_request: {message}")),
        other => js(other),
    }
}

fn json<T: Serialize>(value: &T) -> Result<String, Fail> {
    serde_json::to_string(value).map_err(js)
}

fn parse<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, Fail> {
    serde_json::from_str(text).map_err(|e| Fail(format!("bad_request: {e}")))
}

/// Why a call failed. Requests the local API would refuse as malformed start
/// with `bad_request: `.
#[derive(Debug)]
pub struct Fail(pub String);

/// The account as the web app holds it. [`Account`] is its face to
/// JavaScript.
pub struct Core {
    person: PersonId,
    name: String,
    zone: String,
    roster: Roster,
    facts: Facts,
    history: MemoryHistory,
    engine: Engine,
    labeler: Labeler,
    refused: Vec<RefusedRule>,
    /// The highest `seq` held, to resume reading after.
    cursor: u64,
}

impl Core {
    /// Opens the account from the SDK's stored pairing answer (JSON; see
    /// `Setup`). It holds no events until `ingest` is called.
    pub fn new(setup: &str) -> Result<Core, Fail> {
        let setup: Setup = parse(setup)?;
        let secret = AccountSecret::from_b64(&setup.secret).map_err(js)?;
        let roster = Roster::new(
            setup.account,
            &setup.roots,
            setup.me.clone(),
            secret,
            setup.own_ext,
        )
        .map_err(js)?;
        Ok(Core {
            person: setup.person,
            name: setup.name,
            zone: setup.zone,
            facts: Facts::new(setup.me),
            roster,
            history: MemoryHistory::new(),
            engine: Engine::new(),
            labeler: Labeler::new(mast_catalog::Catalog::builtin()),
            refused: Vec::new(),
            cursor: 0,
        })
    }

    /// The highest `seq` held: read on from here.
    pub fn cursor(&self) -> f64 {
        self.cursor as f64
    }

    /// How many events are held.
    pub fn len(&self) -> u32 {
        u32::try_from(self.history.len()).unwrap_or(u32::MAX)
    }

    pub fn is_empty(&self) -> bool {
        self.history.is_empty()
    }

    pub fn set_zone(&mut self, zone: &str) {
        self.zone = zone.to_owned();
    }

    /// Takes the relay's grants and revocations (JSON, as the relay lists
    /// them). Returns whether anything changed.
    pub fn set_grants(&mut self, listed: &str, now: f64) -> Result<bool, Fail> {
        let listed: Listed = parse(listed)?;
        let added = self.roster.add_grants(
            listed
                .grants
                .iter()
                .map(|g| (g.grant.as_str(), g.registered_at)),
        );
        let revoked = self.roster.add_revocations(
            listed
                .revocations
                .iter()
                .map(|r| (r.revocation.as_str(), r.registered_at)),
        );
        let changed = added || !revoked.is_empty();
        if changed {
            self.refresh_facts(TimeMs(now as i64));
        }
        if !revoked.is_empty() {
            self.purge(&revoked);
        }
        Ok(changed)
    }

    /// Takes a batch of verified, decrypted events from the SDK (a JSON
    /// array), in the order the relay numbered them, and does with each what
    /// a device does after decrypting it: checks a `rules` event against its
    /// sender's grant, keeps it (a newer event in the same slot replaces an
    /// older one), applies it to the engine, and notes mappings and stream
    /// directories. Returns what became of them (see `Ingested`).
    pub fn ingest(&mut self, events: &str) -> Result<String, Fail> {
        let events: Vec<Verified> = parse(events)?;
        let mut out = Ingested::default();
        let mut logged: BTreeSet<ClientId> = BTreeSet::new();
        for event in events {
            self.cursor = self.cursor.max(event.seq);
            let id = event.id.clone();
            match self.accept(event, &mut logged) {
                Ok(changed) => {
                    out.stored += 1;
                    out.rules_changed |= changed;
                }
                Err(reason) => out.dropped.push(Dropped { id, reason }),
            }
        }
        if !logged.is_empty() {
            out.rules_changed |= self.refresh_rules_missing(Some(&logged));
        }
        json(&out)
    }

    /// `GET /rules`, for the moment in `at` (JSON `{ now, last_heard }`).
    pub fn rules(&mut self, at: &str) -> Result<String, Fail> {
        let now = self.now(at)?;
        let reader = Reader {
            history: &self.history,
            roster: &self.roster,
            facts: &self.facts,
            labeler: &self.labeler,
            zone: &self.zone,
            name: &self.name,
            open: Vec::new(),
        };
        json(&reader.rules(&mut self.engine, &now).map_err(bad)?)
    }

    /// `GET /rules/{id}/explain`, for the moment in `at`. The browser
    /// records no usage, so a rule's own count here is zero and what it
    /// counts comes from devices' contributions.
    pub fn explain_rule(&self, rule: &str, at: &str) -> Result<String, Fail> {
        let rule: RuleId = serde_json::from_value(serde_json::Value::String(rule.to_owned()))
            .map_err(|e| Fail(format!("bad_request: {e}")))?;
        let now = self.now(at)?;
        match self
            .reader()
            .explain_rule(&self.engine, &now, rule.clone())
            .map_err(bad)?
        {
            Some(explanation) => json(&explanation),
            None => Err(Fail(format!("not_found: no rule {rule}"))),
        }
    }

    /// `GET /usage/summary`.
    pub fn usage_summary(&self, query: &str, now: f64) -> Result<String, Fail> {
        let query: UsageSummaryQuery = parse(query)?;
        json(
            &self
                .reader()
                .usage_summary(query, TimeMs(now as i64))
                .map_err(bad)?,
        )
    }

    /// `GET /usage/detail`.
    pub fn usage_detail(&self, query: &str) -> Result<String, Fail> {
        let query: UsageDetailQuery = parse(query)?;
        json(&self.reader().usage_detail(query).map_err(bad)?)
    }

    /// `GET /events`.
    pub fn events(&self, query: &str) -> Result<String, Fail> {
        let query: EventsQuery = parse(query)?;
        json(&self.reader().events(query).map_err(bad)?)
    }

    /// `GET /proposals`: those no device has answered. Only a device
    /// answers them.
    pub fn proposals(&self, now: f64) -> Result<String, Fail> {
        let now = Now {
            time: TimeMs(now as i64),
            zone: self.zone.clone(),
            last_heard: None,
        };
        json(&self.reader().proposals(&self.engine, &now).map_err(bad)?)
    }

    /// `GET /devices`.
    pub fn devices(&self, now: f64) -> Result<String, Fail> {
        json(&self.reader().devices(TimeMs(now as i64)).map_err(bad)?)
    }

    /// `GET /decide`: what the account's rules say about an activity, judged
    /// as on a device of this person that has no usage of its own.
    pub fn decide(&self, query: &str, at: &str) -> Result<String, Fail> {
        let query: DecideQuery = parse(query)?;
        query
            .check()
            .map_err(|e| Fail(format!("bad_request: {}", e.message)))?;
        let now = self.now(at)?;
        // The catalogue's labels only, as on every activity the engine
        // decides about; it applies the account's mappings itself.
        let labels = self
            .labeler
            .own(query.app.as_deref(), query.domain.as_deref());
        let activity = Activity {
            app: query.app,
            domain: query.domain,
            service: labels.service,
            category: labels.category,
            section: None,
            local: None,
        };
        let decision = self.engine.decide(&self.facts, &now, &activity);
        json(&Decision::new(activity, decision))
    }

    /// `POST /rules`: fills in a new rule's id, owner and subject as a device
    /// does, and checks it. Returns the rule to send.
    pub fn new_rule(&self, rule: &str) -> Result<String, Fail> {
        let value: serde_json::Value = parse(rule)?;
        let rule = NewRule::from_value(value)
            .and_then(|rule| rule.into_rule(new_rule_id(), &self.person))
            .map_err(|e| Fail(format!("bad_request: {}", e.message)))?;
        rule.validate()
            .map_err(|e| Fail(format!("bad_request: {e}")))?;
        json(&rule)
    }

    /// `POST /rules/from-template`: builds a template's rule as a device does.
    /// Returns the rule to send.
    pub fn template_rule(&self, template: &str, now: f64) -> Result<String, Fail> {
        let template: Template = parse(template)?;
        let rule = template
            .into_rule(new_rule_id(), self.person.clone(), TimeMs(now as i64))
            .map_err(|e| Fail(format!("bad_request: {}", e.message)))?;
        rule.validate()
            .map_err(|e| Fail(format!("bad_request: {e}")))?;
        json(&rule)
    }

    /// Whether this client is missing `rules` events from some device, so
    /// that the engine blocks everything until it catches up. The ids of
    /// those devices, as a JSON array.
    pub fn rules_missing(&self) -> Result<String, Fail> {
        json(&self.facts.rules_missing)
    }
}

impl Core {
    fn reader(&self) -> Reader<'_> {
        Reader {
            history: &self.history,
            roster: &self.roster,
            facts: &self.facts,
            labeler: &self.labeler,
            zone: &self.zone,
            name: &self.name,
            open: Vec::new(),
        }
    }

    fn now(&self, at: &str) -> Result<Now, Fail> {
        let at: At = parse(at)?;
        Ok(Now {
            time: at.now,
            zone: self.zone.clone(),
            last_heard: at.last_heard,
        })
    }

    fn refresh_facts(&mut self, now: TimeMs) {
        self.facts = self.roster.facts(now);
        self.refresh_rules_missing(None);
    }

    /// Works out again which devices this client is missing `rules` events
    /// from (`docs/security.md`, decision D), among `only` if given. Returns
    /// whether the set changed.
    fn refresh_rules_missing(&mut self, only: Option<&BTreeSet<ClientId>>) -> bool {
        let devices: Vec<ClientId> = self
            .facts
            .clients
            .iter()
            .filter(|(client, c)| c.kind == ClientKind::Device && **client != self.roster.me)
            .filter(|(client, _)| only.is_none_or(|only| only.contains(*client)))
            .map(|(client, _)| client.clone())
            .collect();
        let mut changed = false;
        for device in devices {
            let missing =
                ingest::is_missing_rules(&self.history, &self.roster, &self.refused, &device);
            changed |= if missing {
                self.facts.rules_missing.insert(device)
            } else {
                self.facts.rules_missing.remove(&device)
            };
        }
        changed
    }

    /// One event, after the SDK verified its signature against its sender's
    /// grant at `received` and decrypted it. Returns whether the rules may
    /// have changed, or why it was dropped.
    fn accept(&mut self, event: Verified, logged: &mut BTreeSet<ClientId>) -> Result<bool, String> {
        // The web app shows its own writes at once and then hears them again
        // from the relay; the engine must see each event only once.
        if self.history.event(&event.id).is_some() {
            return Ok(false);
        }
        let Some(class) = self.facts.streams.get(&event.stream).map(|s| s.class) else {
            return Err("unknown stream".into());
        };
        let body = Body {
            kind: event.kind,
            time: event.time,
            data: event.data,
        };
        let is_logged = (class == StreamClass::Rules
            && RULES_LOG_TYPES.contains(&body.kind.as_str()))
            || (class == StreamClass::State && body.kind == "core/heartbeat");
        if is_logged {
            logged.insert(event.sender.clone());
        }
        if class == StreamClass::Rules {
            let Some(grant) = self.roster.grants.grant_at(&event.sender, event.received) else {
                return Err("sender has no valid grant".into());
            };
            if let Err(reason) = ingest::check_rules_stream_capability(grant, &body) {
                if RULES_LOG_TYPES.contains(&body.kind.as_str())
                    && !self.refused.iter().any(|r| r.id == event.id)
                {
                    self.refused.push(RefusedRule {
                        sender: event.sender.clone(),
                        seq: event.seq,
                        id: event.id.clone(),
                        received: event.received,
                    });
                }
                return Err(reason.to_owned());
            }
        }
        let decoded = Decoded {
            id: event.id,
            stream: event.stream,
            sender: event.sender,
            seq: Some(event.seq),
            received: Some(event.received),
            body,
        };
        self.history.put(decoded.clone(), event.slot.as_deref());
        self.engine.apply(&decoded);
        let mut rules_changed = false;
        match CoreEvent::from_body(&decoded.body) {
            Ok(Some(CoreEvent::Mapping(mapping)))
                if class == StreamClass::Rules
                    && ingest::shows_mapping(&self.facts, &decoded.sender, mapping.op) =>
            {
                self.labeler.add(
                    decoded.received.unwrap_or(decoded.body.time),
                    decoded.id.clone(),
                    mapping,
                );
                rules_changed = true;
            }
            Ok(Some(CoreEvent::Directory(directory))) if class == StreamClass::State => {
                if self
                    .roster
                    .note_directory(&decoded.sender, &directory.streams)
                {
                    let now = decoded.received.unwrap_or(decoded.body.time);
                    self.facts = self.roster.facts(self.roster.check_time(now));
                    self.refresh_rules_missing(None);
                }
            }
            Ok(Some(CoreEvent::Rule(_) | CoreEvent::Retire(_) | CoreEvent::Cancel(_)))
                if class == StreamClass::Rules =>
            {
                rules_changed = true;
            }
            Err(_) | Ok(_) if decoded.body.kind == "core/rule" && class == StreamClass::Rules => {
                rules_changed = true;
            }
            _ => {}
        }
        Ok(rules_changed)
    }

    /// Drops the events of newly revoked clients stamped after their
    /// revocation was registered, which the relay should not have accepted,
    /// and rebuilds the engine, as a device does.
    fn purge(&mut self, revoked: &[ClientId]) {
        let cutoffs: Vec<(ClientId, TimeMs)> = self
            .roster
            .revocations
            .iter()
            .filter(|(r, _)| revoked.contains(&r.client))
            .map(|(r, at)| (r.client.clone(), *at))
            .collect();
        let doomed: Vec<EventId> = self
            .history
            .by_seq()
            .into_iter()
            .filter(|e| {
                cutoffs
                    .iter()
                    .any(|(client, at)| *client == e.sender && e.received.is_some_and(|r| r >= *at))
            })
            .map(|e| e.id.clone())
            .collect();
        if doomed.is_empty() {
            return;
        }
        for id in &doomed {
            self.history.remove(id);
        }
        let mut engine = Engine::new();
        for event in self.history.by_seq() {
            engine.apply(event);
        }
        self.engine = engine;
    }
}

#[cfg(target_arch = "wasm32")]
mod bindings;

#[cfg(test)]
mod tests;
