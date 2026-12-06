// Mast content script: enforces CSS `hide_section`, `inform`, `wait`, and
// `intent` actions on web pages, and reports SPA URL transitions to background.

import type { PageActionPayload } from "./background";
import { ext } from "./browser-api";

const api = ext();
const HIDE_STYLE_ID = "mast-hide-section-style";
const OVERLAY_HOST_ID = "mast-overlay-host";
const INFORM_HOST_ID = "mast-inform-host";

let lastKnownUrl = location.href;
let activeWaitTimer: ReturnType<typeof setInterval> | null = null;

function ensureStyleElement(css: string): void {
  const existing = document.getElementById(HIDE_STYLE_ID);
  if (!css) {
    existing?.remove();
    return;
  }
  if (existing && existing instanceof HTMLStyleElement) {
    if (existing.textContent !== css) {
      existing.textContent = css;
    }
    return;
  }
  const style = document.createElement("style");
  style.id = HIDE_STYLE_ID;
  style.textContent = css;
  (document.head ?? document.documentElement).appendChild(style);
}

function clearOverlay(): void {
  if (activeWaitTimer !== null) {
    clearInterval(activeWaitTimer);
    activeWaitTimer = null;
  }
  document.getElementById(OVERLAY_HOST_ID)?.remove();
}

function clearInform(): void {
  document.getElementById(INFORM_HOST_ID)?.remove();
}

function mountShadowOverlay(): ShadowRoot {
  clearOverlay();
  const host = document.createElement("div");
  host.id = OVERLAY_HOST_ID;
  host.style.cssText =
    "position:fixed;inset:0;z-index:2147483647;display:block;all:initial;";
  (document.body ?? document.documentElement).appendChild(host);
  return host.attachShadow({ mode: "closed" });
}

function showWaitOverlay(
  wait: { rule: string; name: string; seconds: number },
  domain: string | null,
  onDone: () => void
): void {
  const shadow = mountShadowOverlay();
  let remaining = Math.max(1, Math.round(wait.seconds));

  const style = document.createElement("style");
  style.textContent = `
    .backdrop {
      position: fixed; inset: 0; background: #0f172a; color: #f8fafc;
      display: flex; align-items: center; justify-content: center;
      font-family: system-ui, -apple-system, sans-serif; padding: 24px;
    }
    .card {
      max-width: 440px; width: 100%; background: #1e293b; border: 1px solid #334155;
      border-radius: 12px; padding: 28px; text-align: center;
    }
    h1 { margin: 0 0 8px; font-size: 20px; font-weight: 600; }
    p { margin: 0 0 20px; color: #cbd5e1; font-size: 14px; }
    .count { font-size: 48px; font-weight: 700; font-variant-numeric: tabular-nums; color: #38bdf8; }
  `;
  const backdrop = document.createElement("div");
  backdrop.className = "backdrop";
  const card = document.createElement("div");
  card.className = "card";
  const h1 = document.createElement("h1");
  h1.textContent = wait.name || "Pause before continuing";
  const p = document.createElement("p");
  p.textContent = domain ? `Waiting before opening ${domain}` : "Waiting before opening this site";
  const count = document.createElement("div");
  count.className = "count";
  count.textContent = `${remaining}s`;

  card.append(h1, p, count);
  backdrop.append(card);
  shadow.append(style, backdrop);

  activeWaitTimer = setInterval(() => {
    remaining -= 1;
    if (remaining <= 0) {
      clearOverlay();
      api.runtime.sendMessage({
        type: "friction_passed",
        domain,
        rule: wait.rule,
      });
      onDone();
    } else {
      count.textContent = `${remaining}s`;
    }
  }, 1_000);
}

