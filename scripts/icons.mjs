#!/usr/bin/env node
// The Killjoy mark, and every icon file made from it.
//
//   node scripts/icons.mjs           write every file (needs rsvg-convert for the PNGs)
//   node scripts/icons.mjs --check   fail if a text file differs from what this would write
//
// The mark is a killjoy with cord whipped round it, on a 64-unit grid. There are
// two drawings and two weights of each:
//
//   Flat   three colours on a night ground: every icon that carries its own colour
//   Line   one colour with the crossings cut out, for where the system supplies
//          the colour (a status bar, a themed icon, a mark beside text)
//
//   BIG    four wraps, at 32 pixels and above
//   SMALL  three heavier wraps, below 32 pixels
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

const NIGHT = '#0e2128';
const FOAM = '#eef2f0';
const AMBER = '#e3b556';

// mx, my, mw, mh: the killjoy. ys: where each wrap starts on the left. x0, x1,
// rise: a wrap runs from x0 to x1 and climbs by rise. w: the cord's width in
// Flat. gap: the width cleared round it. line: the stroke width in Line.
const BIG = { mx: 27, mw: 10, my: 7, mh: 50, ys: [27, 32.5, 38, 43.5], x0: 22.5, x1: 41.5, rise: 5, w: 3.4, gap: 6.4, line: 2.5 };
const SMALL = { mx: 26, mw: 12, my: 6, mh: 52, ys: [28.5, 36, 43.5], x0: 20, x1: 44, rise: 6, w: 5, gap: 9, line: 3.8 };

// How much of a tile's corner is rounded, where we round it ourselves.
const CORNER = 0.225;
// The mark's scale inside a shape the system cuts out. Android keeps the
// middle 66 of an adaptive icon's 108 units and shows 72; a maskable web
// icon keeps a circle of 80% of its width.
const SAFE = 0.78;

const n = (v) => String(+v.toFixed(3));

// --- Geometry -------------------------------------------------------------

const wraps = (g) => g.ys.map((y) => `M${n(g.x0)} ${n(y)} L${n(g.x1)} ${n(y - g.rise)}`).join(' ');

const roundRect = (x, y, w, h, r) =>
  `M${n(x + r)} ${n(y)} H${n(x + w - r)} A${n(r)} ${n(r)} 0 0 1 ${n(x + w)} ${n(y + r)} V${n(y + h - r)} ` +
  `A${n(r)} ${n(r)} 0 0 1 ${n(x + w - r)} ${n(y + h)} H${n(x + r)} A${n(r)} ${n(r)} 0 0 1 ${n(x)} ${n(y + h - r)} ` +
  `V${n(y + r)} A${n(r)} ${n(r)} 0 0 1 ${n(x + r)} ${n(y)} Z`;

const killjoyPath = (g) => roundRect(g.mx, g.my, g.mw, g.mh, 2.5);

// Line's killjoy is an outline with the band the cord crosses cut away. The
// clearings round neighbouring wraps overlap, so what is left of the outline
// is one piece above the first wrap and one below the last, each ending in a
// cut parallel to the cord. Drawn as plain filled shapes, not with a mask,
// so the same paths work in an Android vector drawable.
function lineCaps(g) {
  const sw = g.line;
  const slope = g.rise / (g.x1 - g.x0);
  const half = ((sw * 2.5) / 2) * Math.hypot(1, slope); // half the clearing, measured straight down
  const first = g.ys[0];
  const last = g.ys[g.ys.length - 1];
  const above = (x) => first - slope * (x - g.x0) - half;
  const below = (x) => last - slope * (x - g.x0) + half;
  const ol = g.mx - 1;
  const or = g.mx + g.mw + 1;
  const ot = g.my;
  const ob = g.my + g.mh;
  const R = 2.2 + sw / 2;
  const il = ol + sw;
  const ir = or - sw;
  const it = ot + sw;
  const ib = ob - sw;
  const r = Math.max(0.01, 2.2 - sw / 2);
  const top =
    `M${n(ol)} ${n(above(ol))} V${n(ot + R)} A${n(R)} ${n(R)} 0 0 1 ${n(ol + R)} ${n(ot)} H${n(or - R)} ` +
    `A${n(R)} ${n(R)} 0 0 1 ${n(or)} ${n(ot + R)} V${n(above(or))} L${n(ir)} ${n(above(ir))} V${n(it + r)} ` +
    `A${n(r)} ${n(r)} 0 0 0 ${n(ir - r)} ${n(it)} H${n(il + r)} A${n(r)} ${n(r)} 0 0 0 ${n(il)} ${n(it + r)} V${n(above(il))} Z`;
  const bottom =
    `M${n(ol)} ${n(below(ol))} V${n(ob - R)} A${n(R)} ${n(R)} 0 0 0 ${n(ol + R)} ${n(ob)} H${n(or - R)} ` +
    `A${n(R)} ${n(R)} 0 0 0 ${n(or)} ${n(ob - R)} V${n(below(or))} L${n(ir)} ${n(below(ir))} V${n(ib - r)} ` +
    `A${n(r)} ${n(r)} 0 0 1 ${n(ir - r)} ${n(ib)} H${n(il + r)} A${n(r)} ${n(r)} 0 0 1 ${n(il)} ${n(ib - r)} V${n(below(il))} Z`;
  return `${top} ${bottom}`;
}

