// killjoy.day's home page: draws the faces and ties the opening face's mood to the scroll position.
(() => {
  const L = (a, b, t) => a + (b - a) * t;
  const clamp = (v, lo = 0, hi = 1) => Math.min(hi, Math.max(lo, v));
  const smooth = (a, b, v) => { const t = clamp((v - a) / (b - a)); return t * t * (3 - 2 * t); };
  const n = (v) => v.toFixed(2);

  // The mark on a 32-unit grid. t = 0 is the smiley, t = 1 is the stamp, about 0.63 is a flat line.
  function face(t, disc, feat, o = {}) {
    const k = o.small ? 1.18 : 1;
    const rx = L(1.7, 1.95, t) * k, ry = L(2.9, 1.95, t) * k, ey = L(12.4, 13.2, t);
    const x0 = L(8.8, 10.8, t), y0 = L(18.6, 22.2, t), yc = L(27.6, 17.1, t);
    return `<circle cx="16" cy="16" r="14" fill="${disc}"${o.stroke ? ` stroke="${o.stroke}" stroke-width="1.1"` : ''}/>`
      + `<ellipse cx="11.2" cy="${n(ey)}" rx="${n(rx)}" ry="${n(ry)}" fill="${feat}"/><ellipse cx="20.8" cy="${n(ey)}" rx="${n(rx)}" ry="${n(ry)}" fill="${feat}"/>`
      + `<path d="M${n(x0)} ${n(y0)} Q16 ${n(yc)} ${n(32 - x0)} ${n(y0)}" fill="none" stroke="${feat}" stroke-width="${n(L(2.3, 2.6, t) * k)}" stroke-linecap="round"/>`;
  }

  document.querySelectorAll('svg.face[data-t]').forEach((s) => {
    s.setAttribute('aria-hidden', 'true');
    s.innerHTML = face(+s.dataset.t, s.dataset.disc, s.dataset.feat, { small: !!s.dataset.small });
  });

  // Day lines in the phones: one bar per hour, minutes used.
  document.querySelectorAll('.dayline').forEach((d) => {
    const v = d.dataset.day.split(',').map(Number), now = +d.dataset.now;
    d.innerHTML = Array.from({ length: 24 }, (_, h) => {
      const m = v[h] || 0;
      return `<i class="${h === now ? 'now' : m ? 'on' : ''}" style="height:${Math.max(3, (m / 30) * 100)}%"></i>`;
    }).join('');
  });

  // Ticker.
  const lines = ['Blocked until 7:00 am', '45 minutes a day', '2 passes left', 'Ask, then wait', 'Rule set on 3 December', 'Blocked', 'Weeknights after 10 pm', '19 minutes left'];
  const stamp = `<svg viewBox="0 0 32 32">${face(1, 'var(--sun)', 'var(--night)')}</svg>`;
  const set = `<div class="set">${lines.map((l) => `<span>${l}</span>${stamp}`).join('')}</div>`;
  document.getElementById('ticker').innerHTML = set + set;

  // Blotter sheet: one wash, a stamp per tab, moods running smile to frown across it.
  (() => {
    const narrow = matchMedia('(max-width: 700px)').matches;
    const cols = narrow ? 8 : 14, rows = narrow ? 4 : 3, c = 24, W = cols * c, H = rows * c;
    let discs = '', holes = '', tears = '';
    for (let y = 0; y < rows; y++) for (let x = 0; x < cols; x++) {
      const t = clamp((x + y * 0.35) / (cols - 1 + (rows - 1) * 0.35));
      const at = `<g transform="translate(${x * c + 3.2} ${y * c + 3.2}) scale(0.55)">`;
      discs += `${at}<circle cx="16" cy="16" r="14" fill="#17102b"/></g>`;
      holes += `${at}${face(t, 'none', '#000')}</g>`;
    }
    for (let x = 1; x < cols; x++) tears += `M${x * c} 0V${H}`;
    for (let y = 1; y < rows; y++) tears += `M0 ${y * c}H${W}`;
    document.getElementById('sheet').innerHTML = `<svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" aria-hidden="true">
      <defs><linearGradient id="wash" x1="0" y1="0" x2="1" y2="0.3">
        <stop offset="0" stop-color="#ffd60a"/><stop offset="0.2" stop-color="#ff7a1a"/><stop offset="0.42" stop-color="#ff3d8b"/><stop offset="0.64" stop-color="#6a2cff"/><stop offset="0.84" stop-color="#19c8ff"/><stop offset="1" stop-color="#b6f000"/></linearGradient>
        <mask id="cut"><rect width="${W}" height="${H}" fill="#fff"/>${holes}</mask></defs>
      <rect width="${W}" height="${H}" fill="url(#wash)"/><g mask="url(#cut)">${discs}</g>
      <path d="${tears}" fill="none" stroke="#17102b" stroke-width="0.9" stroke-linecap="round" stroke-dasharray="0 2"/></svg>`;
  })();

  // Hero: scroll takes the mood from 0 to 1.
  const track = document.getElementById('track'), hero = document.getElementById('hero');
  const big = document.getElementById('bigface'), nav = document.getElementById('navface');
  const SUN = '#ffd60a', NIGHT = '#17102b';
  let last = -1;
  function paint() {
    const r = track.getBoundingClientRect();
    const span = Math.max(1, r.height - innerHeight);
    const m = clamp(-r.top / span);
    if (Math.abs(m - last) < 0.002) return;
    last = m;
    hero.style.setProperty('--m', m.toFixed(3));
    hero.classList.toggle('is-sad', m > 0.7);
    const t = smooth(0.05, 0.8, m);            // the mouth
    const shade = smooth(0.3, 0.82, m) * 34;   // the dark face comes down over the bright one like a blind
    big.innerHTML = `<defs><clipPath id="blind"><rect x="-1" y="-1" width="34" height="${n(shade)}"/></clipPath></defs>`
      + face(t, SUN, NIGHT, { stroke: NIGHT })
      + `<g clip-path="url(#blind)">${face(t, NIGHT, SUN, { stroke: NIGHT })}</g>`;
    nav.innerHTML = face(t, NIGHT, SUN);
  }
  let queued = false;
  const ask = () => { if (!queued) { queued = true; requestAnimationFrame(() => { queued = false; paint(); }); } };
  addEventListener('scroll', ask, { passive: true });
  addEventListener('resize', () => { last = -1; ask(); });
  paint();
})();
