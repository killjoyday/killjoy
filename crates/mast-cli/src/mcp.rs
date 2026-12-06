//! `mast mcp`: an MCP server over stdio that calls the local API.
//!
//! It runs with the device's own rights, so it enforces the agent limits
//! from the spec itself (see "MCP" in `docs/local-api.md`): it adds only
//! blocks, whose retirement delay is at most the cap and which carry no
//! fixed end or approver; it never adds allows or starts retirements. Those
//! go through `propose`, which files a `core/proposal` for a person to
//! confirm on a device. It shows a block's way through but has no tool to
//! use one: that is the person's own act.

use anyhow::Result;
use mast_api::client::{Client, ClientError};
use mast_api::{
    EventsQuery, GroupBy, NewEvent, NewRule, Order, UsageDetailQuery, UsageSummaryQuery,
};
use mast_model::{ClientId, Mapping, PersonId, Proposal, RuleId, RuleKind, TimeMs, MODEL_VERSION};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{schemars, tool, tool_handler, tool_router, ErrorData, ServerHandler, ServiceExt};
use serde::{Deserialize, Serialize};

pub async fn serve(client: Client, max_retire_ms: u64) -> Result<()> {
    let server = MastMcp::new(client, max_retire_ms);
    let running = server.serve(rmcp::transport::stdio()).await?;
    running.waiting().await?;
    Ok(())
}

