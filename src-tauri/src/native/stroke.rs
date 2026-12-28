//! Native «Штрих». DWM samples one transaction from mouse-up to the final
//! thumbnail. The input-only popup is never as large as the virtual desktop.
use super::*;
use std::collections::HashMap;
use std::sync::{mpsc, OnceLock};
use tauri::AppHandle;

const BUTTONS: [&str; 5] = ["photo", "copy", "save", "edit", "close"];
const FLIGHT: f64 = 0.300;
const END: f64 = FLIGHT * 1.07;
const EXIT: f64 = 0.170;
const MOVE: [f32; 4] = [0.27, 0.12, 0.19, 1.];
const EASE: [f32; 4] = [0.25, 0.1, 0.25, 1.];
const OUT: [f32; 4] = [0.22, 0.82, 0.22, 1.];

#[derive(serde::Deserialize)]
struct Layout {
  data: HashMap<String, [i32; 6]>,
  hits: HashMap<String, [i32; 4]>,
  shifts: HashMap<String, i32>,
}

fn layout() -> &'static Layout {
  static LAYOUT: OnceLock<Layout> = OnceLock::new();
  LAYOUT.get_or_init(|| serde_json::from_str(include_str!("stroke.json")).expect("stroke layout"))
}

// These are exports of the real CSS, Manrope text and SVGs, including the
// translucent shadows. Only upload the visible parts of the chosen DPI sheet.
struct Sheet {
  dpi: f32,
  stride: usize,
  pixels: Vec<u8>,
}
fn sheet(dpi: f32) -> Result<&'static Sheet> {
  const PNG: [&[u8]; 5] = [
    include_bytes!("stroke100.png"),
    include_bytes!("stroke125.png"),
    include_bytes!("stroke150.png"),
    include_bytes!("stroke175.png"),
    include_bytes!("stroke200.png"),
  ];
  static CACHE: [OnceLock<Option<Sheet>>; 5] = [const { OnceLock::new() }; 5];
  let i = ((dpi - 1.) * 4.).round().clamp(0., 4.) as usize;
  CACHE[i]
    .get_or_init(|| {
      let img = image::load_from_memory(PNG[i]).ok()?.into_rgba8();
      let stride = img.width() as usize * 4;
      let mut pixels = img.into_raw();
      for p in pixels.chunks_exact_mut(4) {
        p.swap(0, 2);
        let a = p[3] as u16;
        for c in &mut p[..3] {
          *c = ((*c as u16 * a + 127) / 255) as u8;
        }
      }
      Some(Sheet {
        dpi: 1. + i as f32 * 0.25,
        stride,
        pixels,
      })
    })
    .as_ref()
    .ok_or_else(|| E_FAIL.into())
}

pub fn warm() {
  let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() }.max(96) as f32 / 96.;
  let ok = sheet(dpi).is_ok();
  let dims = layout().hits["plate"];
  logx::log(&format!(
    "native stroke renderer=dcomp-v1 sheet={ok} dpi={dpi} plate={}x{}",
    dims[2], dims[3]
  ));
}

fn px(x: i32, dpi: f32) -> i32 {
  (x as f32 * dpi).round() as i32
}

fn bounds([x, y, w, h]: [i32; 4], dpi: f32) -> R {
  R {
    x: px(x, dpi),
    y: px(y, dpi),
    w: px(x + w, dpi) - px(x, dpi),
    h: px(y + h, dpi) - px(y, dpi),
  }
}

fn place(dpi: f32, all: R, monitors: &[R], r: R, pos: &str) -> (R, bool) {
  let cx = r.x as f32 + r.w as f32 * 0.5;
  let cy = r.y as f32 + r.h as f32 * 0.5;
  let m = monitors
    .iter()
    .copied()
    .find(|m| contains(*m, cx as i32, cy as i32))
    .unwrap_or(all);
  let mut plate = bounds(layout().hits["plate"], dpi);
  let (w, h) = (plate.w as f32, plate.h as f32);
  let at_center = m.x as f32 + (m.w as f32 - w) * 0.5;
  let (x, y) = match pos {
    "bottom" => (
      at_center,
      (m.y + m.h) as f32 - h - (m.h as f32 * 0.08).clamp(16. * dpi, 72. * dpi),
    ),
    "top" => (at_center, m.y as f32 + (m.h as f32 * 0.05).clamp(12. * dpi, 48. * dpi)),
    _ => (cx - w * 0.5, cy - h * 0.5),
  };
  let pad = px(10, dpi);
  plate.x = (x.round() as i32).min(m.x + m.w - plate.w - pad).max(m.x + pad);
  plate.y = (y.round() as i32).min(m.y + m.h - plate.h - pad).max(m.y + pad);
  (plate, plate.y - m.y < px(100, dpi))
}

unsafe fn node(s: &Scene, parent: &IDCompositionVisual) -> Result<IDCompositionVisual> {
  let v = s.comp.CreateVisual()?;
  parent.AddVisual(&v, false, None)?;
  Ok(v)
}

