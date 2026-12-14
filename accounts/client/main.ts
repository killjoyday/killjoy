// Browser client entry point for killjoy-accounts (/assets/app.js).
// Dispatches by <main data-page="..."> with zero inline scripts.

import {
  type AdmitAccess,
  type BundleShape,
  EncKeyPair,
  admitWithBundle,
  b64,
  buildSignedKeeperRevocation,
  fromB64,
  openAttachedBundle,
  openPasskeyBox,
  randomBytes,
  renewWithBundle,
  revokeWithBundle,
  sealLinkAnswer,
  sealPasskeyBox,
} from "./crypto.ts";
import { evalPasskeyPrf, registerPasskey, signInWithPasskey, webauthnAvailable } from "./webauthn.ts";

function showText(id: string, text: string | null): void {
  const el = document.getElementById(id);
  if (!el) return;
  if (text === null) {
    el.textContent = "";
    el.classList.add("hidden");
  } else {
    el.textContent = text;
    el.classList.remove("hidden");
  }
}

async function apiJson<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, {
    ...init,
    headers: {
      accept: "application/json",
      ...(init?.body ? { "content-type": "application/json" } : {}),
      ...(init?.headers ?? {}),
    },
  });
  const data = (await res.json().catch(() => ({}))) as T & { error?: { message?: string } };
  if (!res.ok) {
    throw new Error(data.error?.message ?? `Request failed (${res.status})`);
  }
  return data;
}

// --- Sign-in page -----------------------------------------------------------

function initSignInPage(main: HTMLElement): void {
  const nextUrl = main.dataset.next || "/account";
  const passkeyBtn = document.getElementById("passkey-signin-btn") as HTMLButtonElement | null;
  if (passkeyBtn) {
    if (!webauthnAvailable()) {
      passkeyBtn.disabled = true;
      passkeyBtn.textContent = "Passkeys unavailable in this browser";
    } else {
      passkeyBtn.addEventListener("click", async () => {
        showText("signin-error", null);
        passkeyBtn.disabled = true;
        try {
          const redirect = await signInWithPasskey(nextUrl);
          window.location.assign(redirect);
        } catch (err) {
          showText("signin-error", err instanceof Error ? err.message : "Passkey sign-in failed.");
          passkeyBtn.disabled = false;
        }
      });
    }
  }

  const startForm = document.querySelector<HTMLFormElement>("#email-start-form")!;
  const verifyForm = document.querySelector<HTMLFormElement>("#email-verify-form")!;
  const email = document.querySelector<HTMLInputElement>("#signin-email")!;
  const address = document.querySelector<HTMLInputElement>("#verify-email")!;
  const code = document.querySelector<HTMLInputElement>("#verify-code")!;
  const resend = document.querySelector<HTMLButtonElement>("#resend-code")!;
  const change = document.querySelector<HTMLAnchorElement>("#change-email")!;
  const methods = document.getElementById("signin-methods")!;
  const step = document.getElementById("email-step")!;
  const sendButton = startForm.querySelector("button")!;
  const verifyButton = verifyForm.querySelector("button")!;
  let timer: number | undefined;

  function showCode() {
    methods.classList.add("hidden");
    step.classList.remove("hidden");
    document.getElementById("sent-address")!.textContent = address.value;
    code.value = "";
    code.focus();
    const until = Date.now() + 30_000;
    window.clearInterval(timer);
    const update = () => {
      const seconds = Math.ceil((until - Date.now()) / 1000);
      resend.disabled = seconds > 0;
      resend.textContent = seconds > 0 ? `Resend code in ${seconds}s` : "Resend code";
      if (seconds <= 0) window.clearInterval(timer);
    };
    timer = window.setInterval(update, 1000);
    update();
  }
  if (address.value) showCode();

  change.addEventListener("click", (event) => {
    event.preventDefault();
    if (sendButton.disabled || verifyButton.disabled) return;
    window.clearInterval(timer);
    methods.classList.remove("hidden");
    step.classList.add("hidden");
    address.value = "";
    email.focus();
    email.select();
  });

  startForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (sendButton.disabled || verifyButton.disabled) return;
    const target = address.value || email.value.trim();
    const errorId = address.value ? "code-error" : "signin-error";
    showText(errorId, null);
    sendButton.disabled = resend.disabled = email.disabled = true;
    try {
      await apiJson("/auth/email/start", {
        method: "POST",
        body: JSON.stringify({ email: target, next: nextUrl }),
      });
      address.value = target;
      showCode();
    } catch (err) {
      resend.disabled = false;
      showText(errorId, err instanceof Error ? err.message : "Could not send sign-in code.");
    } finally {
      sendButton.disabled = email.disabled = false;
    }
  });

  code.addEventListener("input", () => {
    code.value = code.value.replace(/[\s-]/g, "");
    if (/^\d{6}$/.test(code.value)) verifyForm.requestSubmit();
  });
  verifyForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (sendButton.disabled || verifyButton.disabled) return;
    showText("code-error", null);
    verifyButton.disabled = code.readOnly = true;
    verifyButton.textContent = "Checking…";
    try {
      const data = await apiJson<{ redirect: string }>("/auth/email/verify", {
        method: "POST",
        body: JSON.stringify({ email: address.value, code: code.value }),
      });
      window.location.assign(data.redirect || "/account");
    } catch (err) {
      showText("code-error", err instanceof Error ? err.message : "Invalid or expired sign-in code.");
      verifyButton.disabled = code.readOnly = false;
      verifyButton.textContent = "Continue";
      code.focus();
      code.select();
    }
  });
}

