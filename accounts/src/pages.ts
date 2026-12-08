// Server-rendered HTML pages for killjoy-accounts:
// - / (sign in)
// - /auth/email (confirm email link)
// - /account (ways to sign in, sessions, bundle mode, delete)
// - /link/{id} (approve join or attach link with check code)
//
// Zero inline scripts or styles (strict CSP). Dynamic data passes to
// /assets/app.js via escaped data-* attributes on <main>.

import type { BundleRow, ConnectionRow, IdentityRow, LinkRow, PasskeyRow, SessionRow, UserRow } from "./db";
import type { AccountsConfig } from "./env";
import { escapeHtml } from "./http";

/** One-colour Killjoy mark from design/icons/killjoy-line-small.svg. */
const KILLJOY_MARK_SVG =
  '<svg class="mark" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" aria-hidden="true"><path d="M25 22.354 V10.1 A4.1 4.1 0 0 1 29.1 6 H34.9 A4.1 4.1 0 0 1 39 10.1 V18.854 L35.2 19.804 V10.1 A0.3 0.3 0 0 0 34.9 9.8 H29.1 A0.3 0.3 0 0 0 28.8 10.1 V21.404 Z M25 47.146 V53.9 A4.1 4.1 0 0 0 29.1 58 H34.9 A4.1 4.1 0 0 0 39 53.9 V43.646 L35.2 44.596 V53.9 A0.3 0.3 0 0 1 34.9 54.2 H29.1 A0.3 0.3 0 0 1 28.8 53.9 V46.196 Z" fill="currentColor"/><path d="M20 28.5 L44 22.5 M20 36 L44 30 M20 43.5 L44 37.5" fill="none" stroke="currentColor" stroke-width="3.8" stroke-linecap="round"/></svg>';