unsafe fn bitmap(
  s: &Scene,
  parent: &IDCompositionVisual,
  rect: R,
  w: i32,
  h: i32,
  data: &[u8],
) -> Result<IDCompositionVisual> {
  let surface = s.surface(w, h, true)?;
  s.upload(&surface, w, h, data)?;
  let v = node(s, parent)?;
  v.SetContent(&surface)?;
  offset(&v, rect.x as f32, rect.y as f32)?;
  if (rect.w, rect.h) != (w, h) {
    v.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
    scale(&s.comp, &v, rect.w as f32 / w as f32, rect.h as f32 / h as f32)?;
  }
  Ok(v)
}

fn read_tile(s: &Scene, id: &str, part: Option<&str>, dy: i32) -> Result<(R, R, Vec<u8>)> {
  let sh = sheet(s.dpi)?;
  let [x, y, w, h, left, top] = layout().data[id];
  let src = part.map(|name| layout().hits[name]).unwrap_or([left, top, w, h]);
  let mut dest = bounds(src, s.dpi);
  dest.y += px(dy, s.dpi);
  let tile = bounds(src, sh.dpi);
  let start = (px(y - top, sh.dpi) + tile.y) as usize * sh.stride + (px(x - left, sh.dpi) + tile.x) as usize * 4;
  let len = tile.w as usize * 4;
  let mut data = Vec::with_capacity(len * tile.h as usize);
  for row in 0..tile.h as usize {
    let i = start + row * sh.stride;
    data.extend_from_slice(sh.pixels.get(i..i + len).ok_or(E_INVALIDARG)?);
  }
  Ok((dest, tile, data))
}

unsafe fn sprite(
  s: &Scene,
  parent: &IDCompositionVisual,
  id: &str,
  part: Option<&str>,
  dy: i32,
) -> Result<IDCompositionVisual> {
  let (dest, tile, data) = read_tile(s, id, part, dy)?;
  bitmap(s, parent, dest, tile.w, tile.h, &data)
}

// Two atlas samples give the bias and gain of the antialiased thumbnail
// mask (including the inset rim), even at fractional display scales.
unsafe fn tile_view(s: &Scene, parent: &IDCompositionVisual, thumb: &[u8], hover: bool) -> Result<IDCompositionVisual> {
  let (rect, tile, mut low) = read_tile(s, if hover { "blackpen" } else { "black" }, Some("photo"), 0)?;
  let (_, _, high) = read_tile(s, if hover { "whitepen" } else { "white" }, Some("photo"), 0)?;
  if low.len() != thumb.len() {
    return Err(E_INVALIDARG.into());
  }
  for ((a, b), c) in low.iter_mut().zip(high).zip(thumb) {
    *a += ((b.saturating_sub(*a) as u16 * *c as u16 + 127) / 255) as u8;
  }
  bitmap(s, parent, rect, tile.w, tile.h, &low)
}

// Match canvas drawImage's center-cover crop. Reading only four samples per
// output pixel avoids downloading or downscaling another full-size desktop.
fn thumbnail(data: &[u8], stride: usize, r: R, slot: R) -> Vec<u8> {
  let k = (r.w as f32 / slot.w as f32).min(r.h as f32 / slot.h as f32);
  let axis = |i: i32, n: i32, origin: i32, size: i32| {
    let f = (size as f32 * 0.5 + (i as f32 + 0.5 - n as f32 * 0.5) * k - 0.5).clamp(0., (size - 1) as f32);
    let p = origin + f as i32;
    (p as usize, (p + 1).min(origin + size - 1) as usize, f.fract())
  };
  let mut out = Vec::with_capacity((slot.w * slot.h * 4) as usize);
  for y in 0..slot.h {
    let (a, b, fy) = axis(y, slot.h, r.y, r.h);
    for x in 0..slot.w {
      let (l, r, fx) = axis(x, slot.w, r.x, r.w);
      for c in 0..3 {
        let row = |i: usize| data[i * stride + l * 4 + c] as f32 * (1. - fx) + data[i * stride + r * 4 + c] as f32 * fx;
        out.push((row(a) * (1. - fy) + row(b) * fy).round() as u8);
      }
      out.push(255);
    }
  }
  out
}

fn cubic(t: f32, a: f32, b: f32) -> f32 {
  let q = 1. - t;
  3. * q * q * t * a + 3. * q * t * t * b + t * t * t
}
fn inverse(x: f32, a: f32, b: f32) -> f32 {
  let (mut lo, mut hi) = (0., 1.);
  for _ in 0..17 {
    let mid = (lo + hi) * 0.5;
    if cubic(mid, a, b) < x {
      lo = mid;
    } else {
      hi = mid;
    }
  }
  hi
}
fn reveal_at(travel: f32) -> f64 {
  if travel <= 6. {
    return 0.79;
  }
  cubic(inverse(1. - 6. / travel, MOVE[1], MOVE[3]), MOVE[0], MOVE[2]).max(0.79) as f64
}

