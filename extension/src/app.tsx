// Full Killjoy app inside the browser extension (`app.html`).
// Reuses the shared dashboard screens (`web/src/screens/`) over `ExtensionApi`
// and `extensionWatch`, with the phone app's sections and first-run flow.

import "../../web/src/styles.css";
import { render } from "preact";
import { useEffect, useState } from "preact/hooks";
import { App, type Shell } from "../../web/src/app";
import { count, relative } from "../../web/src/lib/format";
import { go, href, route } from "../../web/src/lib/route";
import { Mark } from "../../web/src/mark.gen";
import { Settings } from "../../web/src/screens/Settings";
import { connection, now, start, status, useBackend } from "../../web/src/state/store";
import { ext, isAllowedIncognitoAccess } from "./browser-api";
import {
  ExtensionApi,
  extensionWatch,
  getExtensionMode,
  isEmbeddedInFrame,
  openServiceDashboard,
  type KilljoyModeResponse,
} from "./ext-api";
import { FirstRun } from "./first-run";

const extApi = new ExtensionApi();

function ServiceModePage({ mode }: { mode: KilljoyModeResponse }) {
  const [opening, setOpening] = useState(false);
  const [openError, setOpenError] = useState<string | null>(null);

  const openDashboard = async () => {
    setOpening(true);
    setOpenError(null);
    const opened = await openServiceDashboard(mode.service_dashboard);
    setOpening(false);
    if (!opened) {
      setOpenError("Could not open the desktop dashboard. Run `killjoy open` from a terminal.");
    }
  };

  return (
    <main class="onboarding" id="main" data-mode="service">
      <div class="stack">
        <div class="onboarding-wordmark">
          <Mark />
          <span class="title">Killjoy</span>
        </div>
        <h1>Managed by Killjoy on this computer</h1>
        <p class="sentence-lead">
          The Killjoy desktop service is running on this computer and tracking this browser, so rules and usage live in the
          desktop dashboard.
        </p>
        {mode.replaced_device && (
          <div
            role="alert"
            data-testid="replaced-device-notice"
            style={{
              borderTop: "1px solid var(--hairline)",
              borderBottom: "1px solid var(--hairline)",
              padding: "14px 0",
            }}
          >
            <div style={{ color: "var(--brass)", fontWeight: 600, marginBottom: "4px" }}>
              This browser stopped running as its own device
            </div>
            <p class="small muted">{mode.replaced_device.message}</p>
          </div>
        )}
        {mode.service_dashboard ? (
          <p class="small muted">
            Desktop dashboard:{" "}
            <a
              href={mode.service_dashboard}
              target="_blank"
              rel="noopener noreferrer"
              data-testid="service-dashboard-link"
            >
              {mode.service_dashboard}
            </a>
          </p>
        ) : (
          <p class="small muted">
            Run <code>killjoy open</code> in a terminal to open the desktop dashboard.
          </p>
        )}
        {openError && (
          <p class="error-text" role="alert">
            {openError}
          </p>
        )}
      </div>

      <footer class="onboarding-footer">
        <button
          type="button"
          class="button primary full"
          disabled={opening}
          onClick={() => void openDashboard()}
        >
          {opening ? "Opening dashboard…" : "Open desktop dashboard"}
        </button>
      </footer>
    </main>
  );
}

function ExtensionFoot() {
  const s = status.value;
  const c = connection.value;
  const live = c === "ok";
  const label = live ? "This browser" : "Not answering";

  return (
    <div class="foot" aria-live="polite">
      <div>
        <span class={`dot ${live ? "live" : c === "offline" ? "down" : ""}`} aria-hidden="true" />
        {label}
      </div>
      {s && (
        <div>
          {s.device_name}
          {s.account
            ? s.account.revoked
              ? ", removed from account"
              : s.account.connected
                ? ", synced"
                : ", relay unreachable"
            : ", standalone"}
        </div>
      )}
      {s?.account?.last_heard && !s.account.connected && !s.account.revoked && (
        <div>Last heard {relative(s.account.last_heard, now.value)}</div>
      )}
      {s && s.outbox > 0 && <div class="num">{count(s.outbox)} waiting to send</div>}
      {s?.relay_error && !s.account?.revoked && (
        <div class="foot-error">
          <a href={href("devices")} class="foot-link warn" title={s.relay_error}>
            Relay: {s.relay_error}
          </a>
        </div>
      )}
    </div>
  );
}