// --- Account page -----------------------------------------------------------

type BundleApiResponse =
  | { mode: "service"; bundle: BundleShape; updated_at: number }
  | {
      mode: "passkey";
      box: string;
      passkey_credential_id: string;
      prf_salt: string;
      user_id: string;
      updated_at: number;
    };

async function loadUserBundle(onStatus?: (msg: string) => void): Promise<BundleShape> {
  const stored = await apiJson<BundleApiResponse>("/api/bundle");
  if (stored.mode === "service") {
    return stored.bundle;
  }
  onStatus?.("Waiting for your passkey…");
  const prfOutput = await evalPasskeyPrf(stored.passkey_credential_id, fromB64(stored.prf_salt));
  return JSON.parse(openPasskeyBox(prfOutput, stored.user_id, stored.box)) as BundleShape;
}

const DAY_MS = 24 * 60 * 60 * 1000;
const THIRTY_DAYS_MS = 30 * DAY_MS;

function buildAgentAccess(choice: string, loosen: boolean): AdmitAccess {
  const read = ["summary", "rules", "state", "detail", "ext"] as const;
  if (choice === "coach") {
    return {
      read,
      rules: { add_block: { max_retire_ms: DAY_MS }, add_allow: loosen, retire: loosen },
      expiresInMs: null,
    };
  }
  if (choice === "read") {
    return {
      read,
      ...(loosen ? { rules: { add_allow: true, retire: true } } : {}),
      expiresInMs: null,
    };
  }
  return {
    read,
    rules: { add_block: { max_retire_ms: THIRTY_DAYS_MS }, add_allow: loosen, retire: loosen },
    expiresInMs: null,
  };
}

