// Retocker Snap: screenshots for Windows. Press PrintScreen, pick an area — copy, save or take the text.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cap;
mod cfg;
mod clip;
mod desktop;
mod hist;
mod hook;
mod logx;
mod native;
mod ocr;
mod pixels;
mod setup;
mod sys;
mod upd;
mod win;

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE};

/// the same for every window: they share one WebView2 browser, which needs identical arguments
const ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion \
--autoplay-policy=no-user-gesture-required --disable-background-timer-throttling --disable-renderer-backgrounding";

static OVL: AtomicIsize = AtomicIsize::new(0);
static CARD: AtomicIsize = AtomicIsize::new(0);
static MAIN: AtomicIsize = AtomicIsize::new(0);
/// One owner from capture through dismissal, including a capsule-to-capture handoff.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// the overlay is on screen empty, only to warm up (see `ovl_warm`)
static WARM: AtomicBool = AtomicBool::new(false);
static SEQ: AtomicU64 = AtomicU64::new(0);
// Only this specific, unacknowledged frame may be retried. ACTIVE is already true
// while the next screenshot is being captured, before SEQ has advanced.
static PENDING: AtomicU64 = AtomicU64::new(0);
static SHOT_START: Mutex<Option<(u64, std::time::Instant, cap::Capture)>> = Mutex::new(None);
/// the last area, in screen pixels («повторить прошлую область»)
static LAST: Mutex<Option<cap::R>> = Mutex::new(None);
/// the preview of the last snapshot, for the corner card
static THUMB: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static UPDATED: OnceLock<String> = OnceLock::new();

fn h(a: &AtomicIsize) -> HWND {
  win::hwnd_of(a.load(Ordering::SeqCst))
}

fn show_main(app: &AppHandle, page: Option<&str>) {
  if let Some(w) = app.get_webview_window("main") {
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
    if let Ok(hw) = w.hwnd() {
      win::force_front(hw);
    }
    if let Some(p) = page {
      let _ = app.emit_to("main", "page", p);
    }
  }
}

fn apply_hotkeys() {
  let ids = hook::set_hotkeys(&cfg::hotkeys());
  logx::log(&format!("hotkeys: {}", ids.join(", ")));
}

// ---------------------------------------------------------------- the snapshot flow

fn delay() {
  let s = cfg::num("delay", 0.0).clamp(0.0, 10.0);
  if s > 0.0 {
    std::thread::sleep(Duration::from_millis((s * 1000.0) as u64));
  }
}

fn request_capture(app: &AppHandle, kind: &str) {
  if ACTIVE.swap(true, Ordering::SeqCst) {
    let n = SEQ.load(Ordering::SeqCst);
    if native::stroke::request(n, kind) { return; }
    let _ = app.emit_to("ovl", "next_shot", json!({ "n": n, "kind": kind }));
    return;
  }
  // Keep the dispatcher free while the native selection runs its message
  // loop. A press during a drag must not be replayed after mouse-up.
  let (app, kind) = (app.clone(), kind.to_owned());
  std::thread::spawn(move || capture_claimed(&app, &kind));
}

fn capture_claimed(app: &AppHandle, kind: &str) {
  let quick_full = kind == "full" && !matches!(cfg::str_("toolbar", "capsule").as_str(), "capsule" | "radial");
  let last = kind == "last" && LAST.lock().unwrap_or_else(|e| e.into_inner()).is_some();
  if quick_full || kind == "window" || last {
    quick(app, kind);
    ACTIVE.store(false, Ordering::SeqCst);
  } else {
    start_overlay_x(app, if kind == "last" { "area" } else { kind }, json!({}));
  }
}

// Match the thumbnail's monitor. Only the window moves. A selection that
// crosses the seam still uses its full, original frame coordinates.
fn editor_monitor(bounds: &[cap::R], r: cap::R) -> Option<cap::R> {
  let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
  bounds.iter().copied()
    .find(|m| x >= m.x && x < m.x + m.w && y >= m.y && y < m.y + m.h)
    .or_else(|| bounds.iter().copied().max_by_key(|m|
      m.intersect(r).map_or(0, |a| i64::from(a.w) * i64::from(a.h))))
}

#[test]
fn editor_follows_capture_across_offset_displays() {
  use cap::R;
  let main = R { x: 1440, y: 659, w: 2560, h: 1440 };
  let portrait = R { x: 0, y: 0, w: 1440, h: 2560 };
  let ms = [portrait, main];
  assert_eq!(editor_monitor(&ms, R { x: 1940, y: 1010, w: 423, h: 409 }), Some(main));
  assert_eq!(editor_monitor(&ms, R { x: 340, y: 1010, w: 423, h: 409 }), Some(portrait));
  assert_eq!(editor_monitor(&ms, R { x: 1240, y: 800, w: 400, h: 300 }), Some(main));
  assert_eq!(editor_monitor(&ms, R { x: 1000, y: 0, w: 1000, h: 300 }), Some(portrait));
  assert_eq!(editor_monitor(&[], main), None);
}