// Parametric CSS Bezier expressed in monotonic compositor time. Every
// property starts at the same commit, independent of the Rust message pump.
unsafe fn tween(
  s: &Scene,
  start: f32,
  end: f32,
  delay: f64,
  duration: f64,
  [x1, y1, x2, y2]: [f32; 4],
) -> Result<IDCompositionAnimation> {
  let anim = s.comp.CreateAnimation()?;
  if delay > 0. {
    anim.AddCubic(0., start, 0., 0., 0.)?;
  }
  let (mut t, mut value) = (delay, start);
  for i in 1..=64 {
    let u = i as f32 / 64.;
    let tn = delay + duration * cubic(u, x1, x2) as f64;
    let next = start + (end - start) * cubic(u, y1, y2);
    anim.AddCubic(t, value, (next - value) / (tn - t) as f32, 0., 0.)?;
    t = tn;
    value = next;
  }
  anim.End(delay + duration, end)?;
  Ok(anim)
}

unsafe fn fly(
  s: &Scene,
  bg: &IDCompositionSurface,
  r: R,
  target: R,
  reveal: &IDCompositionEffectGroup,
) -> Result<IDCompositionVisual> {
  let l = node(s, &s.root)?;
  let anim = |a, b| tween(s, a, b, 0., FLIGHT, MOVE);
  let (w, h) = (r.w as f32, r.h as f32);
  let (tw, th) = (target.w as f32, target.h as f32);
  let (cx, cy) = (r.x as f32 + w * 0.5, r.y as f32 + h * 0.5);
  l.SetOffsetX(&anim(cx, target.x as f32 + tw * 0.5)?)?;
  l.SetOffsetY(&anim(cy, target.y as f32 + th * 0.5)?)?;
  // Independently interpolate the outline; the photograph keeps a uniform
  // scale even when a very tall capture travels into the landscape slot.
  let mask = node(s, &l)?;
  let c = s.comp.CreateRectangleClip()?;
  c.SetLeft(&anim(-w * 0.5, -tw * 0.5)?)?;
  c.SetRight(&anim(w * 0.5, tw * 0.5)?)?;
  c.SetTop(&anim(-h * 0.5, -th * 0.5)?)?;
  c.SetBottom(&anim(h * 0.5, th * 0.5)?)?;
  let d = (cfg::num("frameR", 4.).clamp(0., 100.) as f32 * s.dpi).min(w.min(h) * 0.5);
  let rx = anim(d, d * tw / w)?;
  let ry = anim(d, d * th / h)?;
  c.SetTopLeftRadiusX(&rx)?;
  c.SetTopRightRadiusX(&rx)?;
  c.SetBottomLeftRadiusX(&rx)?;
  c.SetBottomRightRadiusX(&rx)?;
  c.SetTopLeftRadiusY(&ry)?;
  c.SetTopRightRadiusY(&ry)?;
  c.SetBottomLeftRadiusY(&ry)?;
  c.SetBottomRightRadiusY(&ry)?;
  mask.SetClip(&c)?;
  let zoom = node(s, &mask)?;
  let t = s.comp.CreateScaleTransform()?;
  let k = anim(1., (tw / w).max(th / h))?;
  t.SetScaleX(&k)?;
  t.SetScaleY(&k)?;
  zoom.SetTransform(&t)?;
  let pixels = node(s, &zoom)?;
  pixels.SetContent(bg)?;
  pixels.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
  offset(&pixels, -cx, -cy)?;
  let delay = FLIGHT * reveal_at((r.x + r.w - target.x - target.w) as f32 / s.dpi);
  reveal.SetOpacity(&tween(s, 0., 1., delay, END - delay, [0., 0., 0.58, 1.])?)?;
  s.opacity(&l, 1.)?
    .SetOpacity(&tween(s, 1., 0., FLIGHT * 0.97, FLIGHT * 0.1, [0.42, 0., 1., 1.])?)?;
  Ok(l)
}

fn button(id: &str, dpi: f32) -> R {
  bounds(layout().hits[id], dpi)
}

struct Plate {
  pos: R,
  below: bool,
  ai: bool,
  motion: bool,
  view: IDCompositionVisual,
  fade: IDCompositionEffectGroup,
  hot: Vec<IDCompositionEffectGroup>,
  down: Vec<IDCompositionEffectGroup>,
  popup: IDCompositionVisual,
  current: String,
  hover: &'static str,
  pressed: &'static str,
  busy: &'static str,
  menu: bool,
  inside: bool,
  tip_at: Option<Instant>,
  result: Option<(&'static str, Instant)>,
}

impl Plate {
  unsafe fn build(s: &Scene, r: R, monitors: &[R], pos: &str, thumb: Vec<u8>, motion: bool) -> Result<Self> {
    let (pos, below) = place(s.dpi, R { x: 0, y: 0, ..s.size }, monitors, r, pos);
    let view = s.comp.CreateVisual()?;
    offset(&view, pos.x as f32, pos.y as f32)?;
    let fade = s.opacity(&view, 1.)?;
    if let Ok(v) = view.cast::<IDCompositionVisual2>() {
      v.SetOpacityMode(DCOMPOSITION_OPACITY_MODE_LAYER)?;
    }
    let chrome = node(s, &view)?;
    sprite(s, &chrome, "base", None, 0)?;
    tile_view(s, &chrome, &thumb, false)?;
    let mut hot = Vec::new();
    let mut down = Vec::new();
    for id in BUTTONS {
      let overlay = if id == "photo" {
        tile_view(s, &chrome, &thumb, true)?
      } else {
        sprite(s, &chrome, "hover", Some(id), 0)?
      };
      hot.push(s.opacity(&overlay, 0.)?);
      if id != "photo" {
        let pressed = sprite(s, &chrome, "active", Some(id), 0)?;
        down.push(s.opacity(&pressed, 0.)?);
      }
    }
    let popup = node(s, &view)?;
    Ok(Self {
      pos,
      below,
      ai: !cfg::str_("groqKey", "").trim().is_empty(),
      motion,
      view,
      fade,
      hot,
      down,
      popup,
      current: String::new(),
      hover: "",
      pressed: "",
      busy: "",
      menu: false,
      inside: false,
      tip_at: None,
      result: None,
    })
  }