function layout(opts: {
  title: string;
  page: string;
  signedIn: boolean;
  body: string;
  mainAttrs?: Record<string, string>;
  includeScript?: boolean;
}): string {
  const attrs = Object.entries(opts.mainAttrs ?? {})
    .map(([k, v]) => ` data-${k}="${escapeHtml(v)}"`)
    .join("");
  const nav = opts.signedIn
    ? `<nav class="top-nav" aria-label="Account">
         <a href="/account">Account</a>
         <form class="inline-form" method="post" action="/auth/sign-out">
           <button type="submit" class="link-button">Sign out</button>
         </form>
       </nav>`
    : "";
  const scriptTag = opts.includeScript === false ? "" : '<script type="module" src="/assets/app.js"></script>';

  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${escapeHtml(opts.title)} — Killjoy</title>
  <link rel="stylesheet" href="/assets/app.css">
</head>
<body>
  <a class="skip" href="#main">Skip to content</a>
  <header class="topbar">
    <div class="wrap topbar-inner">
      <a class="brand" href="/">${KILLJOY_MARK_SVG}<span>Killjoy</span></a>
      ${nav}
    </div>
  </header>
  <main id="main" data-page="${escapeHtml(opts.page)}"${attrs}>
    <div class="wrap">
      ${opts.body}
    </div>
  </main>
  <footer class="foot">
    <div class="wrap spread">
      <span>Killjoy Accounts</span>
      <a href="https://killjoy.day/privacy">Privacy</a>
    </div>
  </footer>
  ${scriptTag}
</body>
</html>`;
}

function formatDate(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

export function renderSignInPage(opts: {
  config: AccountsConfig;
  nextUrl: string;
  error?: string | undefined;
  emailSentTo?: string | undefined;
}): string {
  const nextQuery = opts.nextUrl && opts.nextUrl !== "/account" ? `?next=${encodeURIComponent(opts.nextUrl)}` : "";
  const oauthButtons: string[] = [];
  if (opts.config.google) {
    oauthButtons.push(
      `<a class="button full" href="/auth/google/start${nextQuery}">Continue with Google</a>`,
    );
  }
  if (opts.config.github) {
    oauthButtons.push(
      `<a class="button full" href="/auth/github/start${nextQuery}">Continue with GitHub</a>`,
    );
  }

  const errorBlock = opts.error
    ? `<p class="error-text" role="alert">${escapeHtml(opts.error)}</p>`
    : "";

  const emailNotice = opts.emailSentTo
    ? `<div class="notice" role="status">We sent a 6-digit code to your email address. It expires in 10 minutes.</div>`
    : "";

  const verifyStepClass = opts.emailSentTo ? "stack" : "stack hidden";

  const body = `
    <div class="page-head">
      <h1>Sign in to Killjoy</h1>
      <p>Sign in or create a new sign-in to connect your devices.</p>
    </div>

    <div class="stack-lg">
      ${errorBlock}
      <div id="signin-error" class="error-text hidden" role="alert" aria-live="polite"></div>

      <div class="stack">
        <button type="button" id="passkey-signin-btn" class="button primary full">Sign in with a passkey</button>
        ${oauthButtons.join("\n        ")}
      </div>

      <hr class="divider">

      <div class="stack">
        <h2>Email code</h2>
        ${emailNotice}
        <div id="email-status" class="notice hidden" role="status" aria-live="polite"></div>

        <form id="email-start-form" class="stack" method="post" action="/auth/email/start">
          <input type="hidden" name="next" value="${escapeHtml(opts.nextUrl)}">
          <label class="field">
            <span>Email address</span>
            <input type="email" name="email" id="signin-email" required autocomplete="email" value="${escapeHtml(opts.emailSentTo ?? "")}">
          </label>
          <div>
            <button type="submit" class="button">Send sign-in code</button>
          </div>
        </form>

        <form id="email-verify-form" class="${verifyStepClass}" method="post" action="/auth/email/verify">
          <input type="hidden" name="email" id="verify-email" value="${escapeHtml(opts.emailSentTo ?? "")}">
          <label class="field">
            <span>6-digit code</span>
            <input type="text" name="code" id="verify-code" inputmode="numeric" pattern="[0-9\\s-]{6,9}" autocomplete="one-time-code" required placeholder="000000">
          </label>
          <div>
            <button type="submit" class="button primary">Verify code</button>
          </div>
        </form>
      </div>
    </div>
  `;

  return layout({
    title: "Sign in",
    page: "signin",
    signedIn: false,
    body,
    mainAttrs: { next: opts.nextUrl },
  });
}

export function renderEmailConfirmPage(opts: {
  token: string;
  purpose: "sign_in" | "change_email" | null;
  signedIn: boolean;
}): string {
  const body = opts.purpose
    ? `
      <div class="page-head">
        <h1>${opts.purpose === "change_email" ? "Confirm your new email address" : "Finish signing in"}</h1>
        <p>${
          opts.purpose === "change_email"
            ? "Confirm below to switch your Killjoy sign-in to this email address."
            : "Continue below to sign in to Killjoy."
        }</p>
      </div>
      <form class="stack" method="post" action="/auth/email/confirm">
        <input type="hidden" name="token" value="${escapeHtml(opts.token)}">
        <div>
          <button type="submit" class="button primary">${
            opts.purpose === "change_email" ? "Confirm email address" : "Continue to Killjoy"
          }</button>
        </div>
      </form>
    `
    : `
      <div class="page-head">
        <h1>Link expired</h1>
        <p>This sign-in link has expired or was already used. Request a new code to continue.</p>
      </div>
      <p><a class="button" href="/">Back to sign in</a></p>
    `;

  return layout({
    title: opts.purpose === "change_email" ? "Confirm email" : "Sign in",
    page: "email-confirm",
    signedIn: opts.signedIn,
    body,
    includeScript: false,
  });
}

export function renderAccountPage(opts: {
  config: AccountsConfig;
  user: UserRow;
  identities: IdentityRow[];
  passkeys: PasskeyRow[];
  sessions: SessionRow[];
  currentSessionId: string;
  bundle: BundleRow | null;
  connections: ConnectionRow[];
  notice?: string | undefined;
  error?: string | undefined;
}): string {
  const totalMethods = opts.identities.length + opts.passkeys.length;
  const canRemoveAny = totalMethods > 1;
  const hasGoogle = opts.identities.some((i) => i.provider === "google");
  const hasGitHub = opts.identities.some((i) => i.provider === "github");
  const prfPasskeys = opts.passkeys.filter((p) => p.prf_supported === 1);

  const identityItems = opts.identities.map((ident) => {
    const label =
      ident.provider === "google" ? "Google" : ident.provider === "github" ? "GitHub" : "Email";
    const detail = ident.email ?? (ident.provider === "email" ? ident.subject : "");
    const removeBtn = canRemoveAny
      ? `<button type="button" class="button small danger" data-remove-identity="${escapeHtml(ident.id)}">Remove</button>`
      : `<span class="faint small">Last sign-in method</span>`;
    return `
      <li class="spread">
        <div>
          <strong>${escapeHtml(label)}</strong>
          ${detail ? `<div class="muted small">${escapeHtml(detail)}</div>` : ""}
        </div>
        <div>${removeBtn}</div>
      </li>`;
  });

  const passkeyItems = opts.passkeys.map((pk) => {
    const locksBundle =
      opts.bundle?.mode === "passkey" && opts.bundle.passkey_credential_id === pk.credential_id;
    const tags: string[] = [];
    if (pk.prf_supported === 1) tags.push('<span class="tag accent">PRF</span>');
    else tags.push('<span class="tag">Sign-in only</span>');
    if (locksBundle) tags.push('<span class="tag">Locks bundle</span>');

    let action = "";
    if (locksBundle) {
      action = '<span class="faint small">In use for passkey lock</span>';
    } else if (!canRemoveAny) {
      action = '<span class="faint small">Last sign-in method</span>';
    } else {
      action = `<button type="button" class="button small danger" data-remove-passkey="${escapeHtml(pk.credential_id)}">Remove</button>`;
    }

    return `
      <li class="spread">
        <div>
          <strong>${escapeHtml(pk.name || "Passkey")}</strong> ${tags.join(" ")}
          <div class="faint small">Added ${formatDate(pk.created_at)}${
            pk.last_used_at ? ` · Last used ${formatDate(pk.last_used_at)}` : ""
          }</div>
        </div>
        <div>${action}</div>
      </li>`;
  });

  const addProviders: string[] = [];
  if (opts.config.google && !hasGoogle) {
    addProviders.push(
      '<button type="button" class="button" data-connect-oauth="google">Add Google</button>',
    );
  }
  if (opts.config.github && !hasGitHub) {
    addProviders.push(
      '<button type="button" class="button" data-connect-oauth="github">Add GitHub</button>',
    );
  }

  let bundleSection = "";
  if (!opts.bundle) {
    bundleSection = `
      <p class="muted">No Killjoy account is attached to this sign-in yet. Use Killjoy on a device to create an account or attach an existing one.</p>
    `;
  } else if (opts.bundle.mode === "service") {
    const switchControls =
      prfPasskeys.length > 0
        ? `<div class="stack">
             <label class="field">
               <span>Passkey to lock with</span>
               <select id="lock-passkey-select">
                 ${prfPasskeys
                   .map(
                     (pk) =>
                       `<option value="${escapeHtml(pk.credential_id)}">${escapeHtml(pk.name || "Passkey")}</option>`,
                   )
                   .join("")}
               </select>
             </label>
             <div>
               <button type="button" id="switch-to-passkey-btn" class="button">Switch to passkey lock</button>
             </div>
           </div>`
        : `<p class="small muted">Passkey lock requires a passkey whose authenticator supports WebAuthn PRF. Add a PRF-capable passkey above to turn it on.</p>`;

    bundleSection = `
      <div class="stack">
        <p><strong>Mode: Sign in</strong></p>
        <p class="muted">The accounts service keeps your recovery bundle encrypted at rest and hands it to your devices when you sign in. The accounts service can open it and could read your account data in this mode.</p>
        ${switchControls}
      </div>
    `;
  } else {
    bundleSection = `
      <div class="stack">
        <p><strong>Mode: Passkey lock</strong></p>
        <p class="muted">Your browser encrypted the recovery bundle under a key derived from your passkey. The accounts service stores only ciphertext and cannot open it or read your account data.</p>
        <div>
          <button type="button" id="switch-to-service-btn" class="button">Switch to sign-in mode</button>
        </div>
      </div>
    `;
  }

  const connectionItems = opts.connections.map((conn) => {
    const renewBtn = opts.bundle
      ? `<button type="button" class="button small" data-renew-connection="${escapeHtml(conn.client_id)}" data-connection-name="${escapeHtml(conn.app_name)}">Renew access</button>`
      : "";
    const disconnectBtn = `<button type="button" class="button small danger" data-disconnect-connection="${escapeHtml(conn.client_id)}" data-connection-name="${escapeHtml(conn.app_name)}">Disconnect</button>`;
    return `
      <li class="spread" data-connection-row="${escapeHtml(conn.client_id)}">
        <div>
          <strong>${escapeHtml(conn.app_name)}</strong> <span class="muted small mono">${escapeHtml(conn.app_host)}</span>
          <div class="faint small">Connected ${formatDate(conn.created_at)} · <span class="mono">${escapeHtml(conn.client_id)}</span></div>
        </div>
        <div class="row">
          ${renewBtn}
          ${disconnectBtn}
        </div>
      </li>`;
  });

  const connectionsSection =
    opts.connections.length > 0
      ? `<div class="stack">
           <p class="muted small">Renew access after adding a new device so the connection can read it. Disconnecting revokes its grant in your browser.</p>
           <ul class="list">
             ${connectionItems.join("\n")}
           </ul>
         </div>`
      : `<p class="muted">No AI apps connected through sign-in. Connections approved with a code on a device appear on your devices only.</p>`;

  const sessionItems = opts.sessions.map((s) => {
    const isCurrent = s.id === opts.currentSessionId;
    return `
      <li class="spread">
        <div>
          <strong>${escapeHtml(s.user_agent || "Browser")}</strong>
          ${isCurrent ? ' <span class="tag accent">This browser</span>' : ""}
          <div class="faint small">Signed in ${formatDate(s.created_at)} · Last active ${formatDate(s.last_seen_at)}</div>
        </div>
        <div>
          ${
            isCurrent
              ? ""
              : `<button type="button" class="button small" data-end-session="${escapeHtml(s.id)}">End session</button>`
          }
        </div>
      </li>`;
  });

  const otherSessionCount = opts.sessions.filter((s) => s.id !== opts.currentSessionId).length;

  const deleteControls =
    opts.bundle?.mode === "passkey"
      ? `<div class="stack">
           <p class="muted small">Deleting removes your sign-in, sessions and stored bundle. Unlock with your passkey to revoke the keeper on your Killjoy account at the same time, or delete without unlocking and revoke the keeper from a device later.</p>
           <div class="row">
             <button type="button" id="delete-signin-passkey-btn" class="button danger">Unlock passkey and delete sign-in</button>
             <button type="button" id="delete-signin-force-btn" class="button small danger">Delete without passkey</button>
           </div>
         </div>`
      : `<div class="stack">
           <p class="muted small">Deleting removes your sign-in, all sessions and the stored bundle, and revokes the keeper on your Killjoy account. Your existing devices stay in the account.</p>
           <div>
             <button type="button" id="delete-signin-btn" class="button danger">Delete sign-in</button>
           </div>
         </div>`;

  const body = `
    <div class="page-head">
      <h1>Account</h1>
      <p class="mono small">${escapeHtml(opts.user.id)}${
        opts.user.email ? ` · ${escapeHtml(opts.user.email)}` : ""
      }</p>
    </div>

    ${opts.notice ? `<div class="notice" role="status">${escapeHtml(opts.notice)}</div>` : ""}
    ${opts.error ? `<div class="notice danger" role="alert">${escapeHtml(opts.error)}</div>` : ""}
    <div id="account-status" class="notice hidden" role="status" aria-live="polite"></div>
    <div id="account-error" class="notice danger hidden" role="alert" aria-live="polite"></div>

    <section class="section">
      <div class="section-head">
        <h2>Ways to sign in</h2>
        <p>Keep at least one active</p>
      </div>
      <div class="stack">
        <ul class="list">
          ${identityItems.join("\n")}
          ${passkeyItems.join("\n")}
        </ul>
        <div class="row">
          <button type="button" id="add-passkey-btn" class="button">Add passkey</button>
          ${addProviders.join("\n")}
        </div>
        <div id="passkey-note" class="notice hidden" role="status" aria-live="polite"></div>
      </div>
    </section>

    <section class="section">
      <div class="section-head">
        <h2>Email address</h2>
        <p>${opts.user.email ? escapeHtml(opts.user.email) : "None set"}</p>
      </div>
      <div class="stack">
        <form id="change-email-start-form" class="stack">
          <label class="field">
            <span>${opts.user.email ? "New email address" : "Add email address"}</span>
            <input type="email" name="email" id="new-email-input" required autocomplete="email">
          </label>
          <p class="small muted">You must verify the new address with a 6-digit code before the current one is replaced.</p>
          <div>
            <button type="submit" class="button">Send verification code</button>
          </div>
        </form>
        <form id="change-email-verify-form" class="stack hidden">
          <input type="hidden" id="change-email-pending" value="">
          <label class="field">
            <span>6-digit verification code</span>
            <input type="text" id="change-email-code" inputmode="numeric" pattern="[0-9\\s-]{6,9}" autocomplete="one-time-code" required placeholder="000000">
          </label>
          <div>
            <button type="submit" class="button primary">Confirm new email</button>
          </div>
        </form>
      </div>
    </section>

    <section class="section">
      <div class="section-head">
        <h2>How your bundle is kept</h2>
      </div>
      ${bundleSection}
    </section>

    <section class="section" id="connections-section">
      <div class="section-head">
        <h2>Connections</h2>
        <p>AI apps connected through sign-in</p>
      </div>
      ${connectionsSection}
    </section>

    <section class="section">
      <div class="section-head">
        <h2>Sessions</h2>
        ${
          otherSessionCount > 0
            ? '<button type="button" id="end-other-sessions-btn" class="link-button small">End all other sessions</button>'
            : ""
        }
      </div>
      <ul class="list">
        ${sessionItems.join("\n")}
      </ul>
    </section>

    <section class="section">
      <div class="section-head">
        <h2>Delete sign-in</h2>
      </div>
      ${deleteControls}
    </section>
  `;

  return layout({
    title: "Account",
    page: "account",
    signedIn: true,
    body,
    mainAttrs: {
      "user-id": opts.user.id,
      "bundle-mode": opts.bundle?.mode ?? "none",
    },
  });
}

function withQueryParams(rawUrl: string, params: Record<string, string>): string {
  const url = new URL(rawUrl);
  for (const [k, v] of Object.entries(params)) url.searchParams.set(k, v);
  return url.toString();
}

function renderAgentLinkPage(opts: {
  link: LinkRow;
  user: UserRow;
  bundle: BundleRow | null;
}): string {
  const appName = opts.link.name || "AI app";
  const appHost = opts.link.app_host || "";
  const returnTo = opts.link.return_to || "";
  const clientId = opts.link.client_id || "";
  const signKey = opts.link.sign_key || "";
  const encKey = opts.link.enc_key || "";
  const cancelUrl = returnTo ? withQueryParams(returnTo, { link: opts.link.id, result: "denied" }) : "/account";
  const hasBundle = opts.bundle !== null;
  const alreadyAnswered = opts.link.answer_box !== null;

  let actionArea = "";
  if (alreadyAnswered) {
    actionArea = `
      <div class="notice">This connection request has already been answered.</div>
      <p><a class="button" href="/account">Go to account</a></p>
    `;
  } else if (!hasBundle) {
    actionArea = `
      <div class="notice warn">
        This sign-in has no Killjoy account yet. Set up Killjoy on a phone or computer first, then try connecting ${escapeHtml(appName)} again.
      </div>
      <div class="row">
        <a class="button" id="agent-cancel-btn" href="${escapeHtml(cancelUrl)}">Cancel</a>
        <a class="button" href="/account">Go to account</a>
      </div>
    `;
  } else {
    const passkeyNote =
      opts.bundle!.mode === "passkey"
        ? " Your passkey-locked recovery bundle stays locked, but this connection’s own keys are held by the connector."
        : "";
    const approveText =
      opts.bundle!.mode === "passkey" ? "Unlock with passkey and approve" : "Approve";

    actionArea = `
      <div class="stack-lg">
        <div class="notice">
          The hosted connector (mcp.killjoy.day) holds this connection’s keys so ${escapeHtml(appName)} can reach your account when your devices are off. Whoever runs the connector can read everything this connection’s access allows — your rules, usage on each device, and other apps’ events — until you disconnect it on your Account page or from a device.${passkeyNote}
        </div>

        <fieldset class="radio-group">
          <legend>What ${escapeHtml(appName)} may do</legend>
          <label class="radio-option">
            <input type="radio" name="agent_access" value="everything" checked>
            <span>
              <strong>Everything</strong>
              <span class="desc">Read your rules, daily totals, detailed usage on each device, and other apps’ events. Add blocks that can be retired within 30 days, file proposals, record its own events, and answer unlock requests on rules that name it.</span>
            </span>
          </label>
          <label class="radio-option">
            <input type="radio" name="agent_access" value="coach">
            <span>
              <strong>Coach</strong>
              <span class="desc">Read your rules, daily totals, detailed usage on each device, and other apps’ events. Add blocks that can be retired within 1 day, file proposals, record its own events, and answer unlock requests on rules that name it.</span>
            </span>
          </label>
          <label class="radio-option">
            <input type="radio" name="agent_access" value="read">
            <span>
              <strong>Read and ask</strong>
              <span class="desc">Read your rules, daily totals, detailed usage on each device, and other apps’ events. File proposals for you to confirm on a device, record its own events, and answer unlock requests on rules that name it. Cannot change rules directly.</span>
            </span>
          </label>
        </fieldset>

        <label class="radio-option">
          <input type="checkbox" id="agent-loosen-switch" name="loosen">
          <span>
            <strong>Let it loosen rules itself</strong>
            <span class="desc">Also allow it to add allows and start retirements. Allows and retirements still wait out each rule’s own delay and can be cancelled on a device. Off by default: without this, it asks with a proposal.</span>
          </span>
        </label>

        <div class="row">
          <button type="button" id="agent-approve-btn" class="button primary">${escapeHtml(approveText)}</button>
          <a class="button" id="agent-cancel-btn" href="${escapeHtml(cancelUrl)}">Cancel</a>
        </div>
      </div>
    `;
  }

  const body = `
    <div class="page-head">
      <h1>Connect ${escapeHtml(appName)}</h1>
      <p>Signed in as ${escapeHtml(opts.user.email ?? opts.user.id)}</p>
    </div>

    <div class="stack-lg">
      <div class="redirect-banner">
        <p class="small muted">After you choose, you will be sent back to</p>
        <p class="redirect-host mono" id="agent-app-host">${escapeHtml(appHost)}</p>
      </div>

      <div id="link-status" class="notice hidden" role="status" aria-live="polite"></div>
      <div id="link-error" class="notice danger hidden" role="alert" aria-live="polite"></div>

      <div id="link-actions">
        ${actionArea}
      </div>
    </div>
  `;

  return layout({
    title: `Connect ${appName}`,
    page: "agent-link",
    signedIn: true,
    body,
    mainAttrs: {
      "link-id": opts.link.id,
      "device-key": opts.link.device_key,
      "client-id": clientId,
      "sign-key": signKey,
      "enc-key": encKey,
      "app-name": appName,
      "return-to": returnTo,
      "bundle-mode": opts.bundle?.mode ?? "none",
      "user-id": opts.user.id,
    },
  });
}

export function renderLinkPage(opts: {
  link: LinkRow | null;
  checkCode: string | null;
  user: UserRow;
  bundle: BundleRow | null;
  prfPasskeys: PasskeyRow[];
}): string {
  if (!opts.link) {
    return layout({
      title: "Link expired",
      page: "link-expired",
      signedIn: true,
      includeScript: false,
      body: `
        <div class="page-head">
          <h1>Link expired</h1>
          <p>This link has expired or does not exist. Start again from your device or app.</p>
        </div>
        <p><a class="button" href="/account">Go to account</a></p>
      `,
    });
  }

  if (opts.link.kind === "agent") {
    return renderAgentLinkPage({
      link: opts.link,
      user: opts.user,
      bundle: opts.bundle,
    });
  }

  if (!opts.checkCode) {
    return layout({
      title: "Link expired",
      page: "link-expired",
      signedIn: true,
      includeScript: false,
      body: `
        <div class="page-head">
          <h1>Link expired</h1>
          <p>This device link has expired or does not exist. Start again from your device.</p>
        </div>
        <p><a class="button" href="/account">Go to account</a></p>
      `,
    });
  }

  const displayName = opts.link.name || (opts.link.kind === "app" ? "App" : "Device");
  const kindLabel = opts.link.kind === "app" ? "app" : "device";
  const hasBundle = opts.bundle !== null;
  // What this page does follows what the sign-in holds, not only what the
  // device asked for. A device that asked to join gets the keys if the sign-in
  // has an account, and is set up with a new account if it has none: the
  // device handles either answer, so the person never has to know in advance
  // whether they are signing in or signing up.
  // Only a device can make an account; an app (the web app) can only join one.
  const newAccount = opts.link.purpose === "join" && !hasBundle && opts.link.kind === "device";
  const isAttach = opts.link.purpose === "attach" || newAccount;

  let actionArea = "";
  if (!isAttach) {
    if (!hasBundle) {
      actionArea = `
        <div class="notice warn">
          This sign-in has no Killjoy account yet, and ${escapeHtml(displayName)} can only join one. Sign in on a phone or computer running Killjoy first, which makes the account.
        </div>
        <p><a class="button" href="/account">Go to account</a></p>
      `;
    } else {
      // The sign-in has an account: hand its keys to the device.
      const modeHint =
        opts.bundle!.mode === "passkey"
          ? `<p class="muted small">Your bundle is locked with your passkey. Your browser will ask for your passkey to unlock and seal it directly to this ${kindLabel}.</p>`
          : `<p class="muted small">Your browser will seal your recovery bundle directly to this ${kindLabel}.</p>`;
      const btnText =
        opts.bundle!.mode === "passkey"
          ? `Unlock with passkey and connect ${displayName}`
          : `Approve and connect ${displayName}`;
      actionArea = `
        <div class="stack">
          ${modeHint}
          <button type="button" id="link-approve-btn" class="button primary">${escapeHtml(btnText)}</button>
        </div>
      `;
    }
  } else {
    // purpose === "attach"
    const replaceWarning = hasBundle
      ? `<div class="notice warn">This sign-in already holds a Killjoy account. Continuing replaces the stored keeper bundle for this sign-in.</div>`
      : newAccount
        ? `<p>This sign-in has no Killjoy account yet. Approving makes a new one on ${escapeHtml(displayName)}. If you already have an account on another device, cancel on ${escapeHtml(displayName)} and attach this sign-in from that device first.</p>`
        : "";

    const hasPrf = opts.prfPasskeys.length > 0;
    const prfSelect = hasPrf
      ? `<div id="attach-passkey-row" class="hidden">
           <label class="field">
             <span>Passkey</span>
             <select id="attach-passkey-select">
               ${opts.prfPasskeys
                 .map(
                   (pk) =>
                     `<option value="${escapeHtml(pk.credential_id)}">${escapeHtml(pk.name || "Passkey")}</option>`,
                 )
                 .join("")}
             </select>
           </label>
         </div>`
      : "";

    const passkeyChoice = hasPrf
      ? `<label class="radio-option">
           <input type="radio" name="bundle_mode" value="passkey">
           <span>
             <strong>Passkey lock</strong>
             <span class="desc">Your browser encrypts the bundle under a key from your passkey. The accounts service stores only ciphertext and cannot read your account data.</span>
           </span>
         </label>`
      : `<div class="radio-option">
           <span>
             <strong>Passkey lock <span class="tag">Unavailable</span></strong>
             <span class="desc">Requires a passkey with WebAuthn PRF support. You can add one on your <a href="/account">Account</a> page and switch modes at any time.</span>
           </span>
         </div>`;

    const btnText = hasBundle
      ? `Approve and attach ${displayName}`
      : `Approve and set up ${displayName}`;

    actionArea = `
      <div class="stack-lg">
        ${replaceWarning}
        <fieldset class="radio-group">
          <legend>How should this sign-in keep your recovery bundle?</legend>
          <label class="radio-option">
            <input type="radio" name="bundle_mode" value="service" checked>
            <span>
              <strong>Sign in (default)</strong>
              <span class="desc">The accounts service keeps the bundle encrypted at rest and hands it to your devices after sign-in. The accounts service can read your account data in this mode.</span>
            </span>
          </label>
          ${passkeyChoice}
        </fieldset>
        ${prfSelect}
        <div>
          <button type="button" id="link-approve-btn" class="button primary">${escapeHtml(btnText)}</button>
        </div>
      </div>
    `;
  }

  const body = `
    <div class="page-head">
      <h1>${newAccount ? "Set up" : isAttach ? "Attach" : "Connect"} ${escapeHtml(displayName)}</h1>
      <p>Requested by ${escapeHtml(displayName)} (${escapeHtml(kindLabel)}) · Signed in as ${escapeHtml(
        opts.user.email ?? opts.user.id,
      )}</p>
    </div>

    <div class="stack-lg">
      <div class="stack">
        <p class="small muted">Check code</p>
        <div class="check-code" id="link-check-code">${escapeHtml(opts.checkCode)}</div>
        <p class="small muted">Confirm this exact code is shown on ${escapeHtml(displayName)}. Never approve a link someone else sent you — approving it gives that device access to your Killjoy account.</p>
      </div>

      <div id="link-status" class="notice hidden" role="status" aria-live="polite"></div>
      <div id="link-error" class="notice danger hidden" role="alert" aria-live="polite"></div>

      <div id="link-actions">
        ${actionArea}
      </div>
    </div>
  `;

  return layout({
    title: `${newAccount ? "Set up" : isAttach ? "Attach" : "Connect"} ${displayName}`,
    page: "link",
    signedIn: true,
    body,
    mainAttrs: {
      "link-id": opts.link.id,
      "device-key": opts.link.device_key,
      // The flow the page script runs, which for a join with no account is the attach flow.
      "link-purpose": isAttach ? "attach" : "join",
      "has-bundle": hasBundle ? "1" : "0",
      "bundle-mode": opts.bundle?.mode ?? "none",
      "user-id": opts.user.id,
    },
  });
}