#[derive(Clone)]
pub struct MastMcp {
    client: Client,
    max_retire_ms: u64,
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct UsageSummaryParams {
    /// Start, in milliseconds since the Unix epoch (inclusive).
    pub from: i64,
    /// End, in milliseconds since the Unix epoch (exclusive).
    pub to: i64,
    /// `category` (default), `service`, `app`, `domain`, `section` or `device`.
    #[serde(default)]
    pub group_by: Option<String>,
    /// Only time the person was active.
    #[serde(default)]
    pub active: bool,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct UsageDetailParams {
    /// Start, in milliseconds since the Unix epoch (inclusive).
    pub from: i64,
    /// End, in milliseconds since the Unix epoch (exclusive).
    pub to: i64,
    /// A device's client id, `c_…`.
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    /// At most this many intervals, the latest. Default 1000.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Only time the person was active.
    #[serde(default)]
    pub active: bool,
    /// Join stretches of the same activity that touch.
    #[serde(default)]
    pub flood: bool,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct ListEventsParams {
    /// An event type such as `core/usage`, or a prefix ending in `*` such as `app.focus/*`.
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    /// Events whose `time` is at or after this, in milliseconds since the Unix epoch.
    pub from: i64,
    /// Events whose `time` is before this. Default: no end.
    #[serde(default)]
    pub to: Option<i64>,
    /// Default 100, at most 1000.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Return the latest events first instead of the earliest.
    #[serde(default)]
    pub latest_first: bool,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct AddEventParams {
    /// `app.<name>/<event>`, such as `app.focus/session`.
    #[serde(rename = "type")]
    pub kind: String,
    /// When it happened, in milliseconds since the Unix epoch. Default now.
    #[serde(default)]
    pub time: Option<i64>,
    /// The event's data: any JSON object.
    #[serde(default)]
    pub data: serde_json::Value,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct AddBlockParams {
    /// A Mast rule of kind `block`, as JSON (see `docs/spec.md` section 3).
    /// `id`, `owner` and `subject` may be left out.
    pub rule: serde_json::Value,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct ProposeParams {
    /// A rule to add, usually an allow. `id`, `owner` and `subject` may be left out.
    #[serde(default)]
    pub add: Option<serde_json::Value>,
    /// The id of a rule to retire, `r_…`.
    #[serde(default)]
    pub retire: Option<String>,
    /// Something to put under a category or service, or take out of one, such
    /// as `{"op": "add", "member": {"app": "org.example.game"}, "label":
    /// {"category": "games"}}`. The member is an `app`, `domain`, `service`
    /// or `section` (`{"service": "youtube", "section": "shorts"}`).
    #[serde(default)]
    pub mapping: Option<serde_json::Value>,
    /// Why, in a sentence the person will read before confirming.
    pub reason: String,
}

/// A tool-level error: the caller sees the message.
fn refuse(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}

fn api<T: Serialize>(result: Result<T, ClientError>) -> CallToolResult {
    match result {
        Ok(value) => match serde_json::to_value(value) {
            Ok(value) => CallToolResult::structured(value),
            Err(e) => refuse(e.to_string()),
        },
        Err(e) => refuse(e.to_string()),
    }
}

/// A fresh rule id: `r_` and 16 random bytes in lowercase base32.
fn random_rule_id() -> RuleId {
    let bytes: [u8; 16] = rand::random();
    let encoded = data_encoding::BASE32_NOPAD
        .encode(&bytes)
        .to_ascii_lowercase();
    RuleId::new_unchecked(format!("r_{encoded}"))
}

#[tool_router]
impl MastMcp {
    pub fn new(client: Client, max_retire_ms: u64) -> Self {
        Self {
            client,
            max_retire_ms,
            tool_router: Self::tool_router(),
        }
    }

    async fn person(&self) -> Result<PersonId, CallToolResult> {
        self.client
            .status()
            .await
            .map(|s| s.person)
            .map_err(|e| refuse(e.to_string()))
    }

    #[tool(
        description = "Seconds of screen time between two times, grouped by category, service, app, domain, section or device, across every device this one has data for."
    )]
    async fn usage_summary(
        &self,
        Parameters(p): Parameters<UsageSummaryParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let group_by = match p.group_by {
            None => GroupBy::default(),
            Some(g) => match serde_json::from_value(serde_json::Value::String(g)) {
                Ok(g) => g,
                Err(_) => {
                    return Ok(refuse(
                        "group_by is category, service, app, domain, section or device",
                    ))
                }
            },
        };
        Ok(api(self
            .client
            .usage_summary(&UsageSummaryQuery {
                from: TimeMs(p.from),
                to: TimeMs(p.to),
                group_by,
                active: p.active,
            })
            .await))
    }

    #[tool(
        description = "The stretches of use between two times (pieces of foreground intervals that counted, with why), optionally filtered."
    )]
    async fn usage_detail(
        &self,
        Parameters(p): Parameters<UsageDetailParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let device = match p.device.map(ClientId::parse).transpose() {
            Ok(d) => d,
            Err(e) => return Ok(refuse(e.to_string())),
        };
        Ok(api(self
            .client
            .usage_detail(&UsageDetailQuery {
                from: TimeMs(p.from),
                to: TimeMs(p.to),
                device,
                app: p.app,
                service: p.service,
                category: p.category,
                limit: p.limit,
                active: p.active,
                flood: p.flood,
            })
            .await))
    }

    #[tool(
        description = "Stored events, decoded, from a time onwards. Events that apps and agents added are marked \"trusted\": false. Poll with a later `from` to follow new events."
    )]
    async fn list_events(
        &self,
        Parameters(p): Parameters<ListEventsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(api(self
            .client
            .events(&EventsQuery {
                kind: p.kind,
                from: Some(TimeMs(p.from)),
                to: p.to.map(TimeMs),
                limit: p.limit,
                order: p.latest_first.then_some(Order::Desc),
                ..Default::default()
            })
            .await))
    }

