// Killjoy toolbar popup (`popup.html`).
// Small and fast, using the shared Killjoy tokens and voice.

import "../../web/src/styles.css";
import "./ui/popup.css";
import { render } from "preact";
import { useEffect, useState } from "preact/hooks";
import { ApiError } from "../../web/src/api/client";
import type { Decision, RuleState, Status, UsageSummary } from "../../web/src/api/types";
import { conditionText, progressText, stateText } from "../../web/src/lib/describe";
import { duration, relative } from "../../web/src/lib/format";
import { browserZone, dayStart } from "../../web/src/lib/time";
import { Mark } from "../../web/src/mark.gen";
import { Meter, TotalFigure } from "../../web/src/ui/common";
import type { PopupStateResponse } from "./background";
import { isAllowedIncognitoAccess, queryTabs } from "./browser-api";
import {
  ExtensionApi,
  getExtensionMode,
  openKilljoyApp,
  openServiceDashboard,
  sendRuntimeMessage,
  type KilljoyModeResponse,
} from "./ext-api";
import { classifyUrl } from "./url";

const extApi = new ExtensionApi();
const DISTRACTIONS = [
  { category: "social" },
  { category: "video" },
  { category: "games" },
  { category: "news" },
  { category: "shopping" },
];

interface LivePopupData {
  mode: KilljoyModeResponse;
  status: Status | null;
  todaySeconds: number | null;
  deviceCount: number;
  tabDomain: string | null;
  tabService: string | null;
  tabSection: string | null;
  decision: Decision | null;
  rules: RuleState[] | null;
  incognitoAllowed: boolean;
  offlineMessage: string | null;
}

type QuickPanel = null | "focus" | "lock";

function formatShortDuration(seconds: number): string {
  if (seconds < 60) return `${seconds}s`;
  return duration(seconds);
}

function PopupRoot() {
  const [unavailable, setUnavailable] = useState(false);
  const [loading, setLoading] = useState(true);
  const [mode, setMode] = useState<KilljoyModeResponse>({ mode: "none" });
  const [live, setLive] = useState<LivePopupData | null>(null);
  const [serviceState, setServiceState] = useState<PopupStateResponse | null>(null);

  const loadLive = async (resolvedMode: KilljoyModeResponse) => {
    const [tabs, incognitoAllowed] = await Promise.all([
      queryTabs({ active: true, currentWindow: true }),
      isAllowedIncognitoAccess(),
    ]);
    const activeTab = tabs[0];
    const classified = activeTab?.url ? classifyUrl(activeTab.url) : null;
    const tabDomain = classified?.domain ?? null;
    const tabSection = classified?.section ?? null;
    const tabService = classified?.service ?? null;

    try {
      const s = await extApi.status();
      const tz = s.zone ?? browserZone();
      const from = dayStart(s.now, tz);
      const [summaryRes, rulesRes, devicesRes, decideRes] = await Promise.all([
        extApi.usageSummary(from, s.now + 60_000, "category").catch(() => null as UsageSummary | null),
        extApi.rules().catch(() => null),
        extApi.devices().catch(() => ({ devices: [] })),
        tabDomain ? extApi.decide({ domain: tabDomain }).catch(() => null) : Promise.resolve(null),
      ]);
      const myDevices = devicesRes.devices.filter(
        (d) => d.kind === "device" && d.valid && d.person === s.person,
      );
      setLive({
        mode: resolvedMode,
        status: s,
        todaySeconds: summaryRes?.total_seconds ?? null,
        deviceCount: Math.max(1, myDevices.length),
        tabDomain,
        tabService: decideRes?.activity.service ?? tabService,
        tabSection: decideRes?.activity.section ?? tabSection,
        decision: decideRes,
        rules: rulesRes?.rules ?? null,
        incognitoAllowed,
        offlineMessage: null,
      });
    } catch (err) {
      const msg = err instanceof ApiError ? err.message : "Killjoy isn’t answering.";
      setLive({
        mode: resolvedMode,
        status: null,
        todaySeconds: null,
        deviceCount: 1,
        tabDomain,
        tabService,
        tabSection,
        decision: null,
        rules: [],
        incognitoAllowed,
        offlineMessage: msg,
      });
    }
  };

  useEffect(() => {
    void (async () => {
      const detected = await getExtensionMode();
      if (!detected) throw new Error("No response from Killjoy");
      setMode(detected);
      if (detected.mode === "device") {
        await loadLive(detected);
      } else if (detected.mode === "service") {
        // In service mode `killjoy/api` is intentionally disabled and `get_popup_state`
        // reads summary state from `killjoy native-host`.
        const resp = await sendRuntimeMessage<PopupStateResponse>({ type: "get_popup_state" });
        if (resp && typeof resp === "object" && "connection" in resp) {
          setServiceState(resp);
        } else {
          setServiceState({
            connection: "service_unavailable",
            connectionMessage: "Killjoy service isn’t running.",
            browser: null,
            incognitoAllowed: await isAllowedIncognitoAccess(),
            currentDomain: null,
            currentService: null,
            currentSection: null,
            todaySeconds: null,
            serviceVersion: null,
            deviceName: null,
            signedIn: null,
            accountUrl: detected.service_dashboard ?? null,
            rules: [],
          });
        }
      }
    })().catch(() => setUnavailable(true)).finally(() => setLoading(false));
  }, []);

  if (unavailable) {
    return (
      <div class="popup">
        <p role="alert">Couldn’t connect to Killjoy. Check that the extension is running.</p>
        <button class="button" onClick={() => location.reload()}>Try again</button>
      </div>
    );
  }

  if (loading) {
    return (
      <div class="popup">
        <header class="popup-head">
          <div class="popup-brand">
            <Mark />
            <span>Killjoy</span>
          </div>
          <span role="status" id="status-label" class="popup-status muted">
            Connecting…
          </span>
        </header>
      </div>
    );
  }

  if (mode.mode === "service" && serviceState) {
    return <ServicePopup mode={mode} state={serviceState} />;
  }

  if (mode.mode === "none" || !live) {
    return <FirstRunPopup />;
  }

  return <LivePopup data={live} onRefresh={() => void loadLive(live.mode)} />;
}