/// `extra` goes into the payload as is; mode "edit" opens a history picture in the editor (no delay)
fn start_overlay_x(app: &AppHandle, mode: &str, extra: Value) {
  // where the keyboard goes back to once the shot is taken
  win::remember_front();
  hide_card();
  if mode != "edit" {
    delay();
  }
  let started = std::time::Instant::now();
  let v = cap::virtual_screen();
  let screens = cap::monitors();
  let previous = cap::FRAME.lock().unwrap_or_else(|e| e.into_inner()).take().map(|(_, f)| f);
  let use_gpu = cfg::bool_("nativeSelection",true);
  let use_native = native::supported(mode);
  let skip = [OVL.load(Ordering::SeqCst), CARD.load(Ordering::SeqCst), MAIN.load(Ordering::SeqCst)];
  let enumerate = || {
    let t = std::time::Instant::now();
    let wins = if !use_native || cfg::bool_("snapWin", true) { cap::windows(&skip) } else { Vec::new() };
    (wins, t.elapsed().as_micros())
  };
  let grab = || {
    let result = if use_gpu {
      desktop::grab(v, &screens, previous)
    } else {
      cap::grab(v, &screens, previous).map(|(f,t)| (f,t,false))
    };
    (result, started.elapsed().as_millis() as u64)
  };
  // Only the fresh DIB crosses threads. Its DC has already been released.
  // The hidden native window, composition tree and message loop stay together.
  let ((grabbed, grab_ms), (windows, enum_us), prepared) = if use_native {
    std::thread::scope(|scope| {
      let pixels = scope.spawn(grab);
      let stage = native::prepare(v);
      let windows = enumerate();
      let result = pixels.join().unwrap_or_else(|_| (Err("capture worker failed".into()), 0));
      (result, windows, Some(stage))
    })
  } else {
    (grab(), enumerate(), None)
  };
  let (frame, capture, accelerated) = match grabbed {
    Ok(snapshot) => snapshot,
    Err(e) => {
      logx::log(&format!("grab failed: {e}"));
      ACTIVE.store(false, Ordering::SeqCst);
      return;
    }
  };
  let n = SEQ.fetch_add(1, Ordering::SeqCst) + 1;
  let (fx, fy, fw, fh) = (frame.x, frame.y, frame.w, frame.h);
  // Avoid creating another D3D device and duplicating outputs while the first
  // selection is still being prepared. The next grab can still reuse the pool.
  let mut burst = (use_gpu && !accelerated).then(|| screens.clone());
  logx::log(&format!("capture frame={n} accelerated={} grab_ms={grab_ms} enum_us={enum_us} joined_ms={} alloc_us={} blit_us={}",
    u8::from(accelerated), started.elapsed().as_millis(), capture.alloc_us, capture.blit_us));
  let wins: Vec<cap::R> = windows.into_iter().map(|w| cap::R { x: w.x - fx, y: w.y - fy, w: w.w, h: w.h }).collect();
  let bounds: Vec<cap::R> = screens.iter().map(|m| cap::R { x: m.x - fx, y: m.y - fy, w:m.w, h:m.h }).collect();
  let mons: Vec<Value> = screens.into_iter().map(|m| json!({ "x": m.x - fx, "y": m.y - fy, "w": m.w, "h": m.h, "p": m.primary })).collect();
  let (cx, cy) = win::cursor();
  let last = LAST.lock().unwrap_or_else(|e| e.into_inner()).map(|r| cap::R {x:r.x-fx, y:r.y-fy, ..r});
  let mut hold = None;
  let mut selected = None;
  if let Some(stage) = prepared {
    let after_show = || {
      let layout = burst.take();
      // Separate the time to submit/show from the next compositor tick.
      // Neither this measurement nor DXGI setup can block selection input.
      tauri::async_runtime::spawn_blocking(move || {
        let tick = std::time::Instant::now();
        let ok = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_ok();
        logx::log(&format!("selection frame={n} capture_to_dwm_ms={} flush_us={} ok={}",
          started.elapsed().as_millis(), tick.elapsed().as_micros(), u8::from(ok)));
        if let Some(layout) = layout {
          if SEQ.load(Ordering::SeqCst) == n { desktop::prepare_burst(layout); }
        }
      });
    };
    match stage.and_then(|stage| native::select(stage, n, started, &frame, &wins, &bounds, last, after_show)) {
      Ok(Some((r, stage))) => { selected = Some(r); hold = Some(stage); }
      Ok(None) => {
        *cap::FRAME.lock().unwrap_or_else(|e| e.into_inner()) = Some((n, frame));
        ACTIVE.store(false, Ordering::SeqCst);
        return;
      }
      Err(e) => logx::log(&format!("native frame={n} fallback={:08x}",e.code().0)),
    }
  } else if mode == "full" && cfg::str_("toolbar","capsule")=="capsule" {
    selected = bounds.iter().copied().find(|r| cx-fx>=r.x && cx-fx<r.x+r.w && cy-fy>=r.y && cy-fy<r.y+r.h);
  }
  if let Some(layout) = burst { desktop::prepare_burst(layout); }
  *cap::FRAME.lock().unwrap_or_else(|e| e.into_inner()) = Some((n, frame));
  let mut editor = false;
  let mut acted = false;
  if let Some(r) = selected.filter(|_| use_gpu && cfg::bool_("nativeStroke", true)) {
    use native::stroke::End;
    match native::stroke::show(app, n, r, &bounds, &mut hold, &mut acted, None) {
      Ok(End::Close) => {
        drop(hold);
        ACTIVE.store(false, Ordering::SeqCst);
        return;
      }
      Ok(End::Repeat(kind)) => {
        drop(hold);
        repeat_capture(app.clone(), n, kind);
        return;
      }
      Ok(End::Edit) => {
        editor = true;
        win::remember_front();
      }
      Err(e) => logx::log(&format!("native stroke frame={n} fallback={:08x}", e.code().0)),
    }
  }
  let started = if selected.is_some() { std::time::Instant::now() } else { started };
  let mut payload = json!({ "n": n, "w": fw, "h": fh, "wins": wins, "mons": mons, "cur": [cx - fx, cy - fy], "mode": mode, "last": last, "cfg": cfg::all() });
  if editor { payload["nativeEditor"] = json!(true); }
  if acted { payload["cfg"]["capAct"] = json!("none"); }
  if let (Some(p), Some(x)) = (payload.as_object_mut(), extra.as_object()) {
    for (k, v) in x {
      p.insert(k.clone(), v.clone());
    }
    // the history card on the screen, in frame pixels: the picture flows out of it
    if let Some(a) = x.get("from_abs").and_then(|v| v.as_array()) {
      let f: Vec<f64> = a.iter().filter_map(|v| v.as_f64()).collect();
      if f.len() == 4 {
        p.insert("from".into(), json!([f[0] - fx as f64, f[1] - fy as f64, f[2], f[3]]));
      }
    }
  }
  let target = if editor {
    selected
  } else if mode == "edit" {
    let a = &payload["from"];
    Some(cap::R {
      x: a[0].as_f64().map_or(cx - fx, |v| v.round() as i32),
      y: a[1].as_f64().map_or(cy - fy, |v| v.round() as i32),
      w: a[2].as_f64().map_or(1, |v| v.round() as i32),
      h: a[3].as_f64().map_or(1, |v| v.round() as i32),
    })
  } else { None };
  let viewport = target.and_then(|r| editor_monitor(&bounds, r));
  let view = viewport.unwrap_or(cap::R { x: 0, y: 0, w: fw, h: fh });
  let (left, top) = (fx + view.x, fy + view.y);
  // Hide a pending warm-up before moving the WebView onto a real monitor.
  // The actual shot event also cancels the disposable DOM before ovl_ready.
  finish_editor_prime();
  win::fit_selection(h(&OVL), RECT { left, top, right: left + view.w, bottom: top + view.h });
  if let Some(m) = viewport {
    payload["editorViewport"] = json!(m);
    logx::log(&format!("editor frame={n} viewport={}x{} desktop={fw}x{fh} history={}", m.w, m.h, u8::from(mode == "edit")));
  }
  // History needs only this monitor as backdrop, the actual image is its PNG.
  let region = selected.or(viewport);
  pixels::region(n, region);
  if let Some(r) = region { payload["region"] = json!(r); }
  payload["grabMs"] = json!(grab_ms);
  payload["prepareMs"] = json!(started.elapsed().as_millis() as u64);
  *SHOT_START.lock().unwrap_or_else(|e| e.into_inner()) = Some((n, started, capture));
  PENDING.store(n, Ordering::SeqCst);
  let _ = app.emit_to("ovl", "shot", &payload);
  // if the page never answers (it crashed), don't leave the hotkey dead
  let a = app.clone();
  std::thread::spawn(move || {
    std::thread::sleep(Duration::from_millis(2500));
    if PENDING.load(Ordering::SeqCst) == n {
      // the page may have missed the event: ask once more before giving up
      logx::log("overlay did not answer: asking again");
      let _ = a.emit_to("ovl", "shot", &payload);
      std::thread::sleep(Duration::from_millis(2500));
    }
    if PENDING.compare_exchange(n, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
      // showing a page that did not draw leaves an invisible window over the screen that eats every click
      logx::log("overlay did not answer: closing it");
      let _ = a.emit_to("ovl", "abort", n);
      hide_overlay(false);
    }
  });
  if let Some(stage) = hold { stage.handoff(n); }
}

fn visible(hw: HWND) -> bool {
  unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hw).as_bool() }
}

fn now_ms() -> u64 {
  std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
/// the overlay page says it is alive every second while it is open
static ALIVE: AtomicU64 = AtomicU64::new(0);
/// while the capsule is up: its box (frame pixels); everywhere else the clicks go through to the apps below
static PASS: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);

#[tauri::command]
fn ovl_alive(mouse: Option<u64>) -> Option<bool> {
  ALIVE.store(now_ms(), Ordering::SeqCst);
  // Only for a real mouse gesture inside this particular foreground editor.
  // No global mouse monitor. A release outside the WebView can reach neither
  // pointerup nor lostpointercapture.
  mouse.filter(|&n| n != 0 && n == SEQ.load(Ordering::SeqCst)
    && ACTIVE.load(Ordering::SeqCst) && win::is_front(h(&OVL))).map(|_| win::primary_down())
}

