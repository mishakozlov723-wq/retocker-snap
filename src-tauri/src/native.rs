//! One native scene owns the frozen desktop, selection and thumbnail flight.
pub mod stroke;
use crate::{
  cap::{Frame, R},
  cfg,
  desktop::{self, Device},
  logx, win,
};
use std::sync::{
  atomic::{AtomicIsize, Ordering},
  Mutex,
};
use std::time::{Duration, Instant};
use windows::core::{w, Interface, Result, BOOL};
use windows::Win32::{
  Foundation::*,
  Graphics::{
    Direct3D11::*,
    DirectComposition::*,
    Dxgi::{Common::*, *},
    Gdi::*,
  },
  UI::{HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const CLASS: windows::core::PCWSTR = w!("Retocker.Snap.NativeStage");
const TEST: u32 = WM_APP + 180;
static HWND_NOW: AtomicIsize = AtomicIsize::new(0);
static PRESENTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn presented(n: u64) {
  PRESENTED.store(n, Ordering::Release);
}
static TEST_RECT: Mutex<Option<R>> = Mutex::new(None);

pub fn test_select(s: &str) -> bool {
  let h = win::hwnd_of(HWND_NOW.load(Ordering::Acquire));
  if h.0.is_null() {
    return false;
  }
  let vals: Vec<i32> = s.split(',').filter_map(|s| s.parse().ok()).collect();
  if let [x, y, w, hgt] = vals[..] {
    *TEST_RECT.lock().unwrap_or_else(|e| e.into_inner()) = Some(R { x, y, w, h: hgt });
    return unsafe { PostMessageW(Some(h), TEST, WPARAM(0), LPARAM(0)) }.is_ok();
  }
  false
}

pub fn supported(mode: &str) -> bool {
  mode == "area"
    && cfg::str_("toolbar", "capsule") == "capsule"
    && !cfg::bool_("gray", false)
    && cfg::num("blur", 0.) == 0.
    && matches!(cfg::str_("appear", "fade").as_str(), "wave" | "fade" | "none")
    && matches!(cfg::str_("frame", "solid").as_str(), "solid" | "none")
    && cfg::num("frameGlow", 0.) == 0.
    && cfg::bool_("nativeSelection", true)
}

fn color(key: &str, default: u32) -> u32 {
  let s = cfg::str_(key, "");
  u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap_or(default) & 0xffffff
}

struct Window(HWND);
unsafe extern "system" fn wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
  if m == WM_SETCURSOR {
    let kind = GetWindowLongPtrW(h, GWLP_USERDATA);
    if kind != 0 {
      if let Ok(cursor) = LoadCursorW(None, if kind == 1 { IDC_HAND } else { IDC_ARROW }) {
        SetCursor(Some(cursor));
        return LRESULT(1);
      }
    }
  }
  DefWindowProcW(h, m, w, l)
}
impl Window {
  unsafe fn create(v: R) -> Result<Self> {
    let instance: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?.into();
    let wc = WNDCLASSW {
      lpfnWndProc: Some(wnd_proc),
      hInstance: instance,
      lpszClassName: CLASS,
      hCursor: LoadCursorW(None, IDC_CROSS)?,
      ..Default::default()
    };
    if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
      return Err(windows::core::Error::from_thread());
    }
    let h = CreateWindowExW(
      WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
      CLASS,
      w!("Retocker Snap — DirectComposition"),
      WS_POPUP,
      v.x,
      v.y,
      v.w,
      v.h,
      None,
      None,
      Some(instance),
      None,
    )?;
    let wnd = Self(h);
    win::prepare_selection(h);
    SetWindowPos(h, Some(HWND_TOPMOST), v.x, v.y, v.w, v.h, SWP_NOACTIVATE)?;
    let mut r = RECT::default();
    GetWindowRect(h, &mut r)?;
    if (r.left, r.top, r.right - r.left, r.bottom - r.top) != (v.x, v.y, v.w, v.h) {
      return Err(E_FAIL.into());
    }
    Ok(wnd)
  }
}
impl Drop for Window {
  fn drop(&mut self) {
    let _ = HWND_NOW.compare_exchange(self.0.0 as isize, 0, Ordering::AcqRel, Ordering::Relaxed);
    unsafe {
      let _ = DestroyWindow(self.0);
    }
  }
}