function initAccountPage(main: HTMLElement): void {
  const userId = main.dataset.userId ?? "";
  const bundleMode = main.dataset.bundleMode ?? "none";

  const clearMessages = () => {
    showText("account-status", null);
    showText("account-error", null);
  };

  // Add passkey
  const addPasskeyBtn = document.getElementById("add-passkey-btn") as HTMLButtonElement | null;
  if (addPasskeyBtn) {
    if (!webauthnAvailable()) {
      addPasskeyBtn.disabled = true;
    } else {
      addPasskeyBtn.addEventListener("click", async () => {
        clearMessages();
        showText("passkey-note", null);
        addPasskeyBtn.disabled = true;
        try {
          const saved = await registerPasskey("Passkey");
          if (!saved.prf_supported) {
            showText(
              "passkey-note",
              "Passkey added. This browser or passkey can be used to sign in, but cannot lock your account.",
            );
            // Reload after a short beat so the list updates, or keep notice visible via reload button
            setTimeout(() => window.location.reload(), 1500);
          } else {
            window.location.reload();
          }
        } catch (err) {
          showText("account-error", err instanceof Error ? err.message : "Could not add passkey.");
          addPasskeyBtn.disabled = false;
        }
      });
    }
  }

  // Connect Google / GitHub
  document.querySelectorAll<HTMLButtonElement>("[data-connect-oauth]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      clearMessages();
      const provider = btn.dataset.connectOauth;
      if (!provider) return;
      btn.disabled = true;
      try {
        const data = await apiJson<{ url: string }>(`/auth/${provider}/connect`, {
          method: "POST",
          body: "{}",
        });
        window.location.assign(data.url);
      } catch (err) {
        showText("account-error", err instanceof Error ? err.message : "Could not connect provider.");
        btn.disabled = false;
      }
    });
  });

  // Remove identity
  document.querySelectorAll<HTMLButtonElement>("[data-remove-identity]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      clearMessages();
      const id = btn.dataset.removeIdentity;
      if (!id) return;
      btn.disabled = true;
      try {
        await apiJson(`/api/identities/${encodeURIComponent(id)}`, { method: "DELETE" });
        window.location.reload();
      } catch (err) {
        showText("account-error", err instanceof Error ? err.message : "Could not remove sign-in method.");
        btn.disabled = false;
      }
    });
  });

  // Remove passkey
  document.querySelectorAll<HTMLButtonElement>("[data-remove-passkey]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      clearMessages();
      const id = btn.dataset.removePasskey;
      if (!id) return;
      btn.disabled = true;
      try {
        await apiJson(`/api/passkeys/${encodeURIComponent(id)}`, { method: "DELETE" });
        window.location.reload();
      } catch (err) {
        showText("account-error", err instanceof Error ? err.message : "Could not remove passkey.");
        btn.disabled = false;
      }
    });
  });

  // Email change (prove new address before old one is dropped)
  const emailStartForm = document.getElementById("change-email-start-form") as HTMLFormElement | null;
  const emailVerifyForm = document.getElementById("change-email-verify-form") as HTMLFormElement | null;
  const newEmailInput = document.getElementById("new-email-input") as HTMLInputElement | null;
  const pendingEmail = document.getElementById("change-email-pending") as HTMLInputElement | null;
  const changeCodeInput = document.getElementById("change-email-code") as HTMLInputElement | null;

  emailStartForm?.addEventListener("submit", async (e) => {
    e.preventDefault();
    clearMessages();
    const email = newEmailInput?.value.trim() ?? "";
    try {
      const data = await apiJson<{ sent: boolean; message: string }>("/api/account/email/start", {
        method: "POST",
        body: JSON.stringify({ email }),
      });
      showText("account-status", data.message);
      if (pendingEmail) pendingEmail.value = email;
      emailVerifyForm?.classList.remove("hidden");
      changeCodeInput?.focus();
    } catch (err) {
      showText("account-error", err instanceof Error ? err.message : "Could not send verification code.");
    }
  });

  emailVerifyForm?.addEventListener("submit", async (e) => {
    e.preventDefault();
    clearMessages();
    try {
      await apiJson("/api/account/email/verify", {
        method: "POST",
        body: JSON.stringify({
          email: pendingEmail?.value ?? newEmailInput?.value ?? "",
          code: changeCodeInput?.value ?? "",
        }),
      });
      window.location.reload();
    } catch (err) {
      showText("account-error", err instanceof Error ? err.message : "Invalid or expired code.");
    }
  });

  // Sessions
  document.querySelectorAll<HTMLButtonElement>("[data-end-session]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      clearMessages();
      const id = btn.dataset.endSession;
      if (!id) return;
      btn.disabled = true;
      try {
        await apiJson(`/api/sessions/${encodeURIComponent(id)}`, { method: "DELETE" });
        window.location.reload();
      } catch (err) {
        showText("account-error", err instanceof Error ? err.message : "Could not end session.");
        btn.disabled = false;
      }
    });
  });

  const endOthersBtn = document.getElementById("end-other-sessions-btn") as HTMLButtonElement | null;
  endOthersBtn?.addEventListener("click", async () => {
    clearMessages();
    endOthersBtn.disabled = true;
    try {
      await apiJson("/api/sessions/others", { method: "DELETE" });
      window.location.reload();
    } catch (err) {
      showText("account-error", err instanceof Error ? err.message : "Could not end other sessions.");
      endOthersBtn.disabled = false;
    }
  });

  // Switch bundle mode: sign-in -> passkey lock
  const toPasskeyBtn = document.getElementById("switch-to-passkey-btn") as HTMLButtonElement | null;
  const lockSelect = document.getElementById("lock-passkey-select") as HTMLSelectElement | HTMLInputElement | null;
  toPasskeyBtn?.addEventListener("click", async () => {
    clearMessages();
    const credId = lockSelect?.value ?? "";
    if (!credId) {
      showText("account-error", "Choose a passkey first.");
      return;
    }
    toPasskeyBtn.disabled = true;
    try {
      const current = await apiJson<BundleApiResponse>("/api/bundle");
      if (current.mode !== "service") throw new Error("Account is already locked with a passkey.");
      const salt = randomBytes(32);
      const prfOutput = await evalPasskeyPrf(credId, salt);
      const box = sealPasskeyBox(prfOutput, userId, JSON.stringify(current.bundle));
      await apiJson("/api/bundle", {
        method: "PUT",
        body: JSON.stringify({
          mode: "passkey",
          box,
          passkey_credential_id: credId,
          prf_salt: b64(salt),
        }),
      });
      window.location.reload();
    } catch (err) {
      showText("account-error", err instanceof Error ? err.message : "Could not lock account with passkey.");
      toPasskeyBtn.disabled = false;
    }
  });

  // Switch bundle mode: passkey lock -> sign-in
  const toServiceBtn = document.getElementById("switch-to-service-btn") as HTMLButtonElement | null;
  toServiceBtn?.addEventListener("click", async () => {
    clearMessages();
    toServiceBtn.disabled = true;
    try {
      const current = await apiJson<BundleApiResponse>("/api/bundle");
      if (current.mode !== "passkey") throw new Error("Passkey lock is already off.");
      const prfOutput = await evalPasskeyPrf(current.passkey_credential_id, fromB64(current.prf_salt));
      const bundleJson = openPasskeyBox(prfOutput, current.user_id, current.box);
      const bundle = JSON.parse(bundleJson) as BundleShape;
      await apiJson("/api/bundle", {
        method: "PUT",
        body: JSON.stringify({ mode: "service", bundle }),
      });
      window.location.reload();
    } catch (err) {
      showText("account-error", err instanceof Error ? err.message : "Could not remove passkey lock.");
      toServiceBtn.disabled = false;
    }
  });

  // Connections: Renew access and Disconnect
  document.querySelectorAll<HTMLButtonElement>("[data-renew-connection]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      clearMessages();
      const clientId = btn.dataset.renewConnection;
      const appName = btn.dataset.connectionName || "connection";
      if (!clientId) return;
      btn.disabled = true;
      try {
        showText("account-status", `Renewing access for ${appName}…`);
        const bundle = await loadUserBundle((msg) => showText("account-status", msg));
        showText("account-status", `Updating access for ${appName}…`);
        await renewWithBundle(bundle, clientId, { name: appName, includeExt: true });
        showText("account-status", `Renewed access for ${appName}. It can now read all of your current devices.`);
      } catch (err) {
        showText("account-status", null);
        showText("account-error", err instanceof Error ? err.message : "Could not renew access.");
      } finally {
        btn.disabled = false;
      }
    });
  });

  document.querySelectorAll<HTMLButtonElement>("[data-disconnect-connection]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      clearMessages();
      const clientId = btn.dataset.disconnectConnection;
      const appName = btn.dataset.connectionName || "connection";
      if (!clientId) return;
      btn.disabled = true;
      try {
        if (bundleMode !== "none") {
          showText("account-status", `Revoking ${appName}…`);
          const bundle = await loadUserBundle((msg) => showText("account-status", msg));
          showText("account-status", `Removing ${appName}…`);
          await revokeWithBundle(bundle, clientId);
        }
        await apiJson(`/api/connections/${encodeURIComponent(clientId)}`, { method: "DELETE" });
        window.location.reload();
      } catch (err) {
        showText("account-status", null);
        showText("account-error", err instanceof Error ? err.message : "Could not disconnect.");
        btn.disabled = false;
      }
    });
  });

  // Delete sign-in (service mode or no bundle)
  const deleteBtn = document.getElementById("delete-signin-btn") as HTMLButtonElement | null;
  deleteBtn?.addEventListener("click", async () => {
    clearMessages();
    if (!window.confirm("Remove online sign-in and stop new devices from joining by signing in?")) return;
    deleteBtn.disabled = true;
    try {
      await apiJson("/api/account/delete", { method: "POST", body: "{}" });
      window.location.assign("/");
    } catch (err) {
      showText("account-error", err instanceof Error ? err.message : "Could not remove online sign-in.");
      deleteBtn.disabled = false;
    }
  });

  // Delete sign-in (passkey mode: unlock and sign keeper revocation in browser)
  const deletePasskeyBtn = document.getElementById("delete-signin-passkey-btn") as HTMLButtonElement | null;
  deletePasskeyBtn?.addEventListener("click", async () => {
    clearMessages();
    if (!window.confirm("Unlock your passkey to remove online sign-in and stop new devices from joining?")) return;
    deletePasskeyBtn.disabled = true;
    try {
      const current = await apiJson<BundleApiResponse>("/api/bundle");
      if (current.mode !== "passkey") throw new Error("Passkey lock is not enabled.");
      const prfOutput = await evalPasskeyPrf(current.passkey_credential_id, fromB64(current.prf_salt));
      const bundle = JSON.parse(openPasskeyBox(prfOutput, current.user_id, current.box)) as BundleShape;
      const signedRevocation = buildSignedKeeperRevocation(bundle);
      await apiJson("/api/account/delete", {
        method: "POST",
        body: JSON.stringify({ signed_revocation: signedRevocation }),
      });
      window.location.assign("/");
    } catch (err) {
      showText("account-error", err instanceof Error ? err.message : "Could not remove online sign-in.");
      deletePasskeyBtn.disabled = false;
    }
  });

  const deleteForceBtn = document.getElementById("delete-signin-force-btn") as HTMLButtonElement | null;
  deleteForceBtn?.addEventListener("click", async () => {
    clearMessages();
    if (
      !window.confirm(
        "Remove online sign-in without unlocking your passkey? Remember to remove sign-in access from one of your devices.",
      )
    ) {
      return;
    }
    deleteForceBtn.disabled = true;
    try {
      await apiJson("/api/account/delete", { method: "POST", body: JSON.stringify({ skip_revoke: true }) });
      window.location.assign("/");
    } catch (err) {
      showText("account-error", err instanceof Error ? err.message : "Could not remove online sign-in.");
      deleteForceBtn.disabled = false;
    }
  });
}