#[tauri::command]
fn ovl_pass(r: Option<Rect>) {
  *PASS.lock().unwrap_or_else(|e| e.into_inner()) = r.map(|r| (r.x.round() as i32, r.y.round() as i32, r.w.round() as i32, r.h.round() as i32));
}

#[derive(Default)]
struct EscapeHold(Option<(u64, std::time::Instant)>);

impl EscapeHold {
  fn pressed(&mut self, frame: u64, down: bool, now: std::time::Instant) -> bool {
    if !down || frame == 0 {
      self.0 = None;
    } else if let Some((_, since)) = self.0.filter(|(id, _)| *id == frame) {
      if now.saturating_duration_since(since) >= Duration::from_millis(1300) {
        self.0 = None;
        return true;
      }
    } else {
      self.0 = Some((frame, now));
    }
    false
  }
}

#[test]
fn escape_only_dismisses_one_continuously_focused_frame() {
  let mut hold = EscapeHold::default();
  let start = std::time::Instant::now();
  let mut press = |n, down, ms| hold.pressed(n, down, start + Duration::from_millis(ms));
  assert!(!press(1, true, 0));
  assert!(!press(1, true, 1250));
  assert!(!press(1, false, 1260));
  assert!(!press(1, true, 2000));
  assert!(!press(2, true, 3700));
  assert!(!press(2, true, 4999));
  assert!(press(2, true, 5000));
  assert!(!press(2, false, 5100));
}

/// safety net: an overlay that is open but not alive (or open while nothing is running) is closed,
/// and while the capsule is shown only the capsule takes clicks
fn ovl_guard(app: AppHandle) {
  std::thread::spawn(move || {
    let mut thru = false;
    let mut escape = EscapeHold::default();
    loop {
      std::thread::sleep(Duration::from_millis(30));
      pixels::trim_idle(&app);
      desktop::trim();
      let ov = h(&OVL);
      if ov.0.is_null() {
        continue;
      }
      let vis = visible(ov);
      let n = SEQ.load(Ordering::SeqCst);
      let watching = vis && ACTIVE.load(Ordering::SeqCst) && !WARM.load(Ordering::SeqCst)
        && PENDING.load(Ordering::SeqCst) == 0 && win::is_front(ov);
      let emergency = escape.pressed(n, watching && win::escape_held(), std::time::Instant::now());
      let pass = *PASS.lock().unwrap_or_else(|e| e.into_inner());
      let want = match (vis, pass) {
        (true, Some((x, y, w, hh))) => {
          let (fx, fy) = cap::frame_origin();
          let (cx, cy) = win::cursor();
          let (px, py) = (cx - fx, cy - fy);
          !(px >= x - 4 && px <= x + w + 4 && py >= y - 4 && py <= y + hh + 4)
        }
        _ => false,
      };
      if want != thru {
        thru = want;
        // our own click-through: set_ignore_cursor_events rebuilds every window style and the overlay vanishes
          win::set_clickthrough(ov, want);
      }
      if vis {
        let stale = now_ms().saturating_sub(ALIVE.load(Ordering::SeqCst)) > 4000;
        if (emergency || !ACTIVE.load(Ordering::SeqCst) || stale) && !WARM.load(Ordering::SeqCst)
          && n == SEQ.load(Ordering::SeqCst) && PENDING.load(Ordering::SeqCst) == 0 && visible(ov) {
          // Hide first, even if the renderer stopped processing events. Keep
          // ownership until Windows confirms the hide. Scope late aborts to n.
          win::dismiss_overlay(ov);
          let reason = if emergency { "escape_hold" } else if stale { "heartbeat" } else { "inactive" };
          logx::log(&format!("overlay rescue frame={n} reason={reason}"));
          for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(10));
            if !visible(ov) { break; }
          }
          if n != SEQ.load(Ordering::SeqCst) || visible(ov) { continue; }
          clear_overlay_state();
          ACTIVE.store(false, Ordering::SeqCst);
          let _ = app.emit_to("ovl", "abort", n);
        }
      }
    }
  });
}

fn finish_editor_prime() {
  if WARM.swap(false, Ordering::SeqCst) {
    let ov = h(&OVL);
    unsafe { let _ = ShowWindow(ov, SW_HIDE); }
    win::set_clickthrough(ov, false);
  }
}

// Called once by the loaded overlay, after its event listeners are ready.
// The timer is a failsafe if the renderer is suspended or the event is lost.
#[tauri::command]
fn editor_prime(app: AppHandle) {
  let handle = app.clone();
  let _ = app.run_on_main_thread(move || {
    if !native::supported("area") || SEQ.load(Ordering::SeqCst) != 0 || ACTIVE.load(Ordering::SeqCst) { return; }
    let ov = h(&OVL);
    if ov.0.is_null() || visible(ov) || WARM.swap(true, Ordering::SeqCst) { return; }
    if ACTIVE.load(Ordering::SeqCst) || SEQ.load(Ordering::SeqCst) != 0 || !win::park_editor(ov) {
      WARM.store(false, Ordering::SeqCst);
      return;
    }
    let _ = handle.emit_to("ovl", "prime_editor", ());
    std::thread::spawn(move || {
      std::thread::sleep(Duration::from_millis(1500));
      let _ = handle.run_on_main_thread(finish_editor_prime);
    });
  });
}

/// Warm only the empty, click-through WebView. Serialize both transitions on
/// the window thread so the delayed cleanup can never hide a live selection.
fn ovl_warm(app: AppHandle) {
  std::thread::spawn(move || {
    std::thread::sleep(Duration::from_millis(600));
    let _ = app.run_on_main_thread(|| {
      let ov = h(&OVL);
      if ov.0.is_null() || SEQ.load(Ordering::SeqCst) != 0 || ACTIVE.load(Ordering::SeqCst) { return; }
      WARM.store(true, Ordering::SeqCst);
      win::set_clickthrough(ov, true);
      unsafe { let _ = ShowWindow(ov, SW_SHOWNOACTIVATE); }
    });
    std::thread::sleep(Duration::from_millis(300));
    let _ = app.run_on_main_thread(|| {
      if !WARM.load(Ordering::SeqCst) { return; }
      let ov = h(&OVL);
      unsafe { let _ = ShowWindow(ov, SW_HIDE); }
      win::set_clickthrough(ov, false);
      WARM.store(false, Ordering::SeqCst);
    });
  });
}

/// full screen / window / last area: no overlay, straight to the action
fn quick(app: &AppHandle, kind: &str) {
  hide_card();
  delay();
  let (cx, cy) = win::cursor();
  let skip = [OVL.load(Ordering::SeqCst), CARD.load(Ordering::SeqCst), MAIN.load(Ordering::SeqCst)];
  let r = match kind {
    "window" => {
      let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
      let mut ws = cap::windows(&skip);
      let i = ws.iter().position(|w| cx >= w.x && cx < w.x + w.w && cy >= w.y && cy < w.y + w.h);
      let _ = fg;
      i.map(|i| ws.swap_remove(i)).map(|w| cap::R { x: w.x, y: w.y, w: w.w, h: w.h })
    }
    "last" => *LAST.lock().unwrap_or_else(|e| e.into_inner()),
    _ => cap::monitors().into_iter().find(|m| cx >= m.x && cx < m.x + m.w && cy >= m.y && cy < m.y + m.h).map(|m| cap::R { x: m.x, y: m.y, w: m.w, h: m.h }),
  };
  let Some(r) = r else { return };
  // Capture only the requested pixels. Own this snapshot independently of
  // FRAME so a second hotkey cannot change it while the worker is encoding.
  let Some(area) = r.intersect(cap::virtual_screen()) else { return };
  let (frame, timing) = match cap::grab(area, &[], None) {
    Ok(snapshot) => snapshot,
    Err(e) => {
      logx::log(&format!("quick grab failed: {e}"));
      return;
    }
  };
  let n = SEQ.fetch_add(1, Ordering::SeqCst) + 1;
  logx::log(&format!("quick frame {n} size={}x{} alloc_us={} blit_us={}", area.w, area.h, timing.alloc_us, timing.blit_us));
  let action = cfg::str_("quickAction", "copy");
  let a = app.clone();
  std::thread::spawn(move || {
    let t0 = std::time::Instant::now();
    if let Some((w, hh, bgra)) = cap::crop(&frame, cap::R { x: 0, y: 0, ..area }) {
      drop(frame);
      let _ = finish_action(&a, &action, Snapshot { n, w, hh, bgra, screen: area, t0 }, true);
    }
  });
}