    #[tool(
        description = "Add an event of an app.<name>/<event> type to this client's own stream, for example a focus session a rule can count."
    )]
    async fn add_event(
        &self,
        Parameters(p): Parameters<AddEventParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if !p.kind.starts_with("app.") {
            return Ok(refuse(
                "add_event takes app.<name>/<event> types; use propose to suggest a rule change",
            ));
        }
        Ok(api(self
            .client
            .add_event(&NewEvent {
                kind: p.kind,
                time: p.time.map(TimeMs),
                data: p.data,
            })
            .await))
    }

    #[tool(
        description = "Every rule with its state: whether it is in force or lifted, pending retirements, for allows which blocks they win against, and for a block with a way through (way_through) how it opens and how much of it is used. Only the person can use a way through, on a device; an agent can't."
    )]
    async fn list_rules(&self) -> Result<CallToolResult, ErrorData> {
        Ok(api(self.client.rules().await))
    }

    #[tool(
        description = "Add a block rule. It applies at once. Its retirement delay (retire.delay_ms) must be within this server's cap, and it may not set retire.not_before or retire.approver. Allows and retirements go through propose."
    )]
    async fn add_block(
        &self,
        Parameters(p): Parameters<AddBlockParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let rule = match NewRule::from_value(p.rule) {
            Ok(rule) => rule,
            Err(e) => return Ok(refuse(e.message)),
        };
        let person = match self.person().await {
            Ok(person) => person,
            Err(refusal) => return Ok(refusal),
        };
        // Parse a copy to check it; the service fills in the real id.
        let parsed = match rule.clone().into_rule(random_rule_id(), &person) {
            Ok(parsed) => parsed,
            Err(e) => return Ok(refuse(e.message)),
        };
        if parsed.kind != RuleKind::Block {
            return Ok(refuse(
                "agents can't add allows; use propose so a person can confirm it",
            ));
        }
        if parsed.retire.delay_ms > self.max_retire_ms {
            return Ok(refuse(format!(
                "retire.delay_ms is {} but agents may add blocks retirable within {} ms ({} hours); ask the person to start `mast mcp` with a higher --max-retire-hours",
                parsed.retire.delay_ms,
                self.max_retire_ms,
                self.max_retire_ms / 3_600_000
            )));
        }
        if parsed.retire.not_before.is_some() || parsed.retire.approver.is_some() {
            return Ok(refuse(
                "agents can't add blocks with retire.not_before or retire.approver, which outlast any cap",
            ));
        }
        if parsed.min_version > MODEL_VERSION {
            return Ok(refuse(format!(
                "min_version {} is newer than this device understands ({MODEL_VERSION})",
                parsed.min_version
            )));
        }
        Ok(api(self.client.add_rule(&rule).await))
    }

    #[tool(
        description = "Propose a change for the person to confirm on a device, with a reason: a rule to add (such as an allow), a rule to retire, something to put under a category or service or take out of one (such as a new app that is a game), or several of these. Nothing changes until they confirm, and the usual waits then apply."
    )]
    async fn propose(
        &self,
        Parameters(p): Parameters<ProposeParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if p.add.is_none() && p.retire.is_none() && p.mapping.is_none() {
            return Ok(refuse(
                "propose a rule to add, one to retire, a mapping, or any of them together",
            ));
        }
        if p.reason.trim().is_empty() {
            return Ok(refuse("give a reason"));
        }
        let retire = match p.retire.map(RuleId::parse).transpose() {
            Ok(r) => r,
            Err(e) => return Ok(refuse(e.to_string())),
        };
        let add = match p.add {
            None => None,
            Some(value) => {
                let person = match self.person().await {
                    Ok(person) => person,
                    Err(refusal) => return Ok(refusal),
                };
                match NewRule::from_value(value)
                    .and_then(|r| r.into_rule(random_rule_id(), &person))
                {
                    Ok(rule) => Some(rule),
                    Err(e) => return Ok(refuse(e.message)),
                }
            }
        };
        let mapping = match p.mapping.map(serde_json::from_value::<Mapping>).transpose() {
            Ok(mapping) => mapping,
            Err(e) => return Ok(refuse(format!("malformed mapping: {e}"))),
        };
        if let Some(Err(e)) = mapping.as_ref().map(Mapping::validate) {
            return Ok(refuse(e.to_string()));
        }
        let proposal = Proposal {
            add,
            retire,
            mapping,
            reason: p.reason,
        };
        let data = match serde_json::to_value(&proposal) {
            Ok(data) => data,
            Err(e) => return Ok(refuse(e.to_string())),
        };
        Ok(api(self
            .client
            .add_event(&NewEvent {
                kind: "core/proposal".into(),
                time: None,
                data,
            })
            .await))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for MastMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("mast", env!("CARGO_PKG_VERSION")))
            .with_instructions(format!(
                "Mast screen time on this device. Times are milliseconds since the Unix epoch. \
                 You may read usage, events and rules, add app.* events, and add blocks whose \
                 retirement delay is at most {} hours. Allows, retirements and changes to \
                 categories can only be proposed, for the person to confirm.",
                self.max_retire_ms / 3_600_000
            ))
    }
}
