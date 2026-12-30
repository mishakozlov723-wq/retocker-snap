//! One D3D11 device per adapter. Only request pixels on the user's capture,
//! never poll the desktop while idle. Keep a short-lived pool for bursts.
use crate::cap::{self, Frame, Mon, R};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{Interface, Result as WinResult};
use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::Graphics::{
  Direct3D::*,
  Direct3D11::*,
  Dxgi::{Common::*, *},
};

#[derive(Clone)]
pub struct Device {
  pub gpu: ID3D11Device,
  pub ctx: ID3D11DeviceContext,
}

impl Device {
  pub fn new(adapter: Option<&IDXGIAdapter>) -> WinResult<Self> {
    let (mut gpu, mut ctx) = (None, None);
    let kind = if adapter.is_some() {
      D3D_DRIVER_TYPE_UNKNOWN
    } else {
      D3D_DRIVER_TYPE_HARDWARE
    };
    unsafe {
      D3D11CreateDevice(
        adapter,
        kind,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut gpu),
        None,
        Some(&mut ctx),
      )?;
    }
    Ok(Self {
      gpu: gpu.ok_or(E_FAIL)?,
      ctx: ctx.ok_or(E_FAIL)?,
    })
  }
}

struct Output {
  device: Device,
  stream: IDXGIOutputDuplication,
  readback: ID3D11Texture2D,
  area: R,
  rotation: DXGI_MODE_ROTATION,
  width: u32,
  height: u32,
}
struct Pool {
  layout: Vec<Mon>,
  factory: IDXGIFactory1,
  outputs: Vec<Output>,
  gdi: Vec<R>,
  idle: Instant,
}
static RENDER: Mutex<Option<Device>> = Mutex::new(None);
// The startup job owns its immediate context exclusively. A hotkey arriving
// during priming can create a device normally, without waiting on this job.
pub fn prime_renderer(prime: impl FnOnce(Device)) {
  if RENDER.lock().unwrap_or_else(|e| e.into_inner()).is_some() { return; }
  if let Ok(device) = Device::new(None) {
    prime(device.clone());
    RENDER.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(device);
  }
}

pub fn warm_renderer() {
  // Creating the graphics device does not capture or sample the screen.
  let mut render = RENDER.lock().unwrap_or_else(|e| e.into_inner());
  if render.is_none() {
    *render = Device::new(None).ok();
  }
}
pub fn renderer() -> WinResult<Device> {
  warm_renderer();
  let mut render = RENDER.lock().unwrap_or_else(|e| e.into_inner());
  if let Some(d) = render.as_ref() {
    if unsafe { d.gpu.GetDeviceRemovedReason() }.is_ok() {
      return Ok(d.clone());
    }
  }
  let d = Device::new(None)?;
  *render = Some(d.clone());
  Ok(d)
}

static PREPARING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static POOL: Mutex<Option<Pool>> = Mutex::new(None);

// Keep capture resources between shots. No desktop frames are read while idle.
fn burst_expired(idle: Duration) -> bool {
  idle >= Duration::from_secs(120)
}

pub fn trim() {
  if let Ok(mut pool) = POOL.try_lock() {
    if pool.as_ref().is_some_and(|p| burst_expired(p.idle.elapsed())) {
      *pool = None;
    }
  }
}