// --- SVG ------------------------------------------------------------------

const stroke = (d, colour, width) =>
  `<path d="${d}" fill="none" stroke="${colour}" stroke-width="${n(width)}" stroke-linecap="round"/>`;

// On a ground of its own colour the clearing round each wrap is painted, which
// is simpler than cutting it and looks the same.
const flat = (g) =>
  `<path d="${killjoyPath(g)}" fill="${FOAM}"/>${stroke(wraps(g), NIGHT, g.gap)}${stroke(wraps(g), AMBER, g.w)}`;

const line = (g, colour = 'currentColor') =>
  `<path d="${lineCaps(g)}" fill="${colour}"/>${stroke(wraps(g), colour, g.line)}`;

const scaled = (inner, scale) =>
  scale === 1 ? inner : `<g transform="translate(32 32) scale(${n(scale)}) translate(-32 -32)">${inner}</g>`;

const svg = (inner, { title = true } = {}) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">${title ? '<title>Killjoy</title>' : ''}${inner}</svg>`;

// A Flat icon: the night ground, with rounded corners or filling the square,
// and the mark at a scale.
const tile = (g, { corner = CORNER, scale = 1 } = {}) =>
  `<rect width="64" height="64"${corner ? ` rx="${n(64 * corner)}"` : ''} fill="${NIGHT}"/>${scaled(flat(g), scale)}`;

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
const vFill = (d, colour) => `<path\n    android:fillColor="${colour.toUpperCase()}"\n    android:pathData="${d}" />`;
const vStroke = (d, colour, width) =>
  `<path\n    android:strokeColor="${colour.toUpperCase()}"\n    android:strokeWidth="${n(width)}"\n    android:strokeLineCap="round"\n    android:pathData="${d}" />`;

// The 64-unit drawing placed in an adaptive icon's 108 units, of which 72 show.
function adaptive(paths) {
  const k = (72 / 64) * SAFE;
  const move = 54 - 32 * k;
  return `    <group\n        android:scaleX="${n(k)}"\n        android:scaleY="${n(k)}"\n        android:translateX="${n(move)}"\n        android:translateY="${n(move)}">\n${pad(paths.join('\n'), 8)}\n    </group>`;
}

const androidForeground = vector(
  'The launcher icon: a killjoy with cord whipped round it, inside the part of an\n     adaptive icon every shape keeps. The ground is @color/night.',
  108,
  108,
  adaptive([vFill(killjoyPath(BIG), FOAM), vStroke(wraps(BIG), NIGHT, BIG.gap), vStroke(wraps(BIG), AMBER, BIG.w)]),
);
const androidMonochrome = vector(
  'The same mark in one colour, for themed icons.',
  108,
  108,
  adaptive([vFill(lineCaps(BIG), '#ffffff'), vStroke(wraps(BIG), '#ffffff', BIG.line)]),
);
const androidStatus = vector(
  'The mark for the status bar and notifications, in one colour.',
  24,
  64,
  pad([vFill(lineCaps(SMALL), '#ffffff'), vStroke(wraps(SMALL), '#ffffff', SMALL.line)].join('\n'), 4),
);

// --- The web mark, as a component -----------------------------------------

const markComponent = `// Written by scripts/icons.mjs: change the drawing there.

/** The Killjoy mark in the text's colour, for beside the name. */
export function Mark() {
  return (
    <svg class="mark" viewBox="0 0 64 64" aria-hidden="true">
      <path d="${lineCaps(SMALL)}" fill="currentColor" />
      <path d="${wraps(SMALL)}" fill="none" stroke="currentColor" stroke-width="${n(SMALL.line)}" stroke-linecap="round" />
    </svg>
  );
}
`;

// --- The sheet ------------------------------------------------------------

