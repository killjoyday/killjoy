// Plain HTML pages and small client script for mcp.killjoy.day, matching
// accounts/src/pages.ts and accounts/src/styles.ts. Zero inline scripts or styles.

export function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

const MARK_PATH =
  "M2 16 a14 14 0 1 0 28 0 a14 14 0 1 0 -28 0 Z M8.9 13.2 a2.3 2.3 0 1 0 4.6 0 a2.3 2.3 0 1 0 -4.6 0 Z M18.5 13.2 a2.3 2.3 0 1 0 4.6 0 a2.3 2.3 0 1 0 -4.6 0 Z M9.292 21.568 A7.95 7.95 0 0 1 22.708 21.568 A1.55 1.55 0 0 1 20.092 23.232 A4.85 4.85 0 0 0 11.908 23.232 A1.55 1.55 0 0 1 9.292 21.568 Z";
const KILLJOY_MARK_SVG = `<svg class="mark" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" aria-hidden="true"><path d="${MARK_PATH}" fill="currentColor" fill-rule="evenodd"/></svg>`;

export const PAGE_CSS = `/* Killjoy connector. Matches accounts/src/styles.ts. */
:root {
  color-scheme: light;
  --page: #f3ead3;
  --ink: #17102b;
  --soft: #6f6650;
  --line: #d3c6a2;
  --line-strong: #bfb18a;
  --wash: #e9dfc3;
  --sun: #ffd60a;
  --sun-soft: #fbe98a;
  --pink: #c81e64;
  --pink-soft: #f7d3df;
  --on-sun: #17102b;
  --bg: var(--page);
  --raised: var(--wash);
  --text: var(--ink);
  --text-2: var(--soft);
  --text-3: var(--soft);
  --rule: var(--line);
  --rule-2: var(--line-strong);
  --fill: var(--wash);
  --accent: var(--ink);
  --accent-text: var(--ink);
  --warn: var(--sun);
  --danger: var(--pink);
  --danger-soft: var(--pink-soft);
  --font: system-ui, -apple-system, 'Segoe UI', Roboto, 'Helvetica Neue', Arial, sans-serif;
  --mono: ui-monospace, 'SF Mono', 'Cascadia Mono', 'Segoe UI Mono', Menlo, Consolas, monospace;
  --radius: 10px;
}
@media (prefers-color-scheme: dark) {
  :root {
    color-scheme: dark;
    --page: #17102b;
    --ink: #f3ead3;
    --soft: #a79fc4;
    --line: #3a2f5e;
    --line-strong: #4d4178;
    --wash: #261c44;
    --sun: #ffd60a;
    --sun-soft: #4d4212;
    --pink: #ff5c9d;
    --pink-soft: #4a1c33;
    --on-sun: #17102b;
  }
}
* { box-sizing: border-box; }
html, body {
  margin: 0;
  background: var(--bg);
  color: var(--text);
  font: 15px/1.55 var(--font);
  -webkit-font-smoothing: antialiased;
}
body { min-width: 320px; min-height: 100vh; display: flex; flex-direction: column; }
h1, h2, p { margin: 0; }
h1 { font-size: 23px; line-height: 1.25; font-weight: 600; letter-spacing: -0.01em; }
h2 { font-size: 16px; line-height: 1.35; font-weight: 600; }
a { color: var(--ink); text-decoration: underline; text-underline-offset: 3px; }
a:hover { text-decoration: underline; text-underline-offset: 3px; }
:focus-visible { outline: 2px solid var(--ink); outline-offset: 2px; border-radius: 3px; }
.wrap { width: 100%; max-width: 560px; margin: 0 auto; padding: 0 20px; }
header.topbar { border-bottom: 1px solid var(--rule); padding: 16px 0; }
.brand { display: inline-flex; align-items: center; gap: 7px; font-weight: 650; font-size: 17px; color: var(--ink); text-decoration: none; }
.brand:hover { text-decoration: none; }
.brand .mark { width: 18px; height: 18px; display: block; }
main { flex: 1 0 auto; padding: 32px 0 64px; }
footer.foot { border-top: 1px solid var(--rule); padding: 18px 0; font-size: 13px; color: var(--text-3); }
footer.foot a { color: var(--text-2); }
.spread { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
.row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.page-head { margin-bottom: 24px; }
.page-head p { margin-top: 6px; color: var(--text-2); }
.stack > * + * { margin-top: 12px; }
.stack-lg > * + * { margin-top: 20px; }
.muted { color: var(--text-2); }
.small { font-size: 13px; }
.mono { font-family: var(--mono); font-variant-numeric: tabular-nums; }
.code { font-family: var(--mono); font-size: 28px; line-height: 1.2; font-weight: 600; letter-spacing: 0.08em; padding: 14px 0; border-top: 1px solid var(--rule); border-bottom: 1px solid var(--rule); }
.notice { padding: 10px 14px; border-radius: var(--radius); background: var(--wash); color: var(--ink); font-size: 14px; }
.notice.warn { background: var(--sun-soft); color: var(--ink); }
.notice.danger { background: var(--pink-soft); color: var(--ink); }
.hidden { display: none; }
.divider { border: 0; border-top: 1px solid var(--rule); margin: 20px 0; }
button, input { font: inherit; color: inherit; }
.button { display: inline-flex; align-items: center; justify-content: center; padding: 7px 14px; border-radius: var(--radius); border: 1px solid var(--line); background: transparent; color: var(--ink); font-weight: 600; cursor: pointer; line-height: 1.4; text-decoration: none; }
.button:hover { background: var(--wash); text-decoration: none; }
.button.primary { background: var(--ink); border-color: var(--ink); color: var(--page); }
.button.primary:hover { opacity: 0.9; background: var(--ink); }
.button.full { width: 100%; }
label.field { display: flex; flex-direction: column; gap: 4px; }
label.field > span:first-child { font-size: 13px; color: var(--text-2); }
input[type='text'], input[type='url'] { background: var(--page); border: 1px solid var(--line-strong); border-radius: var(--radius); padding: 7px 10px; min-height: 36px; width: 100%; color: var(--ink); }
input:focus { border-color: var(--ink); outline: 1px solid var(--ink); }
details summary { cursor: pointer; color: var(--ink); text-decoration: underline; text-underline-offset: 3px; }
details[open] summary { margin-bottom: 12px; }
`;

