//! Browser extension state, browser identity matching, `BrowserDecision`
//! construction and browser extension silence handling. See `docs/browser.md`.

use std::collections::BTreeSet;
use std::path::Path;

use killjoy_api::{BrowserDecision, BrowserHeartbeat, BrowserObservation, BrowserRestriction};
use killjoy_catalog::Catalog;
use killjoy_engine::{Activity, Engine, Facts, Now, RuleState};
use killjoy_model::{
    Action, Body, ClientId, Condition, CoreEvent, Decoded, EventId, Label, Matcher, Rule, RuleKind,
    SilencePolicy, StreamId, Target, TimeMs, Usage, Window,
};
use serde::{Deserialize, Serialize};

use killjoy_view::Labeler;

/// Default time without a heartbeat before a focused browser is treated as
/// extension-silent (2.5 missed 60-second heartbeats).
pub(crate) const DEFAULT_BROWSER_SILENCE_MS: i64 = 150_000;

/// How long synthetic silent-browser usage records are kept in the store's kv
/// table (covers daily and weekly windows with margin).
pub(crate) const SILENT_USAGE_RETENTION_MS: i64 = 8 * TimeMs::DAY;

/// Key in the store's kv table holding synthetic silent-browser usage records.
pub(crate) const BROWSER_SILENCE_USAGE_KEY: &str = "node/browser_silence_usage";

/// Per-browser extension state kept in memory, keyed by [`canonical_browser`].
#[derive(Debug, Clone, Default)]
pub(crate) struct BrowserState {
    pub last_heartbeat: Option<BrowserHeartbeat>,
    /// Node clock time when `last_heartbeat` arrived.
    pub last_heartbeat_at: Option<TimeMs>,
    pub last_observation: Option<BrowserObservation>,
    /// Node clock time when `last_observation` arrived.
    pub last_observation_at: Option<TimeMs>,
    /// Last diagnostic receipt detail emitted on heartbeat state changes, to
    /// avoid emitting a duplicate receipt every minute.
    pub last_diagnostic: Option<String>,
    /// Last silence reason receipted while this browser was focused.
    pub last_silence_receipt: Option<SilenceReason>,
}

/// Why a focused browser counts as extension-silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SilenceReason {
    NoHeartbeat,
    ExtensionDisabled,
    UnmonitoredPrivateWindow,
}

impl SilenceReason {
    pub fn description(self) -> &'static str {
        match self {
            Self::NoHeartbeat => "browser extension silent: no recent heartbeat",
            Self::ExtensionDisabled => "browser extension disabled",
            Self::UnmonitoredPrivateWindow => {
                "browser extension cannot monitor private window (incognito_allowed is false)"
            }
        }
    }
}

/// One synthetic usage interval recorded when a silent browser drains a
/// `SilencePolicy::CountAsUsage` rule's budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SilentUsageRecord {
    pub id: EventId,
    pub start: TimeMs,
    pub usage: Usage,
}

impl SilentUsageRecord {
    pub fn to_decoded(&self, stream: StreamId, sender: ClientId) -> Decoded {
        let body: Body = CoreEvent::Usage(self.usage.clone()).to_body(self.start);
        Decoded {
            id: self.id.clone(),
            stream,
            sender,
            seq: None,
            received: Some(self.start),
            body,
        }
    }
}

