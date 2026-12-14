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

/** The one-colour Killjoy mark. The path is written by scripts/icons.mjs: change the drawing there. */
const MARK_PATH = "M2 16 a14 14 0 1 0 28 0 a14 14 0 1 0 -28 0 Z M8.9 13.2 a2.3 2.3 0 1 0 4.6 0 a2.3 2.3 0 1 0 -4.6 0 Z M18.5 13.2 a2.3 2.3 0 1 0 4.6 0 a2.3 2.3 0 1 0 -4.6 0 Z M9.292 21.568 A7.95 7.95 0 0 1 22.708 21.568 A1.55 1.55 0 0 1 20.092 23.232 A4.85 4.85 0 0 0 11.908 23.232 A1.55 1.55 0 0 1 9.292 21.568 Z";
const KILLJOY_MARK_SVG = `<svg class="mark" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" aria-hidden="true"><path d="${MARK_PATH}" fill="currentColor" fill-rule="evenodd"/></svg>`;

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
  lastMethod?: string | undefined;
  destination?: string | undefined;
}): string {
  const nextQuery = opts.nextUrl !== "/account" ? `?next=${encodeURIComponent(opts.nextUrl)}` : "";
  const methods = [
    ...(opts.config.google ? ["google"] : []),
    ...(opts.config.github ? ["github"] : []),
    "email", "passkey",
  ];
  const last = opts.lastMethod;
  if (last && methods.includes(last)) methods.unshift(...methods.splice(methods.indexOf(last), 1));
  const actions = methods.map((method, index) => {
    const style = index === 0 ? "button primary full" : "button full";
    const hint = method === last ? ' <span class="small">(last used)</span>' : "";
    switch (method) {
      case "email":
        return `
          <form id="email-start-form" class="stack" method="post" action="/auth/email/start">
            <input type="hidden" name="next" value="${escapeHtml(opts.nextUrl)}">
            <label class="field">
              <span>Email address${hint}</span>
              <input type="email" name="email" id="signin-email" required autocomplete="email" value="${escapeHtml(opts.emailSentTo ?? "")}">
            </label>
            <button type="submit" class="${style}">Continue with email</button>
          </form>`;
      case "passkey":
        return `<button type="button" id="passkey-signin-btn" class="${style}">Sign in with a passkey${hint}</button>`;
      default:
        return `<a class="${style}" href="/auth/${method}/start${nextQuery}">Continue with ${method === "google" ? "Google" : "GitHub"}${hint}</a>`;
    }
  });

  const body = `
    <section id="signin-methods" class="stack-lg${opts.emailSentTo ? " hidden" : ""}">
      <div class="page-head">
        <h1>Welcome to Killjoy</h1>
        <p>Sign in or create a free account${opts.destination ? ` to continue on <strong>${escapeHtml(opts.destination)}</strong>` : ""}.</p>
      </div>
      <div id="signin-error" class="error-text${opts.error && !opts.emailSentTo ? "" : " hidden"}" role="alert">${!opts.emailSentTo ? escapeHtml(opts.error ?? "") : ""}</div>
      <div class="stack">${actions.join("")}</div>
      <div class="small muted stack">
        <p>By default, Killjoy stores a copy of your keys to connect new devices and can read your synced data.</p>
        <details class="more">
          <summary>Privacy options</summary>
          <p>Signing in with a passkey doesn’t lock your data. You can turn on Passkey lock in Account so Killjoy can’t read it, or pair devices directly without signing in. <a href="https://killjoy.day/privacy" target="_blank" rel="noopener">Privacy policy</a></p>
        </details>
      </div>
    </section>
    <section id="email-step" class="stack-lg${opts.emailSentTo ? "" : " hidden"}">
      <div class="page-head">
        <h1>Check your email</h1>
        <p id="email-status" role="status">We sent a six-digit code to <strong id="sent-address">${escapeHtml(opts.emailSentTo ?? "")}</strong>. It expires in 10 minutes.</p>
        <p class="small">You can also open the link in the email in this browser.</p>
      </div>
      <form id="email-verify-form" class="stack" method="post" action="/auth/email/verify">
        <input type="hidden" name="next" value="${escapeHtml(opts.nextUrl)}">
        <input type="hidden" name="email" id="verify-email" value="${escapeHtml(opts.emailSentTo ?? "")}">
        <label class="field">
          <span>6-digit sign-in code</span>
          <input type="text" name="code" id="verify-code" inputmode="numeric" pattern="[0-9\\s\\-]{6,12}" autocomplete="one-time-code" required placeholder="000000" aria-describedby="code-error">
        </label>
        <div id="code-error" class="error-text${opts.emailSentTo && opts.error ? "" : " hidden"}" role="alert">${opts.emailSentTo ? escapeHtml(opts.error ?? "") : ""}</div>
        <button type="submit" class="button primary full">Continue</button>
      </form>
      <div class="spread small">
        <button type="submit" form="email-start-form" class="link-button" id="resend-code">Resend code</button>
        <a href="/${nextQuery}" id="change-email">Change email</a>
      </div>
    </section>
  `;
  return layout({
    title: opts.emailSentTo ? "Check your email" : "Welcome to Killjoy",
    page: "signin",
    signedIn: false,
    body,
    mainAttrs: { next: opts.nextUrl },
  });
}