impl Pool {
  unsafe fn open(layout: &[Mon]) -> WinResult<Self> {
    let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
    let mut outputs = Vec::new();
    let mut gdi = Vec::new();
    for index in 0..16 {
      let Ok(a) = factory.EnumAdapters1(index) else { break };
      let mut device = None;
      for k in 0..32 {
        let Ok(out) = a.EnumOutputs(k) else { break };
        let d = out.GetDesc()?;
        if !d.AttachedToDesktop.as_bool() {
          continue;
        }
        let b = d.DesktopCoordinates;
        let area = R {
          x: b.left,
          y: b.top,
          w: b.right - b.left,
          h: b.bottom - b.top,
        };
        if !layout
          .iter()
          .any(|m| (m.x, m.y, m.w, m.h) == (area.x, area.y, area.w, area.h))
          || outputs.iter().any(|o: &Output| o.area == area)
        {
          continue;
        }
        if device.is_none() {
          device = Some(Device::new(Some(&a.cast()?))?);
        }
        let dev = device.as_ref().ok_or(E_FAIL)?;
        // Preserve Windows' SDR conversion for HDR outputs. Legacy
        // duplication clips highlights; portrait HDR drivers may also
        // reject float duplication. Other displays still use DXGI.
        if out
          .cast::<IDXGIOutput6>()
          .and_then(|o| o.GetDesc1())
          .is_ok_and(|v| v.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
        {
          gdi.push(area);
          continue;
        }
        let stream = out.cast::<IDXGIOutput1>()?.DuplicateOutput(&dev.gpu)?;
        let desc = stream.GetDesc();
        let rotation = desc.Rotation;
        let (width, height) = if matches!(rotation, DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270) {
          (area.h as u32, area.w as u32)
        } else {
          (area.w as u32, area.h as u32)
        };
        let mut tex = None;
        dev.gpu.CreateTexture2D(
          &D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
          },
          None,
          Some(&mut tex),
        )?;
        outputs.push(Output {
          device: dev.clone(),
          stream,
          readback: tex.ok_or(E_FAIL)?,
          area,
          rotation,
          width,
          height,
        });
      }
    }
    if outputs.is_empty() || outputs.len() + gdi.len() != layout.len() {
      return Err(E_FAIL.into());
    }
    Ok(Self {
      layout: layout.to_vec(),
      factory,
      outputs,
      gdi,
      idle: Instant::now(),
    })
  }

  unsafe fn fill(&self, frame: &mut Frame) -> WinResult<()> {
    // Queue the copies for all monitors before waiting for any readback.
    for o in &self.outputs {
      let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
      let mut resource = None;
      o.stream.AcquireNextFrame(55, &mut info, &mut resource)?;
      let queued = o.queue(resource);
      o.stream.ReleaseFrame()?;
      queued?;
    }
    for area in &self.gdi {
      frame.refresh_area(*area).map_err(|_| E_FAIL)?;
    }
    for o in &self.outputs {
      let mut map = D3D11_MAPPED_SUBRESOURCE::default();
      o.device.ctx.Map(&o.readback, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
      let result = o.read(&map, frame);
      o.device.ctx.Unmap(&o.readback, 0);
      result?;
    }
    Ok(())
  }
}

impl Output {
  unsafe fn queue(&self, resource: Option<IDXGIResource>) -> WinResult<()> {
    let tex: ID3D11Texture2D = resource.ok_or(E_FAIL)?.cast()?;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    tex.GetDesc(&mut desc);
    if desc.Width != self.width || desc.Height != self.height || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
      return Err(E_FAIL.into());
    }
    self.device.ctx.CopyResource(&self.readback, &tex);
    Ok(())
  }
  unsafe fn read(&self, map: &D3D11_MAPPED_SUBRESOURCE, frame: &mut Frame) -> WinResult<()> {
    let a = self.area;
    let desktop = R {
      x: frame.x,
      y: frame.y,
      w: frame.w,
      h: frame.h,
    };
    let pitch = map.RowPitch as usize;
    if desktop.intersect(a) != Some(a)
      || map.pData.is_null()
      || pitch < self.width as usize * 4
      || pitch % 4 != 0
      || !map.pData.cast::<u32>().is_aligned()
    {
      return Err(E_FAIL.into());
    }
    // DXGI guarantees an aligned mapping through Unmap. Do not read row padding.
    let stride = frame.w as usize;
    let offset = (a.y - frame.y) as usize * stride + (a.x - frame.x) as usize;
    let dst = frame.words_mut();
    let base = map.pData as *const u32;
    for row in 0..self.height as usize {
      let ptr = base.add(row * (pitch / 4));
      let src = std::slice::from_raw_parts(ptr, self.width as usize);
      write_row(
        &mut dst[offset..],
        stride,
        a.w as usize,
        a.h as usize,
        self.rotation,
        row,
        src,
      );
    }
    Ok(())
  }
}