function sheet() {
  const shapes = { sq: `${CORNER * 100}%`, circle: '50%', squircle: '34%' };
  const flatTile = (g, size, shape = 'sq', scale = 1) =>
    `<span class="tile" style="width:${size}px;height:${size}px;border-radius:${shapes[shape]}">${svg(tile(g, { corner: 0, scale }), { title: false })}</span>`;
  const glyph = (g, size, colour) =>
    `<span class="glyph" style="width:${size}px;height:${size}px;color:${colour}">${svg(line(g), { title: false })}</span>`;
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
  .tile { display: block; flex: none; background: ${NIGHT}; overflow: hidden; }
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
<p class="intro">The Killjoy mark: a killjoy with cord whipped round it. Two drawings, each at two weights, all made by <code>scripts/icons.mjs</code>.</p>

<section class="part">
  <h2>Colour <span>Flat</span></h2>
  <p>Foam killjoy, amber cord, night ground: every icon that carries its own colour. Android cuts its own shape out of the icon, so there the mark is drawn smaller to stay inside the part every shape keeps. Below 32 pixels it goes to three heavier wraps.</p>
  <div class="row">
    ${cell(flatTile(BIG, 128), 'Store, extension page', '512 and 128 px')}
    ${cell(flatTile(BIG, 96, 'circle', SAFE), 'Android, round', 'adaptive')}
    ${cell(flatTile(BIG, 96, 'squircle', SAFE), 'Android, squircle', 'adaptive')}
    ${cell(flatTile(BIG, 72), 'Installed web app', '192 px')}
    ${cell(flatTile(BIG, 48), '48', 'extension')}
    ${cell(flatTile(BIG, 32), '32', '')}
    ${cell(flatTile(SMALL, 24), '24', '')}
    ${cell(flatTile(SMALL, 16), '16', 'tab, toolbar')}
  </div>
</section>

<section class="part">
  <h2>One colour <span>Line</span></h2>
  <p>Where the system or the page supplies the colour and only the shape is ours: Android's status bar, notifications and themed icons, and the mark beside the name. The band the cord crosses is cut out, so it works on any ground.</p>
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
  <p>Roughly as they sit: a phone's status bar, a browser tab, a browser toolbar, and beside the name in the dashboard.</p>
  <div class="label">Status bar</div>
  <div class="place" style="background:#111;color:#f2f2f2;height:30px">
    <span>9:41</span>${glyph(SMALL, 16, '#f2f2f2')}<span class="grow"></span>${dots(3)}
  </div>
  <div class="label">Browser tab</div>
  <div class="place" style="background:#ececec;color:#222;height:36px;border-radius:8px 8px 0 0">
    ${flatTile(SMALL, 16)}<span class="grow">Killjoy</span><span style="opacity:.5">×</span>
  </div>
  <div class="place" style="background:#26272b;color:#e9e9ea;height:36px;border-radius:8px 8px 0 0">
    ${flatTile(SMALL, 16)}<span class="grow">Killjoy</span><span style="opacity:.5">×</span>
  </div>
  <div class="label">Browser toolbar</div>
  <div class="place" style="background:#ececec;color:#222;height:40px">
    <span class="grow" style="opacity:.5">app.killjoy.day</span>${dots(2)}${flatTile(SMALL, 20)}${dots(1)}
  </div>
  <div class="label">Beside the name</div>
  <div class="place" style="background:#faf9f6;color:#1d1c1a;height:44px">
    <span class="name">${glyph(SMALL, 20, '#1d1c1a')}Killjoy</span>
  </div>
  <div class="place" style="background:#151514;color:#ecebe7;height:44px">
    <span class="name">${glyph(SMALL, 20, '#ecebe7')}Killjoy</span>
  </div>
</section>

<section class="part">
  <h2>Where each is used</h2>
  <ul>
    <li><b>Android:</b> Flat on the night ground as the adaptive launcher icon, Line as its themed layer and as the notification icon.</li>
    <li><b>Browser extension:</b> Flat at 16, 32, 48 and 128 pixels; Line beside the name on the blocked page.</li>
    <li><b>Web app:</b> Flat as the tab icon, the touch icon and the installed icons, with maskable copies; Line beside the name.</li>
    <li><b>Dashboard:</b> Flat as the tab icon; Line beside the name.</li>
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
text('design/icons/killjoy-line.svg', `${svg(line(BIG))}\n`);
text('design/icons/killjoy-line-small.svg', `${svg(line(SMALL))}\n`);
text('design/icons/set.html', sheet());
// A square for an account picture, which the site rounds itself.
png('design/icons/export/avatar-512.png', maskable, 512);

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

// The browser extension.
for (const size of [16, 32, 48, 128]) {
  png(`extension/src/ui/icon-${size}.png`, size < 32 ? roundedSmall : roundedBig, size);
}
text('extension/src/ui/mark.svg', `${svg(line(SMALL, '#000'), { title: false })}\n`);

if (check) {
  if (stale.length) {
    console.error(`Not what scripts/icons.mjs writes (run it, and commit the result):\n  ${stale.join('\n  ')}`);
    process.exit(1);
  }
  console.log('Icon files match scripts/icons.mjs.');
} else {
  console.log(`Wrote ${wrote} icon file${wrote === 1 ? '' : 's'}.`);
}