function showIntentOverlay(
  intentRule: { rule: string; name: string },
  domain: string | null,
  section: string | null
): void {
  const shadow = mountShadowOverlay();
  const style = document.createElement("style");
  style.textContent = `
    .backdrop {
      position: fixed; inset: 0; background: #0f172a; color: #f8fafc;
      display: flex; align-items: center; justify-content: center;
      font-family: system-ui, -apple-system, sans-serif; padding: 24px;
    }
    .card {
      max-width: 460px; width: 100%; background: #1e293b; border: 1px solid #334155;
      border-radius: 12px; padding: 28px;
    }
    h1 { margin: 0 0 8px; font-size: 20px; font-weight: 600; }
    p { margin: 0 0 16px; color: #cbd5e1; font-size: 14px; }
    input {
      width: 100%; box-sizing: border-box; padding: 10px 12px; border-radius: 8px;
      border: 1px solid #475569; background: #0f172a; color: #f8fafc; font-size: 14px;
      margin-bottom: 14px;
    }
    button {
      width: 100%; padding: 10px 14px; border-radius: 8px; border: none;
      background: #0284c7; color: #ffffff; font-size: 14px; font-weight: 600; cursor: pointer;
    }
    button:disabled { opacity: 0.5; cursor: not-allowed; }
  `;

  const backdrop = document.createElement("div");
  backdrop.className = "backdrop";
  const card = document.createElement("form");
  card.className = "card";
  const h1 = document.createElement("h1");
  h1.textContent = intentRule.name || "What is this visit for?";
  const p = document.createElement("p");
  p.textContent = domain
    ? `State your intent for visiting ${domain}. This is recorded in your Mast event log.`
    : "State your intent for this visit.";
  const input = document.createElement("input");
  input.type = "text";
  input.placeholder = "e.g., Looking up a specific tutorial";
  input.required = true;
  const button = document.createElement("button");
  button.type = "submit";
  button.textContent = "Continue";
  button.disabled = true;

  input.addEventListener("input", () => {
    button.disabled = input.value.trim().length < 2;
  });

  card.addEventListener("submit", (event) => {
    event.preventDefault();
    const text = input.value.trim();
    if (text.length < 2) return;
    button.disabled = true;
    api.runtime.sendMessage(
      {
        type: "submit_intent",
        domain,
        section,
        rule: intentRule.rule,
        intent: text,
      },
      () => {
        clearOverlay();
      }
    );
  });

  card.append(h1, p, input, button);
  backdrop.append(card);
  shadow.append(style, backdrop);
  setTimeout(() => input.focus(), 0);
}

function showInformBanner(items: { rule: string; name: string; reason: string }[]): void {
  clearInform();
  if (items.length === 0) return;

  const host = document.createElement("div");
  host.id = INFORM_HOST_ID;
  host.style.cssText =
    "position:fixed;top:12px;right:12px;z-index:2147483646;all:initial;";
  (document.body ?? document.documentElement).appendChild(host);
  const shadow = host.attachShadow({ mode: "closed" });

  const style = document.createElement("style");
  style.textContent = `
    .banner {
      position: fixed; top: 12px; right: 12px; max-width: 320px;
      background: #1e293b; color: #f8fafc; border: 1px solid #38bdf8;
      border-radius: 10px; padding: 12px 14px; font-family: system-ui, sans-serif;
      font-size: 13px; box-shadow: 0 8px 24px rgba(0,0,0,0.35);
      display: flex; align-items: start; gap: 10px;
    }
    .title { font-weight: 600; margin-bottom: 2px; }
    .reason { color: #cbd5e1; font-size: 12px; }
    button {
      background: transparent; border: none; color: #94a3b8; cursor: pointer;
      font-size: 16px; line-height: 1; padding: 0 2px;
    }
  `;
  const banner = document.createElement("div");
  banner.className = "banner";
  const body = document.createElement("div");
  const title = document.createElement("div");
  title.className = "title";
  title.textContent = `Mast: ${items.map((i) => i.name).join(", ")}`;
  const reason = document.createElement("div");
  reason.className = "reason";
  reason.textContent = items[0]?.reason ?? "Notice from an active rule";
  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.textContent = "×";
  closeBtn.setAttribute("aria-label", "Dismiss");
  closeBtn.addEventListener("click", () => clearInform());

  body.append(title, reason);
  banner.append(body, closeBtn);
  shadow.append(style, banner);
}

function applyActions(payload: PageActionPayload): void {
  ensureStyleElement(payload.hideCss);

  if (payload.wait) {
    showWaitOverlay(payload.wait, payload.domain, () => {
      if (payload.intent) {
        showIntentOverlay(payload.intent, payload.domain, payload.section);
      }
    });
  } else if (payload.intent) {
    showIntentOverlay(payload.intent, payload.domain, payload.section);
  } else {
    clearOverlay();
  }

  showInformBanner(payload.inform);
}

api.runtime.onMessage.addListener((message: unknown) => {
  if (!message || typeof message !== "object") return;
  const msg = message as { type?: string; payload?: PageActionPayload };
  if (msg.type === "apply_page_actions" && msg.payload) {
    applyActions(msg.payload);
  }
});

// Report SPA URL changes promptly (including YouTube's custom navigation event).
function notifyIfUrlChanged(): void {
  if (location.href !== lastKnownUrl) {
    lastKnownUrl = location.href;
    api.runtime.sendMessage({ type: "spa_url_changed", url: lastKnownUrl }, () => {
      void api.runtime.lastError;
    });
  }
}

window.addEventListener("popstate", notifyIfUrlChanged);
window.addEventListener("hashchange", notifyIfUrlChanged);
window.addEventListener("yt-navigate-finish", notifyIfUrlChanged);
setInterval(notifyIfUrlChanged, 500);

// Ask background for any pending actions as soon as the script runs.
api.runtime.sendMessage({ type: "content_ready", url: location.href }, (resp: unknown) => {
  void api.runtime.lastError;
  if (resp && typeof resp === "object" && "payload" in resp) {
    const payload = (resp as { payload: PageActionPayload | null }).payload;
    if (payload) {
      applyActions(payload);
    }
  }
});
