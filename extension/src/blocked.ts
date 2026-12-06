// Script for Mast's extension block page (`blocked.html`).
// Displays the blocking rule name, why it is blocked, and when it ends (if
// known), with no way to click through. Preserves the original URL and triggers
// a re-check when the end time arrives so the page reloads once lifted.

import { ext } from "./browser-api";

const api = ext();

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

function init(): void {
  const params = new URLSearchParams(location.search);
  const originalUrl = params.get("url") ?? "";
  const ruleName = params.get("name") || params.get("rule") || "Blocked by Mast";
  const reason = params.get("reason") || "Restricted by an active rule";
  const domain = params.get("domain");
  const section = params.get("section");
  const endsRaw = params.get("ends");
  const endsAt = endsRaw ? Number(endsRaw) : null;

  const titleEl = document.getElementById("rule-name");
  const reasonEl = document.getElementById("rule-reason");
  const targetEl = document.getElementById("blocked-target");
  const endsEl = document.getElementById("ends-at");
  const urlEl = document.getElementById("original-url");

  if (titleEl) titleEl.textContent = ruleName;
  if (reasonEl) reasonEl.textContent = reason;
  if (targetEl) {
    if (domain && section) {
      targetEl.textContent = `${domain} (${section})`;
    } else if (domain) {
      targetEl.textContent = domain;
    } else {
      targetEl.textContent = "This page";
    }
  }
  if (urlEl) {
    urlEl.textContent = originalUrl;
  }

  let recheckTriggered = false;
  const triggerRecheck = () => {
    api.runtime.sendMessage({ type: "recheck_blocked_tab" }, () => {
      void api.runtime.lastError;
    });
  };

  if (endsEl) {
    if (endsAt !== null && Number.isFinite(endsAt)) {
      const updateTimer = () => {
        const remaining = endsAt - Date.now();
        const atText = new Date(endsAt).toLocaleTimeString([], {
          hour: "2-digit",
          minute: "2-digit",
        });
        endsEl.textContent =
          remaining > 0
            ? `Ends at ${atText} (${formatRemaining(remaining)})`
            : "Block period ended — checking with Mast service…";
        if (remaining <= 0 && !recheckTriggered) {
          recheckTriggered = true;
          triggerRecheck();
        }
      };
      updateTimer();
      setInterval(updateTimer, 1_000);
    } else {
      endsEl.textContent = "Will reload automatically once the rule lifts.";
    }
  }

  // Periodic fallback check in case a rule lifts while the tab stays open.
  setInterval(triggerRecheck, 15_000);
}

init();