// ------------------------------------------------------------------ Mode "none"

function FirstRunPopup() {
  return (
    <div class="popup" data-mode="none">
      <header class="popup-head">
        <div class="popup-brand">
          <Mark />
          <span>Killjoy</span>
        </div>
        <span id="status-label" class="popup-status muted">
          Not set up
        </span>
      </header>
      <div class="popup-section">
        <p class="popup-lead">
          You tell it when to stop you, and it does, however you feel about that at the time.
        </p>
      </div>
      <div class="popup-footer">
        <button
          type="button"
          class="button primary full"
          onClick={() => {
            void openKilljoyApp("#/onboarding");
            window.close();
          }}
        >
          Set up Killjoy
        </button>
      </div>
    </div>
  );
}

// ------------------------------------------------------- Mode "device" | "service"

function LivePopup({ data, onRefresh }: { data: LivePopupData; onRefresh: () => void }) {
  const { mode, status, todaySeconds, deviceCount, tabDomain, tabService, tabSection, decision, rules, incognitoAllowed, offlineMessage } = data;
  const [quick, setQuick] = useState<QuickPanel>(null);
  const [focusMin, setFocusMin] = useState(50);
  const [lockMin, setLockMin] = useState(60);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const tz = status?.zone ?? browserZone();
  const now = status?.now ?? Date.now();
  const ctx = { zone: tz, now, person: status?.person };

  // Status label for header (keep pink on the notice below when a warning is shown,
  // so at most one thing in the popup is pink).
  let statusText = "Connected";
  let statusTone: "ink" | "sun" | "pink" | "muted" = "ink";
  if (offlineMessage) {
    statusText = "Not answering";
    statusTone = "muted";
  } else if (status?.account?.revoked) {
    statusText = "Removed";
    statusTone = "muted";
  } else if (status?.account && !status.account.connected) {
    statusText = "Not syncing";
    statusTone = "sun";
  } else if (!status?.account) {
    statusText = "This browser";
    statusTone = "muted";
  }

  // Honest warning lines when something is wrong
  const warnings: { title: string; detail: string; tone: "pink" | "sun" }[] = [];
  if (offlineMessage) {
    warnings.push({
      title: "Killjoy isn’t answering",
      detail: offlineMessage,
      tone: "pink",
    });
  } else if (status?.account?.revoked) {
    warnings.push({
      title: "Removed from account",
      detail: "Existing rules still apply locally, and syncing is stopped.",
      tone: "pink",
    });
  } else if (status?.account && !status.account.connected) {
    warnings.push({
      title: "Not syncing",
      detail: status.account.last_heard
        ? `Rules still apply here. Last connected ${relative(status.account.last_heard, now)}.`
        : "Rules still apply here. Changes will sync when you reconnect.",
      tone: "sun",
    });
  } else if (!status?.account) {
    warnings.push({
      title: "Not signed in",
      detail: "Rules apply in this browser only until you sign in or pair.",
      tone: "sun",
    });
  }

  // Active restrictions on the tab in front
  const liveRules = (rules ?? []).filter((r) => r.retired === undefined && !r.awaiting_acceptance);
  const restrictingRules = (decision?.restrictions ?? []).map((res) => {
    const found = liveRules.find((r) => r.rule.id === res.rule);
    return {
      id: res.rule,
      name: found?.rule.name || "Active rule",
      why: found
        ? found.unreadable
          ? "Newer rule version"
          : found.progress
            ? progressText(found.rule, found.progress, ctx).summary
            : conditionText(found.rule.when ?? "always", ctx)
        : "Blocked by rule",
    };
  });

  // Nearest limits with progress (sorted by fraction descending, in-force first)
  const limits = liveRules
    .filter((r) => r.rule.kind === "block" && r.progress && r.progress.limit > 0)
    .sort((a, b) => {
      if (a.in_force !== b.in_force) return a.in_force ? -1 : 1;
      const fa = a.progress!.value / a.progress!.limit;
      const fb = b.progress!.value / b.progress!.limit;
      return fb - fa;
    })
    .slice(0, 3);

  const startFocus = async () => {
    setBusy(true);
    setActionError(null);
    setFeedback(null);
    try {
      await extApi.addFromTemplate({
        template: "focus_session",
        params: {
          name: "Focus",
          target: { any: DISTRACTIONS },
          duration_ms: focusMin * 60_000,
        },
      });
      setQuick(null);
      setFeedback(`Focus session started for ${focusMin} min.`);
      onRefresh();
    } catch (err) {
      setActionError(err instanceof ApiError ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const startLock = async () => {
    setBusy(true);
    setActionError(null);
    setFeedback(null);
    try {
      await extApi.addFromTemplate({
        template: "lock_now",
        params: {
          name: "Lock now",
          duration_ms: lockMin * 60_000,
          allow: [],
        },
      });
      setQuick(null);
      setFeedback(`Browser locked for ${lockMin} min.`);
      onRefresh();
    } catch (err) {
      setActionError(err instanceof ApiError ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const openApp = (hash = "#/today") => {
    void openKilljoyApp(hash);
    window.close();
  };

  return (
    <div class="popup" data-mode={mode.mode}>
      <header class="popup-head">
        <div class="popup-brand">
          <Mark />
          <span>Killjoy</span>
        </div>
        <span id="status-label" class={`popup-status ${statusTone}`}>
          {statusText}
        </span>
      </header>

      {warnings.map((w, idx) => (
        <div key={idx} class="popup-notice" role="status">
          <div class={`popup-notice-title ${w.tone}`}>{w.title}</div>
          <div class="popup-notice-detail">{w.detail}</div>
        </div>
      ))}

      {(offlineMessage || !rules || todaySeconds === null || (tabDomain && !decision)) && (
        <div class="popup-quiet-note">
          {!offlineMessage && !rules && <p role="status">Couldn’t load your rules.</p>}
          <button class="link-button" onClick={() => location.reload()}>Try again</button>
        </div>
      )}

      {!incognitoAllowed && !offlineMessage && (
        <div class="popup-quiet-note">
          Private windows aren’t enabled in extension settings.
        </div>
      )}

      {!offlineMessage && (
        <>
          <section class="popup-section popup-hero" aria-label="Today">
            {todaySeconds === null
              ? <p role="status">Screen time unavailable</p>
              : <TotalFigure seconds={todaySeconds} compact />}
            <div class="popup-sub">
              {deviceCount > 1 ? `Across ${deviceCount} devices today` : "Screen time today"}
            </div>
          </section>

          <section class="popup-section" aria-label="Current tab">
            <div class="popup-row-head">
              <span class="popup-site" id="site-name">
                {tabDomain ?? "No website"}
              </span>
              {(tabService || tabSection) && (
                <span class="popup-site-meta" id="site-meta">
                  {[tabService, tabSection].filter(Boolean).join(" · ")}
                </span>
              )}
            </div>
            {tabDomain ? (
              !decision ? (
                <p class="popup-quiet" role="status">Couldn’t check this site.</p>
              ) : restrictingRules.length > 0 ? (
                <ul class="popup-restrictions">
                  {restrictingRules.map((r) => (
                    <li key={r.id}>
                      <button
                        type="button"
                        class="popup-link-row"
                        onClick={() => openApp(`#/rules/${r.id}`)}
                      >
                        <span class="popup-restrict-title">{r.name}</span>
                        <span class="popup-restrict-why">{r.why}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              ) : (
                <p class="popup-quiet">Not restricted.</p>
              )
            ) : (
              <p class="popup-quiet">Open a website to see what applies.</p>
            )}
          </section>

          {limits.length > 0 && (
            <section class="popup-section" aria-label="Nearest limits">
              <div class="popup-heading">Limits</div>
              <ul class="popup-limits">
                {limits.map((r) => {
                  const prog = progressText(r.rule, r.progress!, ctx);
                  const holding = r.in_force || r.progress!.value >= r.progress!.limit;
                  const st = stateText(r, ctx);
                  return (
                    <li key={r.rule.id}>
                      <button
                        type="button"
                        class="popup-limit-row"
                        onClick={() => openApp(`#/rules/${r.rule.id}`)}
                      >
                        <div class="popup-limit-top">
                          <span class="popup-limit-name">{r.rule.name || "Daily limit"}</span>
                          <span class={`popup-limit-val num${holding ? " holding" : ""}`}>
                            {prog.summary.replace(/ used$/, "")}
                          </span>
                        </div>
                        <Meter
                          fraction={r.progress!.value / r.progress!.limit}
                          holding={holding}
                        />
                        {holding && <div class="popup-limit-state">{st.label}</div>}
                      </button>
                    </li>
                  );
                })}
              </ul>
            </section>
          )}

          <section class="popup-section" aria-label="Quick actions">
            <div class="popup-quick-row">
              <button
                type="button"
                class={`button small${quick === "focus" ? " primary" : ""}`}
                onClick={() => {
                  setQuick(quick === "focus" ? null : "focus");
                  setActionError(null);
                  setFeedback(null);
                }}
              >
                Focus session
              </button>
              <button
                type="button"
                class={`button small${quick === "lock" ? " primary" : ""}`}
                onClick={() => {
                  setQuick(quick === "lock" ? null : "lock");
                  setActionError(null);
                  setFeedback(null);
                }}
              >
                Lock now
              </button>
              {tabDomain && (
                <button
                  type="button"
                  class="button quiet small"
                  onClick={() => openApp("#/rules/new/daily_limit")}
                >
                  Limit site
                </button>
              )}
            </div>

            {quick === "focus" && (
              <div class="popup-quick-panel">
                <p class="popup-quiet">
                  Blocks distractions immediately and can’t be ended early.
                </p>
                <div class="popup-chips">
                  {[25, 50, 90].map((m) => (
                    <button
                      key={m}
                      type="button"
                      class={`button small${focusMin === m ? " primary" : ""}`}
                      onClick={() => setFocusMin(m)}
                    >
                      {m}m
                    </button>
                  ))}
                </div>
                <button
                  type="button"
                  class="button primary full"
                  disabled={busy}
                  onClick={() => void startFocus()}
                >
                  {busy ? "Starting…" : `Start ${focusMin}m focus`}
                </button>
              </div>
            )}

            {quick === "lock" && (
              <div class="popup-quick-panel">
                <p class="popup-quiet">
                  Blocks every website until the timer ends and can’t be ended early.
                </p>
                <div class="popup-chips">
                  {[30, 60, 120].map((m) => (
                    <button
                      key={m}
                      type="button"
                      class={`button small${lockMin === m ? " primary" : ""}`}
                      onClick={() => setLockMin(m)}
                    >
                      {m >= 60 ? `${m / 60}h` : `${m}m`}
                    </button>
                  ))}
                </div>
                <button
                  type="button"
                  class="button primary full"
                  disabled={busy}
                  onClick={() => void startLock()}
                >
                  {busy ? "Locking…" : `Lock for ${lockMin >= 60 ? `${lockMin / 60}h` : `${lockMin}m`}`}
                </button>
              </div>
            )}

            {feedback && (
              <p class="popup-feedback" role="status">
                {feedback}
              </p>
            )}
            {actionError && (
              <p class="error-text" role="alert" style={{ marginTop: "8px" }}>
                {actionError}
              </p>
            )}
          </section>
        </>
      )}

      <footer class="popup-footer">
        <button
          type="button"
          class="button primary full"
          onClick={() => openApp("#/today")}
        >
          Open Killjoy
        </button>
      </footer>
    </div>
  );
}

// ---------------------------------------------- Mode "service" (desktop killjoyd)

function ServicePopup({
  mode,
  state,
}: {
  mode: KilljoyModeResponse;
  state: PopupStateResponse;
}) {
  const statusLabel =
    state.connection === "connected"
      ? "Connected"
      : state.connection === "service_unavailable"
        ? "Killjoy service not running"
        : state.connection === "host_disconnected"
          ? "Native host unavailable"
          : "Connecting…";

  const statusTone = state.connection === "connected" ? "ink" : "muted";

  const dashboardUrl = mode.service_dashboard ?? state.accountUrl ?? undefined;

  const openDashboard = () => {
    void openServiceDashboard(dashboardUrl).then((opened) => {
      if (!opened) {
        void openKilljoyApp("#/today");
      }
      window.close();
    });
  };

  return (
    <div class="popup" data-mode="service">
      <header class="popup-head">
        <div class="popup-brand">
          <Mark />
          <span>Killjoy</span>
        </div>
        <span id="status-label" class={`popup-status ${statusTone}`}>
          {statusLabel}
        </span>
      </header>

      {mode.replaced_device && (
        <div class="popup-notice" role="alert" data-testid="replaced-device-notice">
          <div class="popup-notice-title sun">Desktop service took over</div>
          <div class="popup-notice-detail">{mode.replaced_device.message}</div>
        </div>
      )}

      {state.connection !== "connected" && (
        <div class="popup-notice" role="status">
          <div class="popup-notice-title pink">{statusLabel}</div>
          <div class="popup-notice-detail" id="status-detail">
            {state.connectionMessage}
            <button class="link-button" onClick={() => location.reload()}>Try again</button>
          </div>
        </div>
      )}

      {!state.incognitoAllowed && (
        <div id="incognito-warning" class="popup-quiet-note">
          Private windows aren’t enabled in extension settings.
        </div>
      )}

      <section class="popup-section popup-hero">
        {state.todaySeconds !== null ? (
          <TotalFigure seconds={state.todaySeconds} compact />
        ) : (
          <div id="today-time" class="popup-empty-num">
            —
          </div>
        )}
        <div class="popup-sub">
          {state.deviceName ? `${state.deviceName} · today` : "Today"}
        </div>
      </section>

      <section class="popup-section">
        <div class="popup-row-head">
          <span class="popup-site" id="site-name">
            {state.currentDomain ?? "No website"}
          </span>
          {(state.currentService || state.currentSection) && (
            <span class="popup-site-meta" id="site-meta">
              {[state.currentService, state.currentSection].filter(Boolean).join(" · ")}
            </span>
          )}
        </div>
        {state.rules.length === 0 ? (
          <p class="popup-quiet">
            {!state.currentDomain
              ? "Open a website to inspect matching rules."
              : state.connection !== "connected"
                ? "Waiting for Killjoy service to load rules."
                : "Not restricted."}
          </p>
        ) : (
          <ul id="rules-list" class="popup-restrictions">
            {state.rules.map((r) => (
              <li key={r.id} class="popup-legacy-rule">
                <span class="popup-restrict-title">{r.name}</span>
                <span class={`popup-restrict-why${r.in_force ? "" : " muted"}`}>
                  {r.lifted
                    ? "Open for now"
                    : r.in_force
                      ? r.actions.join(", ") || r.kind
                      : `${r.kind} · inactive`}
                </span>
              </li>
            ))}
          </ul>
        )}
        {state.todaySeconds !== null && (
          <span id="today-time" class="visually-hidden">
            {formatShortDuration(state.todaySeconds)}
          </span>
        )}
      </section>

      <footer class="popup-footer">
        <button type="button" class="button primary full" onClick={openDashboard}>
          Open Killjoy
        </button>
      </footer>
    </div>
  );
}

const root = document.getElementById("popup");
if (root) {
  render(<PopupRoot />, root);
}
