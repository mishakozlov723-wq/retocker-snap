//! Capture into a top-down DIB. The DIB itself is the frozen frame.
//! The overlay, BMP fallback and crop readers borrow it under FRAME.
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::Instant;

use serde::Serialize;
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Dib {
  bitmap: HBITMAP,
  bits: NonNull<u8>,
  len: usize,
}

// SAFETY: the bitmap is exclusively owned, never selected into a DC across
// threads. Each write finishes with GdiFlush and DC teardown before transfer.
// FRAME serializes readers; a new grab removes the bitmap before modifying it.
unsafe impl Send for Dib {}

impl Drop for Dib {
  fn drop(&mut self) {
    unsafe { let _ = DeleteObject(HGDIOBJ(self.bitmap.0)); }
  }
}

pub struct Frame {
  pub x: i32,
  pub y: i32,
  pub w: i32,
  pub h: i32,
  layout: Vec<Mon>,
  dib: Dib,
}

/// The current frozen frame and a number that changes with every new one.
pub static FRAME: Mutex<Option<(u64, Frame)>> = Mutex::new(None);

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct R {
  pub x: i32,
  pub y: i32,
  pub w: i32,
  pub h: i32,
}

pub fn virtual_screen() -> R {
  unsafe {
    R {
      x: GetSystemMetrics(SM_XVIRTUALSCREEN),
      y: GetSystemMetrics(SM_YVIRTUALSCREEN),
      w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
      h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
    }
  }
}

impl R {
  pub fn intersect(self, other: R) -> Option<R> {
    let x = self.x.max(other.x);
    let y = self.y.max(other.y);
    let right = self.x.saturating_add(self.w).min(other.x.saturating_add(other.w));
    let bottom = self.y.saturating_add(self.h).min(other.y.saturating_add(other.h));
    if right <= x || bottom <= y { return None; }
    Some(R { x, y, w: right - x, h: bottom - y })
  }
}

impl Frame {
  pub(crate) fn allocate(v: R, layout: Vec<Mon>) -> Result<Self, String> {
    if v.w <= 0 || v.h <= 0 { return Err("no screen".into()); }
    let bytes = v.w as u64 * v.h as u64 * 4;
    if bytes > isize::MAX as u64 || bytes > (u32::MAX - 54) as u64 {
      return Err("desktop too large".into());
    }
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
      biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
      biWidth: v.w,
      biHeight: -v.h,
      biPlanes: 1,
      biBitCount: 32,
      biCompression: BI_RGB.0,
      ..Default::default()
    };
    unsafe {
      let mut ptr = std::ptr::null_mut();
      let bitmap = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut ptr, None, 0)
        .map_err(|e| format!("CreateDIBSection: {e}"))?;
      let Some(bits) = NonNull::new(ptr.cast::<u8>()) else {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        return Err("empty DIB".into());
      };
      // Initialize even gaps between monitors. Rebuild when their layout changes.
      bits.as_ptr().write_bytes(0, bytes as usize);
      let dib = Dib { bitmap, bits, len: bytes as usize };
      Ok(Self { x: v.x, y: v.y, w: v.w, h: v.h, layout, dib })
    }
  }

  /// GDI's fourth byte is unspecified. The readers force it opaque while
  /// copying to WebView2, exporting a crop or building a fallback BMP.
  pub fn bgrx(&self) -> &[u8] {
    // SAFETY: allocation is initialized, unselected, and alive through &self.
    unsafe { std::slice::from_raw_parts(self.dib.bits.as_ptr(), self.dib.len) }
  }

  fn matches(&self, v: R, layout: &[Mon]) -> bool {
    (self.x, self.y, self.w, self.h) == (v.x, v.y, v.w, v.h) && !layout.is_empty() && self.layout == layout
  }

  #[cfg(test)]
  fn blit(&mut self, src: HDC) -> Result<(), String> {
    self.blit_area(src, R { x: self.x, y: self.y, w: self.w, h: self.h })
  }

  fn blit_area(&mut self, src: HDC, area: R) -> Result<(), String> {
    unsafe {
      let dc = CreateCompatibleDC(Some(src));
      if dc.is_invalid() { return Err("CreateCompatibleDC failed".into()); }
      let old = SelectObject(dc, HGDIOBJ(self.dib.bitmap.0));
      if old.is_invalid() {
        let _ = DeleteDC(dc);
        return Err("SelectObject failed".into());
      }
      let result = BitBlt(dc, area.x-self.x, area.y-self.y, area.w, area.h, Some(src), area.x, area.y, SRCCOPY | CAPTUREBLT);
      SelectObject(dc, old);
      let flushed = GdiFlush().as_bool();
      let _ = DeleteDC(dc);
      result.map_err(|e| format!("BitBlt: {e}"))?;
      if !flushed { return Err("GdiFlush failed".into()); }
      Ok(())
    }
  }

  // DIB sections have DWORD-aligned scanlines and a 32-bit pixel stride.
  pub(crate) fn words_mut(&mut self) -> &mut [u32] {
    let p = self.dib.bits.as_ptr().cast::<u32>();
    assert!(p.is_aligned());
    unsafe { std::slice::from_raw_parts_mut(p, self.dib.len / 4) }
  }

  pub(crate) fn bitmap(&self) -> HBITMAP { self.dib.bitmap }

  pub(crate) fn refresh(&mut self) -> Result<(), String> {
    self.refresh_area(R { x:self.x, y:self.y, w:self.w, h:self.h })
  }

  pub(crate) fn refresh_area(&mut self, area: R) -> Result<(), String> {
    let bounds=R { x:self.x, y:self.y, w:self.w, h:self.h };
    if bounds.intersect(area)!=Some(area) { return Err("display changed".into()); }
    unsafe {
      let src = GetDC(None);
      if src.is_invalid() { return Err("GetDC failed".into()); }
      let result = self.blit_area(src, area);
      ReleaseDC(None, src);
      result
    }
  }
}