fn hide_card() {
  let c = h(&CARD);
  if visible(c) {
    unsafe {
      let _ = ShowWindow(c, SW_HIDE);
    }
  }
}

fn show_card(app: &AppHandle, v: &Value) {
  if !cfg::bool_("cardOn", true) {
    return;
  }
  let Some(w) = app.get_webview_window("card") else { return };
  let k = w.scale_factor().unwrap_or(1.0);
  let wa = win::work_area();
  let (cw, ch) = ((380.0 * k) as i32, (300.0 * k) as i32);
  let pos = cfg::str_("cardPos", "br");
  let m = (8.0 * k) as i32;
  let x = if pos.ends_with('l') { wa.left + m } else { wa.right - cw - m };
  let y = if pos.starts_with('t') { wa.top + m } else { wa.bottom - ch - m };
  let c = h(&CARD);
  win::place(c, RECT { left: x, top: y, right: x + cw, bottom: y + ch });
  let _ = app.emit_to("card", "card", v);
  unsafe {
    let _ = ShowWindow(c, SW_SHOWNOACTIVATE);
  }
  win::keep_on_top(c);
}

fn pictures() -> std::path::PathBuf {
  let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into());
  std::path::PathBuf::from(home).join("Pictures").join("Retocker Snap")
}

/// the file name from the template: {date} {time} {yyyy} {MM} {dd} {HH} {mm} {ss} {w} {h} {n}
fn file_name(tpl: &str, w: u32, h: u32) -> String {
  let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
  let n = cfg::num("saveCounter", 0.0) as u64 + 1;
  cfg::merge(&json!({ "saveCounter": n }));
  let s = tpl
    .replace("{date}", &format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay))
    .replace("{time}", &format!("{:02}-{:02}-{:02}", t.wHour, t.wMinute, t.wSecond))
    .replace("{yyyy}", &format!("{:04}", t.wYear))
    .replace("{MM}", &format!("{:02}", t.wMonth))
    .replace("{dd}", &format!("{:02}", t.wDay))
    .replace("{HH}", &format!("{:02}", t.wHour))
    .replace("{mm}", &format!("{:02}", t.wMinute))
    .replace("{ss}", &format!("{:02}", t.wSecond))
    .replace("{w}", &w.to_string())
    .replace("{h}", &h.to_string())
    .replace("{n}", &n.to_string());
  let s: String = s.chars().map(|c| if "<>:\"/\\|?*".contains(c) || (c as u32) < 32 { '_' } else { c }).collect();
  let s = s.trim().trim_end_matches('.').to_string();
  if s.is_empty() {
    "Snap".into()
  } else {
    s
  }
}

fn save_file(w: u32, hh: u32, bgra: &[u8], png: &[u8]) -> Result<std::path::PathBuf, String> {
  let dir = cfg::str_("saveDir", "");
  let dir = if dir.trim().is_empty() { pictures() } else { std::path::PathBuf::from(dir.trim()) };
  std::fs::create_dir_all(&dir).map_err(|e| format!("Не получилось создать папку: {e}"))?;
  let fmt = cfg::str_("saveFmt", "png");
  let ext = match fmt.as_str() {
    "jpg" => "jpg",
    "webp" => "webp",
    _ => "png",
  };
  let bytes = if ext == "png" { png.to_vec() } else { cap::encode(w, hh, bgra, ext, cfg::num("saveQ", 92.0) as u8)? };
  let base = file_name(&cfg::str_("saveName", "Snap {date} {time}"), w, hh);
  let mut p = dir.join(format!("{base}.{ext}"));
  let mut i = 2;
  while p.exists() {
    p = dir.join(format!("{base} ({i}).{ext}"));
    i += 1;
  }
  std::fs::write(&p, bytes).map_err(|e| format!("Не получилось сохранить: {e}"))?;
  Ok(p)
}

fn groq_opts() -> ocr::GroqOpts {
  ocr::GroqOpts {
    key: cfg::str_("groqKey", ""),
    model: cfg::str_("groqModel", "meta-llama/llama-4-scout-17b-16e-instruct"),
    prompt: cfg::str_(
      "groqPrompt",
      "Перепиши весь текст с картинки точно как есть, сохраняя строки, абзацы и списки. Таблицы — в Markdown. Без комментариев, только текст.",
    ),
    proxy: cfg::str_("groqProxy", ""),
  }
}

fn read_text(w: u32, hh: u32, bgra: &[u8], ai: bool) -> Result<String, String> {
  if ai {
    let jpg = cap::encode(w, hh, bgra, "jpg", 92)?;
    ocr::groq(&jpg, &groq_opts())
  } else {
    let t = ocr::windows(w, hh, bgra, &cfg::str_("ocrLang", ""))?;
    // nothing found by Windows: try Groq if there is a key and the user allows it
    if t.trim().is_empty() && cfg::bool_("ocrFallback", true) && !cfg::str_("groqKey", "").trim().is_empty() {
      let jpg = cap::encode(w, hh, bgra, "jpg", 92)?;
      return ocr::groq(&jpg, &groq_opts());
    }
    Ok(t)
  }
}

/// crop, then copy / save / read the text; the corner card shows the result
fn do_action(app: &AppHandle, r: cap::R, action: &str, card: bool) -> Result<Value, String> {
  let t0 = std::time::Instant::now();
  let shot = {
    let g = cap::FRAME.lock().unwrap_or_else(|e| e.into_inner());
    let (n, f) = g.as_ref().ok_or("нет снимка")?;
    let (w, hh, b) = cap::crop(f, r).ok_or("пустая область")?;
    let screen = cap::R { x: r.x + f.x, y: r.y + f.y, w: r.w, h: r.h };
    Snapshot { n: *n, w, hh, bgra: b, screen, t0 }
  };
  finish_action(app, action, shot, card)
}

struct Snapshot {
  n: u64,
  w: u32,
  hh: u32,
  bgra: Vec<u8>,
  screen: cap::R,
  t0: std::time::Instant,
}

