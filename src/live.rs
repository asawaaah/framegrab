//! Click effects shown live on screen while recording.
//!
//! A small native layered window (per-pixel alpha through `UpdateLayeredWindow`, not a
//! GPU-transparent window) follows the pointer and draws the same halo and click shapes
//! that go into the video. It ignores the mouse and is hidden from screen capture, so the
//! recorder's own drawing is not doubled.

use crate::fx::{self, ClickTracker, PointerFx};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Returns the effects to show now, or None to show nothing (turned off, paused…).
pub type FxSource = Box<dyn Fn() -> Option<PointerFx> + Send>;

pub struct LiveFx {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LiveFx {
    pub fn start(source: FxSource, scale: f32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::Builder::new()
            .name("framegrab-live-fx".into())
            .spawn(move || {
                if let Err(e) = run(source, scale, &s) {
                    eprintln!("live effects: {e:#}");
                }
            })
            .ok();
        Self { stop, thread }
    }
}

impl Drop for LiveFx {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Bitmap {
    dc: windows::Win32::Graphics::Gdi::HDC,
    bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut u8,
    side: i32,
}

impl Bitmap {
    fn new(side: i32) -> anyhow::Result<Self> {
        use windows::Win32::Graphics::Gdi::*;
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = side;
            bi.bmiHeader.biHeight = -side; // top-down
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;
            let mut bits = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e.into());
                }
            };
            let old = SelectObject(dc, bmp.into());
            Ok(Self { dc, bmp, old, bits: bits as *mut u8, side })
        }
    }

    fn pixels(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.side * self.side * 4) as usize) }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        use windows::Win32::Graphics::Gdi::*;
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Window size (pixels) big enough for every shape of these settings.
fn side_for(fx: &PointerFx, scale: f32) -> i32 {
    // ripples grow to ~1.25× the size, glows reach ~1.6×
    let r = fx.size * 1.7 + 6.0;
    let r = if fx.halo { r.max(fx.halo_size + 4.0) } else { r };
    ((r * 2.0 * scale).ceil() as i32 + 4).clamp(16, 512)
}

fn run(source: FxSource, scale: f32, stop: &AtomicBool) -> anyhow::Result<()> {
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    let demo = std::env::var("FRAMEGRAB_DEMO_CLICKS").is_ok();
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("FramegrabLiveFx");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc); // fails harmlessly if already registered
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Framegrab click effects"),
            WS_POPUP,
            0,
            0,
            16,
            16,
            None,
            None,
            Some(hinst),
            None,
        )?;
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

        let mut tracker = ClickTracker::default();
        let mut bitmap: Option<Bitmap> = None;
        let mut shown = false;
        let mut last: Option<(Vec<fx::Disc>, POINT, i32)> = None;
        let t0 = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(8));
            let now = Instant::now();
            let fx = source();
            let discs = match fx {
                Some(f) => {
                    if demo {
                        let ms = t0.elapsed().as_millis() % 1000;
                        let odd = t0.elapsed().as_secs() % 2 == 1;
                        tracker.update(ms < 120 && !odd, ms < 120 && odd, now);
                    } else {
                        tracker.poll(now);
                    }
                    tracker.shapes(&f, now).0
                }
                None => Vec::new(),
            };
            if discs.is_empty() {
                if shown {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    shown = false;
                }
                last = None;
                continue;
            }
            let side = side_for(&fx.unwrap_or_default(), scale);
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() {
                continue;
            }
            if last.as_ref().is_some_and(|(d, p, s)| *d == discs && p.x == pt.x && p.y == pt.y && *s == side) {
                continue; // nothing changed
            }
            if bitmap.as_ref().is_none_or(|b| b.side != side) {
                bitmap = Some(Bitmap::new(side)?);
            }
            let Some(bm) = bitmap.as_mut() else { continue };
            let px = bm.pixels();
            px.fill(0);
            let c = side as f32 / 2.0;
            fx::paint_premul_bgra(px, side as u32, side as u32, c, c, &discs, scale);
            if std::env::var("FRAMEGRAB_DEBUG_LIVE_DUMP").is_ok() && t0.elapsed().as_millis() % 1000 > 40 && t0.elapsed().as_millis() % 1000 < 80 {
                dump(px, side as u32);
            }
            let dst = POINT { x: pt.x - side / 2, y: pt.y - side / 2 };
            let size = SIZE { cx: side, cy: side };
            let src = POINT::default();
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(hwnd, None, Some(&dst), Some(&size), Some(bm.dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
            if !shown {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                shown = true;
            }
            last = Some((discs, pt, side));
        }
        drop(bitmap);
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

unsafe extern "system" fn wndproc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    unsafe { windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Debug: save what the window shows (premultiplied BGRA → RGBA PNG).
fn dump(px: &[u8], side: u32) {
    let Ok(path) = std::env::var("FRAMEGRAB_DEBUG_LIVE_DUMP") else { return };
    let mut rgba = Vec::with_capacity(px.len());
    for p in px.chunks_exact(4) {
        let a = p[3] as f32 / 255.0;
        let un = |v: u8| if a > 0.0 { (v as f32 / a).min(255.0) as u8 } else { 0 };
        rgba.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), p[3]]);
    }
    if let Some(img) = image::RgbaImage::from_raw(side, side, rgba) {
        let _ = img.save(path);
    }
}