pub struct Capture {
  pub reused: bool,
  pub retried: bool,
  pub alloc_us: u128,
  pub blit_us: u128,
}

pub fn grab(v: R, layout: &[Mon], previous: Option<Frame>) -> Result<(Frame, Capture), String> {
  capture_with(v, layout, previous, Frame::refresh)
}

/// Always refresh the pixels, even for an identical desktop geometry. Only
/// the storage survives a capture. A failed refresh never publishes old data.
pub(crate) fn capture_with(
  v: R,
  layout: &[Mon],
  previous: Option<Frame>,
  mut fill: impl FnMut(&mut Frame) -> Result<(), String>,
) -> Result<(Frame, Capture), String> {
  let start = Instant::now();
  let cached = previous.filter(|f| f.matches(v, layout));
  let mut timing = Capture { reused: cached.is_some(), retried: false, alloc_us: 0, blit_us: 0 };
  let mut frame = match cached {
    Some(f) => f,
    None => Frame::allocate(v, layout.to_vec())?,
  };
  timing.alloc_us = start.elapsed().as_micros();
  loop {
    let blit = Instant::now();
    let result = fill(&mut frame);
    timing.blit_us += blit.elapsed().as_micros();
    match result {
      Ok(()) => return Ok((frame, timing)),
      Err(e) if !timing.reused => return Err(e),
      Err(_) => {
        let alloc = Instant::now();
        drop(frame);
        frame = Frame::allocate(v, layout.to_vec())?;
        timing.alloc_us += alloc.elapsed().as_micros();
        timing.reused = false;
        timing.retried = true;
      }
    }
  }
}

fn append_opaque(out: &mut Vec<u8>, src: &[u8]) {
  debug_assert_eq!(src.len() % 4, 0);
  out.extend(src.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, _]| [b, g, r, 255]));
}

/// the frame as a 32-bit top-down BMP (what the overlay's <img> loads)
pub fn bmp(f: &Frame) -> Vec<u8> {
  let data = f.bgrx().len() as u32;
  let mut b = Vec::with_capacity(54 + f.bgrx().len());
  b.extend_from_slice(b"BM");
  b.extend_from_slice(&(54 + data).to_le_bytes());
  b.extend_from_slice(&0u32.to_le_bytes());
  b.extend_from_slice(&54u32.to_le_bytes());
  b.extend_from_slice(&40u32.to_le_bytes());
  b.extend_from_slice(&f.w.to_le_bytes());
  b.extend_from_slice(&(-f.h).to_le_bytes());
  b.extend_from_slice(&1u16.to_le_bytes());
  b.extend_from_slice(&32u16.to_le_bytes());
  b.extend_from_slice(&0u32.to_le_bytes());
  b.extend_from_slice(&data.to_le_bytes());
  b.extend_from_slice(&2835u32.to_le_bytes());
  b.extend_from_slice(&2835u32.to_le_bytes());
  b.extend_from_slice(&0u32.to_le_bytes());
  b.extend_from_slice(&0u32.to_le_bytes());
  append_opaque(&mut b, f.bgrx());
  b
}