  fn target(&self, dpi: f32) -> R {
    let slot = button("photo", dpi);
    R {
      x: self.pos.x + slot.x,
      y: self.pos.y + slot.y,
      ..slot
    }
  }
  fn menu_key(&self) -> &'static str {
    if self.ai {
      "both"
    } else {
      "one"
    }
  }
  fn menu_bounds(&self, dpi: f32, id: &str) -> R {
    let mut b = button(id, dpi);
    if self.below {
      b.y += px(54 - layout().hits[self.menu_key()][1], dpi);
    }
    b
  }
  fn input_box(&self, dpi: f32) -> R {
    let mut r = self.pos;
    if self.menu {
      let m = self.menu_bounds(dpi, self.menu_key());
      if self.below {
        r.h = m.y + m.h;
      } else {
        r.y += m.y;
        r.h -= m.y;
      }
    }
    r
  }
  fn hit(&self, dpi: f32, x: i32, y: i32) -> &'static str {
    if self.menu {
      for (key, id) in [("oneocr", "ocr"), ("bothocr", "ocr"), ("bothai", "ai")] {
        if key.starts_with(self.menu_key()) && contains(self.menu_bounds(dpi, key), x, y) {
          return id;
        }
      }
    }
    BUTTONS
      .into_iter()
      .find(|id| contains(button(id, dpi), x, y))
      .unwrap_or("")
  }
  unsafe fn expose(&self, s: &Scene, input: HWND) -> Result<()> {
    let b = self.input_box(s.dpi);
    SetWindowPos(
      input,
      Some(HWND_TOPMOST),
      b.x + s.size.x,
      b.y + s.size.y,
      b.w,
      b.h,
      SWP_SHOWWINDOW | SWP_NOACTIVATE,
    )?;
    Ok(())
  }
  unsafe fn pointer(&mut self, s: &Scene, input: HWND, pos: Option<(i32, i32)>) -> Result<()> {
    let mut inside = false;
    let mut next = "";
    if let Some((x, y)) = pos {
      inside = contains(self.input_box(s.dpi), x + self.pos.x, y + self.pos.y);
      if inside {
        next = self.hit(s.dpi, x, y);
      }
    }
    if self.inside != inside {
      self.inside = inside;
      if !inside && self.menu {
        self.menu = false;
        self.expose(s, input)?;
      }
    }
    if next != self.hover {
      for (i, id) in BUTTONS.iter().enumerate() {
        let was = self.hover == *id;
        let on = next == *id;
        if was != on {
          let to = if on { 1. } else { 0. };
          if self.motion {
            let duration = if i == 0 { 0.16 } else { 0.14 };
            self.hot[i].SetOpacity(&tween(s, 1. - to, to, 0., duration, EASE)?)?;
          } else {
            self.hot[i].SetOpacity2(to)?;
          }
        }
      }
      self.hover = next;
      self.tip_at = if matches!(next, "copy" | "save" | "edit" | "close") {
        Some(Instant::now() + Duration::from_millis(320))
      } else {
        None
      };
      SetWindowLongPtrW(input, GWLP_USERDATA, if next.is_empty() { 2 } else { 1 });
      if inside {
        SendMessageW(
          input,
          WM_SETCURSOR,
          Some(WPARAM(input.0 as _)),
          Some(LPARAM(HTCLIENT as _)),
        );
      }
    }
    self.update(s)
  }
  unsafe fn update(&mut self, s: &Scene) -> Result<()> {
    for (i, id) in BUTTONS[1..].iter().enumerate() {
      let act = (*id == self.pressed && *id == self.hover) || *id == self.busy;
      self.down[i].SetOpacity2(if act { 1. } else { 0. })?;
    }
    let now = Instant::now();
    if self.result.is_some_and(|(_, until)| now >= until) {
      self.result = None;
    }
    let (name, shift) = if self.menu {
      let hot = if matches!(self.hover, "ocr" | "ai") {
        self.hover
      } else {
        ""
      };
      (
        format!("{}{hot}", self.menu_key()),
        54 - layout().hits[self.menu_key()][1],
      )
    } else if let Some((note, _)) = self.result {
      (note.to_owned(), layout().shifts[note])
    } else if self.tip_at.is_some_and(|at| now >= at) {
      (format!("tip_{}", self.hover), 87)
    } else {
      (String::new(), 0)
    };
    if name != self.current {
      self.popup.RemoveAllVisuals()?;
      if !name.is_empty() {
        let layer = sprite(s, &self.popup, &name, None, if self.below { shift } else { 0 })?;
        if self.motion && name.starts_with("tip_") {
          s.opacity(&layer, 1.)?.SetOpacity(&tween(s, 0., 1., 0., 0.16, EASE)?)?;
        }
      }
      self.current = name;
    }
    s.comp.Commit()
  }
}

