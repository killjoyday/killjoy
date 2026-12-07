// Plain HTML pages for mcp.mast.day, matching accounts/src/pages.ts and styles.ts.

export function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

const MAST_MARK_SVG =
  '<svg class="mark" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" aria-hidden="true"><path d="M25 22.354 V10.1 A4.1 4.1 0 0 1 29.1 6 H34.9 A4.1 4.1 0 0 1 39 10.1 V18.854 L35.2 19.804 V10.1 A0.3 0.3 0 0 0 34.9 9.8 H29.1 A0.3 0.3 0 0 0 28.8 10.1 V21.404 Z M25 47.146 V53.9 A4.1 4.1 0 0 0 29.1 58 H34.9 A4.1 4.1 0 0 0 39 53.9 V43.646 L35.2 44.596 V53.9 A0.3 0.3 0 0 1 34.9 54.2 H29.1 A0.3 0.3 0 0 1 28.8 53.9 V46.196 Z" fill="currentColor"/><path d="M20 28.5 L44 22.5 M20 36 L44 30 M20 43.5 L44 37.5" fill="none" stroke="currentColor" stroke-width="3.8" stroke-linecap="round"/></svg>';

export const PAGE_CSS = `/* Mast connector. Matches accounts/src/styles.ts. */
:root {
  color-scheme: light;
  --bg: #faf9f6;
  --raised: #ffffff;
  --text: #1d1c1a;
  --text-2: #57534c;
  --text-3: #8a857c;
  --rule: #e6e2da;
  --rule-2: #d3cdc2;
  --fill: #f0ede6;
  --accent: #2f56a8;
  --accent-text: #24478f;
  --danger: #a3302a;
  --danger-soft: #f6e5e3;
  --font: system-ui, -apple-system, 'Segoe UI', Roboto, 'Helvetica Neue', Arial, sans-serif;
  --mono: ui-monospace, 'SF Mono', 'Cascadia Mono', 'Segoe UI Mono', Menlo, Consolas, monospace;
  --radius: 6px;
}
@media (prefers-color-scheme: dark) {
  :root {
    color-scheme: dark;
    --bg: #151514;
    --raised: #1c1c1a;
    --text: #ebe9e4;
    --text-2: #aaa59c;
    --text-3: #79746c;
    --rule: #2b2a27;
    --rule-2: #3b3935;
    --fill: #22211f;
    --accent: #8fa8ec;
    --accent-text: #a9bcf2;
    --danger: #ec8e86;
    --danger-soft: #3a2422;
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
a { color: var(--accent-text); text-decoration: none; }
a:hover { text-decoration: underline; text-underline-offset: 3px; }
.wrap { width: 100%; max-width: 560px; margin: 0 auto; padding: 0 20px; }
header.topbar { border-bottom: 1px solid var(--rule); padding: 16px 0; }
.brand { display: inline-flex; align-items: center; gap: 7px; font-weight: 650; font-size: 17px; color: var(--text); }
.brand .mark { width: 18px; height: 18px; display: block; }
main { flex: 1 0 auto; padding: 32px 0 64px; }
footer.foot { border-top: 1px solid var(--rule); padding: 18px 0; font-size: 13px; color: var(--text-3); }
footer.foot a { color: var(--text-2); }
.spread { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
.page-head { margin-bottom: 24px; }
.page-head p { margin-top: 6px; color: var(--text-2); }
.stack > * + * { margin-top: 12px; }
.stack-lg > * + * { margin-top: 20px; }
.muted { color: var(--text-2); }
.small { font-size: 13px; }
.mono { font-family: var(--mono); font-variant-numeric: tabular-nums; }
.code { font-family: var(--mono); font-size: 28px; line-height: 1.2; font-weight: 600; letter-spacing: 0.08em; padding: 14px 0; border-top: 1px solid var(--rule); border-bottom: 1px solid var(--rule); }
.notice { padding: 10px 14px; border-radius: var(--radius); background: var(--fill); font-size: 14px; }
.notice.danger { background: var(--danger-soft); }
.hidden { display: none; }
.divider { border: 0; border-top: 1px solid var(--rule); margin: 20px 0; }
button, input { font: inherit; color: inherit; }
.button { display: inline-flex; align-items: center; justify-content: center; padding: 7px 14px; border-radius: var(--radius); border: 1px solid var(--rule-2); background: var(--raised); color: var(--text); cursor: pointer; line-height: 1.4; text-decoration: none; }
.button:hover { background: var(--fill); text-decoration: none; }
.button.primary { background: var(--accent); border-color: var(--accent); color: #ffffff; }
@media (prefers-color-scheme: dark) { .button.primary { color: #10131c; } }
.button.full { width: 100%; }
label.field { display: flex; flex-direction: column; gap: 4px; }
label.field > span:first-child { font-size: 13px; color: var(--text-2); }
input[type='text'], input[type='url'] { background: var(--raised); border: 1px solid var(--rule-2); border-radius: var(--radius); padding: 7px 10px; min-height: 36px; width: 100%; }
`;

export function layoutPage(opts: {
  title: string;
  body: string;
  script?: string;
}): string {
  const scriptTag = opts.script ? `<script type="module" src="${escapeHtml(opts.script)}"></script>` : "";
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${escapeHtml(opts.title)} — Mast</title>
  <link rel="stylesheet" href="/assets/app.css">
</head>
<body>
  <header class="topbar">
    <div class="wrap">
      <a class="brand" href="/">${MAST_MARK_SVG}<span>Mast</span></a>
    </div>
  </header>
  <main id="main">
    <div class="wrap">
      ${opts.body}
    </div>
  </main>
  <footer class="foot">
    <div class="wrap spread">
      <span>Mast Connector</span>
      <a href="https://mast.day/privacy">Privacy</a>
    </div>
  </footer>
  ${scriptTag}
</body>
</html>`;
}

export function renderLandingPage(): string {
  return layoutPage({
    title: "Mast MCP connector",
    body: `
      <div class="page-head">
        <h1>Mast MCP connector</h1>
        <p>Connect an AI app such as Claude or ChatGPT to your Mast account.</p>
      </div>
      <div class="stack">
        <p>Add <span class="mono">https://mcp.mast.day/mcp</span> as a remote MCP server in your AI app. The app will bring you back here to sign in or approve the connection on a device.</p>
        <p class="muted small">Each connection holds its own keys and grant, which you can limit or remove at any time from a Mast device or your account page. Read the <a href="https://mast.day/privacy">privacy page</a> for what this connector can see.</p>
      </div>
    `,
  });
}