export function renderEmailConfirmPage(opts: {
  token: string;
  purpose: "sign_in" | "change_email" | null;
  /** False when a sign-in link is opened in a browser other than the one that asked for it. */
  usableHere: boolean;
  signedIn: boolean;
}): string {
  const body = opts.purpose && !opts.usableHere
    ? `
      <div class="page-head">
        <h1>Finish signing in where you started</h1>
        <p>This link only works in the browser where you asked to sign in. Open it there, or type the 6-digit code from the email into that browser.</p>
      </div>
    `
    : opts.purpose
    ? `
      <div class="page-head">
        <h1>${opts.purpose === "change_email" ? "Confirm your new email address" : "Finish signing in"}</h1>
        <p>${
          opts.purpose === "change_email"
            ? "Confirm below to use this email address for your Killjoy account."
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
        <h1>Sign-in expired</h1>
        <p>This email link has expired or was already used. Request a new sign-in code to continue.</p>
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

function deviceSetup(link?: LinkRow): string {
  return `
    <div class="stack">
      <p>Your sign-in is ready. Install Killjoy where you want your rules to apply, then sign in there with the same account.</p>
      <div class="row">
        <a class="button" href="https://killjoy.day/android" target="_blank" rel="noopener">Get Android app</a>
        <a class="button" href="https://killjoy.day/#get" target="_blank" rel="noopener">Get browser extension</a>
      </div>
      ${link ? `<p>Once your first device is connected, come back here to add this browser.</p>
        <a class="button primary" id="resume-setup" href="/link/${escapeHtml(link.id)}">I’ve connected a device</a>
        <p id="setup-status" class="small muted hidden" role="status"></p>
        <p class="small muted">If the request expires, <a href="https://app.killjoy.day/">restart dashboard sign-in</a>.</p>`
        : '<a href="https://app.killjoy.day/">Open the dashboard after setup</a>'}
    </div>`;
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
      ? `<button type="button" class="button small" data-remove-identity="${escapeHtml(ident.id)}">Remove</button>`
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
    if (pk.prf_supported === 1) tags.push('<span class="tag accent">Can lock account</span>');
    else tags.push('<span class="tag">Sign-in only</span>');
    if (locksBundle) tags.push('<span class="tag">Locks account</span>');

    let action = "";
    if (locksBundle) {
      action = '<span class="faint small">Locks your account</span>';
    } else if (!canRemoveAny) {
      action = '<span class="faint small">Last sign-in method</span>';
    } else {
      action = `<button type="button" class="button small" data-remove-passkey="${escapeHtml(pk.credential_id)}">Remove</button>`;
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
    bundleSection = deviceSetup();
  } else if (opts.bundle.mode === "service") {
    const passkeyPicker =
      prfPasskeys.length > 1
        ? `<label class="field">
             <span>Passkey</span>
             <select id="lock-passkey-select">
               ${prfPasskeys
                 .map(
                   (pk) =>
                     `<option value="${escapeHtml(pk.credential_id)}">${escapeHtml(pk.name || "Passkey")}</option>`,
                 )
                 .join("")}
             </select>
           </label>`
        : prfPasskeys.length === 1
          ? `<input type="hidden" id="lock-passkey-select" value="${escapeHtml(prfPasskeys[0]!.credential_id)}">`
          : "";
    const switchControls =
      prfPasskeys.length > 0
        ? `<div class="stack">
             <p>Lock with a passkey, so Killjoy can’t read your account.</p>
             ${passkeyPicker}
             <div>
               <button type="button" id="switch-to-passkey-btn" class="button">Lock with a passkey</button>
             </div>
             <details class="more">
               <summary>How this works</summary>
               <p class="muted small">Your browser encrypts your account’s keys under your passkey before saving them here, so Killjoy cannot open them or read your account data. You will need that passkey whenever you add a new device.</p>
             </details>
           </div>`
        : `<p class="small muted">Add a compatible passkey under Ways to sign in, then turn on the lock here so Killjoy can’t read your account.</p>`;

    bundleSection = `
      <div class="stack">
        <p class="muted">Killjoy stores a copy of your keys to connect new devices and can read your synced data.</p>
        ${switchControls}
      </div>
    `;
  } else {
    bundleSection = `
      <div class="stack">
        <p><strong>Locked with a passkey</strong>, so Killjoy can’t read your account.</p>
        <p class="muted small">Removing the passkey lock lets Killjoy keep a copy of your account’s keys again so new devices can join without your passkey.</p>
        <div>
          <button type="button" id="switch-to-service-btn" class="button">Remove passkey lock</button>
        </div>
        <details class="more">
          <summary>How this works</summary>
          <p class="muted small">Your browser encrypted your account’s keys under your passkey. Killjoy stores only encrypted data and cannot open it.</p>
        </details>
      </div>
    `;
  }

  const connectionItems = opts.connections.map((conn) => {
    const renewBtn = opts.bundle
      ? `<button type="button" class="button small" data-renew-connection="${escapeHtml(conn.client_id)}" data-connection-name="${escapeHtml(conn.app_name)}">Renew access</button>`
      : "";
    const disconnectBtn = `<button type="button" class="button small" data-disconnect-connection="${escapeHtml(conn.client_id)}" data-connection-name="${escapeHtml(conn.app_name)}">Disconnect</button>`;
    return `
      <li class="spread" data-connection-row="${escapeHtml(conn.client_id)}">
        <div>
          <strong>${escapeHtml(conn.app_name)}</strong> <span class="muted small mono">${escapeHtml(conn.app_host)}</span>
          <div class="faint small">Connected ${formatDate(conn.created_at)}</div>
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
           <p class="muted small">Renew access after adding a new device so the connection can read it, or disconnect to revoke its access.</p>
           <ul class="list">
             ${connectionItems.join("\n")}
           </ul>
         </div>`
      : `<p class="muted">No AI apps connected through sign-in.</p>`;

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
           <p class="muted small">This removes your email, passkeys, sessions and locked keys from accounts.killjoy.day. Unlock with your passkey to stop new devices from joining right away, or remove without it and remove sign-in access from a device later.</p>
           <div class="row">
             <button type="button" id="delete-signin-passkey-btn" class="button danger">Unlock passkey and remove</button>
             <button type="button" id="delete-signin-force-btn" class="button small">Remove without passkey</button>
           </div>
         </div>`
      : `<div class="stack">
           <p class="muted small">This removes your email, passkeys, sessions and saved keys from accounts.killjoy.day, and stops new devices from joining by signing in. Devices already in your account keep working.</p>
           <div>
             <button type="button" id="delete-signin-btn" class="button danger">Remove online sign-in</button>
           </div>
         </div>`;

  const body = `
    <div class="page-head">
      <h1>Account</h1>
      ${opts.user.email ? `<p class="small">${escapeHtml(opts.user.email)}</p>` : ""}
    </div>

    ${opts.notice ? `<div class="notice" role="status">${escapeHtml(opts.notice)}</div>` : ""}
    ${opts.error ? `<div class="notice danger" role="alert">${escapeHtml(opts.error)}</div>` : ""}
    <div id="account-status" class="notice hidden" role="status" aria-live="polite"></div>
    <div id="account-error" class="notice danger hidden" role="alert" aria-live="polite"></div>

    <section class="section">
      <div class="section-head">
        <h2>${opts.bundle ? "Account lock" : "Set up your first device"}</h2>
      </div>
      ${bundleSection}
    </section>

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
        <h2>Remove online sign-in</h2>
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
        ? " Your account stays locked with your passkey, while this connection’s own keys are held by the connector."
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

export function renderAppReturnPage(): string {
  return layout({
    title: "Return to Killjoy",
    page: "app-return",
    signedIn: false,
    body: `
      <div class="page-head">
        <h1>Signed in</h1>
        <p>Go back to the Killjoy app to finish setting up this phone.</p>
      </div>
      <div id="android-return" class="hidden">
        <button class="button primary" type="button">Return to Killjoy</button>
      </div>
    `,
  });
}

export function renderLinkDonePage(): string {
  return layout({
    title: "Signed in",
    page: "link-done",
    signedIn: false,
    body: `
      <div class="page-head">
        <h1>Signed in</h1>
        <p>You can close this tab if it does not close on its own. If Killjoy is still waiting, restart sign-in in the extension.</p>
      </div>
      <div>
        <button class="button primary" type="button" id="return-extension">Return to Killjoy</button>
      </div>
    `,
  });
}

export function renderLinkPage(opts: {
  link: LinkRow | null;
  checkCode: string | null;
  user: UserRow;
  bundle: BundleRow | null;
  /** When the browser's session began. */
  sessionCreatedAt: number;
  returning: boolean;
}): string {
  if (!opts.link) {
    return layout({
      title: "Sign-in expired",
      page: "link-expired",
      signedIn: true,
      includeScript: false,
      body: `
        <div class="page-head">
          <h1>Sign-in expired</h1>
          <p>This sign-in request has expired or does not exist, so start again from your device.</p>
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

  const sameDevice = opts.link.return_to !== null;
  if (!sameDevice && !opts.checkCode) {
    return layout({
      title: "Sign-in expired",
      page: "link-expired",
      signedIn: true,
      includeScript: false,
      body: `
        <div class="page-head">
          <h1>Sign-in expired</h1>
          <p>This sign-in request has expired or does not exist, so start again from your device.</p>
        </div>
        <p><a class="button" href="/account">Go to account</a></p>
      `,
    });
  }

  const displayName = opts.link.name || (opts.link.kind === "app" ? "this browser" : "this device");
  const hasBundle = opts.bundle !== null;
  const alreadyAnswered = opts.link.answer_box !== null;
  // What this page does follows what the sign-in holds, not only what the
  // device asked for. A device that asked to join gets the keys if the sign-in
  // has an account, and is set up with a new account if it has none.
  // Only a device can make an account; an app (the web app) can only join one.
  const newAccount = opts.link.purpose === "join" && !hasBundle && opts.link.kind === "device";
  const isAttach = opts.link.purpose === "attach" || newAccount;
  // Same-device first sign-in with no existing account goes straight through
  // with no approval button because there are no existing keys to protect.
  // Only when the person signed in after the device asked, though: a session
  // that was already in this browser may not be theirs (someone can leave a
  // browser signed in to their own sign-in), and going straight through would
  // then hand that sign-in the keys to the account the device is about to make.
  // An older session gets the button, beside the address it is signed in as.
  const signedInForThis = opts.sessionCreatedAt > opts.link.created_at;
  // A returning browser may have picked the wrong identity. Let the person
  // switch before making a second, empty account.
  const autoApprove = sameDevice && newAccount && !alreadyAnswered && signedInForThis && !opts.returning;

  let heading: string;
  let title: string;
  let actionArea = "";
  let showCheckCode = false;

  if (alreadyAnswered) {
    heading = displayName;
    title = "Already approved";
    actionArea = `
      <div class="notice">This sign-in request has already been approved.</div>
      <p><a class="button" href="/account">Go to account</a></p>
    `;
  } else if (autoApprove) {
    heading = `Setting up ${displayName}…`;
    title = `Setting up ${displayName}`;
    actionArea = `
      <div id="link-retry-wrap" class="hidden">
        <button type="button" id="link-approve-btn" class="button primary">Try again</button>
      </div>
    `;
  } else if (!isAttach) {
    if (!hasBundle) {
      heading = "Set up your first device";
      title = heading;
      actionArea = deviceSetup(opts.link);
    } else {
      heading = `Add ${displayName} to your Killjoy account?`;
      title = `Add ${displayName}`;
      showCheckCode = !sameDevice;
      const modeHint =
        opts.bundle!.mode === "passkey"
          ? `<p class="muted small">Your browser will ask for your passkey to unlock your account before adding ${escapeHtml(displayName)}.</p>`
          : "";
      const btnText =
        opts.bundle!.mode === "passkey"
          ? `Unlock with passkey and add ${displayName}`
          : `Add ${displayName}`;
      actionArea = `
        <div class="stack">
          <p>${opts.link.kind === "device" ? "Your rules and screen time will sync with this device." : "You’ll be able to see your screen time and manage rules in this browser."}</p>
          ${modeHint}
          <div>
            <button type="button" id="link-approve-btn" class="button primary">${escapeHtml(btnText)}</button>
          </div>
        </div>
      `;
    }
  } else if (newAccount) {
    // A new account from another device, or on this device with a session that was already here.
    heading = `Set up ${displayName}`;
    title = heading;
    showCheckCode = !sameDevice;
    actionArea = `
      <div class="stack">
        <p>This sign-in has no devices yet. Continuing starts a new account on ${escapeHtml(displayName)}.</p>
        <p class="small muted">Already have rules? Switch to the account you used on your other device.</p>
        <div>
          <button type="button" id="link-approve-btn" class="button primary">Create account on ${escapeHtml(displayName)}</button>
        </div>
      </div>
    `;
  } else {
    // purpose === "attach"
    showCheckCode = !sameDevice;
    if (hasBundle && opts.bundle!.mode === "passkey") {
      // Replacing would store the new account's keys where the service can read
      // them, so a locked account is never replaced from here.
      showCheckCode = false;
      heading = `${displayName} has a different account`;
      title = `Connect ${displayName}`;
      actionArea = `
        <div class="notice warn">The account saved here is locked with a passkey, so it can’t be replaced from ${escapeHtml(displayName)}. To use this account on ${escapeHtml(displayName)}, sign out of Killjoy there and sign in again. To replace this account instead, remove the passkey lock on your account page first.</div>
        <p><a class="button" href="/account">Go to account</a></p>
      `;
    } else if (hasBundle) {
      heading = `Replace the account saved here with ${displayName}?`;
      title = `Connect ${displayName}`;
      actionArea = `
        <div class="stack">
          <div class="notice warn">Another Killjoy account is already saved here, and continuing replaces it with the account from ${escapeHtml(displayName)}.</div>
          <div>
            <button type="button" id="link-approve-btn" class="button primary">Replace and connect ${escapeHtml(displayName)}</button>
          </div>
        </div>
      `;
    } else {
      heading = `Connect ${displayName} to your Killjoy account?`;
      title = `Connect ${displayName}`;
      actionArea = `
        <div class="stack">
          <p>Killjoy will store a copy of your keys to connect new devices and will be able to read your synced data.</p>
          <div>
            <button type="button" id="link-approve-btn" class="button primary">Connect ${escapeHtml(displayName)}</button>
          </div>
        </div>
      `;
    }
  }

  const checkCodeBlock =
    showCheckCode && opts.checkCode
      ? `
      <div class="stack">
        <p class="small muted">Check code</p>
        <div class="check-code" id="link-check-code">${escapeHtml(opts.checkCode)}</div>
        <p class="small muted">This code must match the one shown on ${escapeHtml(displayName)}, so that nobody else’s device can be added to your account.</p>
      </div>`
      : "";

  const statusBlock = autoApprove
    ? `<div id="link-status" class="notice" role="status" aria-live="polite">Setting up ${escapeHtml(displayName)}…</div>`
    : `<div id="link-status" class="notice hidden" role="status" aria-live="polite"></div>`;

  const body = `
    <div class="page-head">
      <h1>${escapeHtml(heading)}</h1>
      ${opts.user.email ? `<p>Signed in as ${escapeHtml(opts.user.email)}</p>` : ""}
      ${!alreadyAnswered && !autoApprove ? `
        <form method="post" action="/auth/sign-out?next=${encodeURIComponent("/link/" + opts.link.id)}">
          <button type="submit" class="link-button small">Switch accounts</button>
        </form>` : ""}
    </div>

    <div class="stack-lg">
      ${checkCodeBlock}

      ${statusBlock}
      <div id="link-error" class="notice danger hidden" role="alert" aria-live="polite"></div>

      <div id="link-actions">
        ${actionArea}
      </div>
    </div>
  `;

  return layout({
    title,
    page: "link",
    signedIn: true,
    body,
    mainAttrs: {
      "link-id": opts.link.id,
      "device-key": opts.link.device_key,
      "device-name": displayName,
      // The flow the page script runs, which for a join with no account is the attach flow.
      "link-purpose": isAttach ? "attach" : "join",
      "has-bundle": hasBundle ? "1" : "0",
      "bundle-mode": opts.bundle?.mode ?? "none",
      "return-to": opts.link.return_to ?? "",
      "auto-approve": autoApprove ? "1" : "0",
      "user-id": opts.user.id,
    },
  });
}