struct Scene {
  hw: Window,
  _target: IDCompositionTarget,
  device: Device,
  comp: IDCompositionDevice,
  root: IDCompositionVisual,
  size: R,
  dpi: f32,
}
impl Scene {
  unsafe fn new(v: R) -> Result<Self> {
    Self::with_device(v, desktop::renderer()?)
  }
  unsafe fn with_device(v: R, device: Device) -> Result<Self> {
    let comp: IDCompositionDevice = DCompositionCreateDevice(&device.gpu.cast::<IDXGIDevice>()?)?;
    let hw = Window::create(v)?;
    let dpi = GetDpiForWindow(hw.0).max(96) as f32 / 96.;
    let target = comp.CreateTargetForHwnd(hw.0, true)?;
    let root = comp.CreateVisual()?;
    target.SetRoot(&root)?;
    Ok(Self {
      hw,
      _target: target,
      device,
      comp,
      root,
      size: v,
      dpi,
    })
  }
  unsafe fn surface(&self, w: i32, h: i32, alpha: bool) -> Result<IDCompositionSurface> {
    self.comp.CreateSurface(
      w as u32,
      h as u32,
      DXGI_FORMAT_B8G8R8A8_UNORM,
      if alpha {
        DXGI_ALPHA_MODE_PREMULTIPLIED
      } else {
        DXGI_ALPHA_MODE_IGNORE
      },
    )
  }
  unsafe fn upload(&self, s: &IDCompositionSurface, w: i32, h: i32, pixels: &[u8]) -> Result<()> {
    if pixels.len() != w as usize * h as usize * 4 {
      return Err(E_INVALIDARG.into());
    }
    let mut off = POINT::default();
    let surface: IDXGISurface = s.BeginDraw(None, &mut off)?;
    let painted = surface.cast::<ID3D11Texture2D>().and_then(|texture| {
      let mut d = D3D11_TEXTURE2D_DESC::default();
      texture.GetDesc(&mut d);
      if off.x < 0 || off.y < 0 || off.x + w > d.Width as i32 || off.y + h > d.Height as i32 {
        return Err(E_FAIL.into());
      }
      let b = D3D11_BOX {
        left: off.x as u32,
        top: off.y as u32,
        front: 0,
        right: (off.x + w) as u32,
        bottom: (off.y + h) as u32,
        back: 1,
      };
      self
        .device
        .ctx
        .UpdateSubresource(&texture, 0, Some(&b), pixels.as_ptr().cast(), w as u32 * 4, 0);
      Ok(())
    });
    drop(surface);
    s.EndDraw()?;
    painted
  }
  unsafe fn foreground(&self, v: &IDCompositionVisual) -> Result<()> {
    // With no reference sibling, FALSE appends at the front of the stack.
    // Keep the opaque desktop behind the tint, clipping layers and tools.
    self.root.AddVisual(v, false, None)
  }
  unsafe fn visual(&self, s: &IDCompositionSurface) -> Result<IDCompositionVisual> {
    let v = self.comp.CreateVisual()?;
    v.SetContent(s)?;
    self.foreground(&v)?;
    Ok(v)
  }
  unsafe fn fill(&self, color: u32, w: f32, h: f32) -> Result<IDCompositionVisual> {
    let s = self.surface(1, 1, true)?;
    self.upload(&s, 1, 1, &color.to_le_bytes())?;
    let v = self.visual(&s)?;
    scale(&self.comp, &v, w, h)?;
    Ok(v)
  }
  unsafe fn opacity(&self, v: &IDCompositionVisual, alpha: f32) -> Result<IDCompositionEffectGroup> {
    let effect = self.comp.CreateEffectGroup()?;
    effect.SetOpacity2(alpha)?;
    v.SetEffect(&effect)?;
    Ok(effect)
  }
  unsafe fn clip(&self, v: &IDCompositionVisual) -> Result<IDCompositionRectangleClip> {
    let clip = self.comp.CreateRectangleClip()?;
    rect(&clip, None, 0., 0.)?;
    v.SetClip(&clip)?;
    Ok(clip)
  }
}

