// Killjoy browser extension block page (`blocked.html`).
// Always renders on the night ground (#17102b) in both themes, with the frowning
// mark in sun above a literal statement of what is blocked, until when, the
// rule's name, and only the ways through that rule allows.
// Automatically returns to the saved URL once the rule lifts.

import "../../web/src/styles.css";
import "./ui/blocked.css";
import { render } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { ApiError } from "../../web/src/api/client";
import type { MissingRules, RuleState, Status, WayState } from "../../web/src/api/types";
import { progressText, ruleSentence } from "../../web/src/lib/describe";
import { clock, duration, durationWords } from "../../web/src/lib/format";
import { browserZone } from "../../web/src/lib/time";
import { Mark } from "../../web/src/mark.gen";
import { HoldButton, Meter } from "../../web/src/ui/common";
import {
  ExtensionApi,
  extensionWatch,
  getExtensionMode,
  isEmbeddedInFrame,
  openKilljoyApp,
  sendRuntimeMessage,
  type KilljoyModeResponse,
} from "./ext-api";

const extApi = new ExtensionApi();

function formatRemaining(ms: number): string {
  if (ms <= 0) return "Ending now…";
  const totalSeconds = Math.ceil(ms / 1_000);
  const hours = Math.floor(totalSeconds / 3_600);
  const minutes = Math.floor((totalSeconds % 3_600) / 60);
  const seconds = totalSeconds % 60;
  if (hours > 0) return `${hours}h ${minutes}m ${seconds}s`;
  if (minutes > 0) return `${minutes}m ${seconds}s`;
  return `${seconds}s`;
}

function isNavigableHttpUrl(url: string): boolean {
  try {
    const u = new URL(url);
    return u.protocol === "http:" || u.protocol === "https:";
  } catch {
    return false;
  }
}

function Countdown({ ms }: { ms: number }) {
  const sec = Math.max(0, Math.ceil(ms / 1000));
  const parts: [string, string][] =
    sec >= 3600
      ? [
          [String(Math.floor(sec / 3600)), "h"],
          [String(Math.floor((sec % 3600) / 60)), "min"],
        ]
      : sec >= 60
        ? [
            [String(Math.floor(sec / 60)), "min"],
            [String(sec % 60), "s"],
          ]
        : [[String(sec), "s"]];
  return (
    <div class="hero-figure" style={{ margin: "12px 0 8px" }}>
      {parts.map(([num, unit]) => (
        <span key={unit} style={{ display: "inline-flex", alignItems: "baseline", gap: "6px" }}>
          <span class="hero-num">{num}</span>
          <span class="hero-unit">{unit}</span>
        </span>
      ))}
    </div>
  );
}

interface ParsedParams {
  originalUrl: string;
  ruleId: string | null;
  ruleName: string;
  reason: string;
  domain: string | null;
  section: string | null;
  endsAt: number | null;
  action: string | null;
  waitSeconds: number;
}

function parseParams(): ParsedParams {
  const params = new URLSearchParams(location.search);
  const endsRaw = params.get("ends");
  const endsNum = endsRaw ? Number(endsRaw) : null;
  const secRaw = params.get("seconds");
  const secNum = secRaw ? Number(secRaw) : 0;
  return {
    originalUrl: params.get("url") ?? "",
    ruleId: params.get("rule"),
    ruleName: params.get("name") || params.get("rule") || "Active rule",
    reason: params.get("reason") || "Restricted by a rule you set.",
    domain: params.get("domain"),
    section: params.get("section"),
    endsAt: endsNum !== null && Number.isFinite(endsNum) ? endsNum : null,
    action: params.get("action"),
    waitSeconds: Number.isFinite(secNum) && secNum > 0 ? Math.round(secNum) : 0,
  };
}

