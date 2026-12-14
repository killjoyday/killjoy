// Killjoy content script: enforces CSS `hide_section`, `inform`, `wait`, and
// `intent` actions on web pages, and reports SPA URL transitions to background.

import type { PageActionPayload } from "./background";
import { ext } from "./browser-api";

const api = ext();
const HIDE_STYLE_ID = "killjoy-hide-section-style";
const OVERLAY_HOST_ID = "killjoy-overlay-host";
const INFORM_HOST_ID = "killjoy-inform-host";
const MARK_PATH =
  "M2 16 a14 14 0 1 0 28 0 a14 14 0 1 0 -28 0 Z M8.9 13.2 a2.3 2.3 0 1 0 4.6 0 a2.3 2.3 0 1 0 -4.6 0 Z M18.5 13.2 a2.3 2.3 0 1 0 4.6 0 a2.3 2.3 0 1 0 -4.6 0 Z M9.292 21.568 A7.95 7.95 0 0 1 22.708 21.568 A1.55 1.55 0 0 1 20.092 23.232 A4.85 4.85 0 0 0 11.908 23.232 A1.55 1.55 0 0 1 9.292 21.568 Z";

function createMarkSvg(size: number): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 32 32");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("aria-hidden", "true");
  svg.style.display = "block";
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", MARK_PATH);
  path.setAttribute("fill", "#ffd60a");
  path.setAttribute("fill-rule", "evenodd");
  svg.appendChild(path);
  return svg;
}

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
      position: fixed; inset: 0; background: #17102b; color: #f3ead3;
      display: flex; align-items: center; justify-content: center;
      font-family: system-ui, -apple-system, sans-serif; padding: 28px;
    }
    .panel {
      max-width: 460px; width: 100%; text-align: left;
    }
    .mark { margin-bottom: 24px; }
    h1 { margin: 0 0 10px; font-size: 28px; font-weight: 600; letter-spacing: -0.02em; color: #f3ead3; }
    .rule { margin: 0 0 22px; color: #a79fc4; font-size: 14px; line-height: 1.5; }
    .count {
      font-size: 56px; font-weight: 700; font-variant-numeric: tabular-nums;
      letter-spacing: -0.03em; color: #f3ead3;
    }
  `;
  const backdrop = document.createElement("div");
  backdrop.className = "backdrop";
  const panel = document.createElement("div");
  panel.className = "panel";
  const markWrap = document.createElement("div");
  markWrap.className = "mark";
  markWrap.appendChild(createMarkSvg(64));
  const h1 = document.createElement("h1");
  h1.textContent = domain
    ? `${domain} opens after a ${remaining}s wait.`
    : `This site opens after a ${remaining}s wait.`;
  const rule = document.createElement("p");
  rule.className = "rule";
  rule.textContent = wait.name ? `Rule: ${wait.name}` : "You set a wait rule for this site.";
  const count = document.createElement("div");
  count.className = "count";
  count.textContent = `${remaining}s`;

  panel.append(markWrap, h1, rule, count);
  backdrop.append(panel);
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
      position: fixed; inset: 0; background: #17102b; color: #f3ead3;
      display: flex; align-items: center; justify-content: center;
      font-family: system-ui, -apple-system, sans-serif; padding: 28px;
    }
    .panel {
      max-width: 460px; width: 100%;
    }
    .mark { margin-bottom: 24px; }
    h1 { margin: 0 0 10px; font-size: 28px; font-weight: 600; letter-spacing: -0.02em; color: #f3ead3; }
    p { margin: 0 0 18px; color: #a79fc4; font-size: 14px; line-height: 1.5; }
    .rule { margin: 0 0 8px; font-weight: 600; color: #a79fc4; font-size: 14px; }
    input {
      width: 100%; box-sizing: border-box; padding: 11px 12px; border-radius: 10px;
      border: 1px solid #4d4178; background: #17102b; color: #f3ead3; font-size: 15px;
      margin-bottom: 16px; outline: none;
    }
    input:focus { border-color: #f3ead3; }
    button {
      width: 100%; padding: 12px 16px; border-radius: 12px; border: none;
      background: #f3ead3; color: #17102b; font-size: 15px; font-weight: 600; cursor: pointer;
    }
    button:disabled { opacity: 0.4; cursor: not-allowed; }
  `;

  const backdrop = document.createElement("div");
  backdrop.className = "backdrop";
  const panel = document.createElement("form");
  panel.className = "panel";
  const markWrap = document.createElement("div");
  markWrap.className = "mark";
  markWrap.appendChild(createMarkSvg(64));
  const h1 = document.createElement("h1");
  h1.textContent = domain ? `Why are you opening ${domain}?` : "Why are you opening this site?";
  const rule = document.createElement("p");
  rule.className = "rule";
  rule.textContent = intentRule.name ? `Rule: ${intentRule.name}` : "State your intent before continuing.";
  const p = document.createElement("p");
  p.textContent = domain
    ? `Enter a reason to open ${domain}, which is recorded in your Killjoy activity log.`
    : "Enter a reason to continue, which is recorded in your Killjoy activity log.";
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

  panel.addEventListener("submit", (event) => {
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

  panel.append(markWrap, h1, rule, p, input, button);
  backdrop.append(panel);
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
      background: #17102b; color: #f3ead3; border: 1px solid #3a2f5e;
      border-radius: 10px; padding: 12px 14px; font-family: system-ui, sans-serif;
      font-size: 13px;
      display: flex; align-items: start; gap: 10px;
    }
    .mark { flex: none; margin-top: 1px; }
    .title { font-weight: 600; margin-bottom: 2px; color: #f3ead3; }
    .reason { color: #a79fc4; font-size: 12px; }
    button {
      background: transparent; border: none; color: #a79fc4; cursor: pointer;
      font-size: 16px; line-height: 1; padding: 0 2px;
    }
  `;
  const banner = document.createElement("div");
  banner.className = "banner";
  const markWrap = document.createElement("div");
  markWrap.className = "mark";
  markWrap.appendChild(createMarkSvg(18));
  const body = document.createElement("div");
  const title = document.createElement("div");
  title.className = "title";
  title.textContent = `Killjoy: ${items.map((i) => i.name).join(", ")}`;
  const reason = document.createElement("div");
  reason.className = "reason";
  reason.textContent = items[0]?.reason ?? "Notice from an active rule";
  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.textContent = "×";
  closeBtn.setAttribute("aria-label", "Dismiss");
  closeBtn.addEventListener("click", () => clearInform());

  body.append(title, reason);
  banner.append(markWrap, body, closeBtn);
  shadow.append(style, banner);
}

let applied: string | undefined;
function applyActions(payload: PageActionPayload): void {
  // A late message can land in a replacement document. Reconciliation
  // shouldn't restart a running wait or erase a half-typed intention.
  if (payload.url !== location.href) return;
  const signature = JSON.stringify(payload);
  if (signature === applied) return;
  applied = signature;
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