fn write_row(
  dst: &mut [u32],
  stride: usize,
  w: usize,
  h: usize,
  rotation: DXGI_MODE_ROTATION,
  row: usize,
  src: &[u32],
) {
  match rotation {
    DXGI_MODE_ROTATION_ROTATE90 => {
      for (y, &p) in src.iter().enumerate() {
        dst[y * stride + w - 1 - row] = p;
      }
    }
    DXGI_MODE_ROTATION_ROTATE270 => {
      for (y, &p) in src.iter().rev().enumerate() {
        dst[y * stride + row] = p;
      }
    }
    DXGI_MODE_ROTATION_ROTATE180 => {
      let start = (h - 1 - row) * stride;
      for (d, s) in dst[start..start + w].iter_mut().zip(src.iter().rev()) {
        *d = *s;
      }
    }
    _ => dst[row * stride..row * stride + w].copy_from_slice(src),
  }
}

// Creating duplications is much slower than BitBlt on a cold desktop.
// A cold request takes a fresh GDI frame first. Prepare the next burst in
// parallel with selection, without ever acquiring frames in the background.
pub fn prepare_burst(layout: Vec<Mon>) {
  use std::sync::atomic::Ordering;
  if PREPARING.swap(true, Ordering::SeqCst) {
    return;
  }
  std::thread::spawn(move || {
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    if pool.is_none() {
      *pool = unsafe { Pool::open(&layout) }.ok();
      if let Some(p) = pool.as_ref() {
        crate::logx::log(&format!("capture pool dxgi={} gdi={}", p.outputs.len(), p.gdi.len()));
      }
    }
    PREPARING.store(false, Ordering::SeqCst);
  });
}

pub fn grab(v: R, layout: &[Mon], old: Option<Frame>) -> Result<(Frame, cap::Capture, bool), String> {
  let mut fast = false;
  let (frame, timing) = cap::capture_with(v, layout, old, |frame| {
    if let Ok(mut cache) = POOL.try_lock() {
      if let Some(mut pool) = cache
        .take()
        .filter(|p| p.layout == layout && unsafe { p.factory.IsCurrent() }.as_bool())
      {
        match unsafe { pool.fill(frame) } {
          Ok(()) => {
            pool.idle = Instant::now();
            *cache = Some(pool);
            fast = true;
            return Ok(());
          }
          Err(e) => crate::logx::log(&format!("dxgi fallback code={:08x}", e.code().0)),
        }
      }
    }
    frame.refresh()
  })?;
  Ok((frame, timing, fast))
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn capture_pool_survives_short_breaks_and_expires_at_two_minutes() {
    assert!(!burst_expired(Duration::from_secs(15)));
    assert!(!burst_expired(Duration::from_millis(119_999)));
    assert!(burst_expired(Duration::from_secs(120)));
    assert!(burst_expired(Duration::from_secs(121)));
  }

  #[test]
  fn portrait_outputs_respect_rotation_and_gaps() {
    for (rot, expected) in [
      (DXGI_MODE_ROTATION_ROTATE90, [4, 1, 5, 2, 6, 3]),
      (DXGI_MODE_ROTATION_ROTATE270, [3, 6, 2, 5, 1, 4]),
      (DXGI_MODE_ROTATION_ROTATE180, [6, 5, 4, 3, 2, 1]),
      (DXGI_MODE_ROTATION_IDENTITY, [1, 2, 3, 4, 5, 6]),
    ] {
      let mut dst = [0; 12];
      let src = [1, 2, 3, 4, 5, 6];
      let n = if rot == DXGI_MODE_ROTATION_ROTATE90 || rot == DXGI_MODE_ROTATION_ROTATE270 {
        3
      } else {
        2
      };
      for (y, row) in src.chunks(n).enumerate() {
        write_row(&mut dst[1..], 4, 2, 3, rot, y, row);
      }
      assert_eq!([dst[1], dst[2], dst[5], dst[6], dst[9], dst[10]], expected);
      assert_eq!([dst[0], dst[3], dst[4], dst[7], dst[8], dst[11]], [0; 6]);
    }
  }
}