function BlockPage() {
  const params = useMemo(parseParams, []);
  const [mode, setMode] = useState<KilljoyModeResponse | null | "loading">("loading");
  const [status, setStatus] = useState<Status | null>(null);
  const [rule, setRule] = useState<RuleState | null>(null);
  const [missingEntry, setMissingEntry] = useState<MissingRules | null>(null);
  const [lifted, setLifted] = useState(false);
  const [liftedUntil, setLiftedUntil] = useState<number | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const returnedRef = useRef(false);
  const recheckTriggeredRef = useRef(false);

  const targetText =
    params.domain && params.section
      ? `${params.domain} (${params.section})`
      : params.domain || "This page";

  const returnToPage = () => {
    if (returnedRef.current) return;
    if (isNavigableHttpUrl(params.originalUrl)) {
      returnedRef.current = true;
      location.replace(params.originalUrl);
    }
  };

  const triggerServiceRecheck = () => {
    void sendRuntimeMessage<{ lifted?: boolean }>({ type: "recheck_blocked_tab" });
  };

  const isMissingRulesBlock = Boolean(params.ruleId?.startsWith("m_"));

  const refreshLive = async () => {
    try {
      const [s, rRes, dRes, relRes] = await Promise.all([
        extApi.status().catch(() => null),
        extApi.rules().catch(() => null),
        params.domain ? extApi.decide({ domain: params.domain }).catch(() => null) : Promise.resolve(null),
        isMissingRulesBlock ? extApi.releases().catch(() => null) : Promise.resolve(null),
      ]);
      if (s) setStatus(s);
      if (isMissingRulesBlock && relRes) {
        const suffix = params.ruleId!.slice(2);
        const matched =
          relRes.missing.find((m) => m.device === `c_${suffix}` || m.device.endsWith(suffix)) ??
          relRes.missing.find((m) => m.blocking) ??
          null;
        setMissingEntry(matched);
      }
      const found =
        params.ruleId && rRes
          ? rRes.rules.find((item) => item.rule.id === params.ruleId) ?? null
          : null;
      if (found) {
        setRule(found);
        const isStillHolding =
          found.retired === undefined && (found.in_force || found.unreadable) && !found.lifted;
        if (!isStillHolding) {
          setLifted(true);
          setLiftedUntil(found.lifted_until ?? null);
          returnToPage();
        }
      } else if (dRes && dRes.allowed && params.action !== "wait" && params.action !== "intent") {
        setLifted(true);
        returnToPage();
      }
    } catch {
      // Keep showing the block page if API is momentarily unavailable.
    }
  };

  useEffect(() => {
    void (async () => {
      const detected = await getExtensionMode();
      setMode(detected);
      if (detected?.mode === "device") {
        await refreshLive();
      }
    })();
  }, []);

  // Subscribe to killjoy/watch for live lifts in both `device` and `service` modes.
  useEffect(() => {
    if (mode === "loading" || mode === null || mode.mode === "none") return;
    if (mode.mode === "service") {
      const stop = extensionWatch(extApi, {
        onOpen: () => {},
        onDown: () => {},
        onMessage: (msg) => {
          if (msg.kind === "rules" || msg.kind === "decision") {
            triggerServiceRecheck();
          }
        },
      });
      const recheck = setInterval(triggerServiceRecheck, 15_000);
      return () => {
        stop();
        clearInterval(recheck);
      };
    }

    const stop = extensionWatch(extApi, {
      onOpen: () => void refreshLive(),
      onDown: () => {},
      onMessage: (msg) => {
        if (msg.kind === "rules" || msg.kind === "decision") {
          void refreshLive();
        }
      },
    });
    const poll = setInterval(() => void refreshLive(), 3_000);
    return () => {
      stop();
      clearInterval(poll);
    };
  }, [mode]);

  // 1-second clock tick for countdowns.
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1_000);
    return () => clearInterval(timer);
  }, []);

  const effectiveEndsAt = rule?.in_force_until ?? params.endsAt;

  useEffect(() => {
    if (effectiveEndsAt !== null && now >= effectiveEndsAt && !recheckTriggeredRef.current) {
      recheckTriggeredRef.current = true;
      if (mode !== "loading" && mode?.mode === "device") {
        void refreshLive();
      } else {
        triggerServiceRecheck();
      }
    }
  }, [now, effectiveEndsAt, mode]);

  const tz = status?.zone ?? browserZone();
  const isDeviceMode = mode !== "loading" && mode?.mode === "device";

  // Friction modes: wait and/or intent (matching BlockActivity.kt `Friction`)
  const ruleActions = rule?.rule.action ?? [];
  const waitAct = ruleActions.find((a): a is { do: "wait"; seconds: number } => a.do === "wait");
  const intentAct = ruleActions.find((a) => a.do === "intent");
  const isWaitMode =
    !lifted && (params.action === "wait" || (params.action === null && !ruleActions.some((a) => a.do === "block" || a.do === "lock_out") && Boolean(waitAct)));
  const isIntentMode =
    !lifted && (params.action === "intent" || (params.action === null && !ruleActions.some((a) => a.do === "block" || a.do === "lock_out") && Boolean(intentAct)));
  const waitSeconds = params.waitSeconds || waitAct?.seconds || 0;

  if (isDeviceMode && (isWaitMode || isIntentMode)) {
    return (
      <FrictionScreen
        params={params}
        targetText={targetText}
        rule={rule}
        waitSeconds={isWaitMode ? Math.max(1, waitSeconds || 15) : 0}
        askWhy={isIntentMode}
        tz={tz}
        now={now}
        onOpen={() => {
          setLifted(true);
          returnToPage();
        }}
      />
    );
  }

  const isLockOut = !lifted && ruleActions.some((a) => a.do === "lock_out");
  const missingDeviceLabel = missingEntry ? missingEntry.name || "an unnamed device" : null;
  const displayName = isMissingRulesBlock
    ? missingDeviceLabel
      ? `Missing rules from ${missingDeviceLabel}`
      : params.ruleName
    : rule?.rule.name || params.ruleName;
  const ctx = { zone: tz, now, person: status?.person };
  const sentence = !isMissingRulesBlock && rule && !rule.unreadable ? ruleSentence(rule.rule, ctx) : null;

  const reasonText = (() => {
    if (isMissingRulesBlock) {
      return missingDeviceLabel
        ? `Everything is blocked until missing rules from ${missingDeviceLabel} arrive or are given up.`
        : "Everything is blocked until the missing rules arrive or are given up.";
    }
    if (rule?.unreadable) return "This rule requires a newer version of Killjoy.";
    const parts: string[] = [];
    if (rule?.progress) {
      const prog = progressText(rule.rule, rule.progress, ctx);
      parts.push(prog.summary + ".");
    } else if (params.reason) {
      parts.push(params.reason);
    }
    return parts.join(" ") || "Restricted by a rule you set.";
  })();

  const endsText = (() => {
    if (effectiveEndsAt !== null && Number.isFinite(effectiveEndsAt)) {
      const remaining = effectiveEndsAt - now;
      const atText = clock(effectiveEndsAt, tz);
      return remaining > 0
        ? `Ends at ${atText} (${formatRemaining(remaining)})`
        : "Block period ended — checking with Killjoy…";
    }
    return "This page will reopen automatically when the block ends.";
  })();

  const blockHeading = (() => {
    if (isLockOut) {
      return effectiveEndsAt !== null && Number.isFinite(effectiveEndsAt) && effectiveEndsAt > now
        ? `This browser is locked until ${clock(effectiveEndsAt, tz)}.`
        : "This browser is locked.";
    }
    if (effectiveEndsAt !== null && Number.isFinite(effectiveEndsAt) && effectiveEndsAt > now) {
      return `${targetText} is blocked until ${clock(effectiveEndsAt, tz)}.`;
    }
    return `${targetText} is blocked.`;
  })();

  return (
    <main class="block-page" data-killjoy-blocked="true">
      <div class="block-content">
        <div class="block-mark">
          <Mark />
        </div>

        {lifted ? (
          <>
            <h1>{targetText} is open.</h1>
            {liftedUntil !== null ? (
              <p class="block-reason">
                Open until {clock(liftedUntil, tz)}, when the rule resumes.
              </p>
            ) : (
              <p class="muted" style={{ marginTop: "8px" }}>
                No active rules apply.
              </p>
            )}
            <div style={{ marginTop: "24px" }}>
              <button
                type="button"
                class="button primary full"
                onClick={returnToPage}
              >
                Open {params.domain ?? "page"}
              </button>
            </div>
          </>
        ) : (
          <>
            {isLockOut ? (
              <>
                <h1 id="blocked-target">{blockHeading}</h1>
                {effectiveEndsAt !== null && effectiveEndsAt > now && (
                  <Countdown ms={effectiveEndsAt - now} />
                )}
                <p class="block-rule-name">
                  Rule: <span id="rule-name">{displayName}</span>
                </p>
                {params.domain && <p class="block-target">{targetText}</p>}
              </>
            ) : (
              <>
                <h1 id="blocked-target">{blockHeading}</h1>
                <p class="block-rule-name">
                  Rule: <span id="rule-name">{displayName}</span>
                </p>
              </>
            )}

            <p class="block-reason" id="rule-reason">
              {reasonText}
            </p>
            <p class="block-ends num" id="ends-at">
              {endsText}
            </p>
            {sentence && <p class="block-sentence">{sentence}</p>}

            {isDeviceMode && rule?.way_through && (
              <WayThroughSection
                rule={rule}
                wayState={rule.way_through}
                tz={tz}
                now={now}
                onUsed={() => void refreshLive()}
              />
            )}

            {params.originalUrl && (
              <div class="block-url">
                <span class="block-url-label">Saved address (returns automatically when the rule lifts)</span>
                <code id="original-url">{params.originalUrl}</code>
              </div>
            )}
          </>
        )}
      </div>

      {/* Only render "View rule" / "View missing rules" in device mode (service
          mode keeps the block page free of any interactive buttons or links). */}
      {isDeviceMode && !lifted && params.ruleId && (
        <footer class="block-footer">
          <button
            type="button"
            class="link-button soft small"
            onClick={() =>
              void openKilljoyApp(isMissingRulesBlock ? "#/today" : `#/rules/${params.ruleId}`)
            }
          >
            {isMissingRulesBlock ? "View missing rules" : "View rule"}
          </button>
        </footer>
      )}
    </main>
  );
}

