#!/usr/bin/env node
// The Killjoy mark, and every icon file made from it.
//
//   node scripts/icons.mjs           write every file (needs rsvg-convert for the PNGs)
//   node scripts/icons.mjs --check   fail if a text file differs from what this would write
//
// The mark is the Stamp: a filled disc with a sad face knocked out of it, on a
// 32-unit grid. There are two colourings and two weights:
//
//   Acid   the night disc with a sun-yellow face, on a sun-yellow tile: the
//          app icon, the store icon, the tab icon
//   Mono   one colour with the face cut out, for where the system or the page
//          supplies the colour (a status bar, a themed icon, beside the name)
//
//   BIG    at 32 pixels and above
//   SMALL  larger eyes and a heavier mouth, below 32 pixels
//
// Change the drawing here and run this, never in the files it writes. The
// PNGs are committed, so nothing else needs rsvg-convert. See
// design/icons/README.md for what is used where.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const check = process.argv.includes('--check');

const NIGHT = '#17102b';
const SUN = '#ffd60a';
const PAPER = '#f3ead3';

// The disc is centred on (16, 16). eye: the eyes' radius, at (ex, ey) and its
// mirror. The mouth is an arc of radius mr from (mx, my) to its mirror,
// drawn mw wide with round ends.
const DISC = 14;
const BIG = { eye: 1.95, ex: 11.2, ey: 13.2, mx: 10.8, my: 22.2, mr: 6.6, mw: 2.6 };
const SMALL = { eye: 2.3, ex: 11.2, ey: 13.2, mx: 10.6, my: 22.4, mr: 6.4, mw: 3.1 };

// How much of a tile's corner is rounded, where we round it ourselves.
const CORNER = 0.225;
// The mark's scale on a tile, and inside a shape the system cuts out. Android
// keeps the middle 66 of an adaptive icon's 108 units and shows 72; a
// maskable web icon keeps a circle of 80% of its width.
const ON_TILE = 0.74;
const ON_TILE_SMALL = 0.82;
const SAFE = 0.6;

const n = (v) => String(+v.toFixed(3));

// --- Geometry -------------------------------------------------------------

const circle = (cx, cy, r) =>
  `M${n(cx - r)} ${n(cy)} a${n(r)} ${n(r)} 0 1 0 ${n(2 * r)} 0 a${n(r)} ${n(r)} 0 1 0 ${n(-2 * r)} 0 Z`;

const eyes = (g) => `${circle(g.ex, g.ey, g.eye)} ${circle(32 - g.ex, g.ey, g.eye)}`;

// The mouth as a line to stroke.
const mouthLine = (g) => `M${n(g.mx)} ${n(g.my)} A${n(g.mr)} ${n(g.mr)} 0 0 1 ${n(32 - g.mx)} ${n(g.my)}`;

// The mouth as a shape to fill: the same arc given its width and round ends,
// so it can be cut out of the disc in one path with no stroke.
function mouthShape(g) {
  const half = 16 - g.mx;
  const cy = g.my + Math.sqrt(g.mr * g.mr - half * half); // the arc's centre is below the mouth
  const ux = -half / g.mr;
  const uy = (g.my - cy) / g.mr;
  const outer = g.mr + g.mw / 2;
  const inner = g.mr - g.mw / 2;
  const cap = g.mw / 2;
  const at = (r, side) => `${n(16 + side * ux * r)} ${n(cy + uy * r)}`;
  return (
    `M${at(outer, 1)} A${n(outer)} ${n(outer)} 0 0 1 ${at(outer, -1)} ` +
    `A${n(cap)} ${n(cap)} 0 0 1 ${at(inner, -1)} A${n(inner)} ${n(inner)} 0 0 0 ${at(inner, 1)} ` +
    `A${n(cap)} ${n(cap)} 0 0 1 ${at(outer, 1)} Z`
  );
}

// The whole mark as one path, filled with the even-odd rule: the disc with
// the eyes and mouth as holes.
const cutout = (g) => `${circle(16, 16, DISC)} ${eyes(g)} ${mouthShape(g)}`;

// --- SVG ------------------------------------------------------------------

// Two colours: a disc, and the face painted on it.
const painted = (g, disc, face) =>
  `<circle cx="16" cy="16" r="${DISC}" fill="${disc}"/><path d="${eyes(g)}" fill="${face}"/>` +
  `<path d="${mouthLine(g)}" fill="none" stroke="${face}" stroke-width="${n(g.mw)}" stroke-linecap="round"/>`;