/// Canonicalizes a browser app identity reported by either a desktop window
/// manager (X11 `WM_CLASS`, Wayland `app_id`, `.desktop` id) or
/// `killjoy native-host` into a common browser family name.
pub(crate) fn canonical_browser(raw: &str) -> String {
    let base = Path::new(raw.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(raw.trim())
        .trim();
    let lower = base.to_ascii_lowercase();
    let stripped = lower.strip_suffix(".desktop").unwrap_or(&lower);

    if stripped == "firefox"
        || stripped.starts_with("firefox-")
        || stripped == "org.mozilla.firefox"
        || stripped == "org.mozilla.fenix"
        || stripped == "navigator"
    {
        return "firefox".into();
    }
    if stripped == "google-chrome"
        || stripped.starts_with("google-chrome-")
        || stripped == "chrome"
        || stripped.starts_with("chrome-")
        || stripped == "com.google.chrome"
        || stripped == "com.android.chrome"
    {
        return "google-chrome".into();
    }
    if stripped == "chromium"
        || stripped.starts_with("chromium-")
        || stripped == "org.chromium.chromium"
        || stripped == "headless_shell"
    {
        return "chromium".into();
    }
    if stripped == "brave"
        || stripped == "brave-browser"
        || stripped.starts_with("brave-")
        || stripped == "com.brave.browser"
    {
        return "brave-browser".into();
    }
    if stripped == "microsoft-edge"
        || stripped.starts_with("microsoft-edge-")
        || stripped == "msedge"
        || stripped == "com.microsoft.edge"
        || stripped == "com.microsoft.emmx"
    {
        return "microsoft-edge".into();
    }
    if stripped == "zen" || stripped.starts_with("zen-") || stripped == "app.zen_browser.zen" {
        return "zen".into();
    }
    if stripped == "librewolf"
        || stripped.starts_with("librewolf-")
        || stripped == "io.gitlab.librewolf-community"
    {
        return "librewolf".into();
    }

    let cleaned = stripped
        .strip_suffix("-bin")
        .or_else(|| stripped.strip_suffix("-stable"))
        .unwrap_or(stripped);
    cleaned.to_owned()
}

/// Returns `true` if `app` is a browser according to the catalogue or its
/// canonical browser family.
pub(crate) fn is_browser(catalog: &Catalog, app: &str) -> bool {
    if catalog.is_browser(app) {
        return true;
    }
    let canon = canonical_browser(app);
    catalog.is_browser(&canon)
        || matches!(
            canon.as_str(),
            "firefox"
                | "google-chrome"
                | "chromium"
                | "brave-browser"
                | "microsoft-edge"
                | "zen"
                | "librewolf"
        )
}

/// Whether the browser extension can enforce this action inside the page.
pub(crate) fn browser_can_enforce(action: &Action) -> bool {
    matches!(
        action,
        Action::Block { .. }
            | Action::HideSection
            | Action::Wait { .. }
            | Action::Intent
            | Action::Inform
    )
}

/// Whether `action` is a device-wide state action handled by the OS platform
/// rather than in-page by the browser extension.
pub(crate) fn is_device_wide(action: &Action) -> bool {
    matches!(
        action,
        Action::LockOut { .. }
            | Action::Grayscale
            | Action::HoldNotifications
            | Action::SlowNetwork { .. }
    )
}

/// Effective silence window (in milliseconds) for a browser extension under a
/// rule's `on_silence.after_ms`: at most `DEFAULT_BROWSER_SILENCE_MS` (150 s),
/// or shorter if the rule asks for a shorter threshold.
pub(crate) fn silence_threshold_ms(rule_after_ms: u64) -> i64 {
    DEFAULT_BROWSER_SILENCE_MS.min(i64::try_from(rule_after_ms).unwrap_or(i64::MAX))
}

/// Checks whether a focused browser is currently extension-silent under a
/// threshold of `threshold_ms`.
pub(crate) fn silence_reason(
    state: Option<&BrowserState>,
    now: TimeMs,
    threshold_ms: i64,
) -> Option<SilenceReason> {
    let Some(state) = state else {
        return Some(SilenceReason::NoHeartbeat);
    };
    let (Some(hb), Some(hb_at)) = (&state.last_heartbeat, state.last_heartbeat_at) else {
        return Some(SilenceReason::NoHeartbeat);
    };
    if now.since(hb_at) > threshold_ms {
        return Some(SilenceReason::NoHeartbeat);
    }
    if !hb.enabled {
        return Some(SilenceReason::ExtensionDisabled);
    }
    if !hb.incognito_allowed {
        let cleared = state
            .last_observation
            .as_ref()
            .is_none_or(|obs| obs.domain.is_none());
        if cleared {
            return Some(SilenceReason::UnmonitoredPrivateWindow);
        }
    }
    None
}

/// Whether the browser extension has a live, enabled heartbeat right now
/// (ignoring private-window focus clearing). Used to decide whether to clear
/// stale domain observations when heartbeats go silent.
pub(crate) fn heartbeat_healthy(state: Option<&BrowserState>, now: TimeMs) -> bool {
    let Some(state) = state else {
        return false;
    };
    let (Some(hb), Some(hb_at)) = (&state.last_heartbeat, state.last_heartbeat_at) else {
        return false;
    };
    hb.enabled && now.since(hb_at) <= DEFAULT_BROWSER_SILENCE_MS
}

/// Whether a block rule's target could be reached through a browser.
pub(crate) fn target_reachable_via_browser(
    target: &Target,
    browser_app: &str,
    labeler: &Labeler,
) -> bool {
    let canon = canonical_browser(browser_app);
    match target {
        Target::AllExcept(except) => !except
            .iter()
            .any(|m| matches!(m, Matcher::App(a) if canonical_browser(a) == canon)),
        Target::Any(matchers) => matchers
            .iter()
            .any(|m| matcher_reachable_via_browser(m, labeler)),
    }
}

/// Whether a matcher could name a site: services and categories with no
/// site in the catalogue or the account's mappings (the phone, the clock)
/// can't. One the catalogue doesn't know could, so it fails closed.
fn matcher_reachable_via_browser(matcher: &Matcher, labeler: &Labeler) -> bool {
    match matcher {
        Matcher::Domain(_) | Matcher::Section { .. } => true,
        Matcher::Service(service) => labeler.may_name_a_site(&Label::Service(service.clone())),
        Matcher::Category(category) => labeler.may_name_a_site(&Label::Category(category.clone())),
        Matcher::App(_) | Matcher::Device(_) | Matcher::Local { .. } => false,
    }
}

/// Builds a synthetic [`Usage`] matching `rule.target` so silent browser time
/// drains `SilencePolicy::CountAsUsage` aggregates. Returns `None` when the
/// browser's own usage event already matches the target (e.g. `AllExcept`).
pub(crate) fn synthetic_usage_for_rule(
    rule: &Rule,
    browser_app: &str,
    seconds: u32,
    labeler: &Labeler,
) -> Option<Usage> {
    let Target::Any(matchers) = &rule.target else {
        // `AllExcept` already matches the browser app's real `core/usage` event.
        return None;
    };
    for matcher in matchers {
        match matcher {
            Matcher::Domain(domain) => {
                let labels = labeler.own(Some(browser_app), Some(domain));
                return Some(Usage {
                    seconds,
                    app: Some(browser_app.to_owned()),
                    domain: Some(domain.clone()),
                    service: labels.service,
                    category: labels.category,
                    ..Usage::default()
                });
            }
            Matcher::Section { service, section } => {
                let category = Catalog::builtin()
                    .category_of_service(service)
                    .map(str::to_owned);
                return Some(Usage {
                    seconds,
                    app: Some(browser_app.to_owned()),
                    service: Some(service.clone()),
                    category,
                    section: Some(section.clone()),
                    ..Usage::default()
                });
            }
            Matcher::Service(service) if matcher_reachable_via_browser(matcher, labeler) => {
                let category = Catalog::builtin()
                    .category_of_service(service)
                    .map(str::to_owned);
                return Some(Usage {
                    seconds,
                    app: Some(browser_app.to_owned()),
                    service: Some(service.clone()),
                    category,
                    ..Usage::default()
                });
            }
            Matcher::Category(category) if matcher_reachable_via_browser(matcher, labeler) => {
                return Some(Usage {
                    seconds,
                    app: Some(browser_app.to_owned()),
                    category: Some(category.clone()),
                    ..Usage::default()
                });
            }
            _ => {}
        }
    }
    None
}

/// Builds the [`BrowserDecision`] returned by `POST /v1/browser/observation`.
pub(crate) fn build_decision(
    engine: &Engine,
    facts: &Facts,
    now: &Now,
    labeler: &Labeler,
    obs: &BrowserObservation,
    block_ends: impl Fn(&killjoy_model::RuleId) -> Option<TimeMs>,
) -> BrowserDecision {
    let labels = labeler.own(Some(&obs.browser), obs.domain.as_deref());
    let activity = Activity {
        app: Some(obs.browser.clone()),
        domain: obs.domain.clone(),
        service: labels.service,
        category: labels.category,
        section: obs.section.clone(),
        local: None,
    };

    let all_rules = engine.rules(facts, now);
    let decision = engine.decide(facts, now, &activity);

    let mut restrictions = Vec::with_capacity(decision.restrictions.len());
    for r in decision.restrictions {
        let state = all_rules.iter().find(|rs| rs.rule.id == r.rule);
        let (name, reason, ends_at) = match state {
            Some(rs) => {
                let ends = compute_ends_at(rs, block_ends(&rs.rule.id));
                (
                    rs.rule.name.clone(),
                    Some(describe_reason(&rs.rule.when)),
                    ends,
                )
            }
            None => (String::new(), Some("Blocked by rule".into()), None),
        };
        restrictions.push(BrowserRestriction {
            rule: r.rule,
            name,
            reason,
            action: r.action,
            ends_at,
        });
    }

    let hidden_sections = compute_hidden_sections(engine, facts, now, &all_rules, &activity);

    BrowserDecision {
        allowed: restrictions.is_empty(),
        activity,
        restrictions,
        hidden_sections,
    }
}

fn compute_ends_at(rs: &RuleState, stepped: Option<TimeMs>) -> Option<TimeMs> {
    let mut best = stepped;
    if let Condition::Between { to, .. } = &rs.rule.when {
        best = Some(best.map_or(*to, |b| b.min(*to)));
    }
    if let Some(retiring_at) = rs.retiring_at {
        best = Some(best.map_or(retiring_at, |b| b.min(retiring_at)));
    }
    best
}

fn describe_reason(condition: &Condition) -> String {
    match condition {
        Condition::Aggregate(agg) if agg.window == Window::Day => "Daily limit reached".into(),
        Condition::Aggregate(_) => "Usage limit reached".into(),
        Condition::Between { .. } => "Focus session".into(),
        Condition::Schedule(_) => "Scheduled block".into(),
        Condition::Context(_) => "Context restriction".into(),
        Condition::Device(_) => "Device restriction".into(),
        Condition::Place(p) => format!("Blocked at {}", p.name),
        Condition::All(parts) | Condition::Any(parts) => parts
            .first()
            .map(describe_reason)
            .unwrap_or_else(|| "Blocked by rule".into()),
        _ => "Blocked by rule".into(),
    }
}

/// Finds sections on `activity.service` that active `hide_section` blocks want
/// hidden via CSS (even when the user is currently on another page of that
/// service, such as the home feed).
fn compute_hidden_sections(
    engine: &Engine,
    facts: &Facts,
    now: &Now,
    all_rules: &[RuleState],
    activity: &Activity,
) -> Vec<String> {
    let Some(svc) = &activity.service else {
        return Vec::new();
    };
    let mut sections = BTreeSet::new();
    for rs in all_rules {
        if rs.rule.kind != RuleKind::Block || !rs.in_force || rs.retired || !rs.applies_here {
            continue;
        }
        if !wants_hide_section(&rs.rule.action) {
            continue;
        }
        if let Target::Any(matchers) = &rs.rule.target {
            for matcher in matchers {
                if let Matcher::Section { service, section } = matcher {
                    if service != svc {
                        continue;
                    }
                    let probe = Activity {
                        app: activity.app.clone(),
                        domain: activity.domain.clone(),
                        service: Some(svc.clone()),
                        category: activity.category.clone(),
                        section: Some(section.clone()),
                        local: None,
                    };
                    let dec = engine.decide(facts, now, &probe);
                    if dec.restrictions.iter().any(|r| r.rule == rs.rule.id) {
                        sections.insert(section.clone());
                    }
                }
            }
        }
    }
    sections.into_iter().collect()
}

/// Returns `true` if `Action::HideSection` is the first browser-enforceable
/// action, or appears ahead of `Action::Block` in `actions`.
fn wants_hide_section(actions: &[Action]) -> bool {
    let first_browser = actions.iter().find(|a| browser_can_enforce(a));
    if matches!(first_browser, Some(Action::HideSection)) {
        return true;
    }
    for action in actions {
        match action {
            Action::HideSection => return true,
            Action::Block { .. } => return false,
            _ => {}
        }
    }
    false
}

/// Returns the earliest future time when a focused browser's healthy heartbeat
/// would go stale under any live block rule's silence policy, so the node's
/// run loop wakes up on time.
pub(crate) fn next_silence_deadline(
    state: Option<&BrowserState>,
    now: TimeMs,
    rules: &[RuleState],
    browser_app: &str,
    labeler: &Labeler,
) -> Option<TimeMs> {
    let state = state?;
    let (Some(hb), Some(hb_at)) = (&state.last_heartbeat, state.last_heartbeat_at) else {
        return None;
    };
    if !hb.enabled {
        return None;
    }
    let mut earliest: Option<TimeMs> = None;
    for rs in rules {
        if rs.rule.kind != RuleKind::Block
            || rs.retired
            || !rs.applies_here
            || rs.rule.on_silence.policy == SilencePolicy::Ignore
            || !target_reachable_via_browser(&rs.rule.target, browser_app, labeler)
        {
            continue;
        }
        let threshold = silence_threshold_ms(rs.rule.on_silence.after_ms);
        let deadline = hb_at.plus(threshold + 1);
        if deadline > now {
            earliest = Some(earliest.map_or(deadline, |e| e.min(deadline)));
        }
    }
    earliest
}

#[cfg(test)]
mod tests {
    use super::*;
    use killjoy_model::{Mapping, MappingOp};

    #[test]
    fn the_catalogue_says_which_services_and_categories_have_sites() {
        let mut labeler = Labeler::new(Catalog::builtin());
        let reachable = |labeler: &Labeler, m: Matcher| {
            target_reachable_via_browser(&Target::Any(vec![m]), "firefox", labeler)
        };
        let service = |s: &str| Matcher::Service(s.into());
        let category = |c: &str| Matcher::Category(c.into());
        // No website in the catalogue.
        for name in ["signal", "maps", "phone", "clock", "osmand"] {
            assert!(!reachable(&labeler, service(name)), "{name}");
        }
        assert!(!reachable(&labeler, category("essential")));
        // Sites, and names the catalogue doesn't know, which fail closed.
        for name in ["youtube", "waze", "someones-own-service"] {
            assert!(reachable(&labeler, service(name)), "{name}");
        }
        assert!(reachable(&labeler, category("navigation")), "waze.com");
        assert!(reachable(&labeler, category("video")));
        assert!(reachable(&labeler, category("made-up")));
        assert!(!reachable(&labeler, Matcher::App("org.signal".into())));

        // A mapping can put a site under a service that has none.
        let map = |member: Matcher, label: Label| Mapping {
            op: MappingOp::Add,
            member,
            label,
        };
        labeler.add(
            TimeMs(1),
            EventId::new_unchecked("e1"),
            map(
                Matcher::App("org.example.clock".into()),
                Label::Service("clock".into()),
            ),
        );
        assert!(!reachable(&labeler, service("clock")), "an app is no site");
        labeler.add(
            TimeMs(2),
            EventId::new_unchecked("e2"),
            map(
                Matcher::Domain("time.example".into()),
                Label::Category("essential/time".into()),
            ),
        );
        assert!(reachable(&labeler, category("essential")));
        assert!(!reachable(&labeler, service("clock")));
    }

    #[test]
    fn canonicalizes_browser_names_across_compositors() {
        assert_eq!(canonical_browser("Firefox"), "firefox");
        assert_eq!(canonical_browser("org.mozilla.firefox.desktop"), "firefox");
        assert_eq!(canonical_browser("firefox-esr"), "firefox");
        assert_eq!(canonical_browser("Google-chrome"), "google-chrome");
        assert_eq!(canonical_browser("google-chrome-stable"), "google-chrome");
        assert_eq!(canonical_browser("chrome"), "google-chrome");
        assert_eq!(canonical_browser("Chromium"), "chromium");
        assert_eq!(canonical_browser("chromium-browser"), "chromium");
        assert_eq!(canonical_browser("Brave-browser"), "brave-browser");
        assert_eq!(canonical_browser("brave"), "brave-browser");
        assert_eq!(canonical_browser("zen-bin"), "zen");
        assert_eq!(canonical_browser("librewolf"), "librewolf");
        assert_eq!(canonical_browser("msedge"), "microsoft-edge");
        assert!(is_browser(Catalog::builtin(), "Google-chrome"));
        assert!(is_browser(
            Catalog::builtin(),
            "org.mozilla.firefox.desktop"
        ));
        assert!(!is_browser(Catalog::builtin(), "org.example.notes"));
    }

    #[test]
    fn silence_detects_missing_stale_disabled_and_unmonitored_private() {
        let t0 = TimeMs(1_000_000);
        assert_eq!(
            silence_reason(None, t0, DEFAULT_BROWSER_SILENCE_MS),
            Some(SilenceReason::NoHeartbeat)
        );

        let mut st = BrowserState {
            last_heartbeat: Some(BrowserHeartbeat {
                browser: "firefox".into(),
                enabled: true,
                incognito_allowed: true,
                extension_version: Some("0.1.0".into()),
                at: t0,
            }),
            last_heartbeat_at: Some(t0),
            last_observation: None,
            last_observation_at: None,
            last_diagnostic: None,
            last_silence_receipt: None,
        };
        assert_eq!(silence_reason(Some(&st), t0.plus(60_000), 150_000), None);
        assert_eq!(
            silence_reason(Some(&st), t0.plus(150_001), 150_000),
            Some(SilenceReason::NoHeartbeat)
        );
        // Rule with shorter threshold triggers sooner.
        assert_eq!(
            silence_reason(Some(&st), t0.plus(31_000), 30_000),
            Some(SilenceReason::NoHeartbeat)
        );

        // Disabled extension is silent immediately.
        st.last_heartbeat.as_mut().unwrap().enabled = false;
        assert_eq!(
            silence_reason(Some(&st), t0.plus(1_000), 150_000),
            Some(SilenceReason::ExtensionDisabled)
        );

        // Enabled, incognito_allowed=false, with cleared observation -> unmonitored private window.
        st.last_heartbeat.as_mut().unwrap().enabled = true;
        st.last_heartbeat.as_mut().unwrap().incognito_allowed = false;
        assert_eq!(
            silence_reason(Some(&st), t0.plus(1_000), 150_000),
            Some(SilenceReason::UnmonitoredPrivateWindow)
        );
        // Once a domain observation is active, not silent.
        st.last_observation = Some(BrowserObservation {
            browser: "firefox".into(),
            domain: Some("example.com".into()),
            section: None,
            title: None,
            at: t0.plus(1_000),
            incognito: false,
            audible: false,
            video: false,
        });
        assert_eq!(silence_reason(Some(&st), t0.plus(1_000), 150_000), None);
    }
}
