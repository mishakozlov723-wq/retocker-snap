'use strict';
// The full-screen overlay. The program sends the frozen screen, this page lets you choose a part of it.
(() => {
  const root = document.getElementById('root');
  const st = FX.make(root);
  let D = null, dpr = 1, state = 'off', busy = false;
  let a0 = null, r = null, drag = null, hov = null, mx = 0, my = 0;
  const P = v => Math.round(v * dpr);

  // a page that cannot draw the frame closes itself instead of showing an empty window over the screen
  let lastFrame = 0;
  // The host first verifies the window is entirely outside the desktop.
  // A real shot always wins, including during WebView startup.
  RS.listen('prime_editor', () => {
    if (!lastFrame && !D && state === 'off') ED.prime();
  });
  setTimeout(() => {
    if (!lastFrame && !D && state === 'off') RS.invoke('editor_prime').catch(() => {});
  }, 900);
  RS.listen('shot', e => {
    const d = e.payload;
    if (d.n <= lastFrame) return; // a delayed delivery or watchdog retry
    lastFrame = d.n;
    return start(d).catch(err => { if (D === d) { RS.log('ovl start ' + err); close(); } });
  });
  RS.listen('abort', e => {
    if (e.payload && e.payload !== D?.n) return;
    if (window.ED) ED.abort();
    state = 'off'; busy = false; D = null;
    clearTimeout(radT); clearTimeout(capT); clearFrame();
  });
  setInterval(() => {
    if (state === 'off' || state === 'native') return;
    if (state === 'editor' && D) ED.heartbeat(D.n);
    else RS.invoke('ovl_alive').catch(() => {});
  }, 1000);
  // Esc while the capsule is up and the keyboard is back in the app (caught by the keyboard hook)
  RS.listen('cap_esc', () => { if (state === 'capsule') capEnd('key Escape'); });
  RS.listen('next_shot', ({ payload: { n, kind } }) => {
    if (!D || D.n !== n) return;
    if (state === 'capsule' || (state === 'closing' && st._cap)) {
      close(kind);
    } else if (state === 'handoff' || (state === 'off' && (D.region || D.mode === 'full'))) {
      // The area is final, but its copy/save command hasn't been issued yet.
      D.nextShot ??= kind;
    }
  });
  RS.listen('test_sel', e => {
    const [x, y, w, h, act] = String(e.payload || '').split(',');
    r = { x: +x / dpr, y: +y / dpr, w: +w / dpr, h: +h / dpr };
    adjust();
    if (act) setTimeout(() => act_(act.trim()), 700);
  });

  RS.listen('test_ed', e => {
    const c = String(e.payload || '').trim();
    RS.log('test_ed ' + c);
    if (c === 'open') openEd(); else if (window.ED) ED.test(c);
  });

  const bridge = window.chrome?.webview;
  let pending = null, released = 0, frameUrl = '', loading;
  const sharedAvailable = !!(bridge?.addEventListener && bridge.releaseBuffer);
  if (sharedAvailable) {
    bridge.addEventListener('sharedbufferreceived', event => {
      const meta = event.additionalData;
      if (meta?.kind !== 'snap-rgba') return;
      const job = pending;
      let buffer;
      try {
        buffer = event.getBuffer();
        if (!job || job.d !== D || meta.n !== job.d.n) return;
        const { w, h } = job.d.region || job.d;
        if (w !== meta.w || h !== meta.h || !w || !h || buffer.byteLength !== w * h * 4) throw Error('dimensions');
        const received = performance.now();
        st.pixels(buffer, w, h, job.W, job.H, dpr, job.cfg, job.d.region);
        job.finish({ received, pack: meta.packMs, reused: meta.reused });
      } catch (e) {
        if (job && meta.n === job.d.n) job.finish(null, 'draw');
      } finally {
        if (buffer) {
          bridge.releaseBuffer(buffer);
          released = meta.n;
        }
      }
    });
    RS.listen('pixels_unavailable', e => {
      if (pending && e.payload === pending.d.n) pending.finish(null, 'unavailable');
    });
  }
  function sharedFrame(d, W, H, cfg) {
    if (!sharedAvailable) return Promise.resolve(null);
    return new Promise(resolve => {
      const job = pending = { d, W, H, cfg, finish(value, reason) {
        if (pending !== job) return;
        clearTimeout(timer);
        pending = null;
        if (reason) RS.log(`ovl frame ${d.n} fallback=${reason}`);
        resolve(value);
      } };
      const timer = setTimeout(() => job.finish(null, 'timeout'), 350);
      RS.invoke('ovl_pixels', { n: d.n, released }).catch(() => job.finish(null, 'request'));
    });
  }
  function clearFrame() {
    root.classList.remove('ready');
    pending?.finish(null);
    loading?.abort(); loading = null;
    st.reset(); st.releaseFrame();
    if (frameUrl) URL.revokeObjectURL(frameUrl);
    frameUrl = '';
  }
  async function start(d) {
    D = d; busy = false; state = 'off';
    d.started = performance.now();
    clearTimeout(radT); clearTimeout(capT);
    if (window.ED) { ED.abort(); ED.reset(); }
    const c = { ...RS.DEF, ...(d.cfg || {}) };
    st.ai = !!(c.groqKey || '').trim();
    clearFrame();
    const vp = d.editorViewport;
    if (vp) {
      // SetWindowPos is asynchronous. Let the new monitor's DPI settle before
      // converting the capture, history card and toolbar to CSS coordinates.
      const matches = () => Math.abs(innerWidth * devicePixelRatio - vp.w) <= 2 && Math.abs(innerHeight * devicePixelRatio - vp.h) <= 2;
      while (D === d && !matches() && performance.now() - d.started < 120) await wait(8);
      if (D !== d) return;
      if (!matches()) RS.log(`editor frame=${d.n} resize_pending=1`);
    }
    dpr = window.devicePixelRatio || 1;
    const W = vp ? vp.w / dpr : innerWidth, H = vp ? vp.h / dpr : innerHeight;
    const t0 = performance.now();
    const shared = await sharedFrame(d, W, H, d.mode === 'text' ? null : c);
    if (D !== d) return;
    let received = shared?.received;
    if (!shared) {
      // Older runtimes and failed mappings still have the original BMP path.
      loading = new AbortController();
      const response = await fetch('http://snap.localhost/frame?n=' + d.n, { signal: loading.signal, cache: 'no-store' });
      if (!response.ok) throw new Error('frame ' + response.status);
      const blob = await response.blob();
      if (D !== d) return;
      received = performance.now();
      if (vp && d.region) {
        // The compatibility BMP contains the entire desktop. Give the editor
        // exactly the same origin and pixels as the shared-buffer path.
        const { x, y, w, h } = d.region;
        const bmp = await createImageBitmap(blob, x, y, w, h);
        const tmp = document.createElement('canvas');
        try {
          if (D !== d) return;
          tmp.width = w; tmp.height = h;
          const ctx = tmp.getContext('2d', { willReadFrequently: true });
          ctx.drawImage(bmp, 0, 0);
          st.pixels(ctx.getImageData(0, 0, w, h).data.buffer, w, h, W, H, dpr, c, d.region);
        } finally { bmp.close(); tmp.width = 0; }
      } else {
        frameUrl = URL.createObjectURL(blob);
        await st.frame(frameUrl, W, H, dpr);
      }
      if (D !== d) return;
    }
    const dt = Math.round(performance.now() - t0);
    const read = Math.round(received - t0);
    const sent = shared && d.region || d;
    RS.log(`ovl frame ${d.n} path=${shared ? 'shared' : 'bmp'} reuse=${+!!shared?.reused} size=${sent.w}x${sent.h} region=${+!!d.region} grab_ms=${d.grabMs} native_ms=${d.prepareMs} read_ms=${read} pack_ms=${shared?.pack || 0} draw_ms=${shared ? dt - read : 0} decode_ms=${shared ? 0 : dt - read} total_ms=${dt}`);
    st.shotId = d.n;
    st.cfg(c);
    a0 = null; r = null; drag = null; hov = null; state = 'idle';
    document.body.className = '';
    if (d.mode === 'edit') return startEdit(d);
    if (d.region) {
      // The Win32 selection is still visible. Stage only the exact crop
      // before releasing it. Never replay the entrance or flash a full frame.
      const box = d.region;
      r = { x: sc(box.x - (vp?.x || 0)), y: sc(box.y - (vp?.y || 0)), w: sc(box.w), h: sc(box.h) };
      state = 'handoff'; busy = true;
      if (d.nativeEditor) {
        // The native plate is still on screen. Resume at the exact same thumbnail.
        // No second flight, copy, history entry or automatic save.
        st.shadeOff();
        await st.capOpen(c.capPos || 'place', monsCss(), r, true);
        if (D !== d || state !== 'handoff') return;
        root.classList.add('ready');
        await RS.invoke('ovl_ready', { n: d.n });
        if (D !== d || state !== 'handoff') return;
        state = 'capsule'; busy = false; capHov = false;
        return openEd();
      }
      st.holdCrop(r);
      root.classList.add('ready');
      await RS.invoke('ovl_ready', { n: d.n });
      if (D === d && state === 'handoff') return capsule();
      return;
    }
    mx = (d.cur ? d.cur[0] : W * dpr / 2) / dpr; my = (d.cur ? d.cur[1] : H * dpr / 2) / dpr;
    const full = d.mode === 'full';
    // the dim is ready before the window shows and plays once it is really on screen
    if (full) st.shadeOff(); else st.introPrep(mx, my);
    root.classList.add('ready');
    if (d.mode === 'text') st.hint(`${RS.ic('text-t')} Выдели текст — он сразу окажется в буфере <kbd>Esc</kbd>`);
    if (!full) idleMove();
    const requested = performance.now();
    await RS.invoke('ovl_ready', { n: d.n });
    if (D !== d) return;
    const shown = performance.now();
    if (!busy && !document.hasFocus()) window.focus();
    if (full) return fullShot();
    // On a fresh mapping or BMP, let the first surface upload finish before
    // moving. During a burst the compositor can start on the very next frame.
    const via = await painted(!shared?.reused);
    if (D !== d) return;
    const paintWait = Math.round(performance.now() - shown);
    if ((state === 'idle' || state === 'drag' || state === 'adjust') && !busy) st.intro(mx, my);
    RS.log(`ovl frame ${d.n} paint_wait_ms=${paintWait} ready_ack_ms=${Math.round(shown - requested)} via=${via}`);
  }
  // One bounded wait. A timeout must not leave a late callback on the next shot.
  const painted = settle => new Promise(resolve => {
    const done = () => { clearTimeout(timer); resolve(settle ? 'settled' : 'raf'); };
    let raf = requestAnimationFrame(settle ? () => { raf = requestAnimationFrame(done); } : done);
    const timer = setTimeout(() => { cancelAnimationFrame(raf); resolve('timeout'); }, 150);
  });
  // the whole screen with the capsule or the round menu: the monitor under the mouse flows into it
  function fullShot() {
    const px = mx * dpr, py = my * dpr;
    const m = (D.mons || []).find(q => inR(px, py, q));
    r = m ? clip({ x: sc(m.x), y: sc(m.y), w: sc(m.w), h: sc(m.h) }) : { x: 0, y: 0, w: innerWidth, h: innerHeight };
    adjust();
  }

  const C = () => st.c;
  const wait = ms => new Promise(res => setTimeout(res, ms));
  const sc = v => v / dpr;
  const inR = (x, y, q) => q && x >= q.x && y >= q.y && x < q.x + q.w && y < q.y + q.h;
  function under(x, y) {
    if (!D) return null;
    const px = x * dpr, py = y * dpr;
    if (C().snapWin) for (const w of D.wins || []) if (inR(px, py, w)) return { x: sc(w.x), y: sc(w.y), w: sc(w.w), h: sc(w.h) };
    for (const m of D.mons || []) if (inR(px, py, m)) return { x: sc(m.x), y: sc(m.y), w: sc(m.w), h: sc(m.h), mon: true };
    return { x: 0, y: 0, w: innerWidth, h: innerHeight, mon: true };
  }
  function clip(q) {
    const W = innerWidth, H = innerHeight;
    let x = Math.max(0, q.x), y = Math.max(0, q.y);
    return { x, y, w: Math.max(0, Math.min(W, q.x + q.w) - x), h: Math.max(0, Math.min(H, q.y + q.h) - y) };
  }
  const monsCss = () => D?.editorViewport
    ? [{ x: 0, y: 0, w: sc(D.editorViewport.w), h: sc(D.editorViewport.h) }]
    : (D?.mons || []).map(m => ({ x: sc(m.x), y: sc(m.y), w: sc(m.w), h: sc(m.h) }));
  // a window that fills its monitor is not lit up: the whole screen stays dimmed
  const big = q => monsCss().some(m => q.w * q.h >= m.w * m.h * .9 && q.x < m.x + m.w && q.x + q.w > m.x && q.y < m.y + m.h && q.y + q.h > m.y);
  function idleMove() {
    hov = under(mx, my);
    st.hover(C().snapWin && hov && !hov.mon && !big(hov) ? hov : null);
    st.cursor(mx, my, true);
  }
  function adjust() {
    state = 'adjust';
    st.hint('');
    st.cursor(0, 0, false);
    // The capsule already has the final rectangle. Avoid measuring a size
    // label and building handles only to hide them in this same frame.
    if (D?.mode !== 'text' && C().toolbar === 'capsule') return capsule();
    st.select(r, true);
    if (D && D.mode === 'text') return act_('ocr');
    if (C().toolbar === 'instant') return act_(C().instantAction || 'copy');
    if (C().toolbar === 'radial') return radial();
    st.bar(true);
  }

  // ---------------- the capsule
  let capT = 0, capHov = false;
  // while the capsule is up only the capsule takes clicks, everything else goes through to the apps below.
  // on: the capsule's box (or nothing yet: every click goes through); off: the overlay takes all clicks
  function capPass(on) {
    let q = null;
    if (on) {
      const R = st._cap; let b = null;
      for (const e of R ? [R.p, R.menu] : []) {
        if (!e) continue;
        const x = e.getBoundingClientRect();
        if (!x.width || !x.height) continue;
        b = b ? { l: Math.min(b.l, x.left), t: Math.min(b.t, x.top), r: Math.max(b.r, x.right), b: Math.max(b.b, x.bottom) }
          : { l: x.left, t: x.top, r: x.right, b: x.bottom };
      }
      const m = 10;
      q = b ? { x: (b.l - m) * dpr + (D?.editorViewport?.x || 0), y: (b.t - m) * dpr + (D?.editorViewport?.y || 0), w: (b.r - b.l + 2 * m) * dpr, h: (b.b - b.t + 2 * m) * dpr } : { x: -1000, y: -1000, w: 0, h: 0 };
    }
    return RS.invoke('ovl_pass', { r: q }).catch(() => {});
  }
  async function capsule() {
    state = 'capsule'; busy = true; capHov = false;
    st.cursor(0, 0, false);
    // the clicks and the keyboard go back to the apps right away, not after the capsule animation
    capPass(true);
    RS.invoke('ovl_focus', { on: false }).catch(() => {});
    const d = D, c = C(), a = c.capAct || 'copy';
    const job = d.capJob = a !== 'none' ? RS.invoke('shot_do', { r: rpx(), action: a, card: false }).then(() => '', e => String(e || 'Не получилось')) : Promise.resolve('');
    if (d.nextShot) return close(d.nextShot);
    await st.capOpen(c.capPos || 'place', monsCss(), r);
    if (state !== 'capsule' || D !== d) return;
    capPass(true);
    RS.log('capsule up for ' + (+C().capSec || 0) + ' s');
    const err = await job;
    if (state !== 'capsule' || D !== d) return;
    if (err) { RS.log('shot_do ' + err); st.capDone(a, false, err.slice(0, 40)); }
    busy = false;
    armCap();
  }
  function armCap() {
    clearTimeout(capT);
    const s = +C().capSec || 0;
    if (s > 0 && !busy && !capHov && state === 'capsule') capT = setTimeout(() => capEnd('timer'), s * 1000);
  }
  async function capDo(a) {
    if (busy || state !== 'capsule' || !r) return;
    busy = true; clearTimeout(capT);
    const d = D;
    st.capBusy(a);
    let ok = true, txt = '';
    // after the editor the capsule buttons work with the edited picture
    const ed = window.ED && ED.edited() && (a === 'copy' || a === 'save');
    try {
      d.capJob = ed ? ED.put(a) : RS.invoke('shot_do', { r: rpx(), action: a, card: false });
      await d.capJob;
    }
    catch (e) { ok = false; txt = String(e || '').slice(0, 40); RS.log('shot_do ' + e); }
    if (state !== 'capsule' || D !== d) return;
    st.capDone(a, ok, ok ? '' : txt || 'Не получилось');
    busy = false;
    armCap();
  }
  async function capEnd(why) {
    if (state !== 'capsule') return;
    RS.log('capsule closed: ' + (why || '?'));
    state = 'closing'; clearTimeout(capT);
    const d = D;
    try { await Promise.race([st.capClose(), wait(900)]); } finally { if (D === d && state === 'closing') close(); }
  }
  st.onCap = a => a === 'close' ? capEnd('cross') : a === 'edit' ? openEd() : capDo(a);
  st.onCapMenu = () => { if (state === 'capsule') capPass(true); };
  st.onCapHover = on => { capHov = on; if (on) clearTimeout(capT); else armCap(); };
  // ---------------- the editor: a click on the capsule thumbnail
  async function openEd() {
    const R = st._cap;
    if (state !== 'capsule' || busy || !r || !R || !window.ED) return;
    state = 'editor'; clearTimeout(capT);
    const frame = D, started = D.nativeEditor && D.started != null ? D.started : performance.now();
    D.started = null;
    // The fallback overlay can still span several monitors. Only intercept
    // clicks on the monitor that actually displays the editor.
    const mons = monsCss(), m = ED.monitor({ r, mons });
    const pass = !D.editorViewport && mons.length > 1 ? { x: P(m.x), y: P(m.y), w: P(m.w), h: P(m.h) } : null;
    RS.invoke('ovl_pass', { r: pass }).catch(() => {});
    RS.invoke('ovl_focus', { on: true }).catch(() => {});
    let res = null;
    const px = st.crop ? { ...rpx(), x: 0, y: 0 } : rpx();
    const backdrop = { x: sc(D.editorViewport?.x || 0), y: sc(D.editorViewport?.y || 0), w: sc(D.w), h: sc(D.h) };
    try {
      res = await ED.open({ url: st.url, surface: st.surface, r, px, T: R.T, mons, cfg: C(), dpr,
        thumb: R.gh, thumbRadius: R.radius, nativeFrame: D.nativeEditor ? D.n : null, frame: D.n, released, started, backdrop });
    } catch (e) { RS.log('editor ' + e); }
    if (D !== frame || state !== 'editor' || st._cap !== R) return;
    if (D?.nativeEditor) {
      const d = D;
      state = 'native'; busy = true;
      try {
        const result = await RS.invoke('stroke_after_edit', {
          n: d.n, r: rpx(), changed: !!res?.changed, copied: !!res?.copied
        });
        if (D !== d || state !== 'native') return;
        if (result === 'edit') {
          state = 'capsule'; busy = false;
          return openEd();
        }
        state = 'off'; D = null; ED.reset(); clearFrame();
        return;
      } catch (e) {
        if (D !== d) return;
        RS.log('native resume ' + e);
        d.nativeEditor = false; busy = false;
      }
    }
    state = 'capsule';
    capPass(true);
    RS.invoke('ovl_focus', { on: false }).catch(() => {});
    capHov = !!((R.p && R.p.matches(':hover')) || R.gh.matches(':hover'));
    if (res && res.changed && st._cap === R) {
      st.capDone(res.copied ? 'copy' : 'save', true, res.copied ? 'Правки скопированы' : 'Правки сохранены');
    }
    armCap();
  }

  // the editor opened from the history: the shot flows out of its card in the settings window
  async function startEdit(d) {
    state = 'editor'; busy = false;
    st.shadeOff();
    root.classList.add('ready');
    const ms = monsCss(), m = ms[0] || { x: 0, y: 0, w: innerWidth, h: innerHeight };
    const T = d.from ? { x: sc(d.from[0] - (d.editorViewport?.x || 0)), y: sc(d.from[1] - (d.editorViewport?.y || 0)), w: Math.max(8, d.from[2] / dpr), h: Math.max(8, d.from[3] / dpr) }
      : { x: m.x + m.w / 2 - 60, y: m.y + m.h / 2 - 40, w: 120, h: 80 };
    const src = 'http://snap.localhost/hist/' + d.hist + '.png';
    try { await RS.invoke('ovl_ready', { n: d.n }); } catch (e) {}
    if (D !== d || state !== 'editor') return;
    window.focus();
    let res = null;
    try { res = await ED.open({ url: st.url, surface: st.surface, src, r: T, px: { x: 0, y: 0, w: d.hw, h: d.hh }, T, mons: ms, cfg: C(), dpr, thumb: null, frame: d.n, released, started: d.started }); }
    catch (e) { RS.log('history editor ' + e); }
    if (D !== d || state !== 'editor') return;
    RS.log('history editor closed ' + (res && res.changed ? 'changed' : 'same'));
    close();
  }

  // ---------------- the round menu
  let radT = 0, radHov = false;
  const rpx = () => D?.editorViewport && D.region ? D.region
    : { x: P(r.x), y: P(r.y), w: Math.max(1, P(r.x + r.w) - P(r.x)), h: Math.max(1, P(r.y + r.h) - P(r.y)) };
  async function radial() {
    const d = D;
    state = 'radial'; busy = true; radHov = false;
    st.cursor(0, 0, false);
    await st.radOpen();
    if (D !== d || state !== 'radial') return;
    busy = false;
    const a = C().radAct;
    if (a && a !== 'none') await radDo(a); else armRad();
  }
  function armRad() {
    clearTimeout(radT);
    const s = +C().radSec || 0;
    if (s > 0 && !radHov && state === 'radial') radT = setTimeout(radEnd, s * 1000);
  }
  async function radDo(a) {
    if (busy || state !== 'radial' || !r) return;
    const d = D;
    busy = true; clearTimeout(radT);
    st.radBusy(a);
    let ok = true, txt = '';
    try { await RS.invoke('shot_do', { r: rpx(), action: a, card: false }); }
    catch (e) { ok = false; txt = String(e || '').slice(0, 40); RS.log('shot_do ' + e); }
    if (D !== d || state !== 'radial') return;
    st.radDone(a, ok, ok ? '' : txt || 'Не получилось');
    busy = false;
    armRad();
  }
  async function radEnd() {
    if (state !== 'radial') return;
    state = 'closing'; clearTimeout(radT);
    const d = D;
    try { await Promise.race([st.radClose(), wait(900)]); } finally { if (D === d && state === 'closing') close(); }
  }
  st.onRad = a => a === 'close' ? radEnd() : radDo(a);
  st.onRadHover = on => { radHov = on; if (on) clearTimeout(radT); else armRad(); };

  root.addEventListener('pointerdown', e => {
    if (state === 'off' || state === 'editor' || busy) return;
    if (e.button === 2 && state !== 'radial' && state !== 'capsule') { e.preventDefault(); return state === 'adjust' ? backToIdle() : close(); }
    if (state === 'radial') { e.preventDefault(); return radEnd(); }
    // a click beside the capsule goes to the app below; the capsule leaves on its timer or by its cross
    if (state === 'capsule') return;
    if (e.button !== 0) return;
    root.setPointerCapture(e.pointerId);
    const x = e.clientX, y = e.clientY;
    const h = st.handleAt(e.target);
    if (state === 'adjust' && h) { drag = { k: h, r0: { ...r }, x, y }; return; }
    if (state === 'adjust' && inR(x, y, r)) { drag = { k: 'move', r0: { ...r }, x, y }; document.body.classList.add('mv'); return; }
    state = 'drag'; st.bar(false); a0 = { x, y }; drag = { k: 'new', moved: false };
  });
  root.addEventListener('pointermove', e => {
    mx = e.clientX; my = e.clientY;
    if (state === 'off' || busy) return;
    if (state === 'idle') return idleMove();
    if (state === 'drag' && drag) {
      if (Math.abs(mx - a0.x) + Math.abs(my - a0.y) > 3) drag.moved = true;
      if (!drag.moved) return;
      const x = Math.min(a0.x, mx), y = Math.min(a0.y, my);
      r = clip({ x, y, w: Math.abs(mx - a0.x), h: Math.abs(my - a0.y) });
      st.select(r, false);
      st.cursor(mx, my, true);
      return;
    }
    if (state === 'adjust' && drag) {
      const dx = mx - drag.x, dy = my - drag.y, o = drag.r0, k = drag.k;
      if (k === 'move') r = { x: Math.max(0, Math.min(innerWidth - o.w, o.x + dx)), y: Math.max(0, Math.min(innerHeight - o.h, o.y + dy)), w: o.w, h: o.h };
      else {
        let x1 = o.x, y1 = o.y, x2 = o.x + o.w, y2 = o.y + o.h;
        if (k.includes('l')) x1 += dx; if (k.includes('r')) x2 += dx;
        if (k.includes('t')) y1 += dy; if (k.includes('b')) y2 += dy;
        r = clip({ x: Math.min(x1, x2), y: Math.min(y1, y2), w: Math.abs(x2 - x1), h: Math.abs(y2 - y1) });
        st.cursor(mx, my, true);
      }
      st.select(r, true); st.bar(true);
    }
  });
  root.addEventListener('pointerup', () => {
    if (state === 'off' || busy) return;
    document.body.classList.remove('mv');
    if (state === 'drag' && drag) {
      const moved = drag.moved; drag = null;
      if (!moved || !r || r.w < 3 || r.h < 3) { r = clip(hov || under(mx, my)); }
      return adjust();
    }
    if (state === 'adjust' && drag) { drag = null; st.cursor(0, 0, false); }
  });
  root.addEventListener('dblclick', () => { if (state === 'adjust' && !busy) act_(C().instantAction || 'copy'); });
  addEventListener('contextmenu', e => e.preventDefault());

  addEventListener('keydown', e => {
    if (state === 'off' || state === 'native' || state === 'editor') return;
    const k = e.key;
    // a hung close must never leave the dark screen behind
    if (state === 'closing') { if (k === 'Escape') close(); return; }
    if (busy && k !== 'Escape') return;
    if (state === 'capsule') {
      if (k === 'Escape' || k === 'Enter') { e.preventDefault(); return capEnd('key ' + k); }
      if (e.ctrlKey && (k === 'c' || k === 'с')) { e.preventDefault(); return capDo('copy'); }
      if (e.ctrlKey && (k === 's' || k === 'ы')) { e.preventDefault(); return capDo('save'); }
      if (k === 't' || k === 'T' || k === 'е' || k === 'Е') { e.preventDefault(); return capDo(e.shiftKey && st.ai ? 'ai' : 'ocr'); }
      return;
    }
    if (state === 'radial') {
      if (k === 'Escape' || k === 'Enter') { e.preventDefault(); return radEnd(); }
      if (e.ctrlKey && (k === 'c' || k === 'с')) { e.preventDefault(); return radDo('copy'); }
      if (e.ctrlKey && (k === 's' || k === 'ы')) { e.preventDefault(); return radDo('save'); }
      if (k === 't' || k === 'T' || k === 'е' || k === 'Е') { e.preventDefault(); return radDo(e.shiftKey && st.ai ? 'ai' : 'ocr'); }
      return;
    }
    if (k === 'Escape') { e.preventDefault(); return state === 'adjust' && e.shiftKey ? backToIdle() : close(); }
    if (state === 'idle' && (k === ' ' || k === 'Enter')) { r = clip(hov || under(mx, my)); return adjust(); }
    if (state === 'idle' && k.toLowerCase() === 'a' && e.ctrlKey) { e.preventDefault(); r = { x: 0, y: 0, w: innerWidth, h: innerHeight }; return adjust(); }
    if (state === 'idle' && (k === 'l' || k === 'д') && D && D.last) { r = clip({ x: sc(D.last.x), y: sc(D.last.y), w: sc(D.last.w), h: sc(D.last.h) }); return adjust(); }
    if (state !== 'adjust') return;
    if (k === 'Enter' || (e.ctrlKey && (k === 'c' || k === 'с'))) { e.preventDefault(); return act_('copy'); }
    if (e.ctrlKey && (k === 's' || k === 'ы')) { e.preventDefault(); return act_('save'); }
    if (k === 't' || k === 'T' || k === 'е' || k === 'Е') { e.preventDefault(); return act_(e.shiftKey && st.ai ? 'ai' : 'ocr'); }
    if (k.startsWith('Arrow')) {
      e.preventDefault();
      const s = (e.shiftKey ? 10 : 1) / dpr, q = { ...r };
      const ddx = k === 'ArrowLeft' ? -s : k === 'ArrowRight' ? s : 0, ddy = k === 'ArrowUp' ? -s : k === 'ArrowDown' ? s : 0;
      if (e.altKey) { q.w = Math.max(1, q.w + ddx); q.h = Math.max(1, q.h + ddy); } else { q.x += ddx; q.y += ddy; }
      r = clip(q); st.select(r, true); st.bar(true);
    }
  });

  st.onAct = a => a === 'close' ? close() : act_(a);

  function backToIdle() { state = 'idle'; r = null; st.select({ x: 0, y: 0, w: 0, h: 0 }, false); st.bar(false); idleMove(); }

  async function act_(action) {
    if (state === 'radial') return radDo(action);
    if (state === 'capsule') return capDo(action);
    if (busy || !r || r.w < 1 || r.h < 1) return;
    busy = true; document.body.classList.add('busy');
    const c = C(), d = D;
    const R = { x: P(r.x), y: P(r.y), w: Math.max(1, P(r.x + r.w) - P(r.x)), h: Math.max(1, P(r.y + r.h) - P(r.y)) };
    const job = RS.invoke('shot_do', { r: R, action }).catch(e => RS.log('shot_do ' + e));
    // where the corner card appears (the main monitor)
    let tgt = null;
    const pm = (D.mons || []).find(m => m.p) || (D.mons || [])[0];
    if (pm) {
      const pos = c.cardPos || 'br', L = sc(pm.x), T = sc(pm.y), Wm = sc(pm.w), Hm = sc(pm.h);
      tgt = { x: pos.includes('l') ? L + 200 : L + Wm - 200, y: pos.includes('t') ? T + 160 : T + Hm - 200 };
    }
    await st.outro(c.cardOn ? c.post : (c.post === 'fly' ? 'shrink' : c.post), tgt);
    await job;
    if (D === d) close();
  }

  async function close(next = null) {
    const d = D;
    if (!d) return;
    if (window.ED) ED.abort();
    state = 'off'; busy = false; clearTimeout(radT); clearTimeout(capT);
    D = null;
    root.classList.remove('ready');
    clearFrame();
    // Cancel animations immediately, but don't recycle the bitmap underneath
    // the previous copy/save. No exit transition or auto-hide delay on repeat.
    if (next && d.capJob) {
      // An explicit save or text action can be slower than the watchdog.
      // Let clicks through while the action finishes and keep the page alive.
      capPass(true);
      const alive = setInterval(() => RS.invoke('ovl_alive').catch(() => {}), 1000);
      try { await d.capJob; } catch (e) { RS.log('capsule action ' + e); }
      finally { clearInterval(alive); }
    }
    await RS.invoke('ovl_hide', { n: d.n, next }).catch(e => RS.log('ovl_hide ' + e));
  }
})();