unsafe fn rect(c: &IDCompositionRectangleClip, r: Option<R>, pad: f32, radius: f32) -> Result<()> {
  let r = r.unwrap_or(R { x: 0, y: 0, w: 0, h: 0 });
  let pad = if r.w > 0 && r.h > 0 { pad } else { 0. };
  let d = radius.min((r.w.min(r.h) as f32 * 0.5 + pad).max(0.));
  c.SetLeft2(r.x as f32 - pad)?;
  c.SetTop2(r.y as f32 - pad)?;
  c.SetRight2((r.x + r.w) as f32 + pad)?;
  c.SetBottom2((r.y + r.h) as f32 + pad)?;
  c.SetTopLeftRadiusX2(d)?;
  c.SetTopLeftRadiusY2(d)?;
  c.SetBottomLeftRadiusX2(d)?;
  c.SetBottomLeftRadiusY2(d)?;
  c.SetTopRightRadiusX2(d)?;
  c.SetTopRightRadiusY2(d)?;
  c.SetBottomRightRadiusX2(d)?;
  c.SetBottomRightRadiusY2(d)
}
unsafe fn offset(v: &IDCompositionVisual, x: f32, y: f32) -> Result<()> {
  v.SetOffsetX2(x)?;
  v.SetOffsetY2(y)
}
unsafe fn scale(comp: &IDCompositionDevice, v: &IDCompositionVisual, x: f32, y: f32) -> Result<()> {
  let t = comp.CreateScaleTransform()?;
  t.SetScaleX2(x)?;
  t.SetScaleY2(y)?;
  v.SetTransform(&t)
}
unsafe fn ease(comp: &IDCompositionDevice, value: f32, seconds: f64) -> Result<IDCompositionAnimation> {
  // 1 - (1-t)^3. DWM samples the timeline independently of the UI threads.
  let a = comp.CreateAnimation()?;
  let k = 1. / seconds as f32;
  a.AddCubic(0., 0., 3. * value * k, -3. * value * k * k, value * k * k * k)?;
  a.End(seconds, value)?;
  Ok(a)
}
unsafe fn dim(scene: &Scene, x: i32, y: i32) -> Result<()> {
  let mut enabled = BOOL(1);
  let _ = SystemParametersInfoW(
    SPI_GETCLIENTAREAANIMATION,
    0,
    Some((&mut enabled as *mut BOOL).cast()),
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
  );
  let mode = if enabled.as_bool() {
    cfg::str_("appear", "fade")
  } else {
    "none".into()
  };
  let dim = (cfg::num("dim", 45.).clamp(0., 100.) / 100.) as f32;
  let color = color("dimColor", 0) | 0xff000000;
  let secs = cfg::num("appearMs", 160.).clamp(40., 2000.) / 1000.;
  let (w, h) = (scene.size.w, scene.size.h);
  let (v, t) = if mode == "wave" {
    // A small antialiased disc, enlarged by a compositor transform.
    const N: i32 = 512;
    let mut disc = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
      for x in 0..N {
        let d = ((x as f32 - 255.5).powi(2) + (y as f32 - 255.5).powi(2)).sqrt();
        let a = (255.5 - d).clamp(0., 1.);
        for b in color.to_le_bytes() {
          disc.push((b as f32 * a) as u8);
        }
      }
    }
    let s = scene.surface(N, N, true)?;
    scene.upload(&s, N, N, &disc)?;
    let v = scene.visual(&s)?;
    offset(&v, (x - 256) as f32, (y - 256) as f32)?;
    let t = scene.comp.CreateScaleTransform()?;
    t.SetCenterX2(256.)?;
    t.SetCenterY2(256.)?;
    let radius = (x.max(w - x) as f32).hypot(y.max(h - y) as f32) + 8.;
    let curve = ease(&scene.comp, radius / 254., secs * 1.6)?;
    t.SetScaleX(&curve)?;
    t.SetScaleY(&curve)?;
    v.SetTransform(&t)?;
    (v, secs * 1.6)
  } else {
    (scene.fill(color, w as f32, h as f32)?, secs)
  };
  let alpha = scene.opacity(&v, dim)?;
  if mode != "none" {
    alpha.SetOpacity(&ease(&scene.comp, dim, t)?)?;
  }
  Ok(())
}