pub enum End {
  Close,
  Repeat(String),
  Edit,
}

const WAKE: u32 = WM_APP + 181;
struct Channel {
  n: u64,
  hwnd: isize,
  key: Option<String>,
}
static ACTIVE: Mutex<Option<Channel>> = Mutex::new(None);

// A late key belongs to one frame only. Never queue another screenshot during
// selection, or forward keys from the application the user is typing into.
pub fn request(n: u64, kind: &str) -> bool {
  let mut lock = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
  let Some(c) = lock.as_mut().filter(|c| c.n == n) else {
    return false;
  };
  if c.key.is_none() || (c.key.as_deref() == Some("esc") && kind != "esc") {
    c.key = Some(kind.to_owned());
    unsafe {
      let _ = PostMessageW(Some(win::hwnd_of(c.hwnd)), WAKE, WPARAM(0), LPARAM(0));
    }
  }
  true
}
struct Route;
impl Route {
  fn start(n: u64, h: HWND) -> Self {
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Channel {
      n,
      hwnd: h.0 as isize,
      key: None,
    });
    crate::hook::set_cap_esc(true);
    Route
  }
  fn key(&self) -> Option<String> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?.key.take()
  }
}
impl Drop for Route {
  fn drop(&mut self) {
    crate::hook::set_cap_esc(false);
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).take();
  }
}

struct Job {
  auto: bool,
  action: &'static str,
  rx: mpsc::Receiver<std::result::Result<(), String>>,
}

impl Job {
  fn start(app: &AppHandle, n: u64, r: R, action: &'static str, auto: bool) -> Self {
    let a = app.clone();
    let (tx, rx) = mpsc::channel();
    tauri::async_runtime::spawn_blocking(move || {
      let edit = matches!(action, "copy" | "save").then(|| crate::edited(n)).flatten();
      let result = match edit {
        Some(image) => image.put(&a, action, false),
        None => crate::do_action(&a, r, action, false),
      }
      .and_then(|v| {
        if let Some(e) = v["error"].as_str() {
          Err(e.to_owned())
        } else {
          Ok(())
        }
      });
      let _ = tx.send(result);
      let guard = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
      if let Some(c) = guard.as_ref().filter(|c| c.n == n) {
        unsafe {
          let _ = PostMessageW(Some(win::hwnd_of(c.hwnd)), WAKE, WPARAM(0), LPARAM(0));
        }
      }
    });
    Self { auto, action, rx }
  }
  fn poll(&self) -> Option<std::result::Result<(), String>> {
    match self.rx.try_recv() {
      Ok(v) => Some(v),
      Err(mpsc::TryRecvError::Disconnected) => Some(Err("worker interrupted".into())),
      Err(mpsc::TryRecvError::Empty) => None,
    }
  }
}

fn motion_enabled() -> bool {
  let mut flag = BOOL(1);
  unsafe {
    let _ = SystemParametersInfoW(
      SPI_GETCLIENTAREAANIMATION,
      0,
      Some((&mut flag as *mut BOOL).cast()),
      SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
  }
  flag.as_bool()
}

// A short, opt-in compositor probe for local builds. Flush waits on a
// separate thread so the selection dispatcher and animation never wait on
// it. These are intervals between DWM completions, not per-window presents.
fn trace_composition(n: u64, submitted: Instant) {
  if !cfg::bool_("traceNativeTiming", option_env!("RETOCKER_TRACE_STROKE").is_some()) {
    return;
  }
  std::thread::spawn(move || {
    let mut last = submitted;
    let mut gaps = Vec::with_capacity(96);
    while submitted.elapsed().as_secs_f64() < END && gaps.len() < 256 {
      if unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_err() {
        return;
      }
      let now = Instant::now();
      gaps.push((now - last).as_micros());
      last = now;
      if !ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|c| c.n == n)
      {
        return;
      }
    }
    if gaps.is_empty() {
      return;
    }
    let first = gaps[0];
    gaps.sort_unstable();
    logx::log(&format!(
      "native stroke frame={n} probe=dwm_flush samples={} first_us={first} p95_us={} max_us={} over25={} over50={}",
      gaps.len(),
      gaps[(gaps.len() - 1) * 95 / 100],
      gaps[gaps.len() - 1],
      gaps.iter().filter(|v| **v > 25_000).count(),
      gaps.iter().filter(|v| **v > 50_000).count()
    ));
  });
}

