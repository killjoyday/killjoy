# Killjoy icons

The mark is the Stamp: a filled disc with a sad face knocked out of it. [`set.html`](set.html) shows every form of it; open it in a browser.

| Colouring | Colours | Used for |
| --- | --- | --- |
| Acid | night `#17102b` disc, sun `#ffd60a` face and tile | the icons that carry their own colour: launcher, tab, installed app, store |
| Mono | one, taken from where it sits, with the face cut out | Android's status bar, notifications and themed icons, and the mark beside the name |
| Toolbar | night disc, paper `#f3ead3` face, no tile | the browser toolbar, where the disc has to fill a 16 pixel icon and read on a light or a dark bar |

Below 32 pixels the eyes are larger and the mouth heavier. There is no third drawing: no shading, gradient or outline at any size. The psychedelic colours and the blotter sheet belong to the site and the store art, not to the icons.

## Changing it

The drawing is in [`scripts/icons.mjs`](../../scripts/icons.mjs), which writes every file below. Change it there and run `just icons` (the PNGs need `rsvg-convert`, from librsvg), then commit what it wrote. `just icons-check`, which CI runs, fails if a written text file has been edited by hand or left behind.

| Where | Files |
| --- | --- |
| Here | `killjoy.svg`, `killjoy-small.svg`, `killjoy-mono.svg`, `killjoy-mono-small.svg`, `set.html`, `export/avatar-512.png` (a square for an account picture), and the plugin icons below |
| Android | `android/app/src/main/res/drawable/ic_launcher_foreground.xml`, `ic_launcher_monochrome.xml`, `ic_stat_killjoy.xml` |
| Web app | `web/app/public/`: `icon.svg`, `favicon.svg`, `icon-192.png`, `icon-512.png`, `icon-maskable-192.png`, `icon-maskable-512.png`, `apple-touch-icon.png` |
| Dashboard | the tab icon written into `web/index.html` |
| Site | `site/public/`: `icon.svg`, `favicon.svg` |
| Dashboard and web app | `web/src/mark.gen.tsx`, the mark beside the name |
| Accounts and connector pages | the mark's path written into `accounts/src/pages.ts` and `connector/src/pages.ts` |
| Browser extension | `extension/src/ui/`: `icon-16.png`, `icon-32.png`, `icon-48.png`, `icon-128.png`, `mark.svg` |
| AI app directories | `export/plugin-logo-512.png` and `export/plugin-composer-128.png`, full Acid squares. `scripts/plugin-package.sh` puts them in the OpenAI package as `assets/logo.png` and `assets/composer-icon.png`; the logo is also the Claude listing icon, uploaded in Anthropic's portal (see `docs/plugins.md`) |

Not made yet: an `.ico` for the Windows programs, which have no icon of their own, and a Linux desktop icon, which nothing needs while the dashboard opens in a browser.