// Small browser script for /authorize: fills the browser's timezone into hidden
// form inputs, and polls /authorize/pair/check when waiting for a device to admit.
export const AUTHORIZE_JS = `(() => {
  const tz = Intl.DateTimeFormat().resolvedOptions().timeZone || "";
  if (tz) {
    for (const input of document.querySelectorAll('input[name="zone"]')) {
      input.value = tz;
    }
  }
  const main = document.getElementById("main");
  if (!main) return;
  const pollUrl = main.dataset.poll;
  const tx = main.dataset.tx;
  if (!pollUrl || !tx) return;
  const statusEl = document.getElementById("pair-status");
  const errorEl = document.getElementById("pair-error");
  let stopped = false;

  async function poll() {
    if (stopped) return;
    try {
      const res = await fetch(pollUrl, {
        method: "POST",
        headers: {
          "content-type": "application/x-www-form-urlencoded",
          accept: "application/json",
        },
        body: new URLSearchParams({ tx }).toString(),
      });
      const data = await res.json();
      if (data.status === "joined" && data.redirectTo) {
        stopped = true;
        if (statusEl) statusEl.textContent = "Approved. Returning to the app...";
        window.location.assign(data.redirectTo);
        return;
      }
      if (data.status === "expired") {
        stopped = true;
        if (errorEl) {
          errorEl.textContent = "This pairing code expired. Start again from your AI app.";
          errorEl.classList.remove("hidden");
        }
        return;
      }
      if (data.status === "failed") {
        stopped = true;
        if (errorEl) {
          errorEl.textContent = data.message || "Could not finish connecting.";
          errorEl.classList.remove("hidden");
        }
        return;
      }
    } catch {
      // Transient network error: retry on next tick.
    }
    if (!stopped) setTimeout(poll, 2000);
  }

  setTimeout(poll, 1500);
})();
`;