pub fn show(
  app: &AppHandle,
  n: u64,
  r: R,
  monitors: &[R],
  hold: &mut Option<Hold>,
  acted: &mut bool,
  resume: Option<&'static str>,
) -> Result<End> {
  let start = Instant::now();
  let new_window = hold.is_none();
  let full = new_window && resume.is_none();
  let pos = cfg::str_("capPos", "place");
  let motion = motion_enabled();
  unsafe {
    let play = motion && resume.is_none();
    let thumb = {
      let frame = crate::cap::FRAME.lock().unwrap_or_else(|e| e.into_inner());
      let (_, f) = frame.as_ref().filter(|(id, _)| *id == n).ok_or(E_FAIL)?;
      if new_window {
        let scene = Scene::new(R {
          x: f.x,
          y: f.y,
          w: f.w,
          h: f.h,
        })?;
        let bg = if play {
          let bg = scene.surface(f.w, f.h, false)?;
          scene.upload(&bg, f.w, f.h, f.bgrx())?;
          Some(bg)
        } else {
          None
        };
        *hold = Some(Hold { scene, bg });
      }
      let scene = &hold.as_ref().ok_or(E_FAIL)?.scene;
      if r.w <= 0
        || r.h <= 0
        || r.intersect(R {
          x: 0,
          y: 0,
          ..scene.size
        }) != Some(r)
      {
        return Err(E_INVALIDARG.into());
      }
      let tile = button("photo", sheet(scene.dpi)?.dpi);
      if let Some(edit) = crate::edited(n) {
        thumbnail(
          &edit.bgra,
          edit.w as usize * 4,
          R {
            x: 0,
            y: 0,
            w: edit.w as i32,
            h: edit.hh as i32,
          },
          tile,
        )
      } else {
        thumbnail(f.bgrx(), f.w as usize * 4, r, tile)
      }
    };
    let stage = hold.as_mut().ok_or(E_FAIL)?;
    let s = &stage.scene;
    let h = s.hw.0;
    let route = Route::start(n, h);
    let mut plate = Plate::build(s, r, monitors, &pos, thumb, motion)?;
    let b = plate.pos;
    let input = Window::create(R {
      x: s.size.x + b.x,
      y: s.size.y + b.y,
      ..b
    })?;
    let hw = input.0;
    SetWindowLongPtrW(
      hw,
      GWL_EXSTYLE,
      GetWindowLongPtrW(hw, GWL_EXSTYLE) | WS_EX_NOACTIVATE.0 as isize,
    );
    SetWindowLongPtrW(hw, GWLP_USERDATA, 2);
    s.root.RemoveAllVisuals()?;
    s.foreground(&plate.view)?;
    if let Some(note) = resume.filter(|v| !v.is_empty()) {
      plate.result = Some((note, Instant::now() + Duration::from_millis(1150)));
    }
    let flight = if play {
      Some(fly(
        s,
        stage.bg.as_ref().ok_or(E_FAIL)?,
        r,
        plate.target(s.dpi),
        &plate.fade,
      )?)
    } else {
      None
    };
    s.comp.Commit()?;
    let submitted = Instant::now();
    if play {
      trace_composition(n, submitted);
    }
    win::set_clickthrough(h, true);
    win::give_focus_back(h);
    if new_window {
      SetWindowPos(
        h,
        Some(HWND_TOPMOST),
        0,
        0,
        0,
        0,
        SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
      )?;
    }
    if resume.is_some() {
      s.comp.WaitForCommitCompletion()?;
      let ov = crate::h(&crate::OVL);
      win::give_focus_back(ov);
      let _ = ShowWindow(ov, SW_HIDE);
    }
    let auto = if resume.is_some() {
      None
    } else {
      match cfg::str_("capAct", "copy").as_str() {
        "none" => None,
        "save" => Some("save"),
        _ => Some("copy"),
      }
    };
    let mut job = auto.map(|a| Job::start(app, n, r, a, true));
    *acted = job.is_some();
    logx::log(&format!(
      "native stroke frame={n} flight={} full={} resume={} submit_us={} target={},{},{},{}",
      u8::from(play),
      u8::from(full),
      u8::from(resume.is_some()),
      (submitted - start).as_micros(),
      b.x,
      b.y,
      b.w,
      b.h
    ));
    let mut end = run(
      app,
      n,
      r,
      stage,
      &route,
      hw,
      &mut plate,
      &mut job,
      flight,
      submitted,
      pos == "top",
    );
    drop(input);
    if matches!(end, Ok(End::Repeat(_) | End::Close)) {
      let _ = ShowWindow(h, SW_HIDE);
    }
    // No new capture can take the DIB while an old worker is still reading it.
    if let Some(task) = job {
      let _ = task.rx.recv();
      if matches!(end, Ok(End::Close)) {
        if let Some(next) = route.key().filter(|key| key != "esc") {
          end = Ok(End::Repeat(next));
        }
      }
    }
    end
  }
}

