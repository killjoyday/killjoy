# Killjoy icons

The mark is a killjoy with cord whipped round it. [`set.html`](set.html) shows every form of it; open it in a browser.

| Drawing | Colours | Used for |
| --- | --- | --- |
| Flat | foam `#eef2f0` killjoy, amber `#e3b556` cord, night `#0e2128` ground | every icon that carries its own colour: launcher, tab, toolbar, installed app, store |
| Line | one, taken from where it sits | Android's status bar, notifications and themed icons, and the mark beside the name |

Each has four wraps at 32 pixels and above and three heavier ones below. There is no third drawing: no rope texture, shading or gradient at any size.

## Changing it

The drawing is in [`scripts/icons.mjs`](../../scripts/icons.mjs), which writes every file below. Change it there and run `just icons` (the PNGs need `rsvg-convert`, from librsvg), then commit what it wrote. `just icons-check`, which CI runs, fails if a written text file has been edited by hand or left behind.

| Where | Files |
| --- | --- |
| Here | `killjoy.svg`, `killjoy-small.svg`, `killjoy-line.svg`, `killjoy-line-small.svg`, `set.html`, `export/avatar-512.png` (a square for an account picture) |
| Android | `android/app/src/main/res/drawable/ic_launcher_foreground.xml`, `ic_launcher_monochrome.xml`, `ic_stat_killjoy.xml` |
| Web app | `web/app/public/`: `icon.svg`, `favicon.svg`, `icon-192.png`, `icon-512.png`, `icon-maskable-192.png`, `icon-maskable-512.png`, `apple-touch-icon.png` |
| Dashboard | the tab icon written into `web/index.html` |
| Site | `site/public/`: `icon.svg`, `favicon.svg` |
| Dashboard and web app | `web/src/mark.gen.tsx`, the mark beside the name |
| Browser extension | `extension/src/ui/`: `icon-16.png`, `icon-32.png`, `icon-48.png`, `icon-128.png`, `mark.svg` |

Not made yet: an `.ico` for the Windows programs, which have no icon of their own, and a Linux desktop icon, which nothing needs while the dashboard opens in a browser.

`proposals.html`, `lashing.html` and `whipping.html` are the sheets the mark was chosen from, kept for the record.