// --- Link page (/link/{id}) -------------------------------------------------

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function redirectWithReturnCode(returnTo: string, linkId: string, code: string): void {
  if (returnTo === "tab") {
    const dest = `${window.location.origin}/link/${encodeURIComponent(linkId)}/done#link=${encodeURIComponent(linkId)}&code=${encodeURIComponent(code)}`;
    window.location.assign(dest);
    return;
  }
  const dest = new URL(returnTo);
  dest.searchParams.set("link", linkId);
  dest.searchParams.set("code", code);
  window.location.assign(dest.toString());
}

function initLinkPage(main: HTMLElement): void {
  const linkId = main.dataset.linkId ?? "";
  const deviceKey = main.dataset.deviceKey ?? "";
  const deviceName = main.dataset.deviceName ?? "your device";
  const purpose = main.dataset.linkPurpose ?? "";
  const hasBundle = main.dataset.hasBundle === "1";
  const returnTo = main.dataset.returnTo ?? "";
  const autoApprove = main.dataset.autoApprove === "1";

  const approveBtn = document.getElementById("link-approve-btn") as HTMLButtonElement | null;
  if (!linkId || !deviceKey || (!approveBtn && !autoApprove)) return;

  const runApproval = async () => {
    showText("link-error", null);
    if (approveBtn) approveBtn.disabled = true;

    try {
      if (purpose === "join") {
        showText("link-status", `Adding ${deviceName}…`);
        const stored = await apiJson<BundleApiResponse>("/api/bundle");
        let bundleJson: string;
        if (stored.mode === "service") {
          bundleJson = JSON.stringify(stored.bundle);
        } else {
          showText("link-status", "Waiting for your passkey…");
          const prfOutput = await evalPasskeyPrf(
            stored.passkey_credential_id,
            fromB64(stored.prf_salt),
          );
          bundleJson = openPasskeyBox(prfOutput, stored.user_id, stored.box);
        }

        const box = sealLinkAnswer(deviceKey, linkId, bundleJson);
        const answer = await apiJson<{ code?: string }>(`/v1/links/${encodeURIComponent(linkId)}/answer`, {
          method: "PUT",
          body: JSON.stringify({ box }),
        });
        if (returnTo) {
          if (!answer.code) throw new Error("Missing return code from server.");
          redirectWithReturnCode(returnTo, linkId, answer.code);
          return;
        }
        showText("link-status", "Approved. You can return to your device now.");
        const actions = document.getElementById("link-actions");
        if (actions) actions.classList.add("hidden");
        return;
      }

      if (purpose === "attach") {
        const pageKeys = EncKeyPair.generate();
        let signupTicket: string | undefined;
        if (!hasBundle) {
          showText("link-status", `Setting up ${deviceName}…`);
          const issued = await apiJson<{ ticket: string }>("/api/tickets", {
            method: "POST",
            body: "{}",
          });
          signupTicket = issued.ticket;
        } else {
          showText("link-status", `Connecting ${deviceName}…`);
        }

        const attachPayload: { attach: { key: string; signup_ticket?: string } } = {
          attach: {
            key: pageKeys.publicKeyB64,
            ...(signupTicket ? { signup_ticket: signupTicket } : {}),
          },
        };
        const answerBox = sealLinkAnswer(deviceKey, linkId, JSON.stringify(attachPayload));
        const answerBody: Record<string, string> = { box: answerBox };
        if (returnTo) {
          // Same-device attach/new-account redirects straight back to the device,
          // so the service unseals and saves the device's uploaded bundle for us.
          answerBody.attach_key = b64(pageKeys.toBytes());
        }
        const answer = await apiJson<{ code?: string }>(`/v1/links/${encodeURIComponent(linkId)}/answer`, {
          method: "PUT",
          body: JSON.stringify(answerBody),
        });

        if (returnTo) {
          if (!answer.code) throw new Error("Missing return code from server.");
          redirectWithReturnCode(returnTo, linkId, answer.code);
          return;
        }

        showText("link-status", "Waiting for your device to finish…");

        const deadline = Date.now() + 10 * 60 * 1000;
        let bundleBox: string | null = null;
        while (Date.now() < deadline) {
          const res = await fetch(`/v1/links/${encodeURIComponent(linkId)}/bundle`, {
            headers: { accept: "application/json" },
          });
          if (res.status === 200) {
            const data = (await res.json()) as { box: string };
            bundleBox = data.box;
            break;
          }
          if (res.status !== 404) {
            const err = (await res.json().catch(() => ({}))) as { error?: { message?: string } };
            throw new Error(err.error?.message ?? "Failed while waiting for your device.");
          }
          await sleep(1000);
        }

        if (!bundleBox) {
          throw new Error("Timed out waiting for your device. Start again from your device.");
        }

        const bundleJson = openAttachedBundle(pageKeys, linkId, bundleBox);
        const parsedBundle = JSON.parse(bundleJson) as BundleShape;

        showText("link-status", "Finishing setup…");
        await apiJson("/api/bundle", {
          method: "PUT",
          body: JSON.stringify({ mode: "service", bundle: parsedBundle }),
        });

        showText("link-status", "Done. Your Killjoy account is ready.");
        const actions = document.getElementById("link-actions");
        if (actions) {
          actions.innerHTML = '<p><a class="button" href="/account">Go to account</a></p>';
        }
      }
    } catch (err) {
      showText("link-status", null);
      showText("link-error", err instanceof Error ? err.message : "Could not finish signing in.");
      const retryWrap = document.getElementById("link-retry-wrap");
      if (retryWrap) retryWrap.classList.remove("hidden");
      if (approveBtn) approveBtn.disabled = false;
    }
  };

  approveBtn?.addEventListener("click", () => {
    void runApproval();
  });

  if (autoApprove) {
    void runApproval();
  }
}