// ------------------------------------------------------ WayThrough (BlockActivity.kt)

function WayThroughSection({
  rule,
  wayState,
  tz,
  now,
  onUsed,
}: {
  rule: RuleState;
  wayState: WayState;
  tz: string;
  now: number;
  onUsed: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [unlockNote, setUnlockNote] = useState("");

  const way = wayState.way;
  const how = way.how;
  const opens = durationWords(way.opens_minutes * 60_000);
  const cap = way.cap;
  const left = wayState.used !== undefined && cap ? Math.max(0, cap.count - wayState.used) : undefined;
  const windowLabel = cap?.per === "week" ? "this week" : "today";

  const attempt = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
      onUsed();
    } catch (err) {
      setError(err instanceof ApiError ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section class="block-way" aria-labelledby="way-heading">
      <h2 id="way-heading">Temporary access</h2>

      {wayState.waiting_for_relay ? (
        <>
          <p class="block-way-text">
            {how.kind === "ask" && wayState.waiting_for_relay === "ask"
              ? `Requested. The wait starts once synced with the relay, then opens for ${opens}.`
              : `Recorded. Opens for ${opens} once synced with the relay.`}
          </p>
          <p class="small muted" style={{ marginTop: "6px" }}>
            The relay timestamps requests so changing the clock can’t bypass the wait.
          </p>
        </>
      ) : how.kind === "ask" ? (
        (() => {
          const passes = how.wait_minutes === 0;
          if (wayState.opens_at !== undefined) {
            const rem = Math.max(0, wayState.opens_at - now);
            return (
              <>
                <p class="block-way-text">
                  Requested. Opens at {clock(wayState.opens_at, tz)} for {opens}.
                </p>
                <p class="small muted num" style={{ marginTop: "6px" }}>
                  {rem > 0 ? `${formatRemaining(rem)} remaining.` : "Opening now…"}
                </p>
              </>
            );
          }
          if (left === 0) {
            return (
              <p class="muted">
                {passes ? `No passes left ${windowLabel}.` : `Request limit reached for ${windowLabel}.`}
              </p>
            );
          }
          if (passes) {
            const total = cap?.count ?? 1;
            return (
              <>
                <p class="block-way-text">
                  {left ?? total} of {total} {total === 1 ? "pass" : "passes"} left {windowLabel}. Opens for {opens}.
                </p>
                <div style={{ marginTop: "16px" }}>
                  <HoldButton
                    text="Hold to use a pass"
                    disabled={busy}
                    onDone={() => void attempt(() => extApi.useWay(rule.rule.id, "pass"))}
                  />
                </div>
              </>
            );
          }
          const waitMs = how.wait_minutes * 60_000;
          const leftNote = left !== undefined ? ` (${left} left ${windowLabel})` : "";
          return (
            <>
              <p class="block-way-text">
                Opens at {clock(now + waitMs, tz)} for {opens}.{leftNote}
              </p>
              <p style={{ marginTop: "10px" }}>
                <button
                  type="button"
                  class="link-button"
                  disabled={busy}
                  onClick={() => void attempt(() => extApi.useWay(rule.rule.id, "ask"))}
                >
                  {busy ? "Requesting…" : "Request access"}
                </button>
              </p>
            </>
          );
        })()
      ) : how.kind === "tag" ? (
        <p class="muted">
          {left === 0
            ? `NFC tag limit reached for ${windowLabel}.`
            : "This rule unlocks with an NFC tag, which can only be scanned on your phone."}
        </p>
      ) : how.kind === "earn" ? (
        (() => {
          const needed = how.minutes * 60;
          const earned = wayState.earned_seconds ?? 0;
          if ((wayState.used ?? 0) > 0) {
            return <p class="muted">Today’s earned time has already been used.</p>;
          }
          if (earned >= needed) {
            return (
              <>
                <p class="block-way-text">You’ve earned {opens} of access today.</p>
                <div style={{ marginTop: "16px" }}>
                  <HoldButton
                    text="Hold to use earned time"
                    disabled={busy}
                    onDone={() => void attempt(() => extApi.useWay(rule.rule.id, "claim"))}
                  />
                </div>
              </>
            );
          }
          return (
            <>
              <p class="block-way-text">
                {durationWords(needed * 1000)} of earning activity unlocks {opens} of access today.
              </p>
              <div style={{ marginTop: "10px" }}>
                <Meter fraction={needed > 0 ? earned / needed : 0} />
              </div>
              <p class="small muted num" style={{ marginTop: "6px" }}>
                {duration(Math.floor(earned / 60) * 60)} earned today.
              </p>
              {wayState.arrived_late && (
                <p class="small muted" style={{ marginTop: "6px" }}>
                  This claim reached the relay too late to count for the day it was earned.
                </p>
              )}
            </>
          );
        })()
      ) : (
        // Approval way through (`how.kind === "approval"`)
        (() => {
          const openReq = wayState.open_request;
          const lastAns = wayState.last_answer;
          const retryAt = wayState.retry_after;
          return (
            <>
              {how.condition && (
                <p class="block-way-text" style={{ marginBottom: "8px" }}>
                  Condition: {how.condition}
                </p>
              )}
              {wayState.approver_valid === false ? (
                <p class="muted">The approver on this rule no longer has access.</p>
              ) : openReq ? (
                openReq.status === "pending_sync" ? (
                  <p class="block-way-text">
                    Unlock request saved. It will be sent when you reconnect.
                  </p>
                ) : (
                  <>
                    <p class="block-way-text">
                      Waiting for {openReq.approver_name || "your approver"} to respond.
                    </p>
                    <p class="small muted" style={{ marginTop: "6px" }}>
                      Expires at {clock(openReq.expires_at, tz)}.
                    </p>
                  </>
                )
              ) : retryAt !== undefined && retryAt > now ? (
                <>
                  {lastAns?.decision === "decline" && (
                    <p class="muted">
                      Last request was declined{lastAns.note ? `: “${lastAns.note}”` : ""}.
                    </p>
                  )}
                  <p class="small muted" style={{ marginTop: "6px" }}>
                    You can ask again at {clock(retryAt, tz)}.
                  </p>
                </>
              ) : left === 0 ? (
                <p class="muted">No unlocks left {windowLabel}.</p>
              ) : (
                <>
                  {lastAns?.decision === "decline" && (
                    <p class="small muted" style={{ marginBottom: "8px" }}>
                      Last request was declined{lastAns.note ? `: “${lastAns.note}”` : ""}.
                    </p>
                  )}
                  <p class="block-way-text">
                    Ask for {opens} of access.{left !== undefined ? ` (${left} left ${windowLabel})` : ""}
                  </p>
                  <div style={{ marginTop: "10px" }}>
                    <input
                      type="text"
                      class="wide"
                      maxLength={500}
                      aria-label="Optional note for your approver"
                      placeholder="Optional note for your approver"
                      value={unlockNote}
                      onInput={(e) => setUnlockNote(e.currentTarget.value)}
                    />
                  </div>
                  <p style={{ marginTop: "10px" }}>
                    <button
                      type="button"
                      class="link-button"
                      disabled={busy}
                      onClick={() =>
                        void attempt(async () => {
                          const trimmed = unlockNote.trim();
                          await extApi.requestUnlock(
                            rule.rule.id,
                            trimmed ? { note: trimmed } : {},
                          );
                          setUnlockNote("");
                        })
                      }
                    >
                      {busy ? "Requesting…" : "Request unlock"}
                    </button>
                  </p>
                </>
              )}
            </>
          );
        })()
      )}

      {error && (
        <p class="error-text" role="alert" style={{ marginTop: "10px" }}>
          {error}
        </p>
      )}
    </section>
  );
}

// ------------------------------------------------------ Friction (wait / intent)

function FrictionScreen({
  params,
  targetText,
  rule,
  waitSeconds,
  askWhy,
  tz,
  now,
  onOpen,
}: {
  params: ParsedParams;
  targetText: string;
  rule: RuleState | null;
  waitSeconds: number;
  askWhy: boolean;
  tz: string;
  now: number;
  onOpen: () => void;
}) {
  const startedRef = useRef(Date.now());
  const [tickNow, setTickNow] = useState(() => Date.now());
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (waitSeconds <= 0) return;
    const t = setInterval(() => setTickNow(Date.now()), 250);
    return () => clearInterval(t);
  }, [waitSeconds]);

  const left =
    waitSeconds > 0
      ? Math.max(0, Math.ceil((startedRef.current + waitSeconds * 1000 - tickNow) / 1000))
      : 0;
  const answered = !askWhy || reason.trim().length >= 3;
  const sentence = rule ? ruleSentence(rule.rule, { zone: tz, now }) : null;
  const siteName = params.domain ?? targetText;

  const proceed = async () => {
    setBusy(true);
    setError(null);
    try {
      if (askWhy) {
        const trimmed = reason.trim();
        await extApi
          .addEvent({
            type: "app.browser/intent",
            data: { domain: params.domain, section: params.section, intent: trimmed },
          })
          .catch(() => null);
        await sendRuntimeMessage({
          type: "submit_intent",
          domain: params.domain,
          section: params.section,
          rule: params.ruleId ?? "",
          intent: trimmed,
        });
      } else {
        await sendRuntimeMessage({
          type: "friction_passed",
          domain: params.domain,
          rule: params.ruleId ?? "",
        });
      }
      onOpen();
    } catch (err) {
      setError(err instanceof ApiError ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <main class="block-page" data-killjoy-blocked="true">
      <div class="block-content">
        <div class="block-mark">
          <Mark />
        </div>

        {waitSeconds > 0 ? (
          <>
            <h1 id="rule-name">
              {left > 0 ? `${siteName} opens in` : `${siteName} is ready`}
            </h1>
            {left > 0 && <Countdown ms={left * 1000} />}
          </>
        ) : (
          <h1 id="rule-name">Why are you opening {siteName}?</h1>
        )}

        <p class="block-target" id="blocked-target">
          {targetText}
        </p>
        {sentence && waitSeconds > 0 && <p class="block-sentence">{sentence}</p>}

        {askWhy && (
          <div style={{ marginTop: "20px" }}>
            {waitSeconds > 0 && (
              <p style={{ fontWeight: 600, marginBottom: "8px" }}>
                Why are you opening this?
              </p>
            )}
            <label class="field">
              <span>Reason</span>
              <input
                type="text"
                class="wide"
                maxLength={200}
                placeholder="At least 3 characters"
                value={reason}
                onInput={(e) => {
                  setReason(e.currentTarget.value);
                  setError(null);
                }}
              />
            </label>
          </div>
        )}

        {error && (
          <p class="error-text" role="alert" style={{ marginTop: "12px" }}>
            {error}
          </p>
        )}

        <div style={{ marginTop: "24px" }}>
          <button
            type="button"
            class="button primary full"
            disabled={busy || left > 0 || !answered}
            onClick={() => void proceed()}
          >
            {busy ? "Opening…" : `Open ${siteName}`}
          </button>
        </div>

        {params.originalUrl && (
          <div class="block-url">
            <span class="block-url-label">Saved address</span>
            <code id="original-url">{params.originalUrl}</code>
          </div>
        )}
      </div>
    </main>
  );
}

const root = document.getElementById("blocked-root");
if (root && !isEmbeddedInFrame()) {
  render(<BlockPage />, root);
}
