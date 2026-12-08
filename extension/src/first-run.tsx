// First-run walk-through for the browser extension (mode "none", or reopened from Settings).
// Matches Android's `Onboarding.kt`, `AccountLinkScreens.kt`, and `AccountScreens.kt`.

import { useEffect, useState } from "preact/hooks";
import { ApiError } from "../../web/src/api/client";
import type { AccountLinkState, PairingState } from "../../web/src/api/types";
import { duration } from "../../web/src/lib/format";
import { Mark } from "../../web/src/mark.gen";
import { Field } from "../../web/src/ui/common";
import {
  defaultBrowserDeviceName,
  enterStandaloneMode,
  openExtensionTab,
  type ExtensionApi,
} from "./ext-api";

const DEFAULT_RELAY = "https://relay.killjoy.day";
const PRIVACY_URL = "https://killjoy.day/privacy";

type Step = "welcome" | "sign-in" | "pair" | "create" | "standalone";

function friendlyError(e: unknown): string {
  if (e instanceof ApiError) return e.message;
  return e instanceof Error ? e.message : String(e);
}

function timeLeftText(ms: number): string {
  const sec = Math.max(0, Math.ceil(ms / 1000));
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  const rem = sec % 60;
  return rem > 0 ? `${min}m ${rem}s` : `${min}m`;
}

function cleanPairingCode(raw: string): string {
  return raw.trim().toUpperCase();
}

function formatPairingCode(raw: string): string {
  return raw.trim().toUpperCase();
}

function relayHost(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

function SignInPrivacyNote() {
  return (
    <div style={{ marginTop: "16px" }}>
      <p class="small muted">
        Signing in keeps a copy of your account’s keys with Killjoy so new devices can join.
      </p>
      <details style={{ marginTop: "6px" }}>
        <summary class="small muted">How this works</summary>
        <p class="small muted" style={{ marginTop: "6px" }}>
          Keeping a copy of your keys lets new devices join with your email, Google, GitHub, or a passkey. After
          signing in, you can lock your account with a passkey so Killjoy can’t read it, or pair devices directly
          instead.{" "}
          <a href={PRIVACY_URL} target="_blank" rel="noopener noreferrer">
            Privacy
          </a>
        </p>
      </details>
    </div>
  );
}

export function FirstRun({
  api,
  onComplete,
  onCancel,
}: {
  api: ExtensionApi;
  /** Called once the browser has signed in, paired, or chosen standalone mode. */
  onComplete: (route: "today" | "devices") => void;
  /** Provided when reopened from Settings so the user can return cleanly. */
  onCancel?: () => void;
}) {
  const [step, setStep] = useState<Step>("welcome");
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, []);

  if (step === "sign-in") {
    return (
      <SignInFlow
        api={api}
        now={now}
        onBack={() => setStep("welcome")}
        onDone={onComplete}
      />
    );
  }

  if (step === "pair") {
    return (
      <PairFlow
        api={api}
        now={now}
        onBack={() => setStep("welcome")}
        onDone={onComplete}
      />
    );
  }

  if (step === "create") {
    return (
      <CreateAccountFlow
        api={api}
        onBack={() => setStep("welcome")}
        onDone={onComplete}
      />
    );
  }

  if (step === "standalone") {
    return (
      <StandaloneFlow
        api={api}
        onBack={() => setStep("welcome")}
        onDone={() => onComplete("today")}
      />
    );
  }

  return (
    <main class="onboarding" id="main">
      <div>
        {onCancel && (
          <p style={{ marginBottom: "16px" }}>
            <button type="button" class="link-button small" onClick={onCancel}>
              Back
            </button>
          </p>
        )}
        <div class="onboarding-wordmark">
          <Mark />
          <span class="title">Killjoy</span>
        </div>
        <p class="sentence-lead">
          You tell it when to stop you, and it does, however you feel about that at the time.
        </p>
        <SignInPrivacyNote />
      </div>

      <footer class="onboarding-footer">
        <button
          type="button"
          class="button primary full"
          onClick={() => setStep("sign-in")}
        >
          Sign in
        </button>
        <div class="action-links">
          <button type="button" class="link-button" onClick={() => setStep("pair")}>
            Use another device to sign in
          </button>
          <button type="button" class="link-button soft" onClick={() => setStep("standalone")}>
            Use on this browser only
          </button>
        </div>
        <details style={{ marginTop: "12px" }}>
          <summary class="small muted">Advanced</summary>
          <div class="action-links" style={{ marginTop: "8px" }}>
            <button type="button" class="link-button soft" onClick={() => setStep("create")}>
              Create account on a custom relay
            </button>
          </div>
        </details>
      </footer>
    </main>
  );
}