fn finish_action(app: &AppHandle, action: &str, shot: Snapshot, card: bool) -> Result<Value, String> {
  let Snapshot { n, w, hh, bgra, screen, t0 } = shot;
  *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(screen);
  let png = cap::encode(w, hh, &bgra, "png", 0)?;
  let thumb = cap::thumb(w, hh, &bgra, 720);
  *THUMB.lock().unwrap_or_else(|e| e.into_inner()) = thumb.clone();
  let id = if cfg::bool_("histOn", true) { hist::add(w, hh, &png, &thumb) } else { None };
  let mut out = json!({ "id": id, "w": w, "h": hh, "action": action, "thumb": format!("thumb?n={n}") });
  let owner = h(&MAIN);
  let ai = action == "ai";
  match action {
    "save" => {
      match save_file(w, hh, &bgra, &png) {
        Ok(p) => out["path"] = json!(p.display().to_string()),
        Err(e) => out["error"] = json!(e),
      }
      if cfg::bool_("saveAlsoCopy", true) {
        clip::set_image(owner, w, hh, &bgra, &png);
      }
    }
    "ocr" | "ai" => {
      out["busy"] = json!(true);
      if card { show_card(app, &out); }
      out["busy"] = json!(false);
      match read_text(w, hh, &bgra, ai) {
        Ok(t) => {
          if !t.trim().is_empty() {
            clip::set_text(owner, &t);
          }
          if let Some(id) = &id {
            hist::set_text(id, &t);
          }
          out["text"] = json!(t);
        }
        Err(e) => out["error"] = json!(e),
      }
    }
    _ => {
      if !clip::set_image(owner, w, hh, &bgra, &png) {
        out["error"] = json!("Буфер обмена занят другой программой");
      }
      if cfg::bool_("copyAlsoSave", false) {
        if let Ok(p) = save_file(w, hh, &bgra, &png) {
          out["path"] = json!(p.display().to_string());
        }
      }
    }
  }
  out["ms"] = json!(t0.elapsed().as_millis() as u64);
  logx::log(&format!("{action} {w}x{hh} in {} ms{}", t0.elapsed().as_millis(), out["error"].as_str().map(|e| format!(" — {e}")).unwrap_or_default()));
  if card { show_card(app, &out); }
  let _ = app.emit_to("main", "hist", &out);
  Ok(out)
}

// ---------------------------------------------------------------- commands

#[derive(Deserialize)]
struct Rect {
  x: f64,
  y: f64,
  w: f64,
  h: f64,
}