// Tiny CPU tiles for the text label and optional pixel lens. Never redraw
// the desktop or make a GPU readback in response to pointer movement.
struct Tile {
  pixels: Frame,
  surface: IDCompositionSurface,
  visual: IDCompositionVisual,
  dc: HDC,
  font: HFONT,
  old_font: HGDIOBJ,
  old_bitmap: HGDIOBJ,
}
impl Tile {
  unsafe fn new(scene: &Scene, w: i32, h: i32) -> Result<Self> {
    let surface = scene.surface(w, h, true)?;
    let visual = scene.visual(&surface)?;
    let pixels = Frame::allocate(R { x: 0, y: 0, w, h }, vec![]).map_err(|_| E_FAIL)?;
    let dc = CreateCompatibleDC(None);
    if dc.is_invalid() {
      return Err(E_FAIL.into());
    }
    let font = CreateFontW(
      -(12. * scene.dpi).round() as i32,
      0,
      0,
      0,
      600,
      0,
      0,
      0,
      DEFAULT_CHARSET,
      OUT_DEFAULT_PRECIS,
      CLIP_DEFAULT_PRECIS,
      ANTIALIASED_QUALITY,
      0,
      w!("Segoe UI"),
    );
    let old_font = SelectObject(dc, HGDIOBJ(font.0));
    let old_bitmap = SelectObject(dc, HGDIOBJ(pixels.bitmap().0));
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(0xffffff));
    let mut tile = Self {
      pixels,
      surface,
      visual,
      dc,
      font,
      old_font,
      old_bitmap,
    };
    tile.pixels.words_mut().fill(0);
    tile.publish(scene)?;
    tile.hide()?;
    Ok(tile)
  }
  unsafe fn caption(&mut self, text: &str, y: i32) {
    let (w, h) = (self.pixels.w, self.pixels.h);
    let mut r = RECT {
      left: 0,
      top: y,
      right: w,
      bottom: h,
    };
    let pixels = &mut self.pixels.words_mut()[(w * y) as usize..];
    pixels.fill(0x00191b21);
    let mut t: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(
      self.dc,
      &mut t,
      &mut r,
      DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let _ = GdiFlush();
    let radius = ((h - y) / 4).max(1);
    for (i, p) in pixels.iter_mut().enumerate() {
      let (xx, yy) = (i as i32 % w, i as i32 / w);
      let dx = (radius - 1 - xx.min(w - 1 - xx)).max(0);
      let dy = (radius - 1 - yy.min(h - y - 1 - yy)).max(0);
      if dx * dx + dy * dy > radius * radius {
        *p = 0
      } else {
        *p |= 0xff000000
      }
    }
  }
  unsafe fn publish(&self, s: &Scene) -> Result<()> {
    s.upload(&self.surface, self.pixels.w, self.pixels.h, self.pixels.bgrx())
  }
  unsafe fn hide(&self) -> Result<()> {
    offset(&self.visual, -10000., -10000.)
  }
  unsafe fn place(&self, s: &Scene, x: i32, y: i32) -> Result<()> {
    offset(
      &self.visual,
      x.clamp(0, (s.size.w - self.pixels.w).max(0)) as f32,
      y.clamp(0, (s.size.h - self.pixels.h).max(0)) as f32,
    )
  }
}
impl Drop for Tile {
  fn drop(&mut self) {
    unsafe {
      SelectObject(self.dc, self.old_bitmap);
      SelectObject(self.dc, self.old_font);
      let _ = DeleteObject(HGDIOBJ(self.font.0));
      let _ = DeleteDC(self.dc);
    }
  }
}

struct Lens {
  tile: Tile,
  size: i32,
  zoom: i32,
  hex: bool,
  round: bool,
}
impl Lens {
  unsafe fn new(s: &Scene) -> Result<Self> {
    let size = (cfg::num("magSize", 120.).clamp(50., 300.) as f32 * s.dpi) as i32;
    let zoom = cfg::num("magZoom", 8.).clamp(2., 40.) as i32;
    let hex = cfg::bool_("hex", true);
    let w = if hex { size.max((158. * s.dpi) as i32) } else { size };
    let h = if hex { size + (28. * s.dpi) as i32 } else { size };
    Ok(Self {
      tile: Tile::new(s, w, h)?,
      size,
      zoom,
      hex,
      round: cfg::str_("magShape", "circle") == "circle",
    })
  }
  unsafe fn draw(&mut self, s: &Scene, f: &Frame, x: i32, y: i32) -> Result<()> {
    let (n, z, w, h) = (self.size, self.zoom, self.tile.pixels.w, self.tile.pixels.h);
    let dst = self.tile.pixels.words_mut();
    let pixel = |x: i32, y: i32| {
      let i = ((y.clamp(0, f.h - 1) * f.w + x.clamp(0, f.w - 1)) * 4) as usize;
      u32::from_le_bytes(f.bgrx()[i..i + 4].try_into().unwrap()) | 0xff000000
    };
    dst.fill(0);
    for j in 0..n {
      for i in 0..n {
        let (dx, dy) = (i - n / 2, j - n / 2);
        let d = if self.round {
          dx * dx + dy * dy
        } else {
          dx.abs().max(dy.abs()).pow(2)
        };
        if d > (n / 2).pow(2) {
          continue;
        }
        let (u, v) = (dx + z / 2, dy + z / 2);
        let mut c = pixel(x + u.div_euclid(z), y + v.div_euclid(z));
        if u % z == 0 || v % z == 0 {
          c = 0xff000000 | ((c & 0xfefefe) >> 1);
        }
        if d > (n / 2 - 2).pow(2) || dx.abs().max(dy.abs()) == z / 2 {
          c = 0xffffffff
        }
        dst[(j * w + i + (w - n) / 2) as usize] = c;
      }
    }
    if self.hex {
      self.tile.caption(
        &format!("#{:06X}    {}, {}", pixel(x, y) & 0xffffff, x, y),
        n + (5. * s.dpi) as i32,
      );
    }
    self.tile.publish(s)?;
    self.tile.place(
      s,
      if x + w + 30 > s.size.w { x - w - 24 } else { x + 24 },
      if y + h + 30 > s.size.h { y - h - 24 } else { y + 24 },
    )
  }
}