/// a piece of the frame (rect in frame pixels), clamped to the frame
pub fn crop(f: &Frame, r: R) -> Option<(u32, u32, Vec<u8>)> {
  let x0 = r.x.clamp(0, f.w);
  let y0 = r.y.clamp(0, f.h);
  let x1 = r.x.saturating_add(r.w).clamp(0, f.w);
  let y1 = r.y.saturating_add(r.h).clamp(0, f.h);
  if x1 - x0 < 1 || y1 - y0 < 1 {
    return None;
  }
  let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
  let mut out = Vec::with_capacity(w * h * 4);
  for y in y0 as usize..y1 as usize {
    let s = (y * f.w as usize + x0 as usize) * 4;
    append_opaque(&mut out, &f.bgrx()[s..s + w * 4]);
  }
  Some((w as u32, h as u32, out))
}

pub fn to_rgba(bgra: &[u8]) -> Vec<u8> {
  let mut v = bgra.to_vec();
  for p in v.chunks_exact_mut(4) {
    p.swap(0, 2);
  }
  v
}

/// "png" | "jpg" | "webp" bytes (BGRA input)
pub fn encode(w: u32, h: u32, bgra: &[u8], fmt: &str, quality: u8) -> Result<Vec<u8>, String> {
  use image::ImageEncoder;
  let rgba = to_rgba(bgra);
  let mut out = Vec::new();
  match fmt {
    "jpg" | "jpeg" => {
      let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("bad size")?;
      let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
      image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(30, 100))
        .write_image(rgb.as_raw(), w, h, image::ExtendedColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    }
    "webp" => {
      image::codecs::webp::WebPEncoder::new_lossless(&mut out)
        .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    }
    _ => {
      image::codecs::png::PngEncoder::new_with_quality(
        &mut out,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
      )
      .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
      .map_err(|e| e.to_string())?;
    }
  }
  Ok(out)
}

/// a small JPEG preview for the corner card and history (longest side `max`)
pub fn thumb(w: u32, h: u32, bgra: &[u8], max: u32) -> Vec<u8> {
  let Some(img) = image::RgbaImage::from_raw(w, h, to_rgba(bgra)) else { return Vec::new() };
  let k = (max as f32 / w.max(h) as f32).min(1.0);
  let (tw, th) = (((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
  let small = image::imageops::resize(&img, tw, th, image::imageops::FilterType::Triangle);
  let rgb = image::DynamicImage::ImageRgba8(small).to_rgb8();
  let mut out = Vec::new();
  use image::ImageEncoder;
  let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 86).write_image(rgb.as_raw(), tw, th, image::ExtendedColorType::Rgb8);
  out
}

#[derive(Serialize, Clone)]
pub struct Win {
  pub x: i32,
  pub y: i32,
  pub w: i32,
  pub h: i32,
  pub title: String,
}

struct Acc {
  v: Vec<Win>,
  skip: Vec<isize>,
}

unsafe extern "system" fn enum_cb(h: HWND, l: LPARAM) -> BOOL {
  let acc = &mut *(l.0 as *mut Acc);
  if acc.skip.contains(&(h.0 as isize)) || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
    return BOOL(1);
  }
  let mut cloaked: u32 = 0;
  let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
  if cloaked != 0 {
    return BOOL(1);
  }
  let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
  if ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
    return BOOL(1);
  }
  let mut r = RECT::default();
  if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
    let _ = GetWindowRect(h, &mut r);
  }
  if r.right - r.left < 24 || r.bottom - r.top < 24 {
    return BOOL(1);
  }
  let mut buf = [0u16; 256];
  let n = GetWindowTextW(h, &mut buf);
  let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
  // the desktop itself (Progman / WorkerW) has no title: whole-screen snapping covers it
  if title.is_empty() {
    return BOOL(1);
  }
  acc.v.push(Win { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, title });
  if acc.v.len() > 120 {
    return BOOL(0);
  }
  BOOL(1)
}

/// visible top-level windows, front to back, in screen pixels (our own windows skipped)
pub fn windows(skip: &[isize]) -> Vec<Win> {
  let mut acc = Acc { v: Vec::new(), skip: skip.to_vec() };
  unsafe {
    let _ = EnumWindows(Some(enum_cb), LPARAM(&mut acc as *mut Acc as isize));
  }
  acc.v
}

#[derive(Serialize, Clone, PartialEq, Eq)]
pub struct Mon {
  pub x: i32,
  pub y: i32,
  pub w: i32,
  pub h: i32,
  pub primary: bool,
}