/// Only show the matching, fully prepared frame. The WebView can start its
/// entrance as soon as the window is up, without waiting on filesystem I/O.
#[tauri::command]
fn ovl_ready(n: u64) {
  if PENDING.compare_exchange(n, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() && ACTIVE.load(Ordering::SeqCst) {
    ALIVE.store(now_ms(), Ordering::SeqCst);
    let show = std::time::Instant::now();
    let ov = h(&OVL);
    WARM.store(false, Ordering::SeqCst);
    win::set_clickthrough(ov, false);
    let presented = win::show_selection(ov);
    native::presented(n);
    if let Some((id, start, capture)) = SHOT_START.lock().unwrap_or_else(|e| e.into_inner()).take() {
      if id == n {
        let line = format!(
          "ovl frame {n} capture_to_show_ms={} dib_reuse={} retried={} alloc_us={} blit_us={} show_us={} present_us={} focus_us={} focus_fallback={} focused={}",
          start.elapsed().as_millis(), u8::from(capture.reused), u8::from(capture.retried),
          capture.alloc_us, capture.blit_us, show.elapsed().as_micros(), presented.present_us, presented.focus_us,
          u8::from(presented.fallback), u8::from(presented.focused)
        );
        tauri::async_runtime::spawn_blocking(move || logx::log(&line));
      }
    }
  }
}

/// the capsule: off = the keyboard goes back to the app the user was writing in (Esc still closes the capsule);
/// on = the editor opened from the capsule takes it again
#[tauri::command]
fn ovl_focus(on: bool) {
  let ov = h(&OVL);
  if on {
    hook::set_cap_esc(false);
    win::take_focus(ov);
  } else {
    win::give_focus_back(ov);
    hook::set_cap_esc(true);
  }
}

#[tauri::command]
fn ovl_hide(app: AppHandle, n: u64, next: Option<String>) {
  if n != SEQ.load(Ordering::SeqCst) || !ACTIVE.load(Ordering::SeqCst) {
    return;
  }
  let next = next.filter(|k| matches!(k.as_str(), "area" | "full" | "window" | "last" | "text"));
  hide_overlay(next.is_some());
  if let Some(kind) = next {
    repeat_capture(app, n, kind);
  }
}

fn repeat_capture(app: AppHandle, n: u64, kind: String) {
  std::thread::spawn(move || {
    // Wait for the hide to reach the compositor before reading desktop pixels.
    // No exit animation or timer on this path.
    let start = std::time::Instant::now();
    unsafe { let _ = windows::Win32::Graphics::Dwm::DwmFlush(); }
    logx::log(&format!("capsule repeat frame={n} kind={kind} flush_us={}", start.elapsed().as_micros()));
    capture_claimed(&app, &kind);
  });
}

fn clear_overlay_state() {
  PENDING.store(0, Ordering::SeqCst);
  EDITED.lock().unwrap_or_else(|e| e.into_inner()).take();
  *PASS.lock().unwrap_or_else(|e| e.into_inner()) = None;
  hook::set_cap_esc(false);
}

fn hide_overlay(keep_active: bool) {
  clear_overlay_state();
  let ov = h(&OVL);
  // hand the keyboard back before hiding: otherwise Windows gives it to whatever window is next
  if win::is_front(ov) {
    win::give_focus_back(ov);
  }
  unsafe {
    let _ = ShowWindow(h(&OVL), SW_HIDE);
  }
  if !keep_active {
    ACTIVE.store(false, Ordering::SeqCst);
  }
}

#[tauri::command]
async fn shot_do(app: AppHandle, r: Rect, action: String, card: Option<bool>) -> Result<Value, String> {
  let r = cap::R { x: r.x.round() as i32, y: r.y.round() as i32, w: r.w.round() as i32, h: r.h.round() as i32 };
  tauri::async_runtime::spawn_blocking(move || do_action(&app, r, &action, card != Some(false))).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn card_hide() {
  hide_card();
}

#[tauri::command]
fn cfg_get() -> Value {
  cfg::all()
}

#[tauri::command]
fn cfg_set(app: AppHandle, v: Value) {
  cfg::merge(&v);
  if v.as_object().map(|o| o.keys().any(|k| k.starts_with("hk_") || k == "winSnip")).unwrap_or(false) {
    apply_hotkeys();
  }
  if let Some(on) = v.get("winSnip").and_then(|x| x.as_bool()) {
    sys::print_screen_snipping(!on);
  }
  let _ = app.emit("cfg", &v);
}

#[tauri::command]
fn hk_record(on: bool) {
  hook::set_record(on);
}

#[tauri::command]
fn set_paused(on: bool) {
  hook::set_paused(on);
}

#[tauri::command]
fn snap_now(app: AppHandle, kind: String) {
  std::thread::spawn(move || {
    // let the settings window get out of the way first
    std::thread::sleep(Duration::from_millis(250));
    request_capture(&app, &kind);
  });
}

#[tauri::command]
fn hist_list(limit: Option<usize>) -> Vec<hist::Item> {
  hist::list(limit.unwrap_or(300))
}

#[tauri::command]
fn hist_del(id: String) {
  hist::remove(&id);
}

#[tauri::command]
fn hist_clear() {
  hist::clear();
}

fn hist_bgra(id: &str) -> Result<(u32, u32, Vec<u8>, Vec<u8>), String> {
  let png = hist::read(id, "png").ok_or("файл не найден")?;
  let img = image::load_from_memory_with_format(&png, image::ImageFormat::Png).map_err(|e| e.to_string())?.to_rgba8();
  let (w, hh) = img.dimensions();
  let mut b = img.into_raw();
  for p in b.chunks_exact_mut(4) {
    p.swap(0, 2);
  }
  Ok((w, hh, b, png))
}

#[tauri::command]
async fn hist_copy(id: String) -> Result<(), String> {
  tauri::async_runtime::spawn_blocking(move || {
    let (w, hh, b, png) = hist_bgra(&id)?;
    if clip::set_image(h(&MAIN), w, hh, &b, &png) {
      Ok(())
    } else {
      Err("Буфер обмена занят".into())
    }
  })
  .await
  .map_err(|e| e.to_string())?
}

// Keep the editor's last successful output for the lifetime of this shot.
// The native plate reuses the already decoded image for both the tile and
// later copy/save clicks. No second PNG round trip through the browser.
struct Edited {
  w: u32,
  hh: u32,
  bgra: Vec<u8>,
  png: Vec<u8>,
}
static EDITED: Mutex<Option<(u64, Arc<Edited>)>> = Mutex::new(None);

fn edited(n: u64) -> Option<Arc<Edited>> {
  EDITED.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
    .filter(|(id, _)| *id == n).map(|(_, image)| image.clone())
}

impl Edited {
  fn put(&self, app: &AppHandle, action: &str, hist: bool) -> Result<Value, String> {
    let (w, hh, b, bytes) = (self.w, self.hh, &self.bgra, &self.png);
    let mut out = json!({ "w": w, "h": hh, "action": action });
    let owner = h(&MAIN);
    if action == "save" {
      let path = save_file(w, hh, b, bytes)?;
      out["path"] = json!(path.display().to_string());
      if cfg::bool_("saveAlsoCopy", true) { clip::set_image(owner, w, hh, b, bytes); }
    } else if !clip::set_image(owner, w, hh, b, bytes) {
      return Err("Буфер обмена занят".into());
    }
    if hist && cfg::bool_("histOn", true) {
      let th = cap::thumb(w, hh, b, 720);
      if hist::add(w, hh, bytes, &th).is_some() { let _ = app.emit_to("main", "hist", 0); }
    }
    logx::log(&format!("editor {action} {w}x{hh}"));
    Ok(out)
  }
}

#[tauri::command]
fn editor_memory(app: AppHandle, released: Option<u64>) -> Option<Value> {
  use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
  let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
  unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
  let available = m.ullAvailPhys >> 20;
  let commit_left = m.ullAvailPageFile >> 20;
  let low = m.dwMemoryLoad >= 88 || available < 1536 || commit_left < 1024;
  if let Some(n) = released.filter(|&n| low && n == SEQ.load(Ordering::SeqCst)) {
    pixels::release_editor(&app, n);
  }
  Some(json!({ "load": m.dwMemoryLoad, "available": available, "commitLeft": commit_left, "low": low }))
}

#[derive(Deserialize)]
struct EditorOutput {
  action: String,
  hist: bool,
  frame: Option<u64>,
}

enum EditorPng {
  Binary(Vec<u8>),
  Base64(String),
}

// Send the encoded PNG as a binary IPC body. Keep the JSON compatibility path
// for WebViews using Tauri's postMessage transport. No retries after output.
#[tauri::command]
async fn ed_put(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<Value, String> {
  use tauri::ipc::InvokeBody;
  let (png, out) = match request.body() {
    InvokeBody::Raw(data) => {
      let Some(meta) = request.headers().get("x-snap-output") else { return Ok(Value::Null) };
      let out: EditorOutput = serde_json::from_slice(meta.as_bytes()).map_err(|e| e.to_string())?;
      (EditorPng::Binary(data.clone()), out)
    }
    InvokeBody::Json(v) => {
      let Some(raw) = v.get("png").and_then(Value::as_str) else { return Ok(Value::Null) };
      let out = EditorOutput {
        action: v["action"].as_str().unwrap_or_default().into(),
        hist: v["hist"].as_bool().unwrap_or(false),
        frame: v["frame"].as_u64(),
      };
      (EditorPng::Base64(raw.to_owned()), out)
    }
  };
  let EditorOutput { action, hist, frame } = out;
  if !matches!(action.as_str(), "copy" | "save") { return Err("invalid editor action".into()); }
  tauri::async_runtime::spawn_blocking(move || {
    use base64::Engine;
    let png = match png {
      EditorPng::Binary(bytes) => bytes,
      EditorPng::Base64(raw) => base64::engine::general_purpose::STANDARD.decode(raw)
        .map_err(|e| format!("Картинка повреждена: {e}"))?,
    };
    let img = image::load_from_memory_with_format(&png, image::ImageFormat::Png).map_err(|e| e.to_string())?.into_rgba8();
    let (w, hh) = img.dimensions();
    let mut bgra = img.into_raw();
    for p in bgra.chunks_exact_mut(4) { p.swap(0, 2); }
    let edit = Edited { w, hh, bgra, png };
    let out = edit.put(&app, &action, hist)?;
    if let Some(id) = frame {
      let mut last = EDITED.lock().unwrap_or_else(|e| e.into_inner());
      if id == SEQ.load(Ordering::SeqCst) && ACTIVE.load(Ordering::SeqCst) {
        *last = Some((id, Arc::new(edit)));
      }
    }
    Ok(out)
  }).await.map_err(|e| e.to_string())?
}

// The page keeps the editor session while hidden, so reopening is instant.
// Only the native input window and the already composed thumbnail are visible.
#[tauri::command]
async fn stroke_after_edit(app: AppHandle, n: u64, r: Rect, changed: bool, copied: bool) -> Result<String, String> {
  tauri::async_runtime::spawn_blocking(move || {
    use native::stroke::End;
    let ov = h(&OVL);
    if n != SEQ.load(Ordering::SeqCst) || !ACTIVE.load(Ordering::SeqCst) || !visible(ov) {
      return Err("inactive editor".to_owned());
    }
    if changed && edited(n).is_none() { return Err("missing edited image".to_owned()); }
    let r = cap::R { x: r.x.round() as i32, y: r.y.round() as i32, w: r.w.round() as i32, h: r.h.round() as i32 };
    let (fx, fy) = cap::frame_origin();
    let bounds: Vec<_> = cap::monitors().into_iter()
      .map(|m| cap::R { x: m.x - fx, y: m.y - fy, w: m.w, h: m.h }).collect();
    let note = if !changed { "" } else if copied { "changes" } else { "written" };
    let mut stage = None;
    let mut acted = false;
    let result = native::stroke::show(&app, n, r, &bounds, &mut stage, &mut acted, Some(note));
    match result {
      Ok(End::Close) => {
        drop(stage);
        hide_overlay(false);
        Ok("closed".into())
      }
      Ok(End::Repeat(kind)) => {
        drop(stage);
        hide_overlay(true);
        repeat_capture(app, n, kind);
        Ok("closed".into())
      }
      other => {
        ALIVE.store(now_ms(), Ordering::SeqCst);
        win::set_clickthrough(ov, false);
        unsafe { let _ = ShowWindow(ov, SW_SHOWNOACTIVATE); }
        win::keep_on_top(ov);
        other.map(|_| "edit".into()).map_err(|e| e.to_string())
      }
    }
  }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hist_text(id: String, ai: bool) -> Result<String, String> {
  tauri::async_runtime::spawn_blocking(move || {
    let (w, hh, b, _) = hist_bgra(&id)?;
    let t = read_text(w, hh, &b, ai)?;
    hist::set_text(&id, &t);
    if !t.trim().is_empty() {
      clip::set_text(h(&MAIN), &t);
    }
    Ok(t)
  })
  .await
  .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hist_save(id: String) -> Result<String, String> {
  tauri::async_runtime::spawn_blocking(move || {
    let (w, hh, b, png) = hist_bgra(&id)?;
    save_file(w, hh, &b, &png).map(|p| p.display().to_string())
  })
  .await
  .map_err(|e| e.to_string())?
}

/// open a history picture in the editor; `r` is its card in the settings window (CSS pixels)
#[tauri::command]
fn hist_edit(app: AppHandle, id: String, r: Option<Rect>) -> Result<(), String> {
  if !hist::valid(&id) {
    return Err("Снимок не найден".into());
  }
  let png = hist::read(&id, "png").ok_or("Снимок не найден")?;
  if png.len() < 24 || &png[1..4] != b"PNG" {
    return Err("Снимок повреждён".into());
  }
  let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
  let hh = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
  if ACTIVE.swap(true, Ordering::SeqCst) {
    return Err("Сначала закончи текущий снимок".into());
  }
  let from = r.and_then(|r| {
    let mw = app.get_webview_window("main")?;
    let p = mw.inner_position().ok()?;
    let s = mw.scale_factor().ok()?;
    Some(json!([p.x as f64 + r.x * s, p.y as f64 + r.y * s, r.w * s, r.h * s]))
  });
  logx::log(&format!("history editor {id} {w}x{hh}"));
  let a = app.clone();
  std::thread::spawn(move || start_overlay_x(&a, "edit", json!({ "hist": id, "hw": w, "hh": hh, "from_abs": from })));
  Ok(())
}

#[tauri::command]
fn hist_open(id: String) {
  if let Some(p) = hist::png_path(&id) {
    win::open_url(&p.display().to_string());
  }
}

#[tauri::command]
fn copy_text(text: String) -> bool {
  clip::set_text(h(&MAIN), &text)
}

/// open a file or a folder with Explorer (only our own places or the save folder)
#[tauri::command]
fn open_path(p: String, select: Option<bool>) {
  let path = std::path::PathBuf::from(&p);
  if !path.exists() {
    return;
  }
  if select.unwrap_or(false) {
    let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{}", path.display())).spawn();
  } else {
    win::open_url(&path.display().to_string());
  }
}

#[tauri::command]
fn open_save_dir() {
  let dir = cfg::str_("saveDir", "");
  let dir = if dir.trim().is_empty() { pictures() } else { std::path::PathBuf::from(dir.trim()) };
  let _ = std::fs::create_dir_all(&dir);
  win::open_url(&dir.display().to_string());
}

#[tauri::command]
fn default_save_dir() -> String {
  pictures().display().to_string()
}

#[tauri::command]
fn name_preview(tpl: String) -> String {
  let n = cfg::num("saveCounter", 0.0);
  let s = file_name(&tpl, 1280, 720);
  cfg::merge(&json!({ "saveCounter": n }));
  s
}

#[tauri::command]
async fn groq_test(key: String, proxy: String) -> Result<(), String> {
  tauri::async_runtime::spawn_blocking(move || ocr::groq_ping(&key, &proxy)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn show_settings(app: AppHandle, page: Option<String>) {
  show_main(&app, page.as_deref());
}

#[tauri::command]
fn quit(app: AppHandle) {
  app.exit(0);
}

#[tauri::command]
fn app_info(app: AppHandle) -> Value {
  json!({
    "version": app.package_info().version.to_string(),
    "autostart": win::autostart_get(),
    "logs": logx::dir().map(|d| d.display().to_string()).unwrap_or_default(),
    "updated": UPDATED.get().cloned().unwrap_or_default(),
    "installed": setup::installed_dir().is_some(),
    "hist": hist::dir().display().to_string(),
  })
}

#[tauri::command]
async fn upd_check(app: AppHandle) -> Result<Value, String> {
  let cur = app.package_info().version.to_string();
  tauri::async_runtime::spawn_blocking(move || {
    upd::check().map(|m| {
      json!({ "version": m.version, "notes": m.notes, "size": m.size, "url": m.url, "newer": upd::newer(&m.version, &cur),
        "can": !m.sha256.is_empty() && !m.sig.is_empty() && !m.url.is_empty() })
    })
  })
  .await
  .map_err(|e| e.to_string())?
}

#[tauri::command]
fn upd_install(app: AppHandle) {
  std::thread::spawn(move || {
    let _ = upd::install(app);
  });
}

#[tauri::command]
fn autostart(on: bool) -> bool {
  win::autostart_set(on) && win::autostart_get() == on
}

#[tauri::command]
fn open_url(url: String) {
  if url.starts_with("https://") || url.starts_with("http://") {
    win::open_url(&url);
  }
}

#[tauri::command]
fn open_logs() {
  if let Some(d) = logx::dir() {
    win::open_url(&d.display().to_string());
  }
}

#[tauri::command]
fn log(msg: String) {
  logx::log(&format!("js: {}", msg.chars().take(2000).collect::<String>()));
}

#[tauri::command]
fn win_ctl(window: WebviewWindow, a: String) {
  match a.as_str() {
    "min" => {
      let _ = window.minimize();
    }
    "max" => {
      if window.is_maximized().unwrap_or(false) {
        let _ = window.unmaximize();
      } else {
        let _ = window.maximize();
      }
    }
    _ => {
      let _ = window.hide();
    }
  }
}

// ---------------------------------------------------------------- the snap:// pictures

fn respond(mime: &str, body: Vec<u8>) -> tauri::http::Response<Vec<u8>> {
  tauri::http::Response::builder()
    .status(if body.is_empty() { 404 } else { 200 })
    .header("Content-Type", mime)
    .header("Cache-Control", if mime == "image/bmp" { "no-store" } else { "max-age=600" })
    .header("Access-Control-Allow-Origin", "*")
    .body(body)
    .unwrap()
}

fn serve(req: &tauri::http::Request<Vec<u8>>) -> tauri::http::Response<Vec<u8>> {
  let path = req.uri().path().trim_start_matches('/').to_string();
  if path == "frame" {
    let requested = req.uri().query().and_then(|q| q.strip_prefix("n=")).and_then(|n| n.parse::<u64>().ok());
    let g = cap::FRAME.lock().unwrap_or_else(|e| e.into_inner());
    return respond("image/bmp", g.as_ref().filter(|(n, _)| Some(*n) == requested).map(|(_, f)| cap::bmp(f)).unwrap_or_default());
  }
  if path == "thumb" {
    return respond("image/jpeg", THUMB.lock().unwrap_or_else(|e| e.into_inner()).clone());
  }
  if let Some(f) = path.strip_prefix("hist/") {
    if let Some((id, ext)) = f.rsplit_once('.') {
      if ext == "jpg" || ext == "png" {
        return respond(if ext == "jpg" { "image/jpeg" } else { "image/png" }, hist::read(id, ext).unwrap_or_default());
      }
    }
  }
  respond("text/plain", Vec::new())
}

// ---------------------------------------------------------------- start

fn main() {
  let args: Vec<String> = std::env::args().collect();
  if let Some(t) = setup::arg_after(&args, "--apply-update") {
    std::process::exit(upd::apply_elevated(&t));
  }
  if let Some(d) = setup::arg_after(&args, "--install-files") {
    std::process::exit(setup::install_files_elevated(&d));
  }
  logx::init(cfg::dir().join("logs"));
  std::panic::set_hook(Box::new(|p| logx::log(&format!("panic: {p}"))));
  if let Some(pid) = setup::arg_after(&args, "--wait-pid").and_then(|s| s.parse::<u32>().ok()) {
    let gone = sys::wait_pid(pid, 20000);
    logx::log(&format!("waited for the old copy ({pid}): {}", if gone { "gone" } else { "still there" }));
  }
  if let Some(v) = setup::arg_after(&args, "--updated") {
    let _ = UPDATED.set(v);
  }
  let ctx = tauri::generate_context!();
  let ver = ctx.package_info().version.to_string();
  let mode = setup::mode(&args);
  if mode != setup::Mode::App && args.iter().any(|a| a == "--silent" || a == "/S") {
    std::process::exit(setup::silent(mode, &ver, &args));
  }
  if !sys::webview2_ensure() {
    std::process::exit(1);
  }
  if mode != setup::Mode::App {
    logx::log(&format!("{mode:?} v{ver}"));
    setup::run_ui(mode, ctx);
    return;
  }
  upd::cleanup_old();
  run_app(ctx, args.iter().any(|a| a == "--autostart"));
}

fn on_second(app: &AppHandle, args: Vec<String>) {
  let dbg = hook::debug();
  // RA_DEBUG only (the build check)
  if dbg {
    if let Some(k) = setup::arg_after(&args, "--test-shot") {
      hook::test_fire(&k);
      return;
    }
    if let Some(s) = setup::arg_after(&args, "--test-cfg") {
      if let Some((k, v)) = s.split_once('=') {
        let val: Value = serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_string()));
        let mut m = serde_json::Map::new();
        m.insert(k.to_string(), val);
        let o = Value::Object(m);
        cfg::merge(&o);
        let _ = app.emit("cfg", &o);
      }
      return;
    }
    if let Some(s) = setup::arg_after(&args, "--test-ed") {
      let _ = app.emit_to("ovl", "test_ed", s);
      return;
    }
    if let Some(s) = setup::arg_after(&args, "--test-sel") {
      if native::test_select(&s) { return; }
      let _ = app.emit_to("ovl", "test_sel", s);
      return;
    }
    if let Some(p) = setup::arg_after(&args, "--test-page") {
      show_main(app, Some(&p));
      return;
    }
    if args.iter().any(|a| a == "--test-update") {
      let a = app.clone();
      std::thread::spawn(move || {
        let _ = upd::install(a);
      });
      return;
    }
  }
  if args.iter().any(|a| a == "--snap") {
    request_capture(app, "area");
    return;
  }
  show_main(app, None)
}

fn run_app(ctx: tauri::Context<tauri::Wry>, autostarted: bool) {
  tauri::Builder::default()
    .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| on_second(app, args)))
    .register_uri_scheme_protocol("snap", |_ctx, req| serve(&req))
    .invoke_handler(tauri::generate_handler![
      ovl_ready, pixels::ovl_pixels, ovl_hide, ovl_alive, ovl_pass, ovl_focus, shot_do, card_hide, cfg_get, cfg_set, hk_record, set_paused, snap_now, hist_list, hist_del, hist_clear, hist_copy,
      hist_text, hist_save, hist_open, hist_edit, copy_text, open_path, open_save_dir, default_save_dir, name_preview, groq_test, show_settings, quit,
      app_info, upd_check, upd_install, autostart, open_url, open_logs, log, win_ctl, editor_prime, editor_memory, ed_put, stroke_after_edit
    ])
    .setup(move |app| {
      let hnd = app.handle().clone();
      ovl_guard(hnd.clone());
      if cfg::bool_("winSnip", true) {
        std::thread::spawn(|| sys::print_screen_snipping(false));
      }
      logx::log(&format!("start v{} autostart={autostarted} updated={}", app.package_info().version, UPDATED.get().map(|s| s.as_str()).unwrap_or("")));
      if cfg::bool_("nativeSelection", true) {
        std::thread::spawn(|| {
          if native::supported("area") { desktop::prime_renderer(native::warm_selection); }
          else { desktop::warm_renderer(); }
          native::stroke::warm();
        });
      }
      let v = cap::virtual_screen();

      // the overlay: the frozen screen over every monitor, created once and kept hidden so it opens instantly
      let ovl = WebviewWindowBuilder::new(app, "ovl", WebviewUrl::App("overlay.html".into()))
        .title("Retocker Snap — выделение")
        .inner_size(800.0, 600.0)
        .position(0.0, 0.0)
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .additional_browser_args(ARGS)
        .build()?;
      if let Ok(hw) = ovl.hwnd() {
        OVL.store(hw.0 as isize, Ordering::SeqCst);
        win::prepare_selection(hw);
        win::place(hw, RECT { left: v.x, top: v.y, right: v.x + v.w, bottom: v.y + v.h });
        if !native::supported("area") { ovl_warm(hnd.clone()); }
      }

      // the corner card after a snapshot
      let card = WebviewWindowBuilder::new(app, "card", WebviewUrl::App("card.html".into()))
        .title("Retocker Snap — снимок")
        .inner_size(380.0, 300.0)
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .additional_browser_args(ARGS)
        .build()?;
      if let Ok(hw) = card.hwnd() {
        CARD.store(hw.0 as isize, Ordering::SeqCst);
      }

      // settings
      let main = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("settings.html".into()))
        .title("Retocker Snap")
        .inner_size(1040.0, 700.0)
        .min_inner_size(900.0, 580.0)
        .center()
        .decorations(false)
        .shadow(true)
        .visible(false)
        .background_color(tauri::window::Color(25, 25, 25, 255))
        .additional_browser_args(ARGS)
        .build()?;
      if let Ok(hw) = main.hwnd() {
        MAIN.store(hw.0 as isize, Ordering::SeqCst);
      }
      {
        let m2 = main.clone();
        main.on_window_event(move |e| {
          if let WindowEvent::CloseRequested { api, .. } = e {
            api.prevent_close();
            let _ = m2.hide();
          }
        });
      }

      // tray
      let snap_i = MenuItem::with_id(app, "snap", "Снимок области", true, None::<&str>)?;
      let full_i = MenuItem::with_id(app, "full", "Снимок экрана", true, None::<&str>)?;
      let text_i = MenuItem::with_id(app, "text", "Текст с экрана", true, None::<&str>)?;
      let sep = PredefinedMenuItem::separator(app)?;
      let open = MenuItem::with_id(app, "open", "Настройки", true, None::<&str>)?;
      let hist_i = MenuItem::with_id(app, "hist", "История", true, None::<&str>)?;
      let sep2 = PredefinedMenuItem::separator(app)?;
      let quit_i = MenuItem::with_id(app, "quit", "Выйти", true, None::<&str>)?;
      let menu = Menu::with_items(app, &[&snap_i, &full_i, &text_i, &sep, &open, &hist_i, &sep2, &quit_i])?;
      let mut tb = TrayIconBuilder::with_id("tray")
        .tooltip("Retocker Snap")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
          "snap" => snap_now(app.clone(), "area".into()),
          "full" => snap_now(app.clone(), "full".into()),
          "text" => snap_now(app.clone(), "text".into()),
          "open" => show_main(app, None),
          "hist" => show_main(app, Some("hist")),
          "quit" => app.exit(0),
          _ => {}
        })
        .on_tray_icon_event(|tray, e| {
          if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            let a = tray.app_handle().clone();
            if cfg::str_("trayClick", "snap") == "snap" {
              snap_now(a, "area".into());
            } else {
              show_main(&a, None);
            }
          }
        });
      if let Some(i) = app.default_window_icon() {
        tb = tb.icon(i.clone());
      }
      tb.build(app)?;

      // keyboard
      let hh = hnd.clone();
      hook::start(move |e| match e {
        hook::Ev::Hk(id) => match id.as_str() {
          "cap_esc" => {
            if !native::stroke::request(SEQ.load(Ordering::SeqCst), "esc") {
              let _ = hh.emit_to("ovl", "cap_esc", 0);
            }
          }
          k => request_capture(&hh, k),
        },
        hook::Ev::Rec { name, down, m } => {
          let _ = hh.emit_to("main", "rec", json!({ "name": name, "down": down, "m": m }));
        }
        _ => {}
      });
      apply_hotkeys();

      let first = !cfg::bool_("welcomed", false);
      if first {
        cfg::merge(&json!({ "welcomed": true }));
      }
      if !autostarted && (first || !cfg::bool_("startHidden", true)) {
        let _ = main.show();
        let _ = main.set_focus();
      }
      Ok(())
    })
    .run(ctx)
    .expect("Retocker Snap could not start");
}