#[allow(clippy::too_many_arguments)]
unsafe fn run(
  app: &AppHandle,
  n: u64,
  r: R,
  stage: &mut Hold,
  route: &Route,
  hw: HWND,
  p: &mut Plate,
  job: &mut Option<Job>,
  mut flight: Option<IDCompositionVisual>,
  submitted: Instant,
  top: bool,
) -> Result<End> {
  const LEAVE: u32 = 0x02a3; // WM_MOUSELEAVE
  let s = &stage.scene;
  let timeout = Duration::from_secs_f64(cfg::num("capSec", 3.).clamp(0., 60.));
  let ready_at = submitted
    + if flight.is_some() {
      Duration::from_secs_f64(END)
    } else {
      Duration::ZERO
    };
  let mut ready = false;
  let mut dismiss = None;
  let mut closing = None;
  let mut close = false;
  let mut completed = None;
  loop {
    let now = Instant::now();
    if let Some(kind) = route.key() {
      if kind != "esc" {
        logx::log(&format!(
          "native stroke frame={n} repeat={kind} elapsed_ms={}",
          submitted.elapsed().as_millis()
        ));
        return Ok(End::Repeat(kind));
      }
      close = true;
    }
    if !ready && now >= ready_at {
      if let Some(v) = flight.take() {
        s.root.RemoveVisual(&v)?;
      }
      stage.bg.take();
      p.fade.SetOpacity2(1.)?;
      p.expose(s, hw)?;
      let (x, y) = win::cursor();
      p.pointer(s, hw, Some((x - s.size.x - p.pos.x, y - s.size.y - p.pos.y)))?;
      if p.inside {
        track(hw);
      }
      ready = true;
      logx::log(&format!(
        "native stroke frame={n} ready_ms={} timer_late_us={}",
        submitted.elapsed().as_millis(),
        now.saturating_duration_since(ready_at).as_micros()
      ));
    }
    if let Some(task) = job.as_ref() {
      if let Some(result) = task.poll() {
        completed = Some((task.auto, task.action, result));
        *job = None;
      }
    }
    if ready {
      if let Some((auto, action, result)) = completed.take() {
        p.busy = "";
        p.result = match result {
          Ok(_) if auto => None,
          Ok(_) => Some((action, now + Duration::from_millis(1150))),
          Err(e) => {
            logx::log(&format!("native stroke frame={n} action={action} failed"));
            let text = if e.contains("Буфер обмена") {
              "clip"
            } else if e.contains("Текст не найден") {
              "empty"
            } else {
              "error"
            };
            Some((text, now + Duration::from_secs(3)))
          }
        };
        p.update(s)?;
      }
      if p.result.is_some_and(|(_, at)| now >= at) || p.tip_at.is_some_and(|at| at <= now && p.current.is_empty()) {
        p.update(s)?;
      }
      if p.inside || job.is_some() || timeout.is_zero() {
        dismiss = None;
      } else if now >= *dismiss.get_or_insert(now + timeout) {
        close = true;
      }
    }
    if close && closing.is_none() {
      if !ready || !p.motion {
        return Ok(End::Close);
      }
      let _ = ShowWindow(hw, SW_HIDE);
      p.fade.SetOpacity(&tween(s, 1., 0., 0., EXIT, OUT)?)?;
      let y = p.pos.y as f32;
      p.view
        .SetOffsetY(&tween(s, y, y + if top { -9. } else { 9. } * s.dpi, 0., EXIT, OUT)?)?;
      s.comp.Commit()?;
      closing = Some(now + Duration::from_secs_f64(EXIT));
    }
    if closing.is_some_and(|at| now >= at) {
      logx::log(&format!(
        "native stroke frame={n} closed_ms={}",
        submitted.elapsed().as_millis()
      ));
      return Ok(End::Close);
    }
    let mut m = MSG::default();
    let mut consumed = false;
    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
      consumed = true;
      if matches!(m.message, WM_CLOSE | WM_DISPLAYCHANGE | WM_QUIT) {
        return Ok(End::Close);
      }
      if m.message == WAKE {
        break;
      }
      if m.hwnd != hw || !ready || closing.is_some() {
        DispatchMessageW(&m);
        continue;
      }
      let (x, y) = point(m.lParam);
      let local = (x, y + p.input_box(s.dpi).y - p.pos.y);
      match m.message {
        WM_MOUSEMOVE => {
          if !p.inside {
            track(hw);
          }
          if !p.inside || p.hover != p.hit(s.dpi, local.0, local.1) {
            p.pointer(s, hw, Some(local))?;
          }
        }
        LEAVE => {
          p.pressed = "";
          p.pointer(s, hw, None)?;
        }
        WM_RBUTTONUP => {
          p.menu = !p.menu;
          p.expose(s, hw)?;
          p.pointer(s, hw, Some(local))?;
        }
        WM_LBUTTONDOWN => {
          p.pressed = p.hit(s.dpi, local.0, local.1);
          let _ = SetCapture(hw);
          p.pointer(s, hw, Some(local))?;
        }
        WM_LBUTTONUP => {
          let _ = ReleaseCapture();
          let key = p.hit(s.dpi, local.0, local.1);
          let valid = key == p.pressed;
          p.pressed = "";
          if p.menu {
            p.menu = false;
            p.expose(s, hw)?;
          }
          p.pointer(s, hw, Some(local))?;
          if valid {
            match key {
              "close" => close = true,
              "edit" | "photo" if job.is_none() => return Ok(End::Edit),
              "copy" | "save" | "ocr" | "ai" if job.is_none() => {
                p.busy = key;
                p.result = matches!(key, "ocr" | "ai").then_some(("busy", now + Duration::from_secs(120)));
                p.update(s)?;
                *job = Some(Job::start(app, n, r, key, false));
              }
              _ => {}
            }
          }
        }
        _ => {
          DispatchMessageW(&m);
        }
      }
    }
    if consumed {
      continue;
    }
    let now = Instant::now();
    let mut next = now + Duration::from_secs(2);
    if let Some(end) = closing {
      next = end;
    } else if !ready {
      next = ready_at;
    } else {
      for t in [dismiss, p.tip_at.filter(|at| *at > now), p.result.map(|(_, at)| at)]
        .into_iter()
        .flatten()
      {
        next = next.min(t);
      }
    }
    let wait = next.saturating_duration_since(now);
    let ms = wait.as_micros().div_ceil(1000).min(2000) as u32;
    if ms > 0 {
      let _ = MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
    }
  }
}