// --- Agent link consent page (/link/{id} for kind="agent") ------------------

function initAgentLinkPage(main: HTMLElement): void {
  const linkId = main.dataset.linkId ?? "";
  const deviceKey = main.dataset.deviceKey ?? "";
  const clientId = main.dataset.clientId ?? "";
  const signKey = main.dataset.signKey ?? "";
  const encKey = main.dataset.encKey ?? "";
  const appName = main.dataset.appName ?? "";
  const returnTo = main.dataset.returnTo ?? "";

  const approveBtn = document.getElementById("agent-approve-btn") as HTMLButtonElement | null;
  if (!approveBtn || !linkId || !deviceKey || !clientId || !signKey || !encKey || !returnTo) return;

  approveBtn.addEventListener("click", async () => {
    showText("link-error", null);
    approveBtn.disabled = true;

    try {
      const choice =
        document.querySelector<HTMLInputElement>('input[name="agent_access"]:checked')?.value ?? "everything";
      const loosen =
        (document.getElementById("agent-loosen-switch") as HTMLInputElement | null)?.checked ?? false;
      const access = buildAgentAccess(choice, loosen);

      showText("link-status", "Preparing your account…");
      const bundle = await loadUserBundle((msg) => showText("link-status", msg));

      showText("link-status", `Adding ${appName || "connection"} to your account…`);
      const admitted = await admitWithBundle(bundle, {
        target: {
          client: clientId,
          sign_key: signKey,
          enc_key: encKey,
          kind: "agent",
          name: appName,
        },
        access,
      });

      showText("link-status", "Finishing connection…");
      const box = sealLinkAnswer(deviceKey, linkId, JSON.stringify({ admitted }));
      await apiJson(`/v1/links/${encodeURIComponent(linkId)}/answer`, {
        method: "PUT",
        body: JSON.stringify({ box }),
      });

      const dest = new URL(returnTo);
      dest.searchParams.set("link", linkId);
      dest.searchParams.set("result", "approved");
      window.location.assign(dest.toString());
    } catch (err) {
      showText("link-status", null);
      showText("link-error", err instanceof Error ? err.message : "Could not approve connection.");
      approveBtn.disabled = false;
    }
  });
}

