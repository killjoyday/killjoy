// killjoy.day's home page: draws the faces, ties the opening face's mood to the scroll position, and bursts faces from clicks.
(() => {
  const L = (a, b, t) => a + (b - a) * t;
  const clamp = (v, lo = 0, hi = 1) => Math.min(hi, Math.max(lo, v));
  const smooth = (a, b, v) => { const t = clamp((v - a) / (b - a)); return t * t * (3 - 2 * t); };
  const n = (v) => v.toFixed(2);

  // The mark on a 32-unit grid: a disc of radius 14 at (16, 16), eyes at x 11.2 and 20.8, and a mouth
  // from (x0, y0) to (32 - x0, y0) bent through (16, yc). t = 0 is the smiley, t = 1 is the stamp,
  // about 0.63 is a flat line.
  function shape(t, k = 1) {
    return {
      rx: L(1.7, 1.95, t) * k, ry: L(2.9, 1.95, t) * k, ey: L(12.4, 13.2, t),
      x0: L(8.8, 10.8, t), y0: L(18.6, 22.2, t), yc: L(27.6, 17.1, t), w: L(2.3, 2.6, t) * k,
    };
  }

  function face(t, disc, feat, o = {}) {
    const { rx, ry, ey, x0, y0, yc, w } = shape(t, o.small ? 1.18 : 1);
    return `<circle cx="16" cy="16" r="14" fill="${disc}"${o.stroke ? ` stroke="${o.stroke}" stroke-width="1.1"` : ''}/>`
      + `<ellipse cx="11.2" cy="${n(ey)}" rx="${n(rx)}" ry="${n(ry)}" fill="${feat}"/><ellipse cx="20.8" cy="${n(ey)}" rx="${n(rx)}" ry="${n(ry)}" fill="${feat}"/>`
      + `<path d="M${n(x0)} ${n(y0)} Q16 ${n(yc)} ${n(32 - x0)} ${n(y0)}" fill="none" stroke="${feat}" stroke-width="${n(w)}" stroke-linecap="round"/>`;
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
  const lines = ['That’s enough for today', 'Go to bed', 'No', 'It’ll still be there tomorrow', 'Put it down', 'Last one', 'You said that an hour ago', 'No'];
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

  // Clicks: faces burst from wherever the page is clicked. Each section says how in its data-burst, and
  // the bursts lose colour, number and mood down the page, until the grey end drops one sad face that lands.
  (() => {
    const LOUD = [[SUN, NIGHT], ['#ff7a1a', NIGHT], ['#ff3d8b', NIGHT], ['#6a2cff', '#fff'], ['#19c8ff', NIGHT], ['#b6f000', NIGHT]];
    const KINDS = {
      night: { n: 14, size: [18, 32], colours: [[SUN, NIGHT], ['#ff3d8b', NIGHT], ['#19c8ff', NIGHT]], t0: 0.3, t1: 0.75, speed: [260, 620], life: [1, 1.5] },
      paper: { n: 5, size: [16, 22], colours: [[NIGHT, SUN]], t0: 0.63, t1: 1, speed: [120, 260], life: [0.9, 1.2] },
      office: { drop: true },
    };
    // The opening follows the page's own mood, which sours as it scrolls.
    const party = () => {
      const m = Math.max(0, last), t = smooth(0.05, 0.8, m);
      return { n: Math.round(L(28, 14, m)), size: [26, 50], colours: LOUD, outline: true, t0: t, t1: Math.min(1, t + 0.15 + 0.6 * m), speed: [380, 1000], life: [1.3, 2] };
    };
    const MAX = 300;
    const rand = (a, b) => a + Math.random() * (b - a);
    const still = matchMedia('(prefers-reduced-motion: reduce)');

    let cv = null, ctx = null, W = 0, H = 0, faces = [], running = false, before = 0;
    function size() {
      const dpr = devicePixelRatio || 1;
      W = innerWidth; H = innerHeight;
      cv.width = Math.round(W * dpr); cv.height = Math.round(H * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    }

    document.addEventListener('click', (e) => {
      if (still.matches || e.button !== 0) return;
      if (e.target.closest('a, button, input, select, textarea, label, summary')) return;
      const where = e.target.closest('[data-burst]');
      if (!where) return;
      if (!cv) {
        cv = document.createElement('canvas');
        cv.className = 'burst';
        cv.setAttribute('aria-hidden', 'true');
        document.body.append(cv);
        ctx = cv.getContext('2d');
        size();
        addEventListener('resize', size);
      }
      burst(where.dataset.burst === 'party' ? party() : KINDS[where.dataset.burst], e.clientX, e.clientY);
      if (!running) { running = true; before = performance.now(); requestAnimationFrame(frame); }
    });

    function burst(k, x, y) {
      if (k.drop) {
        faces.push({ x, y, vx: 0, vy: 0, a: rand(-0.15, 0.15), va: 0, size: 30, disc: '#353244', feat: '#dcdbe2',
          t0: 1, t1: 1, age: 0, life: 2.2, drop: true, squash: 0, landed: false });
        return;
      }
      for (let i = 0; i < k.n && faces.length < MAX; i++) {
        const ang = rand(0, Math.PI * 2), sp = rand(...k.speed);
        const [disc, feat] = k.colours[(Math.random() * k.colours.length) | 0];
        faces.push({ x, y, vx: Math.cos(ang) * sp, vy: Math.sin(ang) * sp - sp * 0.35, a: rand(-0.6, 0.6), va: rand(-9, 9),
          size: rand(...k.size), disc, feat, outline: k.outline, t0: k.t0, t1: k.t1, age: 0, life: rand(...k.life), squash: 0 });
      }
    }

    function step(dt) {
      for (const f of faces) {
        f.age += dt;
        f.vy += (f.drop ? 2400 : 1500) * dt;
        if (!f.drop) f.vx *= Math.pow(0.35, dt);
        f.x += f.vx * dt; f.y += f.vy * dt; f.a += f.va * dt;
        if (f.drop) {
          // It lands on the bottom of the window with a squash, sits there, and fades.
          const floor = H - f.size / 2;
          if (f.y > floor) {
            if (!f.landed) { f.landed = true; f.squash = 1; f.age = 0; f.life = 1.4; }
            f.y = floor; f.vy = 0;
          }
          f.squash = Math.max(0, f.squash - dt / 0.25);
        }
      }
      faces = faces.filter((f) => f.age < f.life && f.y - f.size < H + 40);
    }

    function draw(f) {
      const p = Math.min(1, f.age / f.life);
      const t = f.landed ? 1 : L(f.t0, f.t1, p);
      const fade = f.drop ? (f.landed ? 1 - clamp((f.age - 0.9) / 0.5) : 1) : 1 - clamp((p - 0.7) / 0.3);
      const s = f.size / 28, sx = 1 + 0.22 * f.squash, sy = 1 - 0.28 * f.squash;
      const { rx, ry, ey, x0, y0, yc, w } = shape(t);
      ctx.save();
      ctx.globalAlpha = fade;
      ctx.translate(f.x, f.y + (f.size / 2) * (1 - sy));
      ctx.rotate(f.a);
      ctx.scale(s * sx, s * sy);
      ctx.translate(-16, -16);
      ctx.beginPath(); ctx.arc(16, 16, 14, 0, Math.PI * 2);
      ctx.fillStyle = f.disc; ctx.fill();
      if (f.outline) { ctx.lineWidth = 1.6; ctx.strokeStyle = NIGHT; ctx.stroke(); }
      ctx.fillStyle = f.feat;
      ctx.beginPath(); ctx.ellipse(11.2, ey, rx, ry, 0, 0, Math.PI * 2); ctx.fill();
      ctx.beginPath(); ctx.ellipse(20.8, ey, rx, ry, 0, 0, Math.PI * 2); ctx.fill();
      ctx.beginPath(); ctx.moveTo(x0, y0); ctx.quadraticCurveTo(16, yc, 32 - x0, y0);
      ctx.strokeStyle = f.feat; ctx.lineWidth = w; ctx.lineCap = 'round'; ctx.stroke();
      ctx.restore();
    }

    // Runs only while there are faces on screen.
    function frame(now) {
      const dt = Math.min(1 / 30, (now - before) / 1000); before = now;
      step(dt);
      ctx.clearRect(0, 0, W, H);
      for (const f of faces) draw(f);
      if (faces.length) requestAnimationFrame(frame); else running = false;
    }
  })();
})();
