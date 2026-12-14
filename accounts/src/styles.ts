// Restrained stylesheet for accounts.killjoy.day, matching web/src/styles.css.
// No cards, no shadows, no gradients, no external fonts or icons.

export const APP_CSS = `/* Killjoy accounts. Matches web/src/styles.css. */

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
  --accent-soft: var(--wash);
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

* {
  box-sizing: border-box;
}

html,
body {
  margin: 0;
  background: var(--bg);
  color: var(--text);
  font: 15px/1.55 var(--font);
  -webkit-font-smoothing: antialiased;
  text-rendering: optimizeLegibility;
}

body {
  min-width: 320px;
  min-height: 100vh;
  display: flex;
  flex-direction: column;
}

h1,
h2,
h3,
p {
  margin: 0;
}

h1 {
  font-size: 23px;
  line-height: 1.25;
  font-weight: 600;
  letter-spacing: -0.01em;
}

h2 {
  font-size: 16px;
  line-height: 1.35;
  font-weight: 600;
}

a {
  color: var(--ink);
  text-decoration: underline;
  text-underline-offset: 3px;
}

a:hover {
  text-decoration: underline;
  text-underline-offset: 3px;
}

:focus-visible {
  outline: 2px solid var(--ink);
  outline-offset: 2px;
  border-radius: 3px;
}

input:focus-visible,
select:focus-visible {
  outline: none;
}

.skip {
  position: absolute;
  left: 8px;
  top: -40px;
  background: var(--raised);
  padding: 6px 10px;
  z-index: 10;
}

.skip:focus {
  top: 8px;
}

.wrap {
  width: 100%;
  max-width: 560px;
  margin: 0 auto;
  padding: 0 20px;
}

header.topbar {
  border-bottom: 1px solid var(--rule);
  padding: 16px 0;
}

.topbar-inner {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
}

.brand {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  font-weight: 650;
  font-size: 17px;
  letter-spacing: -0.01em;
  color: var(--ink);
  text-decoration: none;
}

.brand:hover {
  text-decoration: none;
}

.brand .mark {
  width: 18px;
  height: 18px;
  display: block;
}

.top-nav {
  display: flex;
  align-items: center;
  gap: 14px;
  font-size: 14px;
}

main {
  flex: 1 0 auto;
  padding: 32px 0 64px;
}

footer.foot {
  border-top: 1px solid var(--rule);
  padding: 18px 0;
  font-size: 13px;
  color: var(--text-3);
}

footer.foot a {
  color: var(--text-2);
}

.page-head {
  margin-bottom: 24px;
}

.page-head p {
  margin-top: 6px;
  color: var(--text-2);
}

.section {
  margin-top: 36px;
}

.section:first-child {
  margin-top: 0;
}

.section-head {
  padding-bottom: 8px;
  margin-bottom: 14px;
  border-bottom: 1px solid var(--rule);
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}

.section-head p {
  color: var(--text-3);
  font-size: 13px;
}

.stack > * + * {
  margin-top: 12px;
}

.stack-lg > * + * {
  margin-top: 20px;
}

.row {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}

.spread {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}

.list {
  list-style: none;
  margin: 0;
  padding: 0;
}

.list > li {
  padding: 12px 0;
  border-bottom: 1px solid var(--rule);
}

.list > li:first-child {
  padding-top: 4px;
}

.muted {
  color: var(--text-2);
}

.faint {
  color: var(--text-3);
}

.small {
  font-size: 13px;
}

.mono {
  font-family: var(--mono);
  font-variant-numeric: tabular-nums;
}

.check-code {
  font-family: var(--mono);
  font-size: 32px;
  line-height: 1.2;
  font-weight: 600;
  letter-spacing: 0.12em;
  font-variant-numeric: tabular-nums;
  padding: 14px 0;
  border-top: 1px solid var(--rule);
  border-bottom: 1px solid var(--rule);
}

.redirect-banner {
  padding: 12px 0;
  border-top: 1px solid var(--rule);
  border-bottom: 1px solid var(--rule);
}

.redirect-host {
  margin-top: 4px;
  font-size: 18px;
  font-weight: 600;
  word-break: break-all;
}

.notice {
  padding: 10px 14px;
  border-radius: var(--radius);
  background: var(--wash);
  color: var(--ink);
  font-size: 14px;
}

.notice.warn {
  background: var(--sun-soft);
  color: var(--ink);
}

.notice.danger {
  background: var(--pink-soft);
  color: var(--ink);
}

.notice.danger strong {
  color: var(--pink);
}

.error-text {
  color: var(--danger);
  font-size: 14px;
}

.status-text {
  color: var(--text-2);
  font-size: 14px;
}

.hidden {
  display: none;
}

main[data-page="signin"] .wrap {
  max-width: 440px;
  overflow-wrap: anywhere;
}

#signin-methods .button, #email-step .button, #signin-email {
  min-height: 44px;
}

#email-start-form:not(:first-child) {
  border-top: 1px solid var(--rule);
  padding-top: 16px;
  margin-top: 18px;
}

#verify-code {
  font-size: 26px;
  letter-spacing: .4em;
  font-variant-numeric: tabular-nums;
  text-align: center;
  padding-left: .8em;
}

#resend-code:disabled {
  text-decoration: none;
  color: var(--text-2);
  cursor: default;
}

.divider {
  border: 0;
  border-top: 1px solid var(--rule);
  margin: 20px 0;
}

button,
input,
select {
  font: inherit;
  color: inherit;
}

.button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  padding: 7px 14px;
  border-radius: var(--radius);
  border: 1px solid var(--line);
  background: transparent;
  color: var(--ink);
  font-weight: 600;
  cursor: pointer;
  line-height: 1.4;
  text-decoration: none;
}

.button:hover {
  background: var(--wash);
  text-decoration: none;
}

.button.primary {
  background: var(--ink);
  border-color: var(--ink);
  color: var(--page);
}

.button.primary:hover {
  opacity: 0.9;
  background: var(--ink);
}

.button.danger {
  color: var(--pink);
  border-color: var(--line);
}

.button.small {
  padding: 3px 10px;
  font-size: 13px;
}

.button.full {
  width: 100%;
}

.button:disabled {
  opacity: 0.5;
  cursor: default;
}

.link-button {
  border: 0;
  background: none;
  padding: 0;
  color: var(--ink);
  text-decoration: underline;
  text-underline-offset: 3px;
  cursor: pointer;
}

.link-button:hover {
  text-decoration: underline;
  text-underline-offset: 3px;
}

input[type='email'],
input[type='text'],
input[type='tel'],
select {
  background: var(--page);
  border: 1px solid var(--line-strong);
  border-radius: var(--radius);
  padding: 7px 10px;
  min-height: 36px;
  width: 100%;
  max-width: 100%;
  color: var(--ink);
}

input:focus,
select:focus {
  border-color: var(--ink);
  outline: 1px solid var(--ink);
}

label.field {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

label.field > span:first-child {
  font-size: 13px;
  color: var(--text-2);
}

.radio-group {
  border: 0;
  margin-inline: 0;
  margin-bottom: 0;
  padding: 0;
}

.radio-group legend {
  padding: 0;
  font-weight: 600;
  font-size: 14px;
  margin-bottom: 10px;
}

.radio-option {
  display: flex;
  align-items: flex-start;
  gap: 10px;
  padding: 10px 0;
  border-bottom: 1px solid var(--rule);
  cursor: pointer;
}

.radio-option input {
  margin-top: 3px;
  accent-color: var(--accent);
}

.radio-option strong {
  display: block;
  font-weight: 600;
}

.radio-option .desc {
  display: block;
  font-size: 13px;
  color: var(--text-2);
  margin-top: 2px;
}

.tag {
  display: inline-block;
  font-size: 12px;
  padding: 1px 7px;
  border-radius: 999px;
  background: var(--wash);
  color: var(--soft);
}

.tag.accent {
  background: var(--wash);
  color: var(--ink);
  font-weight: 600;
}

.inline-form {
  display: inline;
}

details.more > summary {
  cursor: pointer;
  color: var(--ink);
  text-decoration: underline;
  text-underline-offset: 3px;
  font-size: 13px;
  list-style: none;
}

details.more > summary::-webkit-details-marker {
  display: none;
}

details.more > p {
  margin-top: 8px;
}

@media (max-width: 520px) {
  .wrap {
    padding: 0 16px;
  }
  main {
    padding: 24px 0 48px;
  }
  .check-code {
    font-size: 26px;
  }
}
`;
