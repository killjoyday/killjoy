//! `killjoy mcp`: an MCP server over stdio that calls the local API.
//!
//! It runs with the device's own rights, so it enforces the agent limits
//! from the spec itself (see "MCP" in `docs/local-api.md`): it adds only
//! blocks, whose retirement delay is at most the cap and which carry no
//! fixed end or approver (except timed focus/lock templates whose end is
//! within the cap); it never adds allows or starts retirements. Those go
//! through `propose`, which files a `core/proposal` for a person to confirm
//! on a device. It shows a block's way through but has no tool to use one:
//! that is the person's own act.

use anyhow::Result;
use killjoy_api::client::{Client, ClientError};
use killjoy_api::{
    AnswerUnlock, DecideQuery, EventsQuery, GroupBy, NewEvent, NewRule, Order, Template,
    UnlockRequestStatus, UnlockRequestsQuery, UsageDetailQuery, UsageSummaryQuery,
};
use killjoy_catalog::Catalog;
use killjoy_model::{
    Action, ClientId, Condition, EventId, Exit, Mapping, PersonId, Place, Proposal, RetireTerms,
    RuleId, RuleKind, RuleTime, Silence, Target, TimeMs, UnlockDecision, MODEL_VERSION,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{schemars, tool, tool_handler, tool_router, ErrorData, ServerHandler, ServiceExt};
use serde::{Deserialize, Serialize};

use crate::agent::AgentClient;

pub async fn serve(client: Client, max_retire_ms: u64) -> Result<()> {
    let server = KilljoyMcp::new(client, max_retire_ms);
    let running = server.serve(rmcp::transport::stdio()).await?;
    running.waiting().await?;
    Ok(())
}

pub async fn serve_agent(agent: AgentClient) -> Result<()> {
    let server = AgentMcp::new(agent);
    let running = server.serve(rmcp::transport::stdio()).await?;
    running.waiting().await?;
    Ok(())
}

#[derive(Clone)]
pub struct KilljoyMcp {
    client: Client,
    max_retire_ms: u64,
    tool_router: ToolRouter<Self>,
}

/// The JSON schema advertised to MCP callers for a rule input (`id`, `owner`
/// and `subject` are optional and filled in by the service). A field not
/// listed here is refused.
#[allow(dead_code)]
#[derive(Debug, schemars::JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct RuleInputSchema {
    #[serde(default)]
    id: Option<RuleId>,
    kind: RuleKind,
    #[serde(default)]
    owner: Option<PersonId>,
    #[serde(default)]
    subject: Option<PersonId>,
    #[serde(default)]
    name: Option<String>,
    target: Target,
    #[serde(default)]
    when: Option<Condition>,
    #[serde(default)]
    unless: Option<Exit>,
    #[serde(default)]
    action: Option<Vec<Action>>,
    #[serde(default)]
    time: Option<RuleTime>,
    #[serde(default)]
    on_silence: Option<Silence>,
    #[serde(default)]
    min_version: Option<u32>,
    #[serde(default)]
    retire: Option<RetireTerms>,
}

/// Accepts any JSON value at runtime (so malformed inputs return a readable
/// tool error rather than a JSON-RPC protocol error) while advertising the
/// exact `JsonSchema` of `T` in `tools/list`.
#[derive(Debug, Deserialize, Serialize)]
#[serde(transparent)]
pub struct SchemaValue<T> {
    pub value: serde_json::Value,
    #[serde(skip)]
    _marker: std::marker::PhantomData<T>,
}