struct Selection {
  bg: IDCompositionSurface,
  cut: IDCompositionRectangleClip,
  edge: IDCompositionRectangleClip,
  shadow: IDCompositionRectangleClip,
  hover: IDCompositionEffectGroup,
  radius: f32,
  width: f32,
  shadow_width: f32,
  label: Option<Tile>,
  inside: bool,
  measured: (i32, i32),
  lens: Option<Lens>,
  cross: Option<(IDCompositionVisual, IDCompositionVisual)>,
}
// DirectComposition rounds half-pixel clip boundaries in the same direction.
// Snap the padding once so opposite edges have the same physical thickness.
fn stroke_width(logical: f64, dpi: f32) -> f32 {
  if logical <= 0. {
    return 0.;
  }
  (logical.min(15.) as f32 * dpi).round().max(1.)
}

// Keep the outside stroke on screen. Only inset the visual clips, never
// the coordinates used for the size label, clipboard or saved image.
fn outline_inner(r: R, desktop: R, monitors: &[R], width: i32) -> R {
  if width == 0 {
    return r;
  }
  let bounds = monitors.iter().copied().find(|m| m.intersect(r) == Some(r)).unwrap_or(desktop);
  r.intersect(R {
    x: bounds.x + width,
    y: bounds.y + width,
    w: bounds.w - 2 * width,
    h: bounds.h - 2 * width,
  })
  .unwrap_or(r)
}