// ------------------------------------------------------------------ Sign in

function SignInFlow({
  api,
  now,
  onBack,
  onDone,
}: {
  api: ExtensionApi;
  now: number;
  onBack: () => void;
  onDone: (route: "today" | "devices") => void;
}) {
  const [link, setLink] = useState<AccountLinkState | null>(null);
  const [sameDevice, setSameDevice] = useState(true);
  const [starting, setStarting] = useState(true);
  const [cancelling, setCancelling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [launchedId, setLaunchedId] = useState<string | null>(null);

  const startLink = async (useSameDevice = sameDevice, adoptExisting = true) => {
    setStarting(true);
    setError(null);
    setSameDevice(useSameDevice);
    try {
      if (adoptExisting) {
        const existing = await api.accountLink().catch(() => null);
        if (existing && existing.state === "waiting" && existing.expires_at > Date.now()) {
          setLink(existing);
          setSameDevice(!existing.check_code);
          setStarting(false);
          return;
        }
      }
      const started = await api.startAccountLink({
        purpose: "join",
        device_name: defaultBrowserDeviceName(),
        ...(useSameDevice ? { return: "tab" } : {}),
      });
      const waiting: AccountLinkState = {
        state: "waiting",
        id: started.id,
        url: started.url,
        check_code: started.check_code,
        purpose: started.purpose,
        expires_at: started.expires_at,
      };
      setLink(waiting);
      setLaunchedId(started.id);
      if (useSameDevice) {
        openExtensionTab(started.url);
      }
    } catch (e) {
      setError(friendlyError(e));
    } finally {
      setStarting(false);
    }
  };

  useEffect(() => {
    void startLink(true, true);
  }, []);

  useEffect(() => {
    if (link?.state === "done") {
      onDone("today");
    }
  }, [link?.state]);

  useEffect(() => {
    if (link?.state !== "waiting") return;
    if (sameDevice && launchedId !== link.id) {
      setLaunchedId(link.id);
      openExtensionTab(link.url);
    }
    let alive = true;
    const poll = async () => {
      try {
        const next = await api.accountLink();
        if (!alive) return;
        setLink(next);
      } catch (e) {
        if (!alive) return;
        if (e instanceof ApiError && e.kind === "not_found") {
          setLink({ state: "cancelled" });
        }
      }
    };
    const timer = setInterval(() => void poll(), 1000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [link?.state, link?.state === "waiting" ? link.id : "", sameDevice]);

  const switchToOtherDevice = async () => {
    if (cancelling) return;
    setCancelling(true);
    try {
      await api.cancelAccountLink().catch(() => undefined);
    } finally {
      setCancelling(false);
    }
    await startLink(false, false);
  };

  const cancelAndBack = async () => {
    if (cancelling) return;
    if (link?.state === "waiting") {
      setCancelling(true);
      try {
        await api.cancelAccountLink();
      } catch {
        // Ignore not_found or already finished.
      } finally {
        setCancelling(false);
      }
    }
    onBack();
  };

  if (link?.state === "done") {
    return (
      <main class="onboarding" id="main">
        <div>
          <h1>Signed in</h1>
          <p class="small muted" style={{ marginTop: "14px" }}>
            Opening Killjoy…
          </p>
        </div>
      </main>
    );
  }

  if (link?.state === "waiting") {
    const left = Math.max(0, link.expires_at - now);
    const expired = left === 0;
    const checkCode = link.check_code;
    return (
      <main class="onboarding" id="main">
        <div>
          <p style={{ marginBottom: "12px" }}>
            <button type="button" class="link-button small" onClick={() => void cancelAndBack()}>
              Back
            </button>
          </p>
          <h1>{expired ? "Sign-in expired" : checkCode ? "Sign in on another device" : "Sign in"}</h1>
          {expired ? (
            <p class="muted" style={{ marginTop: "14px" }}>
              Sign-in expired after 10 minutes. Start again to continue.
            </p>
          ) : checkCode ? (
            <>
              <p class="muted" style={{ marginTop: "14px" }}>
                Open this address on another device and confirm the code below:
              </p>
              <p class="small muted" style={{ marginTop: "8px", wordBreak: "break-all" }}>
                {link.url}
              </p>
              <p
                class="pairing-code"
                data-testid="check-code"
                aria-label={`Check code ${checkCode.split("").join(" ")}`}
              >
                {checkCode}
              </p>
              <p class="small muted">
                This code must match the code shown on the page, so that nobody else’s browser can be added to your
                account.
              </p>
              <p style={{ fontWeight: 600, color: "var(--ink)", marginTop: "12px" }}>
                Waiting for the other device. Expires in {timeLeftText(left)}.
              </p>
            </>
          ) : (
            <p class="muted" style={{ marginTop: "14px" }}>
              Finish signing in in the tab that opened, and this page will update automatically.
            </p>
          )}
        </div>
        <footer class="onboarding-footer">
          {expired ? (
            <button type="button" class="button primary full" onClick={() => void startLink(sameDevice, false)}>
              Start again
            </button>
          ) : (
            <button
              type="button"
              class="button primary full"
              onClick={() => openExtensionTab(link.url)}
            >
              Open sign-in page
            </button>
          )}
          <div class="action-links">
            {!expired && !checkCode && (
              <button
                type="button"
                class="link-button"
                disabled={cancelling}
                onClick={() => void switchToOtherDevice()}
              >
                Sign in on another device instead
              </button>
            )}
            <button
              type="button"
              class="link-button soft"
              disabled={cancelling}
              onClick={() => void cancelAndBack()}
            >
              {cancelling ? "Cancelling…" : "Cancel"}
            </button>
          </div>
        </footer>
      </main>
    );
  }

  return (
    <main class="onboarding" id="main">
      <div>
        <p style={{ marginBottom: "12px" }}>
          <button type="button" class="link-button small" onClick={() => void cancelAndBack()}>
            Back
          </button>
        </p>
        <h1>Sign in</h1>
        {starting ? (
          <p class="small muted" style={{ marginTop: "14px" }}>
            Opening sign-in…
          </p>
        ) : (
          <p class="danger-text" role="alert" style={{ marginTop: "14px" }}>
            {error ??
              (link?.state === "failed"
                ? link.reason
                : link?.state === "cancelled"
                  ? "Sign-in cancelled."
                  : "Couldn’t start sign-in.")}
          </p>
        )}
      </div>
      {!starting && (
        <footer class="onboarding-footer">
          <button type="button" class="button primary full" onClick={() => void startLink(sameDevice, false)}>
            Start again
          </button>
          <div class="action-links">
            <button type="button" class="link-button soft" onClick={onBack}>
              Back
            </button>
          </div>
        </footer>
      )}
    </main>
  );
}

// ------------------------------------------------------------------ Pair

function PairFlow({
  api,
  now,
  onBack,
  onDone,
}: {
  api: ExtensionApi;
  now: number;
  onBack: () => void;
  onDone: (route: "today" | "devices") => void;
}) {
  const [asPerson, setAsPerson] = useState(false);
  const [deviceName, setDeviceName] = useState(() => defaultBrowserDeviceName());
  const [relay, setRelay] = useState(DEFAULT_RELAY);
  const [invitation, setInvitation] = useState("");
  const [pairing, setPairing] = useState<PairingState | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    api.pairing().then(setPairing, () => setPairing(null));
  }, []);

  useEffect(() => {
    if (pairing?.state !== "waiting") return;
    let alive = true;
    const timer = setInterval(() => {
      api.pairing().then(
        (next) => {
          if (!alive) return;
          setPairing(next);
        },
        (e) => {
          if (!alive) return;
          if (e instanceof ApiError && e.kind === "not_found") {
            setPairing({ state: "failed", reason: "Code expired." });
          }
        },
      );
    }, 1500);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [pairing?.state]);

  const start = async () => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const started = asPerson
        ? await api.joinAsPerson({
            relay: relay.trim(),
            code: cleanPairingCode(invitation),
            device_name: deviceName.trim(),
          })
        : await api.startPairing({
            relay: relay.trim(),
            device_name: deviceName.trim(),
          });
      setPairing({ state: "waiting", code: started.code, expires_at: started.expires_at });
    } catch (e) {
      setError(friendlyError(e));
    } finally {
      setBusy(false);
    }
  };

  const cancel = async () => {
    setBusy(true);
    setError(null);
    try {
      const cancelled = await api.cancelPairing();
      setPairing(null);
      setNotice(
        cancelled.withdrawn
          ? `Cancelled pairing ${cancelled.code}.`
          : `Cancelled pairing ${cancelled.code}. Couldn’t reach the relay, so the code stays open until it expires, though this browser won’t join.`,
      );
    } catch (e) {
      if (e instanceof ApiError && e.kind === "not_found") setPairing(null);
      else setError(friendlyError(e));
    } finally {
      setBusy(false);
    }
  };

  if (pairing?.state === "done") {
    return (
      <main class="onboarding" id="main">
        <div>
          <h1>This browser is signed in</h1>
          <p class="sentence-lead" style={{ marginTop: "14px" }}>
            Rules, limits, and usage are now syncing with your account.
          </p>
        </div>
        <footer class="onboarding-footer">
          <button type="button" class="button primary full" onClick={() => onDone("today")}>
            Go to Today
          </button>
          <div class="action-links">
            <button type="button" class="link-button soft" onClick={() => onDone("devices")}>
              View devices
            </button>
          </div>
        </footer>
      </main>
    );
  }

  if (pairing?.state === "waiting") {
    const left = Math.max(0, pairing.expires_at - now);
    const expired = left === 0;
    return (
      <main class="onboarding" id="main">
        <div>
          <p style={{ marginBottom: "12px" }}>
            <button type="button" class="link-button small" onClick={onBack}>
              Back
            </button>
          </p>
          <h1>{asPerson ? "Waiting for admission" : "Pairing code"}</h1>
          {asPerson ? (
            <>
              <p class="muted" style={{ marginTop: "14px" }}>
                Invitation sent. Ask the person who invited you to open “Add a person” and admit this browser (or run{" "}
                <code>killjoy person admit</code>).
              </p>
              <p
                style={{
                  marginTop: "16px",
                  fontWeight: 600,
                  color: expired ? "var(--pink)" : "var(--ink)",
                }}
              >
                {expired ? "Invitation expired." : `Waiting to be admitted. Expires in ${timeLeftText(left)}.`}
              </p>
            </>
          ) : (
            <>
              <p class="muted" style={{ marginTop: "14px" }}>
                On a device already on your account, open “Link device, app, or agent” (or run{" "}
                <code>killjoy pair accept</code>) and enter this code:
              </p>
              <p
                class="pairing-code"
                data-testid="pairing-code"
                aria-label={`Pairing code ${pairing.code.split("").join(" ")}`}
              >
                {formatPairingCode(pairing.code)}
              </p>
              <p style={{ fontWeight: 600, color: expired ? "var(--pink)" : "var(--ink)" }}>
                {expired ? "Code expired." : `Waiting for the other device. Expires in ${timeLeftText(left)}.`}
              </p>
            </>
          )}
          <p class="small muted" style={{ marginTop: "16px" }}>
            Relay: {relayHost(relay)}
          </p>
        </div>

        <footer class="onboarding-footer">
          {error && (
            <p class="error-text" role="alert">
              {error}
            </p>
          )}
          {expired && !asPerson && (
            <button type="button" class="button primary full" disabled={busy} onClick={() => void start()}>
              Get new code
            </button>
          )}
          <div class="action-links">
            <button type="button" class="link-button soft" disabled={busy} onClick={() => void cancel()}>
              {asPerson ? "Cancel" : "Cancel pairing"}
            </button>
          </div>
        </footer>
      </main>
    );
  }

  const ready =
    !busy &&
    deviceName.trim().length > 0 &&
    relay.trim().length > 0 &&
    (!asPerson || cleanPairingCode(invitation).length >= 8);

  return (
    <form
      class="onboarding"
      id="main"
      onSubmit={(e) => {
        e.preventDefault();
        if (ready) void start();
      }}
    >
      <div class="stack">
        <p style={{ marginBottom: "4px" }}>
          <button type="button" class="link-button small" onClick={onBack}>
            Back
          </button>
        </p>
        <h1>{asPerson ? "Join as a new person" : "Join account"}</h1>
        <p class="muted">
          {asPerson
            ? "Join someone’s account as a separate person with your own rules and usage. Enter their invitation code below, then they’ll admit this browser."
            : "Add this browser to an existing Killjoy account using a code on another device."}
        </p>
        {notice && (
          <p class="small" role="status">
            {notice}
          </p>
        )}
        {asPerson && (
          <Field label="Invitation code">
            <input
              type="text"
              class="mono"
              placeholder="WXYZ-2345"
              value={invitation}
              onInput={(e) => {
                setInvitation(e.currentTarget.value);
                setError(null);
              }}
            />
          </Field>
        )}
        <Field label="Device name">
          <input
            type="text"
            maxLength={48}
            value={deviceName}
            onInput={(e) => {
              setDeviceName(e.currentTarget.value);
              setError(null);
            }}
          />
        </Field>
        <Field label="Relay address">
          <input
            type="url"
            maxLength={200}
            value={relay}
            onInput={(e) => {
              setRelay(e.currentTarget.value);
              setError(null);
            }}
          />
        </Field>
        <p style={{ marginTop: "4px" }}>
          <button
            type="button"
            class="link-button small"
            onClick={() => {
              setAsPerson(!asPerson);
              setError(null);
            }}
          >
            {asPerson ? "Join your own account instead" : "Join as a new person"}
          </button>
        </p>
      </div>

      <footer class="onboarding-footer">
        {(error || pairing?.state === "failed") && (
          <p class="error-text" role="alert">
            {error ?? (pairing?.state === "failed" ? pairing.reason : "")}
          </p>
        )}
        <button type="submit" class="button primary full" disabled={!ready}>
          {busy ? (asPerson ? "Joining…" : "Requesting code…") : asPerson ? "Join" : "Get pairing code"}
        </button>
      </footer>
    </form>
  );
}