// --- Boot -------------------------------------------------------------------

const main = document.getElementById("main");
if (main) {
  const page = main.dataset.page;
  if (page === "signin") initSignInPage(main);
  else if (page === "account") initAccountPage(main);
  else if (page === "link") {
    initLinkPage(main);
    const resume = document.getElementById("resume-setup");
    if (resume) {
      // An extension can finish in another tab. Return to the approval
      // screen, leaving the decision to add the browser with the person.
      const checkDevice = async (manual: boolean) => {
        const account = await apiJson<{ bundle: unknown }>("/api/account").catch(() => null);
        if (account?.bundle || (!account && manual)) window.location.reload();
        else if (manual) showText("setup-status", "No device has connected yet. Check that you signed in with the same account.");
      };
      window.addEventListener("focus", () => void checkDevice(false));
      resume.addEventListener("click", (event) => {
        event.preventDefault();
        void checkDevice(true);
      });
    }
  } else if (page === "link-done") {
    document.getElementById("return-extension")?.addEventListener("click", () => window.close());
  } else if (page === "app-return") {
    const params = new URLSearchParams(location.search);
    const id = params.get("link") ?? "";
    const code = params.get("code") ?? "";
    history.replaceState(null, "", location.pathname);
    const back = document.getElementById("android-return")!;
    if (/^[a-z2-7]{26}$/.test(id) && /^[A-Za-z0-9_-]{32}$/.test(code)) {
      back.classList.remove("hidden");
      back.querySelector("button")!.addEventListener("click", () => {
        location.assign(`intent://accounts.killjoy.day/app/return?link=${id}&code=${code}#Intent;scheme=https;package=day.killjoy;end`);
      });
    }
  }
  else if (page === "agent-link") initAgentLinkPage(main);
}