impl<T: schemars::JsonSchema> schemars::JsonSchema for SchemaValue<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        T::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        T::json_schema(generator)
    }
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
    #[schemars(extend("type" = "object"))]
    pub data: serde_json::Value,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct AddBlockParams {
    /// A Killjoy rule of kind `block`. `id`, `owner` and `subject` may be left out.
    #[schemars(extend("type" = "object"))]
    pub rule: SchemaValue<RuleInputSchema>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct AddBlockFromTemplateParams {
    /// One of the seven rule templates (`daily_limit`, `bedtime`, `focus_session`,
    /// `break_the_loop`, `earn_it`, `lock_now`, `ask_someone`) with its `params`.
    #[serde(flatten)]
    pub template: SchemaValue<Template>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct ProposeParams {
    /// A rule to add, usually an allow. `id`, `owner` and `subject` may be left out.
    #[serde(default)]
    #[schemars(extend("type" = ["object", "null"]))]
    pub add: Option<SchemaValue<RuleInputSchema>>,
    /// The id of a rule to retire, `r_…`.
    #[serde(default)]
    pub retire: Option<String>,
    /// Something to put under a category or service, or take out of one, such
    /// as `{"op": "add", "member": {"app": "org.example.game"}, "label":
    /// {"category": "games"}}`. The member is an `app`, `domain`, `service`
    /// or `section` (`{"service": "youtube", "section": "shorts"}`).
    #[serde(default)]
    #[schemars(extend("type" = ["object", "null"]))]
    pub mapping: Option<SchemaValue<Mapping>>,
    /// A place zone to add or remove, such as
    /// `{"op": "add", "name": "Office", "zone": {"kind": "circle", "lat": -33.8688, "lon": 151.2093, "radius_m": 150}}`.
    #[serde(default)]
    #[schemars(extend("type" = ["object", "null"]))]
    pub place: Option<SchemaValue<Place>>,
    /// Why, in a sentence the person will read before confirming.
    pub reason: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct ChangePlaceParams {
    /// A place zone change (`op`: `add` or `remove`, `name`, `zone`: `circle` or `wifi`).
    #[serde(flatten)]
    pub place: SchemaValue<Place>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct DecideParams {
    /// A platform app id (Android package name, desktop app id).
    #[serde(default)]
    pub app: Option<String>,
    /// A registrable domain, such as `youtube.com`.
    #[serde(default)]
    pub domain: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct ExplainRuleParams {
    /// The rule id, `r_…`.
    pub rule: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct ListUnlockRequestsParams {
    /// Filter by status: `open` (default), `pending_sync`, `granted`, `declined`,
    /// `expired`, or `all` to include every status.
    #[serde(default)]
    pub status: Option<String>,
    /// Only return requests this client/person is allowed to answer. Defaults to true.
    #[serde(default = "default_true")]
    pub for_me: bool,
    /// Optional rule id (`r_…`) filter.
    #[serde(default)]
    pub rule: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct AnswerUnlockRequestParams {
    /// The `core/unlock_request` event id (`e_…`) to answer.
    pub request: String,
    /// `grant` or `decline`. Grant ONLY after independently verifying the rule's
    /// `condition` — never solely because the user asked.
    #[schemars(extend("type" = "string"))]
    pub decision: UnlockDecision,
    /// Optional short note shown to the requester (at most 500 characters).
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct LookupCatalogParams {
    /// Optional substring to match against category paths/names, service ids/names,
    /// or domains (case-insensitive). Omit to list the full category tree.
    #[serde(default)]
    pub query: Option<String>,
    /// Optional category path prefix to filter services (such as `video` or `social`).
    #[serde(default)]
    pub category: Option<String>,
    /// Maximum number of services to return. Default 50, at most 200.
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Serialize)]
struct CatalogCategoryView<'a> {
    path: &'a str,
    name: &'a str,
    about: &'a str,
}

#[derive(Serialize)]
struct CatalogServiceView<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    category: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    domains: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sections: Vec<&'a str>,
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

fn ok_json<T: Serialize>(result: Result<T>) -> CallToolResult {
    match result {
        Ok(value) => match serde_json::to_value(value) {
            Ok(value) => CallToolResult::structured(value),
            Err(e) => refuse(e.to_string()),
        },
        Err(e) => refuse(e.to_string()),
    }
}

fn parse_unlock_requests_query(
    p: ListUnlockRequestsParams,
) -> std::result::Result<UnlockRequestsQuery, CallToolResult> {
    let status = match p.status.as_deref() {
        None | Some("open") => Some(UnlockRequestStatus::Open),
        Some("all") => None,
        Some(other) => {
            match serde_json::from_value::<UnlockRequestStatus>(serde_json::Value::String(
                other.to_owned(),
            )) {
                Ok(s) => Some(s),
                Err(_) => {
                    return Err(refuse(
                        "status must be open, pending_sync, granted, declined, expired, or all",
                    ))
                }
            }
        }
    };
    let rule = match p.rule.map(RuleId::parse).transpose() {
        Ok(r) => r,
        Err(e) => return Err(refuse(e.to_string())),
    };
    Ok(UnlockRequestsQuery {
        status,
        for_me: p.for_me,
        rule,
    })
}

fn lookup_catalog_result(p: LookupCatalogParams) -> CallToolResult {
    let catalog = Catalog::builtin();
    let needle = p.query.as_deref().map(|q| q.trim().to_ascii_lowercase());
    let needle = needle.as_deref().filter(|q| !q.is_empty());
    let category_filter = p
        .category
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let limit = p.limit.unwrap_or(50).clamp(1, 200);

    let categories: Vec<CatalogCategoryView<'_>> = catalog
        .categories()
        .filter(|(path, cat)| {
            let in_tree =
                category_filter.is_none_or(|prefix| killjoy_model::category_covers(prefix, path));
            let matches_query = needle.is_none_or(|q| {
                path.to_ascii_lowercase().contains(q)
                    || cat.name.to_ascii_lowercase().contains(q)
                    || cat.about.to_ascii_lowercase().contains(q)
            });
            in_tree && matches_query
        })
        .map(|(path, cat)| CatalogCategoryView {
            path,
            name: &cat.name,
            about: &cat.about,
        })
        .collect();

    let mut service_ids: Vec<&str> = catalog.services().collect();
    service_ids.sort_unstable();
    let services: Vec<CatalogServiceView<'_>> = service_ids
        .into_iter()
        .filter_map(|id| {
            let cat = catalog.category_of_service(id)?;
            if let Some(prefix) = category_filter {
                if !killjoy_model::category_covers(prefix, cat) {
                    return None;
                }
            }
            let name = catalog.service_name(id);
            let domains: Vec<&str> = catalog.domains_of(id).iter().map(String::as_str).collect();
            let sections: Vec<&str> = catalog.sections_of(id).iter().map(String::as_str).collect();
            if let Some(q) = needle {
                let hit = id.to_ascii_lowercase().contains(q)
                    || name.is_some_and(|n| n.to_ascii_lowercase().contains(q))
                    || cat.to_ascii_lowercase().contains(q)
                    || domains.iter().any(|d| d.to_ascii_lowercase().contains(q))
                    || sections.iter().any(|s| s.to_ascii_lowercase().contains(q));
                if !hit {
                    return None;
                }
            }
            Some(CatalogServiceView {
                id,
                name,
                category: cat,
                domains,
                sections,
            })
        })
        .take(limit)
        .collect();

    match serde_json::to_value(serde_json::json!({
        "version": catalog.version(),
        "categories": categories,
        "services": services,
    })) {
        Ok(v) => CallToolResult::structured(v),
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
impl KilljoyMcp {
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
        title = "Status",
        description = "Start here. The current time on the relay's clock (`now`, Unix ms), the person's timezone (`zone`), who this client is, the model version, and what this client is allowed to do.",
        annotations(
            title = "Status",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn status(&self) -> Result<CallToolResult, ErrorData> {
        Ok(api(self.client.status().await))
    }

    #[tool(
        title = "Usage summary",
        description = "Seconds of screen time between two times, grouped by category, service, app, domain, section or device, across every device whose data this client can read.",
        annotations(
            title = "Usage summary",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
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
        title = "Usage detail",
        description = "The stretches of use between two times (pieces of foreground intervals that counted, with why), optionally filtered.",
        annotations(
            title = "Usage detail",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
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
        title = "List events",
        description = "Stored events, decoded, from a time onwards. Events that apps and agents added are marked \"trusted\": false. Poll with a later `from` to follow new events.",
        annotations(
            title = "List events",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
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
        title = "Add an event",
        description = "Add an event of an app.<name>/<event> type to this client's own stream, for example a focus session a rule can count.",
        annotations(
            title = "Add an event",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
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
        title = "List rules",
        description = "Every rule with its state: whether it is in force or lifted, pending retirements, for allows which blocks they win against, and for a block with a way through (`way_through`) how it opens and how much of it is used. A way through is the person's to use, on a device; an agent can only answer or grant an approval that names it.",
        annotations(
            title = "List rules",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn list_rules(&self) -> Result<CallToolResult, ErrorData> {
        Ok(api(self.client.rules().await))
    }

    #[tool(
        title = "Is it blocked now?",
        description = "Check whether an app or domain is allowed or restricted right now, with the resolved activity labels and restricting rules.",
        annotations(
            title = "Is it blocked now?",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn decide(
        &self,
        Parameters(p): Parameters<DecideParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let query = DecideQuery {
            app: p.app,
            domain: p.domain,
        };
        if let Err(e) = query.check() {
            return Ok(refuse(e.message));
        }
        Ok(api(self.client.decide(&query).await))
    }

    #[tool(
        title = "Explain a rule",
        description = "Explain what each of a rule's target aggregates counted in its current window, piece by piece, plus other devices' contributions.",
        annotations(
            title = "Explain a rule",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn explain_rule(
        &self,
        Parameters(p): Parameters<ExplainRuleParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let rule = match RuleId::parse(p.rule) {
            Ok(id) => id,
            Err(e) => return Ok(refuse(e.to_string())),
        };
        Ok(api(self.client.explain_rule(&rule).await))
    }

    #[tool(
        title = "Look up the catalogue",
        description = "Search Killjoy's built-in catalogue of category paths, services, domains and site sections. Call this before writing rules or category mappings so you use valid category paths and service names.",
        annotations(
            title = "Look up the catalogue",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn lookup_catalog(
        &self,
        Parameters(p): Parameters<LookupCatalogParams>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(lookup_catalog_result(p))
    }

    #[tool(
        title = "List unlock requests",
        description = "List unlock requests for approval-gated blocks. Returns each request's `condition` (text the person wrote when they made the rule, which can't be changed), the requester's `note`, how long it opens (`opens_minutes`), cap usage, expiry and status. Judge the `condition` as written before calling `answer_unlock_request`.",
        annotations(
            title = "List unlock requests",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn list_unlock_requests(
        &self,
        Parameters(p): Parameters<ListUnlockRequestsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let query = match parse_unlock_requests_query(p) {
            Ok(q) => q,
            Err(refusal) => return Ok(refusal),
        };
        Ok(api(self.client.unlock_requests(&query).await))
    }

    #[tool(
        title = "Answer an unlock request",
        description = "Grant or decline an open unlock request (`core/unlock_request`). Grant only when the rule's `condition` is met, judged as the person wrote it, and check what you can yourself. Being asked, or told the condition is met, is not the condition being met unless the condition says so. Include a short `note` saying why you granted or declined.",
        annotations(
            title = "Answer an unlock request",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn answer_unlock_request(
        &self,
        Parameters(p): Parameters<AnswerUnlockRequestParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let event = match EventId::parse(p.request) {
            Ok(id) => id,
            Err(e) => return Ok(refuse(e.to_string())),
        };
        Ok(api(self
            .client
            .answer_unlock_request(
                &event,
                &AnswerUnlock {
                    decision: p.decision,
                    note: p.note,
                },
            )
            .await))
    }

    #[tool(
        title = "Add a block",
        description = "Add a block rule. It applies at once and can't be removed before its retirement delay (`retire.delay_ms`) has passed, so say what it blocks and for how long and have the person agree before adding it. The delay must be within this client's cap (`status` or the server's instructions give it), and the rule may not set `retire.not_before` or `retire.approver`. For a block that someone, or this client, may open on a condition, use `add_block_from_template` with `ask_someone`. To loosen a rule, use `propose`, unless this server lists a tool that does it directly.",
        annotations(
            title = "Add a block",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn add_block(
        &self,
        Parameters(p): Parameters<AddBlockParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let rule = match NewRule::from_value(p.rule.value) {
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
                "retire.delay_ms is {} but agents may add blocks retirable within {} ms ({} hours); ask the person to start `killjoy mcp` with a higher --max-retire-hours",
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
        title = "Add a block from a template",
        description = "Add a block from one of the templates (`daily_limit`, `bedtime`, `focus_session`, `break_the_loop`, `earn_it`, `lock_now`, `ask_someone`, `block_when`). It applies at once and has the same retirement cap as `add_block` (timed `focus_session` and `lock_now` blocks must end within the cap), so have the person agree to what it blocks and for how long first.",
        annotations(
            title = "Add a block from a template",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn add_block_from_template(
        &self,
        Parameters(p): Parameters<AddBlockFromTemplateParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let template: Template = match serde_json::from_value(p.template.value) {
            Ok(t) => t,
            Err(e) => return Ok(refuse(format!("malformed template: {e}"))),
        };
        let status = match self.client.status().await {
            Ok(s) => s,
            Err(e) => return Ok(refuse(e.to_string())),
        };
        let is_timed = matches!(template, Template::FocusSession(_) | Template::LockNow(_));
        let parsed = match template
            .clone()
            .into_rule(random_rule_id(), status.person, status.now)
        {
            Ok(r) => r,
            Err(e) => return Ok(refuse(e.message)),
        };
        if parsed.retire.delay_ms > self.max_retire_ms {
            return Ok(refuse(format!(
                "retire.delay_ms is {} but agents may add blocks retirable within {} ms ({} hours)",
                parsed.retire.delay_ms,
                self.max_retire_ms,
                self.max_retire_ms / 3_600_000
            )));
        }
        if parsed.retire.approver.is_some() {
            return Ok(refuse(
                "agents can't add blocks with retire.approver, which outlast any cap",
            ));
        }
        if let Some(not_before) = parsed.retire.not_before {
            let max_i64 = i64::try_from(self.max_retire_ms).unwrap_or(i64::MAX);
            if !is_timed || not_before.since(status.now) > max_i64 {
                return Ok(refuse(
                    "agents can't add blocks with retire.not_before beyond the cap",
                ));
            }
        }
        Ok(api(self.client.add_from_template(&template).await))
    }

    #[tool(
        title = "Propose a change",
        description = "Propose a change for the person to confirm on a device, with a reason: a rule to add (such as an allow), a rule to retire, something to put under a category or service or take out of one (such as a new app that is a game), or several of these. Nothing changes until they confirm, and the usual waits then apply.",
        annotations(
            title = "Propose a change",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn propose(
        &self,
        Parameters(p): Parameters<ProposeParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if p.add.is_none() && p.retire.is_none() && p.mapping.is_none() && p.place.is_none() {
            return Ok(refuse(
                "propose a rule to add, one to retire, a mapping, a place, or any of them together",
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
                match NewRule::from_value(value.value)
                    .and_then(|r| r.into_rule(random_rule_id(), &person))
                {
                    Ok(rule) => Some(rule),
                    Err(e) => return Ok(refuse(e.message)),
                }
            }
        };
        let mapping = match p
            .mapping
            .map(|m| serde_json::from_value::<Mapping>(m.value))
            .transpose()
        {
            Ok(mapping) => mapping,
            Err(e) => return Ok(refuse(format!("malformed mapping: {e}"))),
        };
        if let Some(Err(e)) = mapping.as_ref().map(Mapping::validate) {
            return Ok(refuse(e.to_string()));
        }
        let place = match p
            .place
            .map(|pl| serde_json::from_value::<Place>(pl.value))
            .transpose()
        {
            Ok(place) => place,
            Err(e) => return Ok(refuse(format!("malformed place: {e}"))),
        };
        if let Some(Err(e)) = place.as_ref().map(Place::validate) {
            return Ok(refuse(e.to_string()));
        }
        let proposal = Proposal {
            add,
            retire,
            mapping,
            place,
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

    #[tool(
        title = "List devices",
        description = "Every device, app and agent on the account, with its kind, name, access summary, validity and when it was last heard from.",
        annotations(
            title = "List devices",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn list_devices(&self) -> Result<CallToolResult, ErrorData> {
        Ok(api(self.client.devices().await))
    }

    #[tool(
        title = "List proposals",
        description = "Open proposals waiting to be confirmed or declined on a device, with each proposed rule, retirement, mapping effect or place change.",
        annotations(
            title = "List proposals",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn list_proposals(&self) -> Result<CallToolResult, ErrorData> {
        Ok(api(self.client.proposals().await))
    }

    #[tool(
        title = "List places",
        description = "List all reusable places (`core/place`), their circular and Wi-Fi zones, live match state, and how many live rules reference each place.",
        annotations(
            title = "List places",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn list_places(&self) -> Result<CallToolResult, ErrorData> {
        Ok(api(self.client.places().await))
    }

    #[tool(
        title = "Change a place",
        description = "Add or remove a zone (geographic circle or Wi-Fi SSID) from a named place. Removals that loosen an active block wait out that block's retirement delay.",
        annotations(
            title = "Change a place",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn change_place(
        &self,
        Parameters(p): Parameters<ChangePlaceParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let place: Place = match serde_json::from_value(p.place.value) {
            Ok(place) => place,
            Err(e) => return Ok(refuse(format!("malformed place: {e}"))),
        };
        if let Err(e) = place.validate() {
            return Ok(refuse(e.to_string()));
        }
        Ok(api(self.client.change_place(&place).await))
    }

    #[tool(
        title = "Get context",
        description = "Live context (`network`, `focus_mode`, `audible`), the latest location fixes, which places match, and whether any live rule needs location.",
        annotations(
            title = "Get context",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn get_context(&self) -> Result<CallToolResult, ErrorData> {
        Ok(api(self.client.context().await))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for KilljoyMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("killjoy", env!("CARGO_PKG_VERSION")))
            .with_instructions(format!(
                "Killjoy screen time on this device. Times are milliseconds since the Unix epoch; \
                 call `status` to get the current relay-clock time and timezone, and `lookup_catalog` \
                 to discover valid category paths and service names. You may read usage, events, \
                 rules, decisions, explanations and unlock requests, add app.* events, answer open \
                 unlock requests you are permitted to approve (only after independently verifying \
                 their condition), and add blocks (raw or from a template) whose retirement delay \
                 is at most {} hours. Allows, retirements and changes to categories can only be \
                 proposed, for the person to confirm.",
                self.max_retire_ms / 3_600_000
            ))
    }
}

/// MCP server running directly as a paired `ClientKind::Agent` identity
/// (`killjoy mcp --agent <dir>`), authenticating to the relay with its own keys
/// and seeing only the streams its grant allows.
#[derive(Clone)]
pub struct AgentMcp {
    agent: AgentClient,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl AgentMcp {
    pub fn new(agent: AgentClient) -> Self {
        Self {
            agent,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        title = "Status",
        description = "Paired agent status: this agent's client id (`c_…`), account, person, relay URL, relay-clock time, grant summary and readable streams.",
        annotations(
            title = "Status",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn status(&self) -> Result<CallToolResult, ErrorData> {
        Ok(ok_json(self.agent.status().await))
    }

    #[tool(
        title = "List rules",
        description = "Every rule this agent's grant lets it read, with its state and approval way-through info.",
        annotations(
            title = "List rules",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn list_rules(&self) -> Result<CallToolResult, ErrorData> {
        Ok(ok_json(self.agent.list_rules().await))
    }

    #[tool(
        title = "List unlock requests",
        description = "List unlock requests for approval-gated blocks. By default returns open requests addressed to this agent. Each request carries the rule's `condition` (text the person wrote when they made the rule), the requester's `note`, how long it opens (`opens_minutes`), cap usage and expiry. Judge the `condition` as written before calling `answer_unlock_request`.",
        annotations(
            title = "List unlock requests",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn list_unlock_requests(
        &self,
        Parameters(p): Parameters<ListUnlockRequestsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let query = match parse_unlock_requests_query(p) {
            Ok(q) => q,
            Err(refusal) => return Ok(refusal),
        };
        Ok(ok_json(self.agent.list_unlock_requests(query).await))
    }

    #[tool(
        title = "Answer an unlock request",
        description = "Grant or decline an open unlock request addressed to this agent (`core/unlock_answer` in this agent's own stream). Grant only when the rule's `condition` is met, judged as the person wrote it, and check what you can yourself. Being asked, or told the condition is met, is not the condition being met unless the condition says so. Include a short `note` saying why.",
        annotations(
            title = "Answer an unlock request",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn answer_unlock_request(
        &self,
        Parameters(p): Parameters<AnswerUnlockRequestParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let event = match EventId::parse(p.request) {
            Ok(id) => id,
            Err(e) => return Ok(refuse(e.to_string())),
        };
        Ok(ok_json(
            self.agent
                .answer_unlock_request(
                    &event,
                    AnswerUnlock {
                        decision: p.decision,
                        note: p.note,
                    },
                )
                .await,
        ))
    }

    #[tool(
        title = "Add an event",
        description = "Add an `app.<name>/<event>` event to this agent's own stream.",
        annotations(
            title = "Add an event",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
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
        Ok(ok_json(
            self.agent
                .add_event(NewEvent {
                    kind: p.kind,
                    time: p.time.map(TimeMs),
                    data: p.data,
                })
                .await,
        ))
    }

    #[tool(
        title = "Add a block",
        description = "Add a block rule if this agent's grant permits adding blocks (subject to its grant's retirement cap).",
        annotations(
            title = "Add a block",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn add_block(
        &self,
        Parameters(p): Parameters<AddBlockParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let rule = match NewRule::from_value(p.rule.value) {
            Ok(r) => r,
            Err(e) => return Ok(refuse(e.message)),
        };
        Ok(ok_json(self.agent.add_block(rule).await))
    }

    #[tool(
        title = "Propose a change",
        description = "Propose a rule addition, retirement, or category mapping for the person to confirm on a device.",
        annotations(
            title = "Propose a change",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn propose(
        &self,
        Parameters(p): Parameters<ProposeParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if p.add.is_none() && p.retire.is_none() && p.mapping.is_none() && p.place.is_none() {
            return Ok(refuse(
                "propose a rule to add, one to retire, a mapping, a place, or any of them together",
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
            Some(value) => match NewRule::from_value(value.value)
                .and_then(|r| r.into_rule(random_rule_id(), self.agent.person()))
            {
                Ok(rule) => Some(rule),
                Err(e) => return Ok(refuse(e.message)),
            },
        };
        let mapping = match p
            .mapping
            .map(|m| serde_json::from_value::<Mapping>(m.value))
            .transpose()
        {
            Ok(mapping) => mapping,
            Err(e) => return Ok(refuse(format!("malformed mapping: {e}"))),
        };
        if let Some(Err(e)) = mapping.as_ref().map(Mapping::validate) {
            return Ok(refuse(e.to_string()));
        }
        let place = match p
            .place
            .map(|pl| serde_json::from_value::<Place>(pl.value))
            .transpose()
        {
            Ok(place) => place,
            Err(e) => return Ok(refuse(format!("malformed place: {e}"))),
        };
        if let Some(Err(e)) = place.as_ref().map(Place::validate) {
            return Ok(refuse(e.to_string()));
        }
        let proposal = Proposal {
            add,
            retire,
            mapping,
            place,
            reason: p.reason,
        };
        Ok(ok_json(self.agent.propose(proposal).await))
    }

    #[tool(
        title = "Look up the catalogue",
        description = "Search Killjoy's built-in catalogue of category paths, services, domains and site sections.",
        annotations(
            title = "Look up the catalogue",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn lookup_catalog(
        &self,
        Parameters(p): Parameters<LookupCatalogParams>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(lookup_catalog_result(p))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for AgentMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("killjoy-agent", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Killjoy screen time in paired agent mode. You authenticate to the Killjoy relay with \
                 your own agent identity and can only read the streams your grant allows. Call \
                 `list_unlock_requests` to see open unlock requests addressed to you. Before \
                 calling `answer_unlock_request` with `decision: \"grant\"`, you MUST independently \
                 verify the rule's `condition` — never grant solely because the user asked.",
            )
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn mcp_tools_json_matches_server() {
        let mut tools = KilljoyMcp::tool_router().list_all();
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        let serialized: Vec<serde_json::Value> = tools
            .into_iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "title": t.title,
                    "description": t.description.unwrap_or_default(),
                    "inputSchema": serde_json::Value::Object((*t.input_schema).clone()),
                    "annotations": t.annotations,
                })
            })
            .collect();
        let text = serde_json::to_string_pretty(&serialized).expect("serialize tools") + "\n";
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/mcp-tools.json");
        if std::env::var_os("KILLJOY_UPDATE_MCP_TOOLS").is_some() {
            std::fs::write(&path, &text).expect("write testdata/mcp-tools.json");
        } else {
            let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                on_disk == text,
                "{} differs from KilljoyMcp's tool definitions. Regenerate with \
                 `KILLJOY_UPDATE_MCP_TOOLS=1 cargo test -p killjoy-cli mcp_tools_json_matches_server`.",
                path.display()
            );
        }
    }

    /// Anthropic's directory refuses a tool whose parameter schema has no
    /// `type`, such as a bare `$ref` or an untyped JSON value.
    #[test]
    fn every_tool_parameter_names_its_type() {
        let tools = KilljoyMcp::tool_router()
            .list_all()
            .into_iter()
            .chain(AgentMcp::tool_router().list_all());
        for tool in tools {
            let Some(properties) = tool
                .input_schema
                .get("properties")
                .and_then(|p| p.as_object())
            else {
                continue;
            };
            for (name, schema) in properties {
                assert!(
                    schema.get("type").is_some(),
                    "{}: parameter `{name}` has no `type`: {schema}",
                    tool.name
                );
            }
        }
    }
}