// --------------------------------------------------- Create on custom relay

function CreateAccountFlow({
  api,
  onBack,
  onDone,
}: {
  api: ExtensionApi;
  onBack: () => void;
  onDone: (route: "today" | "devices") => void;
}) {
  const [deviceName, setDeviceName] = useState(() => defaultBrowserDeviceName());
  const [relay, setRelay] = useState(DEFAULT_RELAY);
  const [signupToken, setSignupToken] = useState("");
  const [showToken, setShowToken] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [createdAccount, setCreatedAccount] = useState<string | null>(null);

  const canSubmit = !busy && deviceName.trim().length > 0 && relay.trim().length > 0;

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      const created = await api.createAccount({
        relay: relay.trim(),
        signup_token: signupToken.trim(),
        device_name: deviceName.trim(),
      });
      setCreatedAccount(created.account);
    } catch (e) {
      setError(friendlyError(e));
    } finally {
      setBusy(false);
    }
  };

  if (createdAccount) {
    return (
      <main class="onboarding" id="main">
        <div>
          <h1>Account created</h1>
          <p class="sentence-lead" style={{ marginTop: "14px" }}>
            This browser is now the first device on your account. Link other devices anytime under Devices.
          </p>
          <p class="small muted" style={{ marginTop: "16px" }}>
            Account {createdAccount.slice(0, 12)}… · Relay: {relayHost(relay)}
          </p>
        </div>
        <footer class="onboarding-footer">
          <button type="button" class="button primary full" onClick={() => onDone("today")}>
            Go to Today
          </button>
          <div class="action-links">
            <button type="button" class="link-button soft" onClick={() => onDone("devices")}>
              View devices
            </button>
          </div>
        </footer>
      </main>
    );
  }

  return (
    <form
      class="onboarding"
      id="main"
      onSubmit={(e) => {
        e.preventDefault();
        if (canSubmit) void submit();
      }}
    >
      <div class="stack">
        <p style={{ marginBottom: "4px" }}>
          <button type="button" class="link-button small" onClick={onBack}>
            Back
          </button>
        </p>
        <h1>Create account</h1>
        <p class="muted">
          Creates a new account on a relay with this browser as the first device. All synced data is encrypted on this
          browser first.
        </p>
        <Field label="Device name">
          <input
            type="text"
            maxLength={48}
            value={deviceName}
            onInput={(e) => {
              setDeviceName(e.currentTarget.value);
              setError(null);
            }}
          />
        </Field>
        <Field label="Relay address">
          <input
            type="url"
            maxLength={200}
            value={relay}
            onInput={(e) => {
              setRelay(e.currentTarget.value);
              setError(null);
            }}
          />
        </Field>
        <Field label="Signup token" help="Required if your relay uses invite-only signups.">
          <input
            type={showToken ? "text" : "password"}
            maxLength={128}
            autocomplete="off"
            spellcheck={false}
            placeholder="Token from your relay"
            value={signupToken}
            onInput={(e) => {
              setSignupToken(e.currentTarget.value);
              setError(null);
            }}
          />
        </Field>
        <p>
          <button
            type="button"
            class="link-button small soft"
            onClick={() => setShowToken(!showToken)}
          >
            {showToken ? "Hide token" : "Show token"}
          </button>
        </p>
      </div>

      <footer class="onboarding-footer">
        {error && (
          <p class="error-text" role="alert">
            {error}
          </p>
        )}
        <button type="submit" class="button primary full" disabled={!canSubmit}>
          {busy ? "Creating account…" : "Create account"}
        </button>
      </footer>
    </form>
  );
}

