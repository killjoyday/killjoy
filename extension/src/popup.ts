// Script for the Mast browser action popup (`popup.html`).

import type { PopupStateResponse } from "./background";
import { ext } from "./browser-api";

const api = ext();

function formatDuration(seconds: number): string {
  if (seconds < 60) return `${seconds}s`;
  const hours = Math.floor(seconds / 3_600);
  const minutes = Math.floor((seconds % 3_600) / 60);
  const secs = seconds % 60;
  if (hours > 0) return `${hours}h ${minutes}m`;
  return secs > 0 ? `${minutes}m ${secs}s` : `${minutes}m`;
}

function render(state: PopupStateResponse): void {
  const statusDot = document.getElementById("status-dot");
  const statusLabel = document.getElementById("status-label");
  const statusDetail = document.getElementById("status-detail");
  const accountBar = document.getElementById("account-bar");
  const accountStatus = document.getElementById("account-status");
  const accountLink = document.getElementById("account-link") as HTMLAnchorElement | null;
  const incognitoBanner = document.getElementById("incognito-warning");
  const siteName = document.getElementById("site-name");
  const siteMeta = document.getElementById("site-meta");
  const todayTime = document.getElementById("today-time");
  const rulesList = document.getElementById("rules-list");

  if (statusDot) {
    statusDot.className = `dot dot-${state.connection}`;
  }
  if (statusLabel) {
    switch (state.connection) {
      case "connected":
        statusLabel.textContent = "Connected";
        break;
      case "service_unavailable":
        statusLabel.textContent = "Mast service not running";
        break;
      case "host_disconnected":
        statusLabel.textContent = "Native host unavailable";
        break;
      default:
        statusLabel.textContent = "Connecting…";
        break;
    }
  }
  if (statusDetail) {
    const parts: string[] = [];
    if (state.connection === "connected") {
      if (state.deviceName) parts.push(state.deviceName);
      if (state.browser) parts.push(state.browser);
      if (state.serviceVersion) parts.push(`v${state.serviceVersion}`);
      statusDetail.textContent = parts.join(" · ") || state.connectionMessage;
    } else {
      statusDetail.textContent = `${state.connectionMessage} (retrying)`;
    }
  }

  if (incognitoBanner) {
    incognitoBanner.hidden = state.incognitoAllowed;
  }

  if (accountBar && accountStatus && accountLink) {
    if (state.connection === "connected" && state.signedIn !== null) {
      accountBar.hidden = false;
      accountStatus.textContent = state.signedIn ? "Signed in" : "Not signed in";
      if (state.accountUrl) {
        accountLink.hidden = false;
        accountLink.href = state.accountUrl;
        accountLink.onclick = (event) => {
          event.preventDefault();
          api.runtime.sendMessage({ type: "open_account" }, (resp: unknown) => {
            void api.runtime.lastError;
            const ok = Boolean(resp && typeof resp === "object" && (resp as { ok?: unknown }).ok);
            if (!ok && state.accountUrl) {
              api.tabs.create({ url: state.accountUrl });
            }
          });
        };
      } else {
        accountLink.hidden = true;
      }
    } else {
      accountBar.hidden = true;
    }
  }

  if (siteName) {
    siteName.textContent = state.currentDomain ?? "No website";
  }
  if (siteMeta) {
    const metaParts: string[] = [];
    if (state.currentService) metaParts.push(state.currentService);
    if (state.currentSection) metaParts.push(`section: ${state.currentSection}`);
    siteMeta.textContent = metaParts.join(" · ");
  }
  if (todayTime) {
    if (!state.currentDomain) {
      todayTime.textContent = "—";
    } else if (state.todaySeconds === null) {
      todayTime.textContent = "Unavailable";
    } else {
      todayTime.textContent = formatDuration(state.todaySeconds);
    }
  }

  if (rulesList) {
    rulesList.textContent = "";
    if (!state.currentDomain) {
      const li = document.createElement("li");
      li.className = "empty";
      li.textContent = "Open a website to inspect matching rules.";
      rulesList.append(li);
    } else if (state.connection !== "connected") {
      const li = document.createElement("li");
      li.className = "empty";
      li.textContent = "Waiting for Mast service to load rules.";
      rulesList.append(li);
    } else if (state.rules.length === 0) {
      const li = document.createElement("li");
      li.className = "empty";
      li.textContent = "No rules target this site.";
      rulesList.append(li);
    } else {
      for (const rule of state.rules) {
        const li = document.createElement("li");
        li.className = "rule-item";

        const header = document.createElement("div");
        header.className = "rule-header";
        const nameSpan = document.createElement("span");
        nameSpan.className = "rule-name";
        nameSpan.textContent = rule.name;
        const tag = document.createElement("span");
        tag.className = `rule-tag ${rule.in_force ? "active" : "idle"}`;
        tag.textContent = rule.lifted
          ? "lifted"
          : rule.in_force
            ? rule.kind
            : `${rule.kind} (inactive)`;
        header.append(nameSpan, tag);

        const actions = document.createElement("div");
        actions.className = "rule-actions";
        actions.textContent =
          rule.actions.length > 0 ? `Actions: ${rule.actions.join(", ")}` : rule.kind;

        li.append(header, actions);
        rulesList.append(li);
      }
    }
  }
}

api.runtime.sendMessage({ type: "get_popup_state" }, (resp: unknown) => {
  void api.runtime.lastError;
  if (resp && typeof resp === "object" && "connection" in resp) {
    render(resp as PopupStateResponse);
  }
});