const DESKTOP_SCREENS: [string, string][] = [
  ["today", "Today"],
  ["rules", "Rules"],
  ["proposals", "Inbox"],
  ["history", "History"],
  ["categories", "Categories"],
  ["places", "Places"],
  ["devices", "Devices"],
  ["account", "Account"],
  ["activity", "Activity"],
  ["settings", "Settings"],
];

const PHONE_TABS: [string, string][] = [
  ["today", "Today"],
  ["rules", "Rules"],
  ["proposals", "Inbox"],
  ["settings", "Settings"],
];

function bottomTabFor(screen: string): string {
  if (screen === "rules") return "rules";
  if (screen === "proposals") return "proposals";
  if (["settings", "account", "devices", "places", "history", "categories", "activity"].includes(screen)) {
    return "settings";
  }
  return "today";
}

function ExtensionApp() {
  const [mode, setMode] = useState<KilljoyModeResponse | null>(null);
  const [checking, setChecking] = useState(true);
  const [showSetup, setShowSetup] = useState(false);
  const [incognitoAllowed, setIncognitoAllowed] = useState<boolean | null>(null);
  const [backendReady, setBackendReady] = useState(false);

  const bootBackend = () => {
    if (backendReady) return;
    useBackend(extApi, extensionWatch, { webApp: false });
    start();
    setBackendReady(true);
  };

  useEffect(() => {
    void isAllowedIncognitoAccess().then(setIncognitoAllowed);
    void (async () => {
      const detected = await getExtensionMode();
      const resolved: KilljoyModeResponse = detected ?? { mode: "none" };
      setMode(resolved);
      if (resolved.mode === "service") {
        // Desktop service owns this device; ServiceModePage points the person to it.
      } else if (resolved.mode === "none" || route.value.parts[0] === "onboarding") {
        setShowSetup(true);
      } else {
        bootBackend();
      }
      setChecking(false);
    })();
    // Switch cleanly to ServiceModePage if the desktop service takes over while
    // this tab is already open.
    const runtime = ext().runtime;
    let watchPort: chrome.runtime.Port | null = null;
    try {
      watchPort = runtime.connect({ name: "killjoy/watch" });
      watchPort.onMessage.addListener((raw: unknown) => {
        if (raw && typeof raw === "object" && (raw as { kind?: string }).kind === "status") {
          void getExtensionMode().then((next) => {
            if (next?.mode === "service") {
              setMode(next);
            }
          });
        }
      });
    } catch {
      watchPort = null;
    }
    return () => {
      try {
        watchPort?.disconnect();
      } catch {
        // Already disconnected.
      }
    };
  }, []);

  if (checking) {
    return (
      <div class="full-state">
        <p class="loading" role="status">
          Opening Killjoy…
        </p>
      </div>
    );
  }

  if (mode?.mode === "service") {
    return <ServiceModePage mode={mode} />;
  }

  if (showSetup || mode?.mode === "none") {
    const canCancel = mode !== null && mode.mode !== "none";
    return (
      <FirstRun
        api={extApi}
        onCancel={canCancel ? () => setShowSetup(false) : undefined}
        onComplete={(target) => {
          void getExtensionMode().then((next) => {
            const resolved = next ?? { mode: "device" as const };
            setMode(resolved);
            setShowSetup(false);
            if (resolved.mode === "device") {
              bootBackend();
              go(target);
            }
          });
        }}
      />
    );
  }

  const shell: Shell = {
    screens: DESKTOP_SCREENS,
    replaceScreens: true,
    bottomTabs: PHONE_TABS,
    bottomTabFor,
    screen: (name) =>
      name === "settings" ? (
        <Settings
          incognitoAllowed={incognitoAllowed}
          onRunSetup={() => setShowSetup(true)}
        />
      ) : null,
    foot: () => <ExtensionFoot />,
    notice: mode?.replaced_device
      ? () => (
          <div class="banner" role="alert" data-testid="replaced-device-notice">
            <strong>This browser stopped running as its own device.</strong>{" "}
            {mode.replaced_device!.message}
          </div>
        )
      : undefined,
    offline: {
      title: "Killjoy isn’t answering",
      body: "The extension background isn’t answering right now. Reload this tab if it doesn’t reconnect in a moment.",
      banner: (
        <>
          <strong>Killjoy isn’t answering.</strong> What you see may be out of date, and changes can’t be made until it
          reconnects.
        </>
      ),
    },
  };

  return <App shell={shell} />;
}

const root = document.getElementById("app");
if (root && !isEmbeddedInFrame()) {
  render(<ExtensionApp />, root);
}
