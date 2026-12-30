//! Read-only WebView2 transfer. The original BGRX stays with Snap.
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use tauri::{Emitter, WebviewWindow};
use webview2_com::Microsoft::Web::WebView2::Win32::{
  ICoreWebView2Environment12, ICoreWebView2SharedBuffer, ICoreWebView2_17, COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
};
use windows::core::{Interface, HSTRING};

use crate::{cap, logx, PENDING};

// COM objects stay on the WebView thread. Never overwrite an outstanding
// renderer view. A timeout, reload or missing acknowledgement gets a new mapping.
struct Mapping {
  buffer: ICoreWebView2SharedBuffer,
  len: usize,
  shot: u64,
}

impl Drop for Mapping {
  fn drop(&mut self) {
    let _ = unsafe { self.buffer.Close() };
  }
}

thread_local! {
  static CACHE: RefCell<Option<Mapping>> = const { RefCell::new(None) };
}
static EXPIRES: AtomicU64 = AtomicU64::new(0);
static REGION: std::sync::Mutex<Option<(u64,cap::R)>> = std::sync::Mutex::new(None);

pub fn region(n:u64,r:Option<cap::R>) {
  *REGION.lock().unwrap_or_else(|e|e.into_inner())=r.map(|r|(n,r));
}

// The editor already owns its canvas. Under memory pressure the acknowledged
// mapping can go immediately instead of waiting for the normal idle timeout.
pub fn release_editor(app: &tauri::AppHandle, released: u64) {
  let _ = app.run_on_main_thread(move || CACHE.with(|cache| {
    let mut slot = cache.borrow_mut();
    if slot.as_ref().is_some_and(|m| m.shot == released) {
      slot.take();
      EXPIRES.store(0, Ordering::SeqCst);
    }
  }));
}

pub fn trim_idle(app: &tauri::AppHandle) {
  let deadline = EXPIRES.load(Ordering::Relaxed);
  if deadline != 0 && crate::now_ms() >= deadline && EXPIRES.compare_exchange(deadline, 0, Ordering::SeqCst, Ordering::Relaxed).is_ok() {
    let _ = app.run_on_main_thread(|| {
      if EXPIRES.load(Ordering::SeqCst) == 0 {
        CACHE.with(|cache| cache.borrow_mut().take());
      }
    });
  }
}

// Convert straight into the mapping, without allocating an intermediate full-size frame.
fn copy_rgba(dst: &mut [u8], src: &[u8]) {
  for (out, bgra) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
    let pixel = u32::from_le_bytes(bgra.try_into().unwrap());
    let rgba = 0xff000000 | (pixel & 0x0000ff00) | (pixel & 0x00ff00ff).rotate_left(16);
    out.copy_from_slice(&rgba.to_le_bytes());
  }
}

fn post(view: tauri::webview::PlatformWebview, n: u64, released: u64) -> Result<(), String> {
  if PENDING.load(Ordering::SeqCst) != n {
    return Err("expired".into());
  }
  let t = Instant::now();
  let env: ICoreWebView2Environment12 = view.environment().cast().map_err(|_| "environment")?;
  let core: ICoreWebView2_17 = unsafe { view.controller().CoreWebView2() }.and_then(|v| v.cast()).map_err(|_| "webview")?;
  let frame = cap::FRAME.lock().unwrap_or_else(|e| e.into_inner());
  let (_, f) = frame.as_ref().filter(|(id, _)| *id == n).ok_or("expired")?;
  let all=cap::R{x:0,y:0,w:f.w,h:f.h};
  let r=REGION.lock().unwrap_or_else(|e|e.into_inner()).filter(|(id,_)|*id==n).map(|(_,r)|r).unwrap_or(all);
  if all.intersect(r)!=Some(r) {
    return Err("dimensions".into());
  }
  let (w,h)=(r.w,r.h);
  let len=w as usize*h as usize*4;
  let cached = CACHE.with(|cache| cache.borrow_mut().take()).filter(|m| m.shot == released && m.len == len);
  let reused = cached.is_some();
  let mut mapping = match cached {
    Some(m) => m,
    None => Mapping { buffer: unsafe { env.CreateSharedBuffer(len as u64) }.map_err(|_| "allocation")?, len, shot: n },
  };
  mapping.shot = n;
  let mut ptr = std::ptr::null_mut();
  if unsafe { mapping.buffer.Buffer(&mut ptr) }.is_err() || ptr.is_null() {
    return Err("mapping".into());
  }
  // Exactly len writable bytes, before posting to JS. No reference escapes.
  let dst=unsafe { std::slice::from_raw_parts_mut(ptr, len) };
  for (row,line) in dst.chunks_exact_mut(w as usize*4).enumerate() {
    let offset=((r.y as usize+row)*f.w as usize+r.x as usize)*4;
    copy_rgba(line,&f.bgrx()[offset..offset+line.len()]);
  }
  drop(frame);
  let meta = serde_json::json!({"kind":"snap-rgba","n":n,"w":w,"h":h,"reused":reused,"packMs":t.elapsed().as_millis() as u64});
  unsafe {
    core.PostSharedBufferToScript(&mapping.buffer, COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY, &HSTRING::from(meta.to_string()))
  }.map_err(|_| "post")?;
  if len <= 96 * 1024 * 1024 {
    EXPIRES.store(crate::now_ms() + 15000, Ordering::SeqCst);
    CACHE.with(|cache| *cache.borrow_mut() = Some(mapping));
  }
  Ok(())
}

#[tauri::command]
pub fn ovl_pixels(window: WebviewWindow, n: u64, released: u64) -> Result<(), String> {
  let url = window.url().map_err(|_| "url")?;
  if window.label() != "ovl" || url.host_str() != Some("tauri.localhost") || url.path() != "/overlay.html"
    || !matches!(url.scheme(), "http" | "https") || n == 0 || PENDING.load(Ordering::SeqCst) != n {
    return Err("not an active overlay".into());
  }
  let notify = window.clone();
  window.with_webview(move |view| {
    if let Err(why) = post(view, n, released) {
      logx::log(&format!("ovl frame {n} shared unavailable: {why}"));
      let _ = notify.emit("pixels_unavailable", n);
    }
  }).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
  #[test]
  fn swizzles_without_modifying_native_frame() {
    let bgra = [2, 81, 255, 0, 77, 20, 13, 255];
    let mut rgba = [0; 8];
    super::copy_rgba(&mut rgba, &bgra);
    assert_eq!(rgba, [255, 81, 2, 255, 13, 20, 77, 255]);
    assert_eq!(bgra[0], 2);
  }
}