unsafe extern "system" fn mon_cb(hm: HMONITOR, _dc: HDC, _r: *mut RECT, l: LPARAM) -> BOOL {
  let v = &mut *(l.0 as *mut Vec<Mon>);
  let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
  if GetMonitorInfoW(hm, &mut mi).as_bool() {
    let r = mi.rcMonitor;
    v.push(Mon { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, primary: mi.dwFlags & 1 != 0 });
  }
  BOOL(1)
}

pub fn monitors() -> Vec<Mon> {
  let mut v: Vec<Mon> = Vec::new();
  unsafe {
    let _ = EnumDisplayMonitors(None, None, Some(mon_cb), LPARAM(&mut v as *mut Vec<Mon> as isize));
  }
  v
}

/// where the current frozen frame starts on the virtual screen (0,0 if there is none)
pub fn frame_origin() -> (i32, i32) {
  FRAME.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(_, f)| (f.x, f.y)).unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
  use super::*;

  const AREA: R = R { x: 0, y: 0, w: 3, h: 2 };
  const MON: Mon = Mon { x: 0, y: 0, w: 3, h: 2, primary: true };

  #[test]
  fn clips_to_actual_desktop_including_negative_origins() {
    let desktop = R { x: -1440, y: -600, w: 4000, h: 2560 };
    let r = R { x: -1450, y: -620, w: 610, h: 450 };
    assert_eq!(r.intersect(desktop), Some(R { x: -1440, y: -600, w: 600, h: 430 }));
    assert_eq!(R { x: 2560, ..r }.intersect(desktop), None);
    assert_eq!(R { x: 2559, y: 1959, ..r }.intersect(desktop), Some(R { x: 2559, y: 1959, w: 1, h: 1 }));
    assert!(Frame::allocate(R { w: 0, ..AREA }, vec![]).is_err());
    assert!(Frame::allocate(R { w: i32::MAX, ..AREA }, vec![]).is_err());
  }

  #[test]
  fn reused_bitmap_tracks_new_pixels_and_exports_opaque_crops() {
    // All GDI reads here come from a synthetic, in-memory bitmap.
    let src = Frame::allocate(AREA, vec![]).unwrap();
    let mut previous = None;
    for i in [13, 42, 127] {
      let pixels = [
        i, 2, 3, 0, 4, 5, 6, 12, 7, 8, 9, 255,
        9, 8, 7, 42, 6, 5, 4, 0, 3, 2, i, 1,
      ];
      let (f, t) = unsafe {
        src.dib.bits.as_ptr().copy_from_nonoverlapping(pixels.as_ptr(), pixels.len());
        let dc = CreateCompatibleDC(None);
        assert!(!dc.is_invalid());
        let old = SelectObject(dc, HGDIOBJ(src.dib.bitmap.0));
        assert!(!old.is_invalid());
        let result = capture_with(AREA, &[MON], previous, |dst| dst.blit(dc));
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        result.unwrap()
      };
      assert_eq!(t.reused, i != 13);
      assert!(!t.retried);
      let mut expected = pixels;
      for p in expected.chunks_exact_mut(4) { p[3] = 255; }
      assert_eq!(&bmp(&f)[54..], &expected);
      assert_eq!(crop(&f, AREA).unwrap().2, expected);
      assert_eq!(crop(&f, R { x: 1, y: 1, ..AREA }), Some((2, 1, expected[16..].to_vec())));
      assert!(crop(&f, R { x: 4, ..AREA }).is_none());
      // Cross-thread access is serialized by moving the unselected DIB.
      previous = Some(std::thread::spawn(move || {
        assert_eq!(&bmp(&f)[54..], &expected);
        f
      }).join().unwrap());
    }
  }

  #[test]
  fn reject_moved_monitors_and_never_serve_a_failed_capture() {
    let frame = Frame::allocate(AREA, vec![MON]).unwrap();
    assert!(!frame.matches(AREA, &[Mon { x: 1, ..MON }]));
    assert!(!frame.matches(R { y: -1, ..AREA }, &[MON]));
    assert!(!frame.matches(AREA, &[]));
    let mut calls = 0;
    let (frame, t) = capture_with(AREA, &[MON], Some(frame), |_| {
      calls += 1;
      if calls == 1 { Err("stale".into()) } else { Ok(()) }
    }).unwrap();
    assert!(t.retried && !t.reused);
    assert_eq!(calls, 2);
    assert!(capture_with(AREA, &[MON], Some(frame), |_| Err("no frame".into())).is_err());
  }
}