const mono = (g, colour = 'currentColor') => `<path d="${cutout(g)}" fill="${colour}" fill-rule="evenodd"/>`;

const scaled = (inner, scale) =>
  scale === 1 ? inner : `<g transform="translate(16 16) scale(${n(scale)}) translate(-16 -16)">${inner}</g>`;

const svg = (inner, { title = true } = {}) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">${title ? '<title>Killjoy</title>' : ''}${inner}</svg>`;

// An Acid icon: the sun tile, with rounded corners or filling the square, and
// the mark at a scale.
const tile = (g, { corner = CORNER, scale = g === SMALL ? ON_TILE_SMALL : ON_TILE } = {}) =>
  `<rect width="32" height="32"${corner ? ` rx="${n(32 * corner)}"` : ''} fill="${SUN}"/>${scaled(painted(g, NIGHT, SUN), scale)}`;

// The browser toolbar: no tile, so the disc is as large as the icon allows,
// with a face light enough to read on a light or a dark toolbar.
const toolbar = (g) => painted(g, NIGHT, PAPER);

// --- Android vector drawables ---------------------------------------------

const vector = (comment, size, viewport, body) =>
  `<?xml version="1.0" encoding="utf-8"?>
<!-- ${comment}
     Written by scripts/icons.mjs: change the drawing there. -->
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="${size}dp"
    android:height="${size}dp"
    android:viewportWidth="${viewport}"
    android:viewportHeight="${viewport}">
${body}
</vector>
`;

const pad = (text, by) => text.replace(/^/gm, ' '.repeat(by));
const vFill = (d, colour, evenOdd = false) =>
  `<path\n    android:fillColor="${colour.toUpperCase()}"${evenOdd ? '\n    android:fillType="evenOdd"' : ''}\n    android:pathData="${d}" />`;
const vStroke = (d, colour, width) =>
  `<path\n    android:strokeColor="${colour.toUpperCase()}"\n    android:strokeWidth="${n(width)}"\n    android:strokeLineCap="round"\n    android:pathData="${d}" />`;

// The 32-unit drawing placed in an adaptive icon's 108 units, of which 72 show.
function adaptive(paths) {
  const k = (72 / 32) * SAFE * 1.2;
  const move = 54 - 16 * k;
  return `    <group\n        android:scaleX="${n(k)}"\n        android:scaleY="${n(k)}"\n        android:translateX="${n(move)}"\n        android:translateY="${n(move)}">\n${pad(paths.join('\n'), 8)}\n    </group>`;
}

const androidForeground = vector(
  'The launcher icon: the Stamp, inside the part of an adaptive icon every\n     shape keeps. The ground is @color/sun.',
  108,
  108,
  adaptive([vFill(circle(16, 16, DISC), NIGHT), vFill(eyes(BIG), SUN), vStroke(mouthLine(BIG), SUN, BIG.mw)]),
);
const androidMonochrome = vector(
  'The same mark in one colour with the face cut out, for themed icons.',
  108,
  108,
  adaptive([vFill(cutout(BIG), '#ffffff', true)]),
);
const androidStatus = vector(
  'The mark for the status bar and notifications, in one colour.',
  24,
  32,
  pad(vFill(cutout(SMALL), '#ffffff', true), 4),
);

// --- The web mark ---------------------------------------------------------

const markComponent = `// Written by scripts/icons.mjs: change the drawing there.

/** The Killjoy mark in the text's colour, for beside the name. */
export function Mark() {
  return (
    <svg class="mark" viewBox="0 0 32 32" aria-hidden="true">
      <path d="${cutout(SMALL)}" fill="currentColor" fill-rule="evenodd" />
    </svg>
  );
}
`;

// --- The sheet ------------------------------------------------------------