impl Selection {
  unsafe fn new(s: &Scene, x: i32, y: i32) -> Result<Self> {
    let (w, h) = (s.size.w, s.size.h);
    let bg = s.surface(w, h, false)?;
    s.visual(&bg)?;
    dim(s, x, y)?;
    let frame_color = color("frameColor", 0xffffff);
    let stroke = |c| -> Result<IDCompositionRectangleClip> {
      let v = s.fill(c, w as f32, h as f32)?;
      let holder = s.comp.CreateVisual()?;
      s.root.RemoveVisual(&v)?;
      holder.AddVisual(&v, true, None)?;
      s.foreground(&holder)?;
      s.clip(&holder)
    };
    let shadow = stroke(0x55000000)?;
    let edge = stroke(0xff000000 | frame_color)?;
    let cut = s.clip(&s.visual(&bg)?)?;
    let hover_visual = s.fill(0xff000000 | color("dimColor", 0), w as f32, h as f32)?;
    let holder = s.comp.CreateVisual()?;
    s.root.RemoveVisual(&hover_visual)?;
    holder.AddVisual(&hover_visual, true, None)?;
    holder.SetClip(&cut)?;
    s.foreground(&holder)?;
    let hover = s.opacity(&holder, 0.)?;
    let width = if cfg::str_("frame", "solid") == "solid" {
      stroke_width(cfg::num("frameW", 1.5), s.dpi)
    } else {
      0.
    };
    let shadow_width = if width > 0. && cfg::bool_("frameShadow", true) {
      1.
    } else {
      0.
    };
    let cross = if cfg::bool_("cross", true) {
      let style = cfg::str_("crossStyle", "line");
      let [b, g, r, _] = if style == "color" { frame_color } else { 0xffffff }.to_le_bytes();
      let channel = |v: u8| (v as u32 * 102 / 255) as u8;
      let c = u32::from_le_bytes([channel(b), channel(g), channel(r), 102]);
      let line = |horizontal: bool| -> Result<_> {
        let len = if horizontal { w } else { h };
        let (ww, hh) = if horizontal { (len, 1) } else { (1, len) };
        let surf = s.surface(ww, hh, true)?;
        let pixels: Vec<u8> = (0..len)
          .flat_map(|i| {
            if style == "dash" && i % 10 >= 5 {
              [0; 4]
            } else {
              c.to_le_bytes()
            }
          })
          .collect();
        s.upload(&surf, ww, hh, &pixels)?;
        s.visual(&surf)
      };
      Some((line(true)?, line(false)?))
    } else {
      None
    };
    let label_mode = cfg::str_("sizeLabel", "corner");
    let label = if label_mode != "off" {
      Some(Tile::new(s, (104. * s.dpi) as i32, (22. * s.dpi) as i32)?)
    } else {
      None
    };
    let lens = if cfg::bool_("mag", true) {
      Some(Lens::new(s)?)
    } else {
      None
    };
    Ok(Self {
      bg,
      cut,
      edge,
      shadow,
      hover,
      radius: cfg::num("frameR", 4.).clamp(0., 100.) as f32 * s.dpi,
      width,
      shadow_width,
      cross,
      label,
      inside: label_mode == "inside",
      measured: (0, 0),
      lens,
    })
  }
  unsafe fn update(&mut self, s: &Scene, f: &Frame, monitors: &[R], r: Option<R>, hover: bool, x: i32, y: i32) -> Result<()> {
    let desktop = R { x: 0, y: 0, w: f.w, h: f.h };
    let inner = r.map(|area| outline_inner(area, desktop, monitors, self.width as i32));
    rect(&self.cut, inner, 0., self.radius)?;
    let border = inner.filter(|_| self.width > 0.);
    rect(&self.edge, border, self.width, self.radius + self.width)?;
    let pad = self.width + self.shadow_width;
    rect(
      &self.shadow,
      border.filter(|_| self.shadow_width > 0.),
      pad,
      self.radius + pad,
    )?;
    self.hover.SetOpacity2(if hover {
      cfg::num("dim", 45.).clamp(0., 100.) as f32 * 0.004
    } else {
      0.
    })?;
    if let Some((a, b)) = &self.cross {
      offset(a, 0., y as f32)?;
      offset(b, x as f32, 0.)?;
    }
    if let Some(l) = &mut self.lens {
      l.draw(s, f, x, y)?;
    }
    if let Some(label) = &mut self.label {
      if let Some(r) = r.filter(|r| r.w > 1 && r.h > 1) {
        if self.measured != (r.w, r.h) {
          label.caption(&format!("{} × {}", r.w, r.h), 0);
          label.publish(s)?;
          self.measured = (r.w, r.h);
        }
        let (w, h) = (label.pixels.w, label.pixels.h);
        if self.inside && r.w > w + 12 && r.h > h + 12 {
          label.place(s, r.x + r.w - w - 6, r.y + r.h - h - 6)?
        } else {
          label.place(s, r.x, if r.y > h + 6 { r.y - h - 6 } else { r.y + 6 })?
        }
      } else {
        label.hide()?
      }
    }
    s.comp.Commit()
  }
}