export function layoutPage(opts: {
  title: string;
  body: string;
  script?: string;
  mainAttrs?: Record<string, string>;
}): string {
  const attrs = Object.entries(opts.mainAttrs ?? {})
    .map(([k, v]) => ` data-${k}="${escapeHtml(v)}"`)
    .join("");
  const scriptTag = opts.script ? `<script type="module" src="${escapeHtml(opts.script)}"></script>` : "";
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${escapeHtml(opts.title)} — Killjoy</title>
  <link rel="stylesheet" href="/assets/app.css">
</head>
<body>
  <header class="topbar">
    <div class="wrap">
      <a class="brand" href="/">${KILLJOY_MARK_SVG}<span>Killjoy</span></a>
    </div>
  </header>
  <main id="main"${attrs}>
    <div class="wrap">
      ${opts.body}
    </div>
  </main>
  <footer class="foot">
    <div class="wrap spread">
      <span>Killjoy Connector</span>
      <a href="https://killjoy.day/privacy">Privacy</a>
    </div>
  </footer>
  ${scriptTag}
</body>
</html>`;
}

export function renderLandingPage(): string {
  return layoutPage({
    title: "Killjoy MCP connector",
    body: `
      <div class="page-head">
        <h1>Killjoy MCP connector</h1>
        <p>Connect an AI app such as Claude or ChatGPT to your Killjoy account.</p>
      </div>
      <div class="stack">
        <p>Add <span class="mono">https://mcp.killjoy.day/mcp</span> as a remote MCP server in your AI app. The app will bring you back here to sign in or approve the connection on a device.</p>
        <p class="muted small">Each connection holds its own keys and grant, which you can limit or remove at any time from a Killjoy device or your account page. The <a href="https://killjoy.day/connector">connector guide</a> says what a connected app can and can't do, and the <a href="https://killjoy.day/privacy">privacy page</a> what this connector can see. For help, see <a href="https://killjoy.day/support">support</a>.</p>
      </div>
    `,
  });
}

export function renderErrorPage(title: string, message: string): string {
  return layoutPage({
    title,
    body: `
      <div class="page-head">
        <h1>${escapeHtml(title)}</h1>
        <p>${escapeHtml(message)}</p>
      </div>
      <p><a class="button" href="/">Back to Killjoy Connector</a></p>
    `,
  });
}

export function renderAuthorizePage(opts: {
  txId: string;
  appName: string;
  appHost: string;
  redirectIsLoopback: boolean;
  defaultRelayUrl: string;
  signInAvailable: boolean;
  error?: string;
}): string {
  const loopbackNotice = opts.redirectIsLoopback
    ? `<div class="notice warn">This app redirects to a local address (<span class="mono">${escapeHtml(opts.appHost)}</span>). Any program listening there on your computer could receive the connection.</div>`
    : "";
  const errorBlock = opts.error
    ? `<div class="notice danger" role="alert">${escapeHtml(opts.error)}</div>`
    : "";
  const signInSection = opts.signInAvailable
    ? `
      <form class="stack" method="post" action="/authorize/signin">
        <input type="hidden" name="tx" value="${escapeHtml(opts.txId)}">
        <input type="hidden" name="zone" value="">
        <button type="submit" class="button primary full">Sign in with Killjoy</button>
      </form>
      <hr class="divider">
    `
    : "";

  const pairDetails = opts.signInAvailable
    ? `<details><summary>Approve on a device instead</summary>`
    : `<div><h2>Approve on a device</h2>`;
  const pairDetailsEnd = opts.signInAvailable ? `</details>` : `</div>`;

  return layoutPage({
    title: `Connect ${opts.appName}`,
    script: "/assets/authorize.js",
    body: `
      <div class="page-head">
        <h1>Connect ${escapeHtml(opts.appName)}</h1>
        <p>Will return to <span class="mono">${escapeHtml(opts.appHost)}</span>.</p>
      </div>
      <div class="stack-lg">
        ${loopbackNotice}
        ${errorBlock}
        <p class="muted small">The connector holds this connection's keys so ${escapeHtml(opts.appName)} can reach your Killjoy account when your devices are off. Whoever runs the connector can read what this connection's grant allows, until you remove it. <a href="https://killjoy.day/privacy">Privacy</a>.</p>
        ${signInSection}
        ${pairDetails}
          <form class="stack" method="post" action="/authorize/pair">
            <input type="hidden" name="tx" value="${escapeHtml(opts.txId)}">
            <input type="hidden" name="zone" value="">
            <p class="small muted">Use a pairing code if your account has no sign-in, uses another relay, or you want to choose a custom grant on a device.</p>
            <label class="field">
              <span>Relay address</span>
              <input type="url" name="relay" required value="${escapeHtml(opts.defaultRelayUrl)}">
            </label>
            <div>
              <button type="submit" class="button${opts.signInAvailable ? "" : " primary"}">Show pairing code</button>
            </div>
          </form>
        ${pairDetailsEnd}
        <form method="post" action="/authorize/cancel">
          <input type="hidden" name="tx" value="${escapeHtml(opts.txId)}">
          <button type="submit" class="button">Cancel</button>
        </form>
      </div>
    `,
  });
}

export function renderPairingPage(opts: {
  txId: string;
  appName: string;
  appHost: string;
  formattedCode: string;
  rawCode: string;
  relay: string;
  clientId: string;
  error?: string;
}): string {
  const errorBlock = opts.error
    ? `<div id="pair-error" class="notice danger" role="alert">${escapeHtml(opts.error)}</div>`
    : `<div id="pair-error" class="notice danger hidden" role="alert"></div>`;
  return layoutPage({
    title: `Approve ${opts.appName} on a device`,
    script: "/assets/authorize.js",
    mainAttrs: {
      tx: opts.txId,
      poll: "/authorize/pair/check",
    },
    body: `
      <div class="page-head">
        <h1>Approve ${escapeHtml(opts.appName)} on a device</h1>
        <p>Will return to <span class="mono">${escapeHtml(opts.appHost)}</span>.</p>
      </div>
      <div class="stack-lg">
        <div class="stack">
          <p class="small muted">Pairing code (expires in 10 minutes)</p>
          <div class="code" id="pairing-code">${escapeHtml(opts.formattedCode)}</div>
          <p class="small muted">Enter this code on a Killjoy device to choose what ${escapeHtml(opts.appName)} may read and change, or run:</p>
          <p class="mono small">killjoy pair accept ${escapeHtml(opts.rawCode)} --kind agent --read summary,rules,state,detail --write rules --rule-cap add-block:30d</p>
          <p class="small muted">Relay: <span class="mono">${escapeHtml(opts.relay)}</span> · Client: <span class="mono">${escapeHtml(opts.clientId)}</span></p>
        </div>
        <div id="pair-status" class="notice" role="status" aria-live="polite">Waiting for approval on your device...</div>
        ${errorBlock}
        <div class="row">
          <form method="post" action="/authorize/pair/check">
            <input type="hidden" name="tx" value="${escapeHtml(opts.txId)}">
            <button type="submit" class="button primary">Check now</button>
          </form>
          <form method="post" action="/authorize/cancel">
            <input type="hidden" name="tx" value="${escapeHtml(opts.txId)}">
            <button type="submit" class="button">Cancel</button>
          </form>
        </div>
      </div>
    `,
  });
}