function sheet() {
  const shapes = { sq: `${CORNER * 100}%`, circle: '50%', squircle: '34%' };
  const acidTile = (g, size, shape = 'sq', scale) =>
    `<span class="tile" style="width:${size}px;height:${size}px;border-radius:${shapes[shape]}">${svg(tile(g, { corner: 0, scale }), { title: false })}</span>`;
  const glyph = (g, size, colour) =>
    `<span class="glyph" style="width:${size}px;height:${size}px;color:${colour}">${svg(mono(g), { title: false })}</span>`;
  const bar = (g, size) => `<span class="glyph" style="width:${size}px;height:${size}px">${svg(toolbar(g), { title: false })}</span>`;
  const swatch = (bg, colour, size, g, shape = 'sq') =>
    `<span class="tile" style="width:${size}px;height:${size}px;border-radius:${shapes[shape]};background:${bg};display:grid;place-items:center">${glyph(g, Math.round(size * 0.72), colour)}</span>`;
  const cell = (html, name, note) => `<span class="cell">${html}<span><b>${name}</b>${note ? `<br>${note}` : ''}</span></span>`;
  const dots = (count) => '<span class="dot"></span>'.repeat(count);

  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Killjoy icons</title>
<!-- Written by scripts/icons.mjs: change the drawing there. -->
<style>
  :root {
    color-scheme: light dark;
    --fg: var(--foreground, CanvasText);
    --soft: var(--muted-foreground, color-mix(in srgb, CanvasText 62%, Canvas));
    --rule: var(--border, color-mix(in srgb, CanvasText 16%, Canvas));
  }
  body { margin: 0; font: 14px/1.5 var(--font-sans, system-ui, sans-serif); color: var(--fg); }
  p { margin: 0; }
  .intro { color: var(--soft); max-width: 62ch; margin-bottom: 20px; }
  .part { padding: 22px 0; border-top: 1px solid var(--rule); }
  .part:first-of-type { border-top: 0; padding-top: 0; }
  .part h2 { font-size: 15px; font-weight: 600; margin: 0 0 2px; display: flex; gap: 8px; align-items: baseline; }
  .part h2 span { font-weight: 400; color: var(--soft); font-size: 12px; }
  .part > p { color: var(--soft); max-width: 62ch; margin-bottom: 16px; }
  .row { display: flex; flex-wrap: wrap; gap: 18px 20px; align-items: flex-end; }
  .cell { display: flex; flex-direction: column; align-items: center; gap: 7px; font-size: 11px; line-height: 1.35; color: var(--soft); text-align: center; }
  .cell b { color: var(--fg); font-weight: 600; }
  .tile { display: block; flex: none; background: ${SUN}; overflow: hidden; }
  .tile svg, .glyph svg { display: block; width: 100%; height: 100%; }
  .glyph { display: block; flex: none; }
  .place { display: flex; align-items: center; gap: 10px; border-radius: 8px; padding: 0 12px; font-size: 12px; width: min(100%, 420px); box-sizing: border-box; }
  .place + .place { margin-top: 10px; }
  .place .grow { flex: 1; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .place .dot { width: 14px; height: 14px; border-radius: 50%; background: currentColor; opacity: 0.28; flex: none; }
  .label { font-size: 11px; color: var(--soft); margin: 14px 0 6px; }
  .name { display: inline-flex; align-items: center; gap: 7px; font-size: 17px; font-weight: 650; letter-spacing: -0.01em; }
  ul { margin: 0; padding-left: 18px; color: var(--soft); max-width: 62ch; }
  li { margin: 2px 0; }
  li b { color: var(--fg); font-weight: 600; }
  code { font: 12px var(--font-mono, ui-monospace, monospace); color: var(--fg); }
</style>
</head>
<body>
<p class="intro">The Killjoy mark is the Stamp: a filled disc with a sad face knocked out of it. Two colourings, each at two weights, all made by <code>scripts/icons.mjs</code>.</p>

<section class="part">
  <h2>Colour <span>Acid</span></h2>
  <p>A night disc with a sun-yellow face on a sun-yellow tile: the app icon, the store icon and the tab icon. Android cuts its own shape out of the icon, so there the mark is drawn to stay inside the part every shape keeps. Below 32 pixels the eyes are larger and the mouth heavier.</p>
  <div class="row">
    ${cell(acidTile(BIG, 128), 'Store, extension page', '512 and 128 px')}
    ${cell(acidTile(BIG, 96, 'circle', SAFE * 1.2), 'Android, round', 'adaptive')}
    ${cell(acidTile(BIG, 96, 'squircle', SAFE * 1.2), 'Android, squircle', 'adaptive')}
    ${cell(acidTile(BIG, 72), 'Installed web app', '192 px')}
    ${cell(acidTile(BIG, 48), '48', 'extension')}
    ${cell(acidTile(BIG, 32), '32', '')}
    ${cell(acidTile(SMALL, 24), '24', '')}
    ${cell(acidTile(SMALL, 16), '16', 'tab')}
  </div>
</section>

<section class="part">
  <h2>One colour <span>Mono</span></h2>
  <p>Where the system or the page supplies the colour and only the shape is ours: Android's status bar, notifications and themed icons, and the mark beside the name. The face is a hole, so it works on any ground.</p>
  <div class="row">
    ${cell(swatch('#1b1b1d', '#f2f2f2', 56, BIG), 'On dark', '40 px')}
    ${cell(swatch('#ececec', '#1d1c1a', 56, BIG), 'On light', '40 px')}
    ${cell(swatch('#1b1b1d', '#f2f2f2', 34, SMALL), 'Notification', '24 px')}
    ${cell(swatch('#1b1b1d', '#f2f2f2', 24, SMALL), 'Status bar', '16 px')}
    ${cell(swatch('#d7e3ff', '#1b3a6b', 72, BIG, 'circle'), 'Themed icon', 'blue wallpaper')}
    ${cell(swatch('#22352a', '#b9d8bd', 72, BIG, 'circle'), 'Themed icon', 'green, dark')}
  </div>
</section>

<section class="part">
  <h2>In place</h2>
  <p>Roughly as they sit: a phone's status bar, a browser tab, a browser toolbar, and beside the name. The toolbar icon has no tile, so the disc is as large as the icon allows; its face is painted a light colour so it reads on a light or a dark toolbar.</p>
  <div class="label">Status bar</div>
  <div class="place" style="background:#111;color:#f2f2f2;height:30px">
    <span>9:41</span>${glyph(SMALL, 16, '#f2f2f2')}<span class="grow"></span>${dots(3)}
  </div>
  <div class="label">Browser tab</div>
  <div class="place" style="background:#ececec;color:#222;height:36px;border-radius:8px 8px 0 0">
    ${acidTile(SMALL, 16)}<span class="grow">Killjoy</span><span style="opacity:.5">×</span>
  </div>
  <div class="place" style="background:#26272b;color:#e9e9ea;height:36px;border-radius:8px 8px 0 0">
    ${acidTile(SMALL, 16)}<span class="grow">Killjoy</span><span style="opacity:.5">×</span>
  </div>
  <div class="label">Browser toolbar</div>
  <div class="place" style="background:#ececec;color:#222;height:40px">
    <span class="grow" style="opacity:.5">app.killjoy.day</span>${dots(2)}${bar(SMALL, 20)}${dots(1)}
  </div>
  <div class="place" style="background:#26272b;color:#e9e9ea;height:40px">
    <span class="grow" style="opacity:.5">app.killjoy.day</span>${dots(2)}${bar(SMALL, 20)}${dots(1)}
  </div>
  <div class="label">Beside the name</div>
  <div class="place" style="background:${PAPER};color:${NIGHT};height:44px">
    <span class="name">${glyph(SMALL, 20, NIGHT)}Killjoy</span>
  </div>
  <div class="place" style="background:${NIGHT};color:${PAPER};height:44px">
    <span class="name">${glyph(SMALL, 20, PAPER)}Killjoy</span>
  </div>
</section>

<section class="part">
  <h2>Where each is used</h2>
  <ul>
    <li><b>Android:</b> Acid as the adaptive launcher icon (the night disc on a sun ground), Mono as its themed layer and as the notification icon.</li>
    <li><b>Browser extension:</b> the toolbar icon at 16 and 32 pixels, Acid at 48 and 128 pixels for the extensions page and the store; Mono beside the name on the blocked page.</li>
    <li><b>Web app:</b> Acid as the tab icon, the touch icon and the installed icons, with maskable copies; Mono beside the name.</li>
    <li><b>Dashboard and site:</b> Acid as the tab icon; Mono beside the name.</li>
  </ul>
</section>
</body>
</html>
`;
}

// --- Writing --------------------------------------------------------------

const stale = [];
let wrote = 0;

function text(file, content) {
  const full = path.join(root, file);
  const have = fs.existsSync(full) ? fs.readFileSync(full, 'utf8') : null;
  if (have === content) return;
  if (check) return void stale.push(file);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content);
  wrote += 1;
}

function png(file, source, size) {
  const full = path.join(root, file);
  if (check) {
    if (!fs.existsSync(full)) stale.push(file);
    return;
  }
  fs.mkdirSync(path.dirname(full), { recursive: true });
  execFileSync('rsvg-convert', ['-w', String(size), '-h', String(size), '-o', full], { input: source });
  wrote += 1;
}

// One line of an existing file, replaced where the pattern matches.
function patch(file, pattern, replacement) {
  const full = path.join(root, file);
  const have = fs.readFileSync(full, 'utf8');
  if (!pattern.test(have)) throw new Error(`${file}: nothing matches ${pattern}`);
  text(file, have.replace(pattern, () => replacement));
}

const roundedBig = svg(tile(BIG));
const roundedSmall = svg(tile(SMALL));
const fullBig = svg(tile(BIG, { corner: 0 }));
const maskable = svg(tile(BIG, { corner: 0, scale: SAFE }));

// The drawings themselves.
text('design/icons/killjoy.svg', `${roundedBig}\n`);
text('design/icons/killjoy-small.svg', `${roundedSmall}\n`);
text('design/icons/killjoy-mono.svg', `${svg(mono(BIG))}\n`);
text('design/icons/killjoy-mono-small.svg', `${svg(mono(SMALL))}\n`);
text('design/icons/set.html', sheet());
// A square for an account picture, which the site rounds itself.
png('design/icons/export/avatar-512.png', fullBig, 512);

// Android.
text('android/app/src/main/res/drawable/ic_launcher_foreground.xml', androidForeground);
text('android/app/src/main/res/drawable/ic_launcher_monochrome.xml', androidMonochrome);
text('android/app/src/main/res/drawable/ic_stat_killjoy.xml', androidStatus);

// The web app.
text('web/app/public/icon.svg', `${roundedBig}\n`);
text('web/app/public/favicon.svg', `${roundedSmall}\n`);
png('web/app/public/icon-192.png', roundedBig, 192);
png('web/app/public/icon-512.png', roundedBig, 512);
png('web/app/public/icon-maskable-192.png', maskable, 192);
png('web/app/public/icon-maskable-512.png', maskable, 512);
// iOS rounds the touch icon itself and shows black behind any transparency.
png('web/app/public/apple-touch-icon.png', fullBig, 180);

// The site at killjoy.day.
text('site/public/icon.svg', `${roundedBig}\n`);
text('site/public/favicon.svg', `${roundedSmall}\n`);

// The dashboard is served by the daemon with no files of its own beside the
// build, so its tab icon is written into the page.
patch(
  'web/index.html',
  /<link rel="icon" href="data:[^"]*" \/>/,
  `<link rel="icon" href="data:image/svg+xml,${encodeURIComponent(svg(tile(SMALL), { title: false }))}" />`,
);

// The mark beside the name, in the dashboard and the web app.
text('web/src/mark.gen.tsx', markComponent);

// The accounts pages are plain strings with no build step, so the mark's path
// is written into them.
patch('accounts/src/pages.ts', /const MARK_PATH = "[^"]*";/, `const MARK_PATH = "${cutout(SMALL)}";`);
// The connector's pages carry the same mark (its formatter breaks the line after the `=`).
patch('connector/src/pages.ts', /const MARK_PATH =\n  "[^"]*";/, `const MARK_PATH =\n  "${cutout(SMALL)}";`);

// The browser extension: the toolbar icon at the two small sizes, Acid for
// the extensions page and the store.
for (const size of [16, 32]) png(`extension/src/ui/icon-${size}.png`, svg(toolbar(size < 32 ? SMALL : BIG)), size);
for (const size of [48, 128]) png(`extension/src/ui/icon-${size}.png`, roundedBig, size);
text('extension/src/ui/mark.svg', `${svg(mono(SMALL, '#000'), { title: false })}\n`);

// The plugin for AI app directories (plugins/killjoy): the listing logo and
// the small icon ChatGPT shows in its composer. Full squares, since each
// directory cuts its own shape. They live here, not in plugins/killjoy,
// because Anthropic's directory reads that folder and refuses images;
// scripts/plugin-package.sh puts them in the OpenAI package (docs/plugins.md).
png('design/icons/export/plugin-logo-512.png', fullBig, 512);
png('design/icons/export/plugin-composer-128.png', svg(tile(SMALL, { corner: 0 })), 128);

if (check) {
  if (stale.length) {
    console.error(`Not what scripts/icons.mjs writes (run it, and commit the result):\n  ${stale.join('\n  ')}`);
    process.exit(1);
  }
  console.log('Icon files match scripts/icons.mjs.');
} else {
  console.log(`Wrote ${wrote} icon file${wrote === 1 ? '' : 's'}.`);
}
