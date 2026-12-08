// Restrained stylesheet for accounts.killjoy.day, matching web/src/styles.css.
// No cards, no shadows, no gradients, no external fonts or icons.

export const APP_CSS = `/* Killjoy accounts. Matches web/src/styles.css. */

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
  --fill-2: #e7e3da;
  --accent: #2f56a8;
  --accent-text: #24478f;
  --accent-soft: #e3e9f6;
  --warn: #9a5300;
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
    --fill-2: #2c2b28;
    --accent: #8fa8ec;
    --accent-text: #a9bcf2;
    --accent-soft: #232a3c;
    --warn: #e0a256;
    --danger: #ec8e86;
    --danger-soft: #3a2422;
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
  color: var(--accent-text);
  text-decoration: none;
}

a:hover {
  text-decoration: underline;
  text-underline-offset: 3px;
}

:focus-visible {
  outline: 2px solid var(--accent);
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
  color: var(--text);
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
  background: var(--fill);
  color: var(--text);
  font-size: 14px;
}

.notice.warn {
  background: var(--fill);
  border: 1px solid color-mix(in srgb, var(--warn) 45%, transparent);
}

.notice.danger {
  background: var(--danger-soft);
  color: var(--text);
}

.notice.danger strong {
  color: var(--danger);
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
  border: 1px solid var(--rule-2);
  background: var(--raised);
  color: var(--text);
  cursor: pointer;
  line-height: 1.4;
  text-decoration: none;
}

.button:hover {
  background: var(--fill);
  text-decoration: none;
}

.button.primary {
  background: var(--accent);
  border-color: var(--accent);
  color: #ffffff;
}

@media (prefers-color-scheme: dark) {
  .button.primary {
    color: #10131c;
  }
}

.button.primary:hover {
  filter: brightness(1.06);
}

.button.danger {
  color: var(--danger);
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
  color: var(--accent-text);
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
  background: var(--raised);
  border: 1px solid var(--rule-2);
  border-radius: var(--radius);
  padding: 7px 10px;
  min-height: 36px;
  width: 100%;
  max-width: 100%;
}

input:focus,
select:focus {
  border-color: var(--accent);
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
  background: var(--fill);
  color: var(--text-2);
}

.tag.accent {
  background: var(--accent-soft);
  color: var(--accent-text);
}

.inline-form {
  display: inline;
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
