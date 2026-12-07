// Full Mast app inside the browser extension (`app.html`).
// Reuses the shared dashboard screens (`web/src/screens/`) over `ExtensionApi`
// and `extensionWatch`, with the phone app's sections and first-run flow.

import "../../web/src/styles.css";
import { render } from "preact";
import { useEffect, useState } from "preact/hooks";
import { App, type Shell } from "../../web/src/app";
import { count, relative } from "../../web/src/lib/format";
import { go, href, route } from "../../web/src/lib/route";
import { Settings } from "../../web/src/screens/Settings";
import { connection, now, start, status, useBackend } from "../../web/src/state/store";
import { isAllowedIncognitoAccess } from "./browser-api";
import {
  ExtensionApi,
  extensionWatch,
  getExtensionMode,
  isStandaloneChosen,
  type MastModeResponse,
} from "./ext-api";
import { FirstRun } from "./first-run";

const extApi = new ExtensionApi();

function ExtensionFoot({ mode }: { mode: MastModeResponse }) {
  const s = status.value;
  const c = connection.value;
  const live = c === "ok";
  const label =
    mode.mode === "service"
      ? live
        ? "Desktop service"
        : "Service not running"
      : live
        ? "This browser"
        : "Not answering";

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
  const [mode, setMode] = useState<MastModeResponse | null>(null);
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
      const resolved: MastModeResponse = detected ?? { mode: "none" };
      const standalone = await isStandaloneChosen();
      setMode(resolved);
      if (resolved.mode === "none" && !standalone) {
        setShowSetup(true);
      } else if (route.value.parts[0] === "onboarding") {
        setShowSetup(true);
      } else {
        bootBackend();
      }
      setChecking(false);
    })();
  }, []);

  if (checking) {
    return (
      <div class="full-state">
        <p class="loading" role="status">
          Opening Mast…
        </p>
      </div>
    );
  }

  if (showSetup || mode?.mode === "none") {
    const canCancel = mode !== null && mode.mode !== "none";
    return (
      <FirstRun
        api={extApi}
        onCancel={canCancel ? () => setShowSetup(false) : undefined}
        onComplete={(target) => {
          void getExtensionMode().then((next) => {
            setMode(next && next.mode !== "none" ? next : { mode: "device" });
            setShowSetup(false);
            bootBackend();
            go(target);
          });
        }}
      />
    );
  }

  const activeMode = mode ?? { mode: "device" };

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
    foot: () => <ExtensionFoot mode={activeMode} />,
    offline:
      activeMode.mode === "service"
        ? {
            title: "The Mast service isn’t running",
            body: "This extension is connected to the Mast service on this computer, and it isn’t answering. Start mastd and this page reconnects by itself.",
            banner: (
              <>
                <strong>The Mast service isn’t running.</strong> What you see may be out of date, and changes can’t be
                made. This page reconnects automatically when <code>mastd</code> starts again.
              </>
            ),
          }
        : {
            title: "Mast isn’t answering",
            body: "The extension background isn’t answering right now. Reload this tab if it doesn’t reconnect in a moment.",
            banner: (
              <>
                <strong>Mast isn’t answering.</strong> What you see may be out of date, and changes can’t be made until it
                reconnects.
              </>
            ),
          },
  };

  return <App shell={shell} />;
}

const root = document.getElementById("app");
if (root) {
  render(<ExtensionApp />, root);
}