fn point(l: LPARAM) -> (i32, i32) {
  (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
}
fn contains(r: R, x: i32, y: i32) -> bool {
  x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}
fn area(a: (i32, i32), b: (i32, i32)) -> R {
  R {
    x: a.0.min(b.0),
    y: a.1.min(b.1),
    w: a.0.abs_diff(b.0) as i32,
    h: a.1.abs_diff(b.1) as i32,
  }
}

pub struct Hold {
  scene: Scene,
  bg: Option<IDCompositionSurface>,
}
impl Hold {
  // Stay responsive until the WebView has the crop. Never leave a window
  // above the desktop if the renderer crashes or another request wins.
  pub fn handoff(&self, n: u64) {
    let now = Instant::now();
    unsafe {
      let hw = self.scene.hw.0;
      while PRESENTED.load(Ordering::Acquire) != n && now.elapsed() < Duration::from_millis(1200) {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, Some(hw), 0, 0, PM_REMOVE).as_bool() {
          if m.message == WM_CLOSE {
            return;
          }
          DispatchMessageW(&m);
        }
        let _ = MsgWaitForMultipleObjectsEx(None, 4, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
      }
    }
  }
}

// The hidden window and its visuals stay on the eventual input thread.
// No animation starts until the first Commit with the fresh desktop pixels.
pub struct Prepared {
  scene: Scene,
  drawing: Selection,
  scene_us: u128,
  layers_us: u128,
}

pub fn prepare(v: R) -> Result<Prepared> {
  let t = Instant::now();
  unsafe {
    let scene = Scene::new(v)?;
    let scene_us = t.elapsed().as_micros();
    let (cx, cy) = win::cursor();
    let drawing = Selection::new(&scene, cx - v.x, cy - v.y)?;
    Ok(Prepared { scene, drawing, scene_us, layers_us: t.elapsed().as_micros() - scene_us })
  }
}

// Run the first composition on a tiny synthetic frame. Never show this HWND,
// request desktop pixels, grab focus or keep a monitor-sized surface at idle.
pub fn warm_selection(device: Device) {
  let t = Instant::now();
  let result = unsafe { prime_scene(device) };
  logx::log(&format!("selection prime ok={} elapsed_ms={}", u8::from(result.is_ok()), t.elapsed().as_millis()));
}

unsafe fn prime_scene(device: Device) -> Result<()> {
  let v = R { x: 0, y: 0, w: 96, h: 96 };
  let mut frame = Frame::allocate(v, vec![]).map_err(|_| E_FAIL)?;
  frame.words_mut().fill(0xff303030);
  let scene = Scene::with_device(v, device)?;
  let mut drawing = Selection::new(&scene, 48, 48)?;
  scene.upload(&drawing.bg, v.w, v.h, frame.bgrx())?;
  drawing.update(&scene, &frame, &[v], None, true, 48, 48)?;
  scene.comp.WaitForCommitCompletion()
}

pub fn select(
  prepared: Prepared,
  n: u64,
  started: Instant,
  f: &Frame,
  windows: &[R],
  monitors: &[R],
  last: Option<R>,
  on_shown: impl FnOnce(),
) -> Result<Option<(R, Hold)>> {
  unsafe {
    let v = R {
      x: f.x,
      y: f.y,
      w: f.w,
      h: f.h,
    };
    let all = R { x: 0, y: 0, ..v };
    let Prepared { scene, mut drawing, scene_us, layers_us } = prepared;
    if scene.size != v || cap_bounds() != v { return Err(E_FAIL.into()); }
    let h = scene.hw.0;
    let snap = cfg::bool_("snapWin", true);
    let under = |x: i32, y: i32| {
      let mon = monitors.iter().copied().find(|r| contains(*r, x, y)).unwrap_or(all);
      let win = windows
        .iter()
        .copied()
        .find(|r| snap && contains(*r, x, y))
        .and_then(|r| r.intersect(all));
      (
        win.unwrap_or(mon),
        win.filter(|r| r.w as i64 * r.h as i64 * 10 < mon.w as i64 * mon.h as i64 * 9),
      )
    };
    let (cx, cy) = win::cursor();
    let (x, y) = (cx - v.x, cy - v.y);
    let upload = Instant::now();
    scene.upload(&drawing.bg, v.w, v.h, f.bgrx())?;
    let upload_us = upload.elapsed().as_micros();
    let first = Instant::now();
    drawing.update(&scene, f, monitors, under(x, y).1, true, x, y)?;
    let first_us = first.elapsed().as_micros();
    // The full first tree has been submitted atomically. Show the unredirected
    // window now so Windows can present it while the input loop is running.
    HWND_NOW.store(h.0 as isize, Ordering::Release);
    let timing = win::show_selection(h);
    if !timing.focused {
      return Err(E_FAIL.into());
    }
    let shown = Instant::now();
    logx::log(&format!(
      "native frame={n} renderer=dcomp capture_to_show_ms={} present_us={} focus_us={} focused=1 scene_us={scene_us} layers_us={layers_us} upload_us={upload_us} first_commit_us={first_us}",
      shown.duration_since(started).as_millis(),
      timing.present_us,
      timing.focus_us
    ));
    on_shown();
    // No animation timer. The compositor keeps running even if the
    // dispatcher is idle. Input events only change the selection clip.
    let mut anchor = None;
    let mut moves = 0;
    let mut worst = 0;
    if SetTimer(Some(h), 1, 250, None) == 0 {
      return Err(E_FAIL.into());
    }
    let selected = loop {
      let mut m = MSG::default();
      let status = GetMessageW(&mut m, Some(h), 0, 0).0;
      if status <= 0 {
        break None;
      }
      let (x, y) = point(m.lParam);
      match m.message {
        WM_TIMER => {
          if !win::is_front(h) || !IsWindowVisible(h).as_bool() || cap_bounds() != v {
            break None;
          }
        }
        WM_CLOSE | WM_RBUTTONDOWN | WM_DISPLAYCHANGE | WM_CANCELMODE => break None,
        WM_KEYDOWN => {
          let ctrl = GetKeyState(17) < 0;
          match m.wParam.0 {
            27 => break None,
            13 | 32 => {
              let (x, y) = win::cursor();
              break Some(under(x - v.x, y - v.y).0);
            }
            65 if ctrl => break Some(all),
            76 if ctrl => {
              if let Some(r) = last.and_then(|r| r.intersect(all)) {
                break Some(r);
              }
            }
            _ => {}
          }
        }
        TEST => {
          if let Some(r) = TEST_RECT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .and_then(|r| r.intersect(all))
          {
            break Some(r);
          }
        }
        WM_LBUTTONDOWN => {
          anchor = Some((x, y));
          let _ = SetCapture(h);
        }
        WM_LBUTTONUP => {
          if let Some(a) = anchor {
            let _ = ReleaseCapture();
            let r = area(a, (x, y));
            break if r.w < 3 || r.h < 3 {
              Some(under(x, y).0)
            } else {
              r.intersect(all)
            };
          }
        }
        WM_MOUSEMOVE => {
          let r = if let Some(a) = anchor {
            area(a, (x, y)).intersect(all)
          } else {
            under(x, y).1
          };
          let t = Instant::now();
          drawing.update(&scene, f, monitors, r, anchor.is_none(), x, y)?;
          worst = worst.max(t.elapsed().as_micros());
          moves += 1;
        }
        _ => {
          DispatchMessageW(&m);
        }
      }
    };
    HWND_NOW.store(0, Ordering::Release);
    let _ = KillTimer(Some(h), 1);
    if anchor.is_some() {
      let _ = ReleaseCapture();
    }
    logx::log(&format!(
      "native frame={n} selected={} input_ms={} updates={moves} max_commit_us={worst}",
      selected.is_some(),
      shown.elapsed().as_millis()
    ));
    if let Some(r) = selected {
      Ok(Some((
        r,
        Hold {
          scene,
          bg: Some(drawing.bg),
        },
      )))
    } else {
      if win::is_front(h) {
        win::give_focus_back(h);
      }
      Ok(None)
    }
  }
}
fn cap_bounds() -> R {
  crate::cap::virtual_screen()
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn outline_stays_on_the_selected_monitor_without_clipping_spanning_drags() {
    let desktop = area((0, 0), (4000, 2560));
    let monitors = [area((0, 0), (1440, 2560)), area((1440, 659), (4000, 2099))];
    let inner = outline_inner(monitors[1], desktop, &monitors, 1);
    assert_eq!(inner, area((1441, 660), (3999, 2098)));
    let across = area((1080, 900), (2030, 1300));
    assert_eq!(outline_inner(across, desktop, &monitors, 2), across);
    assert_eq!(outline_inner(desktop, desktop, &monitors, 0), desktop);
  }

  #[test]
  fn thin_outline_survives_pixel_rounding_on_all_sides() {
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
      assert_eq!(stroke_width(0., scale), 0.);
      assert_eq!(stroke_width(0.5, scale), 1.);
      for half_steps in 1..=10 {
        let width = stroke_width(half_steps as f64 / 2., scale);
        assert!(width >= 1. && width.fract() == 0.);
      }
    }
    assert_eq!(stroke_width(1.5, 2.), 3.);
  }

  #[test]
  fn drag_all_directions_and_clip() {
    let a = area((44, 66), (2, 3));
    assert_eq!(a, area((2, 66), (44, 3)));
    assert_eq!(
      a,
      R {
        x: 2,
        y: 3,
        w: 42,
        h: 63
      }
    );
    assert!(!contains(a, 44, 65));
    assert!(contains(a, 43, 65));
  }
}
