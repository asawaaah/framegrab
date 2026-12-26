//! Screen and window enumeration / capture (physical pixel coordinates).

use image::RgbaImage;
use std::sync::Arc;

/// A rectangle in physical virtual-desktop pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PxRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl PxRect {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.right() && py < self.bottom()
    }
    pub fn intersect(&self, o: &PxRect) -> Option<PxRect> {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        (r > x && b > y).then(|| PxRect { x, y, w: r - x, h: b - y })
    }
}

pub struct MonitorShot {
    /// Index in enumeration order (same order winit uses for `available_monitors`).
    pub index: usize,
    pub bounds: PxRect,
    pub scale: f32,
    pub image: Arc<RgbaImage>,
}

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub title: String,
    pub bounds: PxRect,
}

pub fn capture_monitors() -> anyhow::Result<Vec<MonitorShot>> {
    let mut out = Vec::new();
    for (index, m) in xcap::Monitor::all()?.into_iter().enumerate() {
        let bounds = PxRect {
            x: m.x().unwrap_or(0),
            y: m.y().unwrap_or(0),
            w: m.width().unwrap_or(0) as i32,
            h: m.height().unwrap_or(0) as i32,
        };
        let scale = m.scale_factor().unwrap_or(1.0);
        match m.capture_image() {
            Ok(img) => out.push(MonitorShot {
                index,
                bounds,
                scale,
                image: Arc::new(img),
            }),
            Err(e) => eprintln!("capture: monitor {index} failed: {e}"),
        }
    }
    if out.is_empty() {
        anyhow::bail!("no monitor could be captured");
    }
    Ok(out)
}

/// Visible top-level windows, topmost first.
pub fn list_windows() -> Vec<WindowInfo> {
    let own_pid = std::process::id();
    let Ok(all) = xcap::Window::all() else {
        return Vec::new();
    };
    all.into_iter()
        .filter_map(|w| {
            if w.pid().ok()? == own_pid || w.is_minimized().unwrap_or(false) {
                return None;
            }
            let title = w.title().unwrap_or_default();
            if title.is_empty() || title == "Program Manager" {
                return None;
            }
            let bounds = PxRect {
                x: w.x().ok()?,
                y: w.y().ok()?,
                w: w.width().ok()? as i32,
                h: w.height().ok()? as i32,
            };
            (bounds.w >= 40 && bounds.h >= 30).then_some(WindowInfo { title, bounds })
        })
        .collect()
}

/// Crop `rect` (monitor-local pixels) out of a monitor image.
pub fn crop(img: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> RgbaImage {
    let x = x.min(img.width().saturating_sub(1));
    let y = y.min(img.height().saturating_sub(1));
    let w = w.clamp(1, img.width() - x);
    let h = h.clamp(1, img.height() - y);
    image::imageops::crop_imm(img, x, y, w, h).to_image()
}

pub fn cursor_pos() -> Option<(i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).ok()? };
    Some((p.x, p.y))
}

/// Hide this process's windows with the given titles from screenshots and screen
/// recordings (WDA_EXCLUDEFROMCAPTURE, Windows 10 2004+). Safe to call repeatedly.
pub fn exclude_own_windows(titles: &[&str]) {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowDisplayAffinity, GetWindowThreadProcessId, SetWindowDisplayAffinity,
        WDA_EXCLUDEFROMCAPTURE,
    };
    use windows::core::{HSTRING, PCWSTR};
    let own = std::process::id();
    for title in titles {
        let t = HSTRING::from(*title);
        let mut after = None;
        unsafe {
            while let Ok(hwnd) = FindWindowExW(None, after, PCWSTR::null(), &t) {
                if hwnd.is_invalid() {
                    break;
                }
                after = Some(hwnd);
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid != own {
                    continue;
                }
                let mut current = 0u32;
                let _ = GetWindowDisplayAffinity(hwnd, &mut current);
                if current != WDA_EXCLUDEFROMCAPTURE.0 {
                    let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                }
            }
        }
    }
}
