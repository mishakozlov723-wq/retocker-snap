'use strict';
// The selection stage. The real overlay and every preview in the settings draw with this same code,
// so what the user sees in the settings is exactly what PrintScreen shows.
(() => {
  const $e = (tag, cls, parent) => { const e = document.createElement(tag); if (cls) e.className = cls; if (parent) parent.appendChild(e); return e; };
  const ACTS = [
    { id: 'copy', icon: 'copy', t: 'Копировать', k: 'Ctrl+C', pri: true },
    { id: 'save', icon: 'floppy-disk', t: 'Сохранить', k: 'Ctrl+S' },
    { id: 'ocr', icon: 'text-t', t: 'Текст', k: 'T' },
    { id: 'ai', icon: 'sparkle', t: 'Текст через ИИ', k: 'Shift+T', ai: true },
    { sp: true },
    { id: 'close', icon: 'x', t: 'Отмена', k: 'Esc' }
  ];
  // the round menu after the shot
  const RADS = [
    { id: 'copy', icon: 'copy', t: 'Копировать', done: 'Скопировано' },
    { id: 'save', icon: 'floppy-disk', t: 'Сохранить', done: 'Сохранено' },
    { id: 'ocr', icon: 'text-t', t: 'Текст', done: 'Текст скопирован' },
    { id: 'ai', icon: 'sparkle', t: 'Через ИИ', done: 'Текст скопирован', ai: true },
    { id: 'close', icon: 'x', t: 'Закрыть' }
  ];
  const HS = ['tl', 't', 'tr', 'l', 'r', 'bl', 'b', 'br'];

  function make(root) {
    const el = $e('div', 'st', root);
    const shade = $e('div', 'shade', el);
    let blur = $e('img', 'blur', shade);
    const veil = $e('div', 'veil', shade);
    $e('div', 'tint', veil);
    let single = false;
    const hole = $e('div', 'hole', el);
    let sharp = $e('img', '', hole);
    const cx = $e('div', 'cx', el), cy = $e('div', 'cy', el);
    const fr = $e('div', 'fr', el);
    const lab = $e('div', 'lab', el);
    lab.innerHTML = '<span></span><i>×</i><span></span>';
    let labDigits = 0, labWidth = 0;
    const mag = $e('div', 'mag', el), g = $e('div', 'g', mag), hx = $e('div', 'hx', mag);
    const lens = $e('canvas', 'lens', g);
    lens.hidden = true;
    const bar = $e('div', 'bar', el);
    const flash = $e('div', 'flash', el);
    const hint = $e('div', 'hint', el);
    const rad = $e('div', 'rad', el);
    const cap = $e('div', 'rad', el);
    const st = { el, W: 0, H: 0, dpr: 1, url: '', r: null, adj: false, c: {}, ai: false, onAct: null, cv: null, cvx: null };
    // load every font weight the capsule uses right away, so it never measures or paints with a fallback font
    const FONTS = ['600 12px Manrope'];
    const fontsReady = () => document.fonts ? Promise.all(FONTS.map(f => document.fonts.load(f).catch(() => {}))) : Promise.resolve();
    fontsReady();

    // Sample only the live overlay. Keep timings in memory and send one line
    // at the end, never an IPC call or a log write per animation frame.
    let activeTrace;
    function trace(name, expected) {
      activeTrace?.('interrupted');
      const id = st.shotId;
      if (!id) return () => {};
      const start = performance.now(), gaps = [];
      let prev = start, raf = 0;
      const tick = () => {
        const now = performance.now();
        gaps.push(now - prev);
        prev = now;
        raf = requestAnimationFrame(tick);
      };
      raf = requestAnimationFrame(tick);
      const end = (reason = 'done') => {
        if (activeTrace !== end) return;
        activeTrace = null;
        cancelAnimationFrame(raf);
        const now = performance.now(), elapsed = now - start;
        const count = gaps.length, first = gaps[0] ?? elapsed;
        // Include a stall before the first or after the last callback.
        if (!count || now - prev > 1) gaps.push(now - prev);
        gaps.sort((a, b) => a - b);
        const ms = x => Math.round(x * 10) / 10;
        RS.log(`anim frame=${id} phase=${name} status=${expected ? reason : 'reduced'} target_ms=${ms(expected)} elapsed_ms=${ms(elapsed)} raf=${count}` +
          ` first_ms=${ms(first)} p95_ms=${ms(gaps[Math.ceil(.95 * gaps.length) - 1])} max_ms=${ms(gaps[gaps.length - 1])}` +
          ` over25=${gaps.filter(x => x > 25).length} over50=${gaps.filter(x => x > 50).length}`);
      };
      activeTrace = end;
      return end;
    }

    function layers(tag, W, H, dpr) {
      if (blur.localName !== tag) {
        const bg = $e(tag, 'blur'), fg = $e(tag, tag === 'canvas' ? 'pixels' : '');
        blur.replaceWith(bg); sharp.replaceWith(fg);
        blur = bg; sharp = fg;
      }
      single = false;
      st.W = W; st.H = H; st.dpr = dpr || 1;
      for (const i of [blur, sharp]) { i.style.width = W + 'px'; i.style.height = H + 'px'; }
      st.cv = st.cvx = null;
      st.surface = null; st.crop = null; st.url = '';
    }
    st.frame = (url, W, H, dpr) => {
      layers('img', W, H, dpr);
      st.url = url;
      blur.src = sharp.src = url;
      return blur.decode();
    };
    st.pixels = (buffer, w, h, W, H, dpr, cfg, crop) => {
      layers('canvas', W, H, dpr);
      // Borrow, do not modify or retain the read-only WebView2 ArrayBuffer.
      // putImageData is synchronous. Only the canvas pixels outlive this call.
      const data = new ImageData(new Uint8ClampedArray(buffer), w, h);
      // A plain tint can expose the original directly. Keep the second
      // desktop only for filters and effects which need two different images.
      single = cfg?.toolbar === 'capsule' && !cfg.blur && !cfg.gray &&
        CSS.supports('clip-path', 'path(evenodd, "M0 0H1V1Z")');
      blur.width = w; blur.height = h;
      if (crop) {
        st.crop = crop;
        blur.style.width = w / dpr + 'px'; blur.style.height = h / dpr + 'px';
      }
      blur.getContext('2d', { alpha: false, willReadFrequently: true }).putImageData(data, 0, 0);
      if (!single && !crop) {
        sharp.width = w; sharp.height = h;
        sharp.getContext('2d', { alpha: false }).putImageData(data, 0, 0);
      } else sharp.width = 0;
      st.surface = blur;
    };
    st.releaseFrame = () => {
      for (const layer of [blur, sharp]) {
        if (layer.localName === 'canvas') layer.width = 0;
        else layer.removeAttribute('src');
      }
      lens.hidden = true; lens.width = 0;
      st.surface = null; st.crop = null;
      g.style.backgroundImage = '';
      st.url = ''; st.cv = st.cvx = null;
    };

    // Radial and legacy effects reuse the unfiltered layer just like the capsule.
    function movingFrame(gh) {
      if (st.surface) { gh.appendChild(sharp); return sharp; }
      const i = $e('img', '', gh);
      i.src = st.url; i.style.width = st.W + 'px'; i.style.height = st.H + 'px';
      return i;
    }

    st.cfg = c => {
      st.c = c;
      const s = el.style;
      s.setProperty('--fc', c.frameColor);
      s.setProperty('--fcA', RS.hexA(c.frameColor, .45));
      s.setProperty('--fw', c.frameW + 'px');
      s.setProperty('--fr', c.frameR + 'px');
      s.setProperty('--hs', c.handleSize + 'px');
      s.setProperty('--gl', Math.max(4, c.frameGlow || 10));
      s.setProperty('--dim', RS.hexA(c.dimColor, c.dim / 100));
      s.setProperty('--ms', c.magSize + 'px');
      blur.style.filter = [c.blur > 0 ? `blur(${c.blur}px)` : '', c.gray ? 'grayscale(1)' : ''].join(' ').trim() || 'none';
      // a blur shows the screen's edge: grow the picture a bit so the edge stays outside
      const m = c.blur > 0 ? c.blur * 2 : 0;
      blur.style.transform = m ? `translate(${-m}px,${-m}px) scale(${(st.W + m * 2) / Math.max(1, st.W)},${(st.H + m * 2) / Math.max(1, st.H)})` : '';
      blur.style.transformOrigin = '0 0';
      el.classList.toggle('cdash', c.crossStyle === 'dash');
      el.classList.toggle('ccol', c.crossStyle === 'color');
      mag.classList.toggle('sq', c.magShape === 'square');
      buildFrame();
      buildBar();
      if (st.r && !st._cap) place();
    };

    function buildFrame() {
      const c = st.c, f = c.frame;
      fr.className = 'fr ' + ({ circle: 'hc', square: 'hs', bar: 'hb', none: 'hn' }[c.handles] || 'hc');
      if (c.frameShadow && f !== 'neon' && f !== 'none') fr.classList.add('shadow');
      if (f === 'neon' || (c.frameGlow > 0 && f === 'solid')) fr.classList.add('glow');
      if (f === 'ants') fr.classList.add('ants');
      if (st.adj) fr.classList.add('adj');
      let h = '';
      if (f === 'solid' || f === 'neon') h = '<div class="b"></div>';
      else if (f === 'dashed' || f === 'ants') {
        const d = f === 'ants' ? '7 7' : `${Math.max(4, c.frameW * 4)} ${Math.max(3, c.frameW * 3)}`;
        h = `<svg><rect x="0" y="0" width="100%" height="100%" rx="${c.frameR}" stroke-dasharray="${d}"/></svg>`;
      } else if (f === 'corners') h = '<div class="thin"></div><div class="c tl"></div><div class="c tr"></div><div class="c bl"></div><div class="c br"></div>';
      h += HS.map(k => `<div class="h ${k}" data-h="${k}"></div>`).join('');
      fr.innerHTML = h;
      fr.style.display = f === 'none' && c.handles === 'none' ? 'none' : '';
    }

    function buildBar() {
      const c = st.c;
      bar.className = 'bar' + (c.barStyle === 'square' ? ' sq' : c.barStyle === 'light' ? ' flat' : '') + (bar.classList.contains('on') ? ' on' : '');
      bar.innerHTML = ACTS.filter(a => !a.ai || st.ai).map(a => a.sp ? '<i class="sp"></i>'
        : `<button data-a="${a.id}" class="${a.pri ? 'pri' : ''}">${RS.ic(a.icon)}${c.barLabels && a.id !== 'close' ? `<span>${a.t}</span>` : ''}<span class="tt">${a.t}<kbd>${a.k}</kbd></span></button>`).join('');
    }
    bar.addEventListener('pointerdown', e => e.stopPropagation());
    bar.addEventListener('click', e => { const b = e.target.closest('button'); if (b && st.onAct) st.onAct(b.dataset.a); });

    function place() {
      const r = st.r; if (!r) return;
      // Cut the static selection out of the tint, never out of the image.
      // Keep the wave inside this wrapper so its transform is independent.
      if (single) {
        const { x, y, w, h } = r;
        const d = Math.min(st.c.frameR, w / 2, h / 2), l = x + w, b = y + h;
        veil.style.clipPath = `path(evenodd, "M0 0H${st.W}V${st.H}H0Z M${x+d} ${y}H${l-d}Q${l} ${y} ${l} ${y+d}V${b-d}Q${l} ${b} ${l-d} ${b}H${x+d}Q${x} ${b} ${x} ${b-d}V${y+d}Q${x} ${y} ${x+d} ${y}Z")`;
      }
      hole.style.transform = `translate(${r.x}px,${r.y}px)`;
      hole.style.width = r.w + 'px'; hole.style.height = r.h + 'px';
      sharp.style.transform = `translate(${-r.x}px,${-r.y}px)`;
      fr.style.transform = `translate(${r.x}px,${r.y}px)`;
      fr.style.width = r.w + 'px'; fr.style.height = r.h + 'px';
      fr.style.setProperty('--cl', Math.max(6, Math.min(24, Math.min(r.w, r.h) / 3)) + 'px');
      // the size
      const mode = st.c.sizeLabel;
      if (mode === 'off' || r.w < 2 || r.h < 2) lab.classList.remove('on');
      else {
        const w = String(Math.round(r.w * st.dpr)), h = String(Math.round(r.h * st.dpr));
        if (lab.firstChild.textContent !== w) lab.firstChild.textContent = w;
        if (lab.lastChild.textContent !== h) lab.lastChild.textContent = h;
        lab.classList.add('on');
        // Tabular digits: remeasure only when the number of digits changes.
        if (labDigits !== w.length + h.length) {
          labDigits = w.length + h.length;
          labWidth = lab.offsetWidth || 80;
        }
        const lw = labWidth;
        let x, y;
        if (mode === 'inside') { x = r.x + r.w - lw - 6; y = r.y + r.h - 28; if (r.w < lw + 12 || r.h < 34) { x = r.x + r.w + 6; y = r.y + r.h - 22; } }
        else { x = r.x; y = r.y - 28; if (y < 4) y = r.y + 6, x = r.x + 6; }
        lab.style.transform = `translate(${Math.max(4, Math.min(st.W - lw - 4, x))}px,${Math.max(4, Math.min(st.H - 26, y))}px)`;
      }
    }

    st.hover = r => {
      if (st.adj) return;
      const prev = st.r;
      if (r && prev && r.x === prev.x && r.y === prev.y && r.w === prev.w && r.h === prev.h && fr.classList.contains('hov')) return;
      if (!r) { veil.style.clipPath = ''; el.classList.add('nohole'); el.classList.remove('soft'); fr.style.visibility = 'hidden'; lab.classList.remove('on'); st.r = null; return; }
      el.classList.remove('nohole'); el.classList.add('soft'); fr.style.visibility = ''; fr.classList.add('hov');
      st.r = r; place();
    };
    st.select = (r, adj) => {
      st.adj = !!adj;
      el.classList.remove('nohole', 'soft'); fr.style.visibility = ''; fr.classList.remove('hov');
      fr.classList.toggle('adj', st.adj);
      st.r = r; place();
    };

    st.cursor = (x, y, show) => {
      const c = st.c;
      el.classList.toggle('crs', !!(show && c.cross));
      cx.style.transform = `translateY(${Math.round(y)}px)`;
      cy.style.transform = `translateX(${Math.round(x)}px)`;
      if (!show || !c.mag) { mag.classList.remove('on'); return; }
      const z = c.magZoom, ms = c.magSize, d = st.dpr;
      const px = Math.floor(x * d), py = Math.floor(y * d);
      if (st.surface) {
        if (lens.width !== ms) lens.width = lens.height = ms;
        lens.hidden = false;
        const ctx = lens.getContext('2d', { willReadFrequently: true });
        ctx.imageSmoothingEnabled = false;
        ctx.clearRect(0, 0, ms, ms);
        const side = ms / z;
        ctx.drawImage(st.surface, px + .5 - side / 2, py + .5 - side / 2, side, side, 0, 0, ms, ms);
      } else {
        g.style.backgroundImage = `url("${st.url}")`;
        g.style.backgroundSize = `${st.W * d * z}px ${st.H * d * z}px`;
        g.style.backgroundPosition = `${ms / 2 - (px + .5) * z}px ${ms / 2 - (py + .5) * z}px`;
      }
      g.style.setProperty('--z', z + 'px');
      g.style.setProperty('--go', ((ms / 2 - z / 2) % z) + 'px');
      if (c.hex) {
        const col = st.color(px, py);
        hx.style.display = '';
        hx.innerHTML = col ? `<b style="background:${col}"></b>${col.toUpperCase()}<span style="opacity:.45">${px}, ${py}</span>` : `${px}, ${py}`;
      } else hx.style.display = 'none';
      let mx = x + 24, my = y + 24;
      if (mx + ms > st.W - 4) mx = x - ms - 24;
      if (my + ms + 28 > st.H - 4) my = y - ms - 50;
      mag.style.transform = `translate(${mx}px,${my}px)`;
      mag.classList.add('on');
    };

    // the colour under the cursor, from a copy of the picture
    st.color = (px, py) => {
      try {
        if (st.surface) {
          const center = Math.floor(lens.width / 2);
          const p = lens.getContext('2d').getImageData(center, center, 1, 1).data;
          return '#' + [p[0], p[1], p[2]].map(v => v.toString(16).padStart(2, '0')).join('');
        }
        if (!st.cv) {
          const i = sharp; if (!i.naturalWidth) return '';
          st.cv = document.createElement('canvas'); st.cv.width = i.naturalWidth; st.cv.height = i.naturalHeight;
          st.cvx = st.cv.getContext('2d', { willReadFrequently: true });
          st.cvx.drawImage(i, 0, 0);
        }
        const p = st.cvx.getImageData(Math.max(0, Math.min(st.cv.width - 1, px)), Math.max(0, Math.min(st.cv.height - 1, py)), 1, 1).data;
        return '#' + [p[0], p[1], p[2]].map(v => v.toString(16).padStart(2, '0')).join('');
      } catch (e) { return ''; }
    };

    st.bar = show => {
      const was = bar.classList.contains('on');
      bar.classList.toggle('on', !!show);
      if (!show) { bar.style.opacity = 0; return; }
      const r = st.r; if (!r) return;
      const bw = bar.offsetWidth, bh = bar.offsetHeight;
      let x = r.x + r.w - bw, y = r.y + r.h + 10, below = true;
      if (y + bh > st.H - 6) { y = r.y - bh - 10; below = false; }
      if (y < 6) { y = r.y + r.h - bh - 10; below = true; }
      x = Math.max(6, Math.min(st.W - bw - 6, x));
      bar.style.left = x + 'px'; bar.style.top = y + 'px';
      bar.style.transformOrigin = below ? '100% 0' : '100% 100%';
      if (!was) RS.anim(bar, { opacity: [0, 1], scale: [.9, 1], y: [below ? -6 : 6, 0] }, RS.spring(300, 35));
      else bar.style.opacity = 1;
    };

    // a piece of the frozen screen flows from one box into another: one spring drives the size, the place and the corners
    function morphBox(gh, gi, A, B, ra, rb, sp, extra) {
      const L = (a, b, p) => a + (b - a) * p;
      const set = p => {
        const x = L(A.x, B.x, p), y = L(A.y, B.y, p), w = Math.max(1, L(A.w, B.w, p)), h = Math.max(1, L(A.h, B.h, p));
        const q = Math.max(0, Math.min(1, p));
        gh.style.left = x + 'px'; gh.style.top = y + 'px'; gh.style.width = w + 'px'; gh.style.height = h + 'px';
        gh.style.borderRadius = Math.max(0, L(ra, rb, q)) + 'px';
        const s = Math.max(w / A.w, h / A.h), ox = (w - A.w * s) / 2, oy = (h - A.h * s) / 2;
        gi.style.transform = `translate(${ox - A.x * s}px,${oy - A.y * s}px) scale(${s})`;
        if (extra) extra(p);
      };
      set(0);
      return RS.drive(sp, set);
    }
    // ---------------- the round menu: the frame turns into a circle, the buttons come out around it
    rad.addEventListener('pointerdown', e => e.stopPropagation());
    rad.addEventListener('click', e => { const b = e.target.closest('button'); if (b && st.onRad) st.onRad(b.dataset.a); });
    rad.addEventListener('pointerenter', () => st.onRadHover && st.onRadHover(true));
    rad.addEventListener('pointerleave', () => st.onRadHover && st.onRadHover(false));
    const CHECK = '<svg viewBox="0 0 24 24"><path d="m5.5 12.5 4.2 4.2 8.8-9.2" pathLength="1"/></svg>';
    st.radOpen = async () => {
      stopIntro();
      const c = st.c, r = st.r; if (!r) return;
      const D = Math.max(80, c.radSize || 132), RO = D / 2 + 34, M = RO + 30;
      const ccx = Math.max(M, Math.min(st.W - M, r.x + r.w / 2)), ccy = Math.max(M, Math.min(st.H - M, r.y + r.h / 2));
      fr.style.visibility = 'hidden'; lab.classList.remove('on'); st.bar(false); mag.classList.remove('on'); el.classList.remove('crs');
      el.classList.add('nohole');
      // the picture: the selection itself flows into the circle
      const gh = $e('div', 'ghost rgh', rad), gi = movingFrame(gh);
      const ms = Math.max(220, c.postMs * 1.1);
      const morph = morphBox(gh, gi, r, { x: ccx - D / 2, y: ccy - D / 2, w: D, h: D }, c.frameR, D / 2, RS.spring(ms, Math.min(c.bounce || 0, 25)));
      if (c.flash) RS.anim(flash, { opacity: [0, .8, 0] }, { duration: .26 });
      // the middle and the ring of buttons
      const mid = $e('div', 'rc' + (c.radThumb ? ' th' : ''), rad);
      Object.assign(mid.style, { left: ccx - D / 2 + 'px', top: ccy - D / 2 + 'px', width: D + 'px', height: D + 'px' });
      mid.innerHTML = `<div class="rcb"></div><div class="rci"><span class="rk">${CHECK}</span><b></b></div><div class="rsp"></div>`;
      const list = RADS.filter(a => !a.ai || st.ai);
      const n = list.length, start = -90, step = c.radSpin === 'arc' ? Math.min(42, 300 / n) : 360 / n;
      const a0 = c.radSpin === 'arc' ? start - step * (n - 1) / 2 + 180 : start;
      const btns = list.map((a, i) => {
        const ang = (a0 + step * i) * Math.PI / 180, x = ccx + Math.cos(ang) * RO, y = ccy + Math.sin(ang) * RO;
        const btn = $e('button', 'ro' + (a.id === 'close' ? ' cl' : ''), rad);
        btn.dataset.a = a.id;
        const cs = Math.cos(ang), sn = Math.sin(ang), lt = `translate:calc(-50% + ${(cs * 50).toFixed(1)}% + ${(cs * 28).toFixed(1)}px) calc(-50% + ${(sn * 50).toFixed(1)}% + ${(sn * 28).toFixed(1)}px)`;
        btn.innerHTML = RS.ic(a.icon) + (c.radLabels ? `<span class="rl" style="${lt}">${a.t}</span>` : `<span class="tt">${a.t}</span>`);
        btn.style.left = x - 20 + 'px'; btn.style.top = y - 20 + 'px';
        btn._d = { x: ccx - x, y: ccy - y };
        return btn;
      });
      st._rad = { mid, btns, gh, ccx, ccy, D };
      rad.classList.add('on');
      await morph;
      RS.anim(mid, { opacity: [0, 1], scale: [.92, 1] }, RS.spring(260, 30));
      await Promise.all(btns.map((btn, i) => new Promise(res => setTimeout(() => {
        RS.anim(btn, { x: [btn._d.x, 0], y: [btn._d.y, 0], scale: [.3, 1], opacity: [0, 1] }, RS.spring(380, c.bounce)).then(res);
      }, c.radSpin === 'all' ? 0 : i * 38))));
    };
    st.radBusy = id => {
      const R = st._rad; if (!R) return;
      R.mid.classList.add('busy'); R.mid.classList.remove('ok', 'bad');
      R.btns.forEach(b => b.classList.toggle('act', b.dataset.a === id));
    };
    st.radDone = (id, ok, text) => {
      const R = st._rad; if (!R) return;
      const a = RADS.find(x => x.id === id) || {};
      R.mid.classList.remove('busy');
      R.mid.querySelector('b').textContent = text || (ok ? a.done || 'Готово' : 'Не получилось');
      R.mid.classList.remove('ok', 'bad'); void R.mid.offsetWidth;
      R.mid.classList.add(ok ? 'ok' : 'bad');
      R.btns.forEach(b => { b.classList.remove('act'); if (ok && b.dataset.a === id) b.classList.add('dn'); });
      const ci = R.mid.querySelector('.rci'), kk = ci.querySelector('.rk'), bb = ci.querySelector('b'), pth = kk.querySelector('path');
      ci.style.opacity = 1;
      RS.anim(kk, { scale: [.4, 1], opacity: [0, 1] }, RS.spring(340, 45));
      RS.anim(bb, { opacity: [0, 1], y: [6, 0], filter: ['blur(4px)', 'blur(0px)'] }, RS.spring(300, 0));
      if (pth) RS.anim(pth, { strokeDashoffset: ok ? [1, 0] : [0, 0] }, { duration: .38, delay: .06, ease: [.4, 0, .2, 1] });
    };
    st.radClose = async () => {
      const R = st._rad; if (!R) return;
      st._rad = null;
      const c = st.c, sp = RS.spring(Math.max(180, c.postMs * .6), 0);
      await Promise.all(R.btns.map(b => RS.anim(b, { x: [0, b._d.x], y: [0, b._d.y], scale: [1, .3], opacity: [1, 0] }, { duration: .18 })));
      await Promise.all([
        RS.anim(R.mid, { scale: [1, .5], opacity: [1, 0] }, sp),
        RS.anim(R.gh, { scale: [1, .5], opacity: [1, 0] }, sp),
        RS.anim(shade, { opacity: [1, 0] }, { duration: .22 })
      ]);
      rad.classList.remove('on'); rad.innerHTML = '';
    };

    // The plate has its final size from the first frame. Only the captured image moves.
    const capActions = {
      copy: ['copy', 'Копировать', 'Скопировано'], save: ['floppy-disk', 'Сохранить', 'Сохранено'],
      edit: ['pencil-simple', 'Редактировать'], close: ['x', 'Закрыть'],
      ocr: ['text-t', 'Скопировать текст', 'Текст скопирован'], ai: ['sparkle', 'Текст через ИИ', 'Ответ ИИ скопирован']
    };
    const lineIcons = {
      copy:'<rect x="8" y="8" width="13" height="13" rx="3"/><path d="M5 16a2.5 2.5 0 0 1-2-2.5V6a3 3 0 0 1 3-3h7.5A2.5 2.5 0 0 1 16 5"/>',
      save:'<path d="M12 3v12m-5-5 5 5 5-5M4 15v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3"/>',
      edit:'<path d="m15 5 4 4M3.5 20.5l4.8-.9L20.4 7.5a2.2 2.2 0 0 0 0-3.1l-.8-.8a2.2 2.2 0 0 0-3.1 0L4.4 15.7z"/>',
      close:'<path d="m6 6 12 12M6 18 18 6"/>',
    };
    function capButton(id, label = false) {
      const [icon, title] = capActions[id];
      const svg = lineIcons[id] ? `<svg viewBox="0 0 24 24" aria-hidden="true">${lineIcons[id]}</svg>` : RS.ic(icon);
      return `<button data-a="${id}" aria-label="${title}">${svg}${label ? title : ''}</button>`;
    }
    function textMenu(show) {
      const R = st._cap;
      if (!R || R.menu.hidden === !show) return;
      R.menu.hidden = !show;
      if (st.onCapMenu) st.onCapMenu();
    }
    cap.addEventListener('pointerdown', e => e.stopPropagation());
    cap.addEventListener('contextmenu', e => {
      e.preventDefault();
      if (st._cap && st.onCap) textMenu(st._cap.menu.hidden);
    });
    cap.addEventListener('click', e => {
      const b = e.target.closest('[data-a]');
      textMenu(false);
      if (b && st.onCap) st.onCap(b.dataset.a);
    });
    cap.addEventListener('pointerenter', () => st.onCapHover && st.onCapHover(true));
    cap.addEventListener('pointerleave', () => {
      textMenu(false);
      if (st.onCapHover) st.onCapHover(false);
    });

    // Construct all four controls once, before the first capture.
    const plate = $e('div', 'cp stroke');
    plate.innerHTML = `<div class="slot ghost cpg"><canvas class="pixels"></canvas></div>
      <div class="actions">${capButton('copy')}${capButton('save')}${capButton('edit')}<i></i>${capButton('close')}</div>
      <div class="text-menu" hidden></div><div class="result" role="status"></div>`;
    if (window.ED) {
      const photo = plate.querySelector('.slot');
      photo.dataset.a = 'edit';
      $e('div', 'edp', photo).innerHTML = ED.penIcon();
    }

    // Invert the travel easing at the 6px gap before the copy button.
    function revealAt(travel) {
      if (travel <= 6) return .79;
      const cubic = (t, a, b) => 3 * (1 - t) ** 2 * t * a + 3 * (1 - t) * t * t * b + t ** 3;
      let lo = 0, hi = 1;
      for (let i = 0; i < 12; i++) {
        const mid = (lo + hi) / 2;
        if (travel * (1 - cubic(mid, .12, 1)) > 6) lo = mid; else hi = mid;
      }
      return Math.max(.79, cubic(hi, .27, .19));
    }

    st.holdCrop = r => {
      stopIntro();
      shade.classList.add('flying');
      Object.assign(shade.style, { left: r.x + 'px', top: r.y + 'px', width: r.w + 'px', height: r.h + 'px' });
      blur.style.transform = st.crop ? 'none' : `translate(${-r.x}px,${-r.y}px)`;
    };

    // Animate the existing desktop, already resident in the selection window.
    // The outer box clips, the inner transform cancels the aspect change so
    // text stays proportional. Neither layout nor clip-path changes in flight.
    function flyTo(r, T, p, duration) {
      const sx = T.w / r.w, sy = T.h / r.h;
      const scale = Math.max(sx, sy);
      const dx = T.x + T.w / 2 - r.x - r.w / 2;
      const dy = T.y + T.h / 2 - r.y - r.h / 2;
      const timing = { duration, fill: 'both', easing: 'cubic-bezier(.27,.12,.19,1)' };
      shade.classList.add('flying');
      Object.assign(shade.style, { left: r.x + 'px', top: r.y + 'px', width: r.w + 'px', height: r.h + 'px' });
      const move = shade.animate([
        { transform: 'translate3d(0,0,0) scale(1,1)' },
        { transform: `translate3d(${dx}px,${dy}px,0) scale(${sx},${sy})` }
      ], timing);
      // Sample more densely at the narrow end of the move.
      const keys = Array.from({ length: 33 }, (_, i) => {
        const u = i / 32, t = Math.min(sx, sy) < 1 ? 1 - (1 - u) ** 3 : u ** 3;
        const z = 1 - t + scale * t;
        const x = z / (1 - t + sx * t), y = z / (1 - t + sy * t);
        const ox = st.crop ? 0 : r.x, oy = st.crop ? 0 : r.y;
        return { offset: t, transform: `translate3d(${r.w / 2}px,${r.h / 2}px,0) scale(${x},${y}) translate3d(${-ox - r.w / 2}px,${-oy - r.h / 2}px,0)` };
      });
      const crop = blur.animate(keys, timing);
      // On wide captures the moving edge would uncover the copy icon
      // after its neighbours. Wait for the edge to clear the controls.
      const travel = r.x + r.w - T.x - T.w;
      const delay = revealAt(travel);
      const reveal = p.animate([{ opacity: 0 }, { opacity: 1 }], {
        delay: duration * delay, duration: duration * (1.07 - delay), fill: 'both', easing: 'ease-out'
      });
      const fade = shade.animate([{ opacity: 1 }, { opacity: 0 }], {
        delay: duration * .97, duration: duration * .1, fill: 'both', easing: 'ease-in'
      });
      return [move, crop, reveal, fade];
    }

    function retireFlight(R) {
      if (!R.flight) return;
      for (const a of R.flight) a.cancel();
      R.flight = null;
      shade.classList.remove('flying');
      Object.assign(shade.style, { opacity: '0', left: '', top: '', width: '', height: '' });
    }

    st.capOpen = async (pos, mons, r = st.r, immediate = false) => {
      if (!r || r.w <= 0 || r.h <= 0) return;
      const duration = immediate || matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : 300;
      const finish = trace('stroke-in', duration * 1.07);
      fr.style.visibility = 'hidden'; lab.classList.remove('on'); st.bar(false); mag.classList.remove('on');
      el.classList.remove('crs', 'soft'); el.classList.add('nohole');
      stopIntro();
      const p = plate;
      cap.appendChild(p);
      p.className = 'cp stroke';
      const menu = p.querySelector('.text-menu');
      menu.hidden = true;
      menu.innerHTML = capButton('ocr', true) + (st.ai ? capButton('ai', true) : '');
      p.querySelector('.result').textContent = '';
      p.querySelector('.act')?.classList.remove('act');
      const gh = p.querySelector('.slot');
      gh.classList.remove('edok');
      gh.style.visibility = '';
      gh.querySelector('.edth')?.remove();
      const canvas = gh.querySelector('.pixels');
      canvas.style.display = '';
      cap.classList.add('on');
      const Wc = p.offsetWidth, Hc = p.offsetHeight;
      const cx = r.x + r.w / 2, cy = r.y + r.h / 2;
      const m = (mons || []).find(q => cx >= q.x && cy >= q.y && cx < q.x + q.w && cy < q.y + q.h) || { x: 0, y: 0, w: st.W, h: st.H };
      let x = cx - Wc / 2, y = cy - Hc / 2;
      if (pos === 'bottom') { x = m.x + m.w / 2 - Wc / 2; y = m.y + m.h - Hc - Math.max(16, Math.min(72, m.h * .08)); }
      else if (pos === 'top') { x = m.x + m.w / 2 - Wc / 2; y = m.y + Math.max(12, Math.min(48, m.h * .05)); }
      x = Math.max(m.x + 10, Math.min(m.x + m.w - Wc - 10, x)); y = Math.max(m.y + 10, Math.min(m.y + m.h - Hc - 10, y));
      const snap = v => Math.round(v * st.dpr) / st.dpr;
      x = snap(x); y = snap(y);
      const T = { x: x + gh.offsetLeft, y: y + gh.offsetTop, w: gh.offsetWidth, h: gh.offsetHeight };
      const radius = parseFloat(getComputedStyle(gh).borderRadius);
      p.style.left = x + 'px'; p.style.top = y + 'px';
      p.classList.toggle('below', y - m.y < 100);
      // Only a thumbnail persists in the plate. The editor uses the original.
      const k = Math.max(T.w / r.w, T.h / r.h);
      const w = T.w / k, h = T.h / k;
      const px = st.crop ? st.dpr : (blur.naturalWidth || blur.width) / st.W;
      const py = st.crop ? st.dpr : (blur.naturalHeight || blur.height) / st.H;
      canvas.width = Math.ceil(T.w * st.dpr); canvas.height = Math.ceil(T.h * st.dpr);
      // Both ends of this small downsample stay CPU-backed. A GPU canvas
      // here can upload the entire desktop just to draw a 49 by 34 tile.
      const ctx = canvas.getContext('2d', { willReadFrequently: true });
      const ox = st.crop ? r.w / 2 : cx, oy = st.crop ? r.h / 2 : cy;
      ctx.drawImage(blur, (ox - w / 2) * px, (oy - h / 2) * py, w * px, h * py, 0, 0, canvas.width, canvas.height);
      const R = st._cap = { p, gh, T, radius, menu, pos };
      if (duration) {
        R.flight = flyTo(r, T, p, duration);
        await Promise.allSettled(R.flight.map(a => a.finished));
        if (st._cap !== R) return;
        retireFlight(R);
      } else shade.style.opacity = 0;
      finish();
      p.classList.add('ready');
      if (window.ED) gh.classList.add('edok');
    };

    st.capBusy = id => {
      const R = st._cap; if (!R) return;
      R.p.querySelector('.result').textContent = id === 'ocr' || id === 'ai' ? 'Распознаю текст…' : '';
      R.p.querySelector(`[data-a="${id}"]`)?.classList.add('act');
    };
    st.capDone = (id, ok, text) => {
      const R = st._cap; if (!R) return;
      R.p.querySelector('.act')?.classList.remove('act');
      const note = R.p.querySelector('.result');
      clearTimeout(R.timer);
      note.classList.toggle('bad', !ok);
      note.textContent = text || (ok ? capActions[id]?.[2] || 'Готово' : 'Не получилось');
      R.timer = setTimeout(() => { note.textContent = ''; }, ok ? 1150 : 3000);
    };
    st.capClose = async () => {
      const R = st._cap; if (!R) return;
      clearTimeout(R.timer);
      const duration = R.p.classList.contains('ready') && !matchMedia('(prefers-reduced-motion: reduce)').matches ? 170 : 0;
      const finish = trace('stroke-out', duration);
      if (duration) {
        const dy = R.pos === 'top' ? -9 : 9;
        await R.p.animate([
          { opacity: 1, transform: 'translateY(0)' }, { opacity: 0, transform: `translateY(${dy}px)` }
        ], { duration, easing: 'cubic-bezier(.22,.82,.22,1)', fill: 'forwards' }).finished.catch(() => {});
      }
      finish();
      if (st._cap === R) clearCap();
    };
    function clearCap() {
      activeTrace?.('interrupted');
      if (st._cap) {
        clearTimeout(st._cap.timer);
        retireFlight(st._cap);
        const thumb = st._cap.gh;
        thumb.querySelector('.edth')?.remove();
        thumb.querySelector('.pixels').width = 0;
      }
      st._cap = null;
      for (const a of cap.getAnimations({ subtree: true })) a.cancel();
      if (sharp.parentNode !== hole) {
        sharp.style.display = '';
        hole.appendChild(sharp);
      }
      cap.classList.remove('on'); cap.replaceChildren();
    }
    st.shadeOff = () => { stopIntro(); shade.style.opacity = 0; };

    st.hint = html => { if (html) hint.innerHTML = html; hint.classList.toggle('on', !!html); };

    const tint = el.querySelector('.tint');
    let intro = null, finishIntro = null;
    function stopIntro(reason = 'interrupted') {
      if (intro) {
        finishIntro?.(reason);
        finishIntro = null;
        intro.cancel(); intro = null;
      }
      tint.classList.remove('wave');
      el.classList.remove('entering');
      el.style.opacity = ''; tint.style.opacity = '';
      shade.style.opacity = ''; shade.style.clipPath = '';
    }
    // Build the layer and keyframes while the full-screen window is still
    // hidden. Hold frame zero until the host confirms this exact capture.
    st.introPrep = (cxp, cyp) => {
      stopIntro();
      const c = st.c, ms = Math.max(40, c.appearMs);
      if (c.appear === 'none' || matchMedia('(prefers-reduced-motion: reduce)').matches) return false;
      el.classList.add('entering');
      const target = c.blur || c.gray ? shade : tint;
      let a;
      if (c.appear === 'wave') {
        const R = Math.ceil(Math.hypot(Math.max(cxp, st.W - cxp), Math.max(cyp, st.H - cyp))) + 2;
        const timing = { duration: ms * 1.6, easing: 'cubic-bezier(.3,.7,.2,1)', fill: 'both' };
        // Keep the desktop texture stationary. Scale a small, solid circle on
        // the compositor instead of clipping the whole desktop on every frame.
        if (target === tint) {
          const wave = scale => `translate3d(${cxp - 256}px,${cyp - 256}px,0) scale(${scale})`;
          tint.classList.add('wave');
          a = tint.animate([{ transform: wave(0), opacity: 0 }, { transform: wave(R / 256), opacity: 1 }], timing);
        } else {
          const circle = r => `circle(${r}px at ${cxp}px ${cyp}px)`;
          a = shade.animate([{ clipPath: circle(0), opacity: 0 }, { clipPath: circle(R), opacity: 1 }], timing);
        }
      } else if (c.appear === 'zoom') {
        a = el.animate([{ opacity: 0, transform: 'scale(1.015)' }, { opacity: 1, transform: 'scale(1)' }],
          { duration: ms * 1.4, easing: 'cubic-bezier(.2,.8,.2,1)' });
      } else {
        a = target.animate([{ opacity: 0 }, { opacity: 1 }], { duration: ms, easing: 'cubic-bezier(.2,.8,.2,1)' });
      }
      a.pause();
      a.currentTime = 0;
      intro = a;
      return true;
    };
    st.intro = (cxp, cyp) => {
      // Settings previews call intro directly. A prepared real capture only
      // needs play(), without changing layer geometry on the first frame.
      if ((!intro || finishIntro) && !st.introPrep(cxp, cyp)) {
        if (st.c.appear !== 'none') trace(st.c.appear, 0)();
        return;
      }
      const a = intro;
      a.play();
      finishIntro = trace(st.c.appear, a.effect.getTiming().duration);
      const done = reason => { if (intro === a) stopIntro(reason); };
      return a.finished.then(() => done('done'), () => done('interrupted'));
    };

    // the snapshot leaves the screen; target: where the corner card will be
    st.outro = async (kind, target) => {
      stopIntro();
      const c = st.c, r = st.r;
      if (!r || kind === 'none') return;
      const gh = $e('div', 'ghost', el), gi = movingFrame(gh);
      gi.style.transform = `translate(${-r.x}px,${-r.y}px)`;
      Object.assign(gh.style, { left: r.x + 'px', top: r.y + 'px', width: r.w + 'px', height: r.h + 'px', borderRadius: c.frameR + 'px' });
      fr.style.visibility = 'hidden'; lab.classList.remove('on'); st.bar(false); mag.classList.remove('on'); el.classList.remove('crs');
      el.classList.add('nohole');
      const sp = RS.spring(c.postMs, c.bounce);
      const ps = [];
      if (c.flash) ps.push(RS.anim(flash, { opacity: [0, .8, 0] }, { duration: .26 }));
      ps.push(RS.anim(shade, { opacity: [1, 0] }, { duration: Math.min(.35, c.postMs / 1000) }));
      const ccx = r.x + r.w / 2, ccy = r.y + r.h / 2;
      if (kind === 'fly') {
        const t = target || { x: st.W - 150, y: st.H - 110 };
        const s = Math.min(1, 220 / Math.max(r.w, r.h * 1.4));
        gh.style.boxShadow = '0 18px 50px rgba(0,0,0,.45)';
        await RS.anim(gh, { x: [0, t.x - ccx], y: [0, t.y - ccy], scale: [1, s], borderRadius: [c.frameR + 'px', 12 / s + 'px'] }, sp);
        await RS.anim(gh, { opacity: [1, 0], scale: [s, s * .92] }, { duration: .14 });
      } else if (kind === 'shrink') {
        await RS.anim(gh, { scale: [1, 0], opacity: [1, 0] }, sp);
      } else if (kind === 'pop') {
        await RS.anim(gh, { scale: [1, 1.05] }, RS.spring(c.postMs * .4, 50));
        await RS.anim(gh, { scale: [1.05, .2], opacity: [1, 0] }, { duration: c.postMs / 1600 });
      } else if (kind === 'peel') {
        gh.style.boxShadow = '0 24px 60px rgba(0,0,0,.5)';
        await RS.anim(gh, { rotate: [0, -3], y: [0, -14], scale: [1, 1.03] }, RS.spring(c.postMs * .5, c.bounce));
        await RS.anim(gh, { rotate: [-3, 7], y: [-14, st.H - r.y + 40], opacity: [1, .9] }, { duration: c.postMs / 1000, ease: [.5, 0, .9, .4] });
      } else if (kind === 'drop') {
        await RS.anim(gh, { y: [0, 36], scale: [1, .96], opacity: [1, 0] }, sp);
      } else if (kind === 'up') {
        await RS.anim(gh, { y: [0, -(r.y + r.h + 40)], opacity: [1, .8] }, sp);
      } else {
        await RS.anim(gh, { opacity: [1, 0] }, { duration: c.postMs / 1000 });
      }
      await Promise.all(ps);
      gh.remove();
    };

    st.reset = () => {
      stopIntro();
      veil.style.clipPath = '';
      labDigits = 0;
      st.r = null; st.adj = false;
      el.classList.add('nohole'); el.classList.remove('crs');
      fr.style.visibility = 'hidden'; fr.classList.remove('adj', 'hov');
      lab.classList.remove('on'); mag.classList.remove('on'); st.bar(false); st.hint('');
      st._rad = null; rad.classList.remove('on'); rad.innerHTML = '';
      clearCap(); el.classList.remove('soft');
      shade.classList.remove('flying');
      Object.assign(shade.style, { left: '', top: '', width: '', height: '' });
      el.style.opacity = ''; tint.style.opacity = ''; shade.style.clipPath = '';
      shade.style.opacity = ''; shade.style.transform = ''; flash.style.opacity = 0;
      for (const a of el.getAnimations ? el.getAnimations({ subtree: true }) : []) { try { a.cancel(); } catch (e) {} }
      el.querySelectorAll('.ghost').forEach(x => x.remove());
    };
    st.handleAt = target => { const h = target && target.closest && target.closest('.h'); return h && st.adj ? h.dataset.h : null; };
    st.reset();
    return st;
  }

  // ---------------------------------------------------------------- a made-up desktop for the previews
  function desktop(W, H, d = 2) {
    const cv = document.createElement('canvas'); cv.width = W * d; cv.height = H * d;
    const x = cv.getContext('2d'); x.scale(d, d);
    const g = x.createLinearGradient(0, 0, W, H); g.addColorStop(0, '#1c2b4a'); g.addColorStop(.55, '#2d2250'); g.addColorStop(1, '#4a2238');
    x.fillStyle = g; x.fillRect(0, 0, W, H);
    for (const [cx, cy, r, c] of [[.2, .3, .5, 'rgba(120,170,255,.25)'], [.85, .2, .4, 'rgba(255,140,190,.2)'], [.6, .95, .5, 'rgba(255,190,120,.16)']]) {
      const rg = x.createRadialGradient(cx * W, cy * H, 0, cx * W, cy * H, r * W); rg.addColorStop(0, c); rg.addColorStop(1, 'transparent'); x.fillStyle = rg; x.fillRect(0, 0, W, H);
    }
    const rr = (X, Y, w, h, r, f) => { x.beginPath(); x.roundRect(X, Y, w, h, r); x.fillStyle = f; x.fill(); };
    const font = (s, w = 700) => `${w} ${s}px Manrope, Segoe UI, sans-serif`;
    const wins = [];
    // a browser with an article
    let a = { x: W * .05, y: H * .08, w: W * .55, h: H * .76 }; wins.push(a);
    x.shadowColor = 'rgba(0,0,0,.45)'; x.shadowBlur = 24; x.shadowOffsetY = 8; rr(a.x, a.y, a.w, a.h, 8, '#f6f5f2'); x.shadowColor = 'transparent';
    rr(a.x, a.y, a.w, 22, 8, '#e7e5e0'); x.fillStyle = '#e7e5e0'; x.fillRect(a.x, a.y + 12, a.w, 10);
    for (const [i, c] of ['#ff5f57', '#febc2e', '#28c840'].entries()) { x.beginPath(); x.arc(a.x + 12 + i * 11, a.y + 11, 3.6, 0, 7); x.fillStyle = c; x.fill(); }
    rr(a.x + 50, a.y + 5, a.w * .5, 12, 6, '#fff');
    x.fillStyle = '#9a978f'; x.font = font(7, 600); x.fillText('retocker.app/snap', a.x + 58, a.y + 13.5);
    x.fillStyle = '#1b1b1b'; x.font = font(Math.max(11, a.w * .045), 800); x.fillText('Скриншот за одно', a.x + 18, a.y + 52);
    x.fillText('движение', a.x + 18, a.y + 52 + a.w * .055);
    x.fillStyle = '#6b6860'; x.font = font(Math.max(7, a.w * .022), 600);
    const lines = ['Нажми PrintScreen, выдели область —', 'картинка уже в буфере обмена.', 'Текст со скрина — одной кнопкой.'];
    lines.forEach((l, i) => x.fillText(l, a.x + 18, a.y + 52 + a.w * .11 + i * a.w * .036));
    const iy = a.y + 52 + a.w * .11 + 3 * a.w * .036 + 4;
    const ig = x.createLinearGradient(a.x, iy, a.x + a.w, iy + 60); ig.addColorStop(0, '#ff9a8b'); ig.addColorStop(.5, '#ff6a88'); ig.addColorStop(1, '#a66cff');
    rr(a.x + 18, iy, a.w * .56, Math.max(20, a.y + a.h - iy - 16), 6, ig);
    for (let i = 0; i < 5; i++) rr(a.x + a.w * .64, iy + i * 12, a.w * .3 - (i % 2) * 18, 5, 2.5, '#dcd9d2');
    // a chat
    const b = { x: W * .57, y: H * .2, w: W * .37, h: H * .56 }; wins.unshift(b);
    x.shadowColor = 'rgba(0,0,0,.5)'; x.shadowBlur = 30; x.shadowOffsetY = 10; rr(b.x, b.y, b.w, b.h, 10, '#202124'); x.shadowColor = 'transparent';
    x.fillStyle = 'rgba(255,255,255,.85)'; x.font = font(8.5); x.fillText('Миша', b.x + 30, b.y + 17);
    x.beginPath(); x.arc(b.x + 17, b.y + 14, 7, 0, 7); x.fillStyle = '#7fb4f0'; x.fill();
    x.fillStyle = 'rgba(255,255,255,.08)'; x.fillRect(b.x, b.y + 28, b.w, 1);
    const bub = [[0, .62, 'скинь скрин ошибки'], [1, .5, 'секунду 👇'], [1, .7, 'Ctrl+V — и готово'], [0, .45, 'ого, быстро']];
    bub.forEach(([me, w, t], i) => {
      const bw = b.w * w, bx = me ? b.x + b.w - bw - 10 : b.x + 10, by = b.y + 38 + i * (b.h - 50) / 4.4;
      rr(bx, by, bw, Math.min(20, (b.h - 50) / 5.2), 9, me ? '#3b6fd8' : '#2f3034');
      x.fillStyle = '#fff'; x.font = font(Math.max(6.5, b.w * .035), 600); x.fillText(t, bx + 8, by + Math.min(20, (b.h - 50) / 5.2) / 2 + 3);
    });
    // the taskbar
    x.fillStyle = 'rgba(20,20,24,.85)'; x.fillRect(0, H - H * .075, W, H * .075);
    for (let i = 0; i < 6; i++) rr(W / 2 - 66 + i * 22, H - H * .06, 14, 14, 4, i === 0 ? '#7fb4f0' : 'rgba(255,255,255,.22)');
    return { url: cv.toDataURL('image/png'), wins, W, H, d };
  }

  // ---------------------------------------------------------------- the looping preview
  // host: an element with a size; get(): the current settings; o.outro: play the leaving animation too
  function demo(host, get, o = {}) {
    host.innerHTML = '';
    host.style.position = host.style.position || 'relative';
    const W = host.clientWidth || 600, H = host.clientHeight || 280;
    const dk = desktop(W, H);
    const st = make(host);
    // The real overlay has a desktop underneath it when the selection tint goes away.
    st.el.style.background = `url("${dk.url}") center/100% 100% no-repeat`;
    st.ai = true;
    const cur = $e('div', 'dcur', host);
    cur.innerHTML = '<svg viewBox="0 0 20 20"><path d="M10 1v6M10 13v6M1 10h6M13 10h6" stroke="#fff" stroke-width="1.6" stroke-linecap="round"/><path d="M10 1v6M10 13v6M1 10h6M13 10h6" stroke="rgba(0,0,0,.5)" stroke-width="3.2" stroke-linecap="round" style="mix-blend-mode:multiply" opacity=".4"/></svg>';
    let alive = true, run = 0;
    const sleep = ms => new Promise(r => setTimeout(r, ms));
    const ease = t => t < .5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2;
    const mv = (x, y) => { cur.style.transform = `translate(${x - 10}px,${y - 10}px)`; };
    async function tween(ms, fn) {
      const t0 = performance.now(), id = run;
      while (alive && id === run) {
        const t = Math.min(1, (performance.now() - t0) / ms);
        fn(ease(t)); if (t >= 1) return;
        await new Promise(r => requestAnimationFrame(r));
      }
    }
    async function loop(id, quick = false) {
      const ok = () => alive && id === run;
      try { await st.frame(dk.url, W, H, dk.d); }
      catch (err) { if (ok()) throw err; }
      while (ok()) {
        const c = get();
        st.reset(); st.cfg(c);
        cur.style.opacity = '';
        const A = { x: W * .12, y: H * .22 }, B = { x: W * .48, y: H * .64 };
        if (!quick) {
          st.intro(W * .3, H * .3);
          const p = { x: W * .78, y: H * .12 };
          // hover over the chat window: it lights up whole
          await tween(700, t => { const x = p.x + (W * .74 - p.x) * t, y = p.y + (H * .46 - p.y) * t; mv(x, y); st.cursor(x, y, true); if (c.snapWin && t > .3) st.hover(dk.wins[0]); });
          if (!ok()) return; await sleep(450);
          if (!ok()) return;
          st.hover(null);
          await tween(600, t => { const x = W * .74 + (A.x - W * .74) * t, y = H * .46 + (A.y - H * .46) * t; mv(x, y); st.cursor(x, y, true); });
          if (!ok()) return;
          await tween(900, t => { const x = A.x + (B.x - A.x) * t, y = A.y + (B.y - A.y) * t; mv(x, y); st.cursor(x, y, true); st.select({ x: A.x, y: A.y, w: x - A.x, h: y - A.y }, false); });
          if (!ok()) return;
        }
        quick = false;
        st.cursor(B.x, B.y, false);
        st.select({ x: A.x, y: A.y, w: B.x - A.x, h: B.y - A.y }, true);
        if (c.toolbar === 'capsule') {
          cur.style.opacity = 0;
          const a = c.capAct || 'copy', nx = a === 'save' ? 'copy' : 'save';
          await st.capOpen(c.capPos || 'place', null);
          if (!ok()) return;
          await sleep(900);
          if (!ok()) return;
          st.capBusy(nx); await sleep(300); if (!ok()) return; st.capDone(nx, true);
          await sleep(o.outro ? 1500 : 2000);
          if (!ok()) return;
          await st.capClose();
          if (!ok()) return;
          if (o.onDone) o.onDone();
          await sleep(700);
          if (!ok()) return;
          cur.style.opacity = '';
          continue;
        }
        if (c.toolbar === 'radial') {
          cur.style.opacity = 0;
          await st.radOpen();
          if (!ok()) return;
          await sleep(350);
          const first = c.radAct && c.radAct !== 'none' ? c.radAct : 'save';
          st.radBusy(first); await sleep(260); st.radDone(first, true);
          await sleep(o.outro ? 1800 : 2400);
          if (!ok()) return;
          await st.radClose();
          if (o.onDone) o.onDone();
          await sleep(700);
          cur.style.opacity = '';
          continue;
        }
        if (c.toolbar !== 'instant') st.bar(true);
        await sleep(o.outro ? 1100 : 2200);
        if (!ok()) return;
        if (o.outro) {
          cur.style.opacity = 0;
          await st.outro(c.post, { x: W - 70, y: H - 52 });
          if (o.onDone) o.onDone();
          await sleep(900);
          cur.style.opacity = '';
        }
      }
    }
    loop(++run);
    return {
      st,
      update() { st.cfg(get()); },
      restart(quick) { loop(++run, quick); },
      stop() { alive = false; host.innerHTML = ''; }
    };
  }

  window.FX = { make, desktop, demo, ACTS, RADS };
})();