unsafe fn track(h: HWND) {
  let mut t = TRACKMOUSEEVENT {
    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
    dwFlags: TME_LEAVE,
    hwndTrack: h,
    ..Default::default()
  };
  let _ = TrackMouseEvent(&mut t);
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reveal_waits_until_the_copy_control_is_clear() {
    assert_eq!(reveal_at(-100.), 0.79);
    let mut last = 0.;
    for width in [6., 7., 50., 200., 1200., 3840., 7680.] {
      let delay = reveal_at(width);
      assert!(delay >= last && delay < 1.);
      let t = inverse(delay as f32, MOVE[0], MOVE[2]);
      assert!(width * (1. - cubic(t, MOVE[1], MOVE[3])) < 6.02);
      last = delay;
    }
  }

  #[test]
  fn plate_and_slot_match_the_editor_across_monitors() {
    let all = area((0, 0), (4000, 2560));
    let monitors = [area((0, 0), (1440, 2560)), area((1440, 659), (4000, 2099))];
    let (b, below) = place(1., all, &monitors, area((1700, 800), (2100, 1200)), "place");
    assert_eq!(b, area((1791, 978), (2009, 1022)));
    assert!(!below);
    assert_eq!(button("photo", 1.), area((6, 5), (55, 39)));
    let (b, below) = place(1., all, &monitors, area((1450, 660), (1460, 670)), "place");
    assert!(below);
    assert_eq!((b.x, b.y), (1450, 669));
    let r = area((120, 550), (1010, 1820));
    assert_eq!(place(1., all, &monitors, r, "bottom").0, area((611, 2444), (829, 2488)));
    assert_eq!(place(1., all, &monitors, r, "top").0.y, 48);
    for dpi in [1., 1.25, 1.5, 1.75, 2.] {
      for pos in ["top", "place", "bottom"] {
        let b = place(dpi, all, &monitors, r, pos).0;
        assert_eq!(b.intersect(monitors[0]), Some(b));
        for id in BUTTONS {
          let hit = button(id, dpi);
          assert_eq!(hit.intersect(R { x: 0, y: 0, ..b }), Some(hit));
        }
      }
    }
  }

  #[test]
  fn cover_uses_only_pixels_inside_the_selected_crop() {
    let mut bg = vec![0xff; 40 * 60 * 4];
    for crop in [
      area((5, 4), (38, 5)),
      area((1, 1), (4, 54)),
      area((11, 12), (12, 13)),
      area((0, 0), (40, 60)),
    ] {
      bg.fill(255);
      for y in crop.y..crop.y + crop.h {
        for x in crop.x..crop.x + crop.w {
          let i = ((y * 40 + x) * 4) as usize;
          bg[i..i + 4].copy_from_slice(&[11, 22, 33, 0]);
        }
      }
      let tile = thumbnail(&bg, 160, crop, button("photo", 1.));
      assert_eq!(tile.len(), 49 * 34 * 4);
      assert!(tile.chunks_exact(4).all(|p| p == [11, 22, 33, 255]));
    }
  }

  #[test]
  fn embedded_sprites_have_all_control_states_and_valid_bounds() {
    let atlas = layout();
    for dpi in [1., 1.25, 1.5, 1.75, 2.] {
      let sh = sheet(dpi).unwrap();
      assert_eq!(sh.dpi, dpi);
      for &[x, y, w, h, _, _] in atlas.data.values() {
        assert!(px(x + w, dpi) as usize * 4 <= sh.stride);
        assert!(px(y + h, dpi) as usize * sh.stride <= sh.pixels.len());
      }
      for id in [
        "base",
        "hover",
        "active",
        "black",
        "white",
        "blackpen",
        "whitepen",
        "one",
        "both",
        "oneocr",
        "bothocr",
        "bothai",
        "tip_copy",
        "tip_save",
        "tip_edit",
        "tip_close",
        "copy",
        "save",
        "changes",
        "written",
        "ai",
        "ocr",
        "clip",
        "empty",
        "error",
        "busy",
      ] {
        assert!(atlas.data.contains_key(id), "{id}");
      }
    }
  }
}