// ------------------------------------------------------------ Standalone

const COMMON_ESSENTIALS = ["mail.google.com", "calendar.google.com", "maps.google.com", "docs.google.com"];

function StandaloneFlow({
  api,
  onBack,
  onDone,
}: {
  api: ExtensionApi;
  onBack: () => void;
  onDone: () => void;
}) {
  const [selected, setSelected] = useState<string[]>([]);
  const [custom, setCustom] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const toggle = (domain: string) => {
    setSelected((prev) => (prev.includes(domain) ? prev.filter((d) => d !== domain) : [...prev, domain]));
  };

  const addCustom = () => {
    const clean = custom
      .trim()
      .toLowerCase()
      .replace(/^https?:\/\//, "")
      .replace(/^www\./, "")
      .split("/")[0] ?? "";
    if (!clean) return;
    if (!selected.includes(clean)) setSelected((prev) => [...prev, clean]);
    setCustom("");
  };

  const finish = async () => {
    setBusy(true);
    setError(null);
    try {
      await enterStandaloneMode();
      if (selected.length > 0) {
        await api
          .addRule({
            kind: "allow",
            name: "Always allowed",
            target: { any: selected.map((domain) => ({ domain })) },
          })
          .catch(() => {
            // Standalone allow rule can always be added from Rules later.
          });
      }
      onDone();
    } catch (e) {
      setError(friendlyError(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <main class="onboarding" id="main">
      <div class="stack">
        <p style={{ marginBottom: "4px" }}>
          <button type="button" class="link-button small" onClick={onBack}>
            Back
          </button>
        </p>
        <h1>Always allowed sites</h1>
        <p class="muted">
          Choose any sites that should stay open regardless of future rules, such as banking, maps, or email. You can
          change this later under Rules.
        </p>

        <div class="chips" style={{ marginTop: "8px" }}>
          {COMMON_ESSENTIALS.map((domain) => {
            const on = selected.includes(domain);
            return (
              <button
                key={domain}
                type="button"
                class={`button small${on ? " primary" : ""}`}
                aria-pressed={on}
                onClick={() => toggle(domain)}
              >
                {domain}
              </button>
            );
          })}
        </div>

        <form
          class="row"
          style={{ marginTop: "8px", alignItems: "flex-end" }}
          onSubmit={(e) => {
            e.preventDefault();
            addCustom();
          }}
        >
          <Field label="Add another site (optional)">
            <input
              type="text"
              placeholder="bank.example.com"
              value={custom}
              onInput={(e) => setCustom(e.currentTarget.value)}
            />
          </Field>
          <button type="submit" class="button" disabled={!custom.trim()}>
            Add
          </button>
        </form>

        {selected.filter((d) => !COMMON_ESSENTIALS.includes(d)).length > 0 && (
          <div class="chips">
            {selected
              .filter((d) => !COMMON_ESSENTIALS.includes(d))
              .map((domain) => (
                <span key={domain} class="chip">
                  {domain}
                  <button type="button" aria-label={`Remove ${domain}`} onClick={() => toggle(domain)}>
                    ×
                  </button>
                </span>
              ))}
          </div>
        )}

        <p class="small muted" style={{ marginTop: "8px" }}>
          This browser will run on its own with local rules and usage (day resets at 04:00, {duration(0)} used so far).
          You can sign in to an account anytime under Settings.
        </p>
      </div>

      <footer class="onboarding-footer">
        {error && (
          <p class="error-text" role="alert">
            {error}
          </p>
        )}
        <button type="button" class="button primary full" disabled={busy} onClick={() => void finish()}>
          {busy ? "Finishing…" : "Finish"}
        </button>
      </footer>
    </main>
  );
}
