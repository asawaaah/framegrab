//! Screen recording.
//!
//! Frames come from DXGI desktop duplication (xcap's video recorder), with a slower
//! polling fallback. A fixed-rate clock composites the pointer effects and the mouse
//! cursor (DXGI leaves the cursor out) and feeds an H.264 MP4 through Media Foundation,
//! with the microphone / system sound as an AAC track when enabled. That MP4 is the
//! master: the trim editor (or a direct save) turns it into the final MP4 or GIF.

use crate::audio::{self, AudioCapture, AudioCtl, AudioOptions};
use crate::capture::PxRect;
use crate::fx::{self, ClickTracker, PointerFx};
use crate::media::{Encoder, Mp4Encoder};
use anyhow::{Context, anyhow, bail};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use crate::media::Format as RecFormat;

#[derive(Clone, Debug)]
pub struct RecOptions {
    /// Monitor index (xcap enumeration order).
    pub monitor: usize,
    /// Area to record, in monitor-local physical pixels.
    pub region: PxRect,
    /// Monitor scale factor (pixels per point, sizes the pointer effects).
    pub scale: f32,
    pub fps: u32,
    pub pointer: PointerFx,
    /// Also show the halo and click effects on screen while recording.
    pub live_fx: bool,
    pub audio: AudioOptions,
    /// Where the master MP4 goes.
    pub path: PathBuf,
}

pub struct RecResult {
    pub path: PathBuf,
    pub duration: Duration,
    pub has_audio: bool,
    /// Problems that did not stop the recording (e.g. a microphone that would not open).
    pub warnings: Vec<String>,
}

pub type DoneFn = Box<dyn FnOnce(Result<Option<RecResult>, String>) + Send>;

#[derive(Default)]
struct Ctl {
    stop: AtomicBool,
    cancel: AtomicBool,
    paused: AtomicBool,
    pointer: Mutex<PointerFx>,
    live: AtomicBool,
    audio: Arc<AudioCtl>,
}

/// Handle to a running recording, owned by the UI.
pub struct Recording {
    ctl: Arc<Ctl>,
    run_since: Option<Instant>,
    banked: Duration,
    stopping: bool,
    pub has_mic: bool,
    pub has_system: bool,
    /// On-screen copy of the pointer effects (dropped when the recording stops).
    live: Option<crate::live::LiveFx>,
}

impl Recording {
    pub fn elapsed(&self) -> Duration {
        self.banked + self.run_since.map(|t| t.elapsed()).unwrap_or_default()
    }
    pub fn is_paused(&self) -> bool {
        self.run_since.is_none()
    }
    pub fn set_paused(&mut self, paused: bool) {
        if self.stopping || paused == self.is_paused() {
            return;
        }
        if paused {
            self.banked = self.elapsed();
            self.run_since = None;
        } else {
            self.run_since = Some(Instant::now());
        }
        self.ctl.paused.store(paused, Ordering::SeqCst);
        self.ctl.audio.paused.store(paused, Ordering::SeqCst);
    }
    /// Change the cursor and click effects while recording.
    pub fn set_pointer(&self, fx: PointerFx) {
        if let Ok(mut p) = self.ctl.pointer.lock() {
            *p = fx;
        }
    }
    /// Show the effects on screen while recording, or not.
    pub fn set_live_fx(&self, on: bool) {
        self.ctl.live.store(on, Ordering::Relaxed);
    }
    pub fn mic_muted(&self) -> bool {
        self.ctl.audio.mic_muted.load(Ordering::Relaxed)
    }
    pub fn set_mic_muted(&self, m: bool) {
        self.ctl.audio.mic_muted.store(m, Ordering::Relaxed);
    }
    pub fn system_muted(&self) -> bool {
        self.ctl.audio.system_muted.load(Ordering::Relaxed)
    }
    pub fn set_system_muted(&self, m: bool) {
        self.ctl.audio.system_muted.store(m, Ordering::Relaxed);
    }
    /// Finish and keep the file; the done callback fires once it is written.
    pub fn stop(&mut self) {
        if !self.stopping {
            self.banked = self.elapsed();
            self.run_since = None;
            self.stopping = true;
        }
        self.live = None;
        self.ctl.stop.store(true, Ordering::SeqCst);
    }
    /// Finish and delete the file.
    pub fn cancel(&mut self) {
        self.ctl.cancel.store(true, Ordering::SeqCst);
        self.stop();
    }
}

/// Start recording. Returns once the first frame has been captured and the encoder is
/// ready, or with the reason it could not start. `done` runs on the recording thread.
pub fn start(opts: RecOptions, done: DoneFn) -> anyhow::Result<Recording> {
    let ctl = Arc::new(Ctl { pointer: Mutex::new(opts.pointer), live: AtomicBool::new(opts.live_fx), ..Default::default() });
    let scale = opts.scale;
    let (has_mic, has_system) = (opts.audio.mic.is_some(), opts.audio.system);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
    {
        let ctl = ctl.clone();
        std::thread::Builder::new().name("framegrab-record".into()).spawn(move || {
            let mut ready = Some(ready_tx);
            let res = run(&opts, &ctl, &mut ready);
            match ready.take() {
                // Failed before the recording started: report through `start`.
                Some(tx) => {
                    let msg = match res {
                        Err(e) => format!("{e:#}"),
                        Ok(_) => "the recorder stopped before it started".into(),
                    };
                    let _ = tx.send(Err(msg));
                }
                None => done(res.map_err(|e| format!("{e:#}"))),
            }
        })?;
    }
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => {
            let c = ctl.clone();
            let source: crate::live::FxSource = Box::new(move || {
                let on = c.live.load(Ordering::Relaxed) && !c.paused.load(Ordering::Relaxed);
                if on { c.pointer.lock().ok().map(|p| *p) } else { None }
            });
            let live = Some(crate::live::LiveFx::start(source, scale));
            Ok(Recording { ctl, run_since: Some(Instant::now()), banked: Duration::ZERO, stopping: false, has_mic, has_system, live })
        }
        Ok(Err(e)) => Err(anyhow!(e)),
        Err(_) => {
            ctl.cancel.store(true, Ordering::SeqCst);
            ctl.stop.store(true, Ordering::SeqCst);
            Err(anyhow!("the screen recorder did not start in time"))
        }
    }
}

// ---------------------------------------------------------------------------
// Frame sources

enum Source {
    /// DXGI desktop duplication: delivers a frame whenever the screen changes.
    Dxgi { rec: xcap::VideoRecorder, rx: xcap::FrameReceiver },
    /// Fallback: grab the region on every tick.
    Poll { mon: xcap::Monitor },
}

impl Source {
    fn open(mon: xcap::Monitor, r: PxRect, fps: u32) -> Source {
        let options = xcap::VideoRecorderOptions::default()
            .fps(fps.max(1))
            .region(xcap::CaptureRegion { x: r.x as u32, y: r.y as u32, width: r.w as u32, height: r.h as u32 })
            .channel_capacity(2);
        match mon.video_recorder_with_options(options) {
            Ok((rec, rx)) => match rec.start() {
                Ok(()) => return Source::Dxgi { rec, rx },
                Err(e) => eprintln!("record: DXGI start failed ({e}); polling instead"),
            },
            Err(e) => eprintln!("record: DXGI unavailable ({e}); polling instead"),
        }
        Source::Poll { mon }
    }

    /// Wait up to `wait` for a newer frame. Ok(None) = nothing new.
    fn next(&mut self, r: PxRect, wait: Duration) -> anyhow::Result<Option<(u32, u32, Vec<u8>)>> {
        match self {
            Source::Dxgi { rx, .. } => {
                let first = match rx.recv_timeout(wait) {
                    Ok(f) => f,
                    Err(RecvTimeoutError::Timeout) => return Ok(None),
                    Err(RecvTimeoutError::Disconnected) => bail!("the screen capture stream stopped"),
                };
                let mut f = first;
                while let Ok(newer) = rx.try_recv() {
                    f = newer;
                }
                Ok(Some((f.width, f.height, f.raw)))
            }
            Source::Poll { mon } => {
                std::thread::sleep(wait);
                let img = mon.capture_region(r.x as u32, r.y as u32, r.w as u32, r.h as u32)?;
                Ok(Some((img.width(), img.height(), img.into_raw())))
            }
        }
    }

    fn close(self) {
        if let Source::Dxgi { rec, rx } = self {
            let _ = rec.stop();
            drop(rx);
        }
    }
}

// ---------------------------------------------------------------------------
// The recording loop

/// Write whatever sound has been captured so far, but nothing past `limit` (frames).
fn drain_audio(cap: &AudioCapture, enc: &mut Mp4Encoder, written: &mut u64, limit: u64) -> anyhow::Result<()> {
    while let Ok(chunk) = cap.rx.try_recv() {
        let room = limit.saturating_sub(*written) as usize;
        let n = (chunk.len() / 2).min(room);
        if n == 0 {
            continue;
        }
        let at = Duration::from_nanos(*written * 1_000_000_000 / audio::RATE as u64);
        enc.push_audio(&chunk[..n * 2], at)?;
        *written += n as u64;
    }
    Ok(())
}

fn run(opts: &RecOptions, ctl: &Ctl, ready: &mut Option<SyncSender<Result<(), String>>>) -> anyhow::Result<Option<RecResult>> {
    let monitors = xcap::Monitor::all().context("listing monitors")?;
    let mon = monitors.into_iter().nth(opts.monitor).ok_or_else(|| anyhow!("that monitor is no longer connected"))?;
    let (mw, mh) = (mon.width().unwrap_or(0) as i32, mon.height().unwrap_or(0) as i32);
    let origin = (mon.x().unwrap_or(0), mon.y().unwrap_or(0));

    // Clamp to the monitor; H.264 needs even sizes.
    let mut r = opts.region.intersect(&PxRect { x: 0, y: 0, w: mw, h: mh }).ok_or_else(|| anyhow!("the area is outside the screen"))?;
    r.w &= !1;
    r.h &= !1;
    if r.w < 16 || r.h < 16 {
        bail!("the selected area is too small to record (at least 16 × 16 pixels)");
    }
    // Whole-factor downscale for the H.264 encoder's 4096 × 2304 limit.
    let mut k = 1u32;
    while (r.w as u32) / k > 4096 || (r.h as u32) / k > 2304 {
        k += 1;
    }
    let (ow, oh) = ((r.w as u32 / k) & !1, (r.h as u32 / k) & !1);

    let fps = opts.fps.clamp(1, 60);
    let interval = Duration::from_secs_f64(1.0 / fps as f64);
    let mut source = Source::open(mon, r, fps);

    // Wait for the first frame so the recording starts with a picture at t = 0.
    let (rw, rh) = (r.w as u32, r.h as u32);
    let mut clean = vec![0u8; (rw * rh * 4) as usize];
    let t0 = Instant::now();
    loop {
        if let Some((fw, fh, raw)) = source.next(r, Duration::from_millis(100))? {
            blit(&raw, fw, fh, &mut clean, rw, rh);
            break;
        }
        if t0.elapsed() > Duration::from_secs(3) {
            bail!("no picture came from the screen");
        }
    }

    // Sound first: the encoder needs to know whether there is an audio track.
    let mut warnings = Vec::new();
    let mut audio_cap = if opts.audio.any() {
        match audio::start(opts.audio.clone(), ctl.audio.clone()) {
            Ok(c) => {
                warnings.extend(c.warnings.iter().cloned());
                Some(c)
            }
            Err(e) => {
                warnings.push(format!("recording without sound: {e:#}"));
                None
            }
        }
    } else {
        None
    };

    if let Some(dir) = opts.path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut enc = Mp4Encoder::new(&opts.path, ow, oh, fps, audio_cap.is_some()).context("starting the H.264 encoder")?;
    let mut cursor = CursorPainter::new().ok();
    let mut clicks = ClickTracker::default();
    // Test hook: pretend to click every second instead of reading the real mouse.
    let demo_clicks = std::env::var("FRAMEGRAB_DEMO_CLICKS").is_ok();
    let t0 = Instant::now();
    if let Some(tx) = ready.take() {
        let _ = tx.send(Ok(()));
    }

    let region_origin = (origin.0 + r.x, origin.1 + r.y);
    let mut work = clean.clone();
    let mut out = vec![0u8; (ow * oh * 4) as usize];
    let mut clock = Duration::ZERO; // recorded (unpaused) time
    let mut last_tick = Instant::now();
    ctl.audio.running.store(true, Ordering::SeqCst);
    let mut next_emit = Duration::ZERO;
    let mut fresh = true;
    let mut last_sig: Option<CursorSig> = None;
    let mut last_fx: Option<PointerFx> = None;
    let mut was_animating = false;
    let mut was_paused = false;
    let mut audio_written = 0u64;

    let result = (|| -> anyhow::Result<()> {
        loop {
            if ctl.stop.load(Ordering::SeqCst) {
                break;
            }
            let wait = next_emit.saturating_sub(clock).clamp(Duration::from_millis(2), interval);
            if let Some((fw, fh, raw)) = source.next(r, wait)? {
                blit(&raw, fw, fh, &mut clean, rw, rh);
                fresh = true;
            }
            if let Some(cap) = &audio_cap {
                drain_audio(cap, &mut enc, &mut audio_written, u64::MAX)?;
            }
            let now = Instant::now();
            if ctl.paused.load(Ordering::SeqCst) {
                last_tick = now;
                was_paused = true;
                continue;
            }
            if was_paused {
                was_paused = false;
                fresh = true;
            }
            clock += now - last_tick;
            last_tick = now;
            if clock < next_emit {
                continue;
            }
            let pfx = ctl.pointer.lock().map(|p| *p).unwrap_or_default();
            if pfx.clicks {
                if demo_clicks {
                    let ms = t0.elapsed().as_millis() % 1000;
                    let second = t0.elapsed().as_secs();
                    clicks.update(ms < 120 && second % 2 == 0, ms < 120 && second % 2 == 1, now);
                } else {
                    clicks.poll(now);
                }
            }
            let (discs, animating) = clicks.shapes(&pfx, now);
            let sig = cursor.as_mut().map(|c| c.signature());
            let changed = fresh || sig != last_sig || animating || was_animating || last_fx != Some(pfx);
            if !changed {
                continue; // nothing moved: the previous frame simply lasts longer
            }
            work.copy_from_slice(&clean);
            if let Some(s) = sig.filter(|s| s.showing) {
                let (cx, cy) = ((s.x - region_origin.0) as f32, (s.y - region_origin.1) as f32);
                fx::paint_pixels(&mut work, rw, rh, cx, cy, &discs, opts.scale);
                if pfx.cursor {
                    if let Some(c) = cursor.as_mut() {
                        c.paint(&mut work, rw, rh, region_origin, s);
                    }
                }
            }
            downscale(&work, rw, rh, k, &mut out, ow, oh);
            enc.push(&out, clock)?;
            fresh = false;
            last_sig = sig;
            last_fx = Some(pfx);
            was_animating = animating;
            next_emit = clock + interval;
        }
        Ok(())
    })();
    // Sound stops with the picture (closing the capture stream can take a moment).
    if let Some(cap) = audio_cap.as_mut() {
        cap.stop();
    }
    source.close();
    drop(cursor);

    let cancelled = ctl.cancel.load(Ordering::SeqCst);
    let has_audio = audio_cap.is_some();
    let finish = result.and_then(|()| {
        if let Some(cap) = audio_cap.as_ref() {
            let limit = (clock.as_secs_f64() * audio::RATE as f64) as u64;
            drain_audio(cap, &mut enc, &mut audio_written, limit)?;
        }
        enc.finish(clock.max(interval))
    });
    drop(audio_cap);
    drop(enc);
    if cancelled || finish.is_err() {
        let _ = std::fs::remove_file(&opts.path);
    }
    finish?;
    if cancelled {
        return Ok(None);
    }
    Ok(Some(RecResult { path: opts.path.clone(), duration: clock, has_audio, warnings }))
}

/// Copy a captured frame into the region buffer (sizes may differ by a pixel or two
/// at monitor edges) and make it opaque.
fn blit(src: &[u8], sw: u32, sh: u32, dst: &mut [u8], dw: u32, dh: u32) {
    let w = sw.min(dw) as usize * 4;
    for y in 0..sh.min(dh) as usize {
        let s = &src[y * sw as usize * 4..][..w];
        let d = &mut dst[y * dw as usize * 4..][..w];
        d.copy_from_slice(s);
        for a in d.iter_mut().skip(3).step_by(4) {
            *a = 255;
        }
    }
}

/// Box-filter downscale by a whole factor `k` (k = 1 copies, cropping to the output size).
fn downscale(src: &[u8], sw: u32, sh: u32, k: u32, dst: &mut [u8], dw: u32, dh: u32) {
    let (sw, sh, k, dw, dh) = (sw as usize, sh as usize, k as usize, dw as usize, dh as usize);
    if k == 1 {
        for y in 0..dh.min(sh) {
            dst[y * dw * 4..][..dw * 4].copy_from_slice(&src[y * sw * 4..][..dw * 4]);
        }
        return;
    }
    let n = (k * k) as u32;
    for dy in 0..dh {
        for dx in 0..dw {
            let mut acc = [0u32; 4];
            for yy in dy * k..(dy * k + k).min(sh) {
                let row = &src[(yy * sw + dx * k) * 4..][..k * 4];
                for px in row.chunks_exact(4) {
                    for c in 0..4 {
                        acc[c] += px[c] as u32;
                    }
                }
            }
            let o = (dy * dw + dx) * 4;
            for c in 0..4 {
                dst[o + c] = (acc[c] / n) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The mouse cursor

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct CursorSig {
    x: i32,
    y: i32,
    handle: isize,
    showing: bool,
}

struct CursorPainter {
    dc: windows::Win32::Graphics::Gdi::HDC,
    dib: windows::Win32::Graphics::Gdi::HBITMAP,
    old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut u8,
    /// hotspot and size per cursor handle
    shapes: HashMap<isize, (i32, i32, i32, i32)>,
}

const PATCH: i32 = 256;

impl CursorPainter {
    fn new() -> anyhow::Result<Self> {
        use windows::Win32::Graphics::Gdi::*;
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                bail!("CreateCompatibleDC failed");
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: PATCH,
                    biHeight: -PATCH, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let dib = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(dc);
                    bail!("CreateDIBSection failed");
                }
            };
            let old = SelectObject(dc, dib.into());
            Ok(Self { dc, dib, old, bits: bits as *mut u8, shapes: HashMap::new() })
        }
    }

    fn signature(&mut self) -> CursorSig {
        use windows::Win32::UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, GetCursorInfo};
        let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
        let ok = unsafe { GetCursorInfo(&mut ci).is_ok() };
        CursorSig {
            x: ci.ptScreenPos.x,
            y: ci.ptScreenPos.y,
            handle: ci.hCursor.0 as isize,
            showing: ok && (ci.flags.0 & CURSOR_SHOWING.0) != 0,
        }
    }

    fn shape(&mut self, handle: isize) -> Option<(i32, i32, i32, i32)> {
        use windows::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetObjectW};
        use windows::Win32::UI::WindowsAndMessaging::{GetIconInfo, HICON, ICONINFO};
        if let Some(s) = self.shapes.get(&handle) {
            return Some(*s);
        }
        let mut ii = ICONINFO::default();
        unsafe {
            GetIconInfo(HICON(handle as _), &mut ii).ok()?;
            let mut bm = BITMAP::default();
            let src = if ii.hbmColor.is_invalid() { ii.hbmMask } else { ii.hbmColor };
            GetObjectW(src.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
            let (w, mut h) = (bm.bmWidth, bm.bmHeight);
            if ii.hbmColor.is_invalid() {
                h /= 2; // monochrome cursors stack the AND and XOR masks
            }
            if !ii.hbmColor.is_invalid() {
                let _ = DeleteObject(ii.hbmColor.into());
            }
            if !ii.hbmMask.is_invalid() {
                let _ = DeleteObject(ii.hbmMask.into());
            }
            let s = (ii.xHotspot as i32, ii.yHotspot as i32, w.clamp(1, PATCH), h.clamp(1, PATCH));
            self.shapes.insert(handle, s);
            Some(s)
        }
    }

    /// Draw the real cursor into an RGBA frame of the recorded region.
    fn paint(&mut self, frame: &mut [u8], fw: u32, fh: u32, origin: (i32, i32), sig: CursorSig) {
        let (cx, cy) = (sig.x - origin.0, sig.y - origin.1);
        let Some((hx, hy, w, h)) = self.shape(sig.handle) else { return };
        let (x0, y0) = (cx - hx, cy - hy);
        // Visible part of the cursor rectangle inside the frame.
        let (ax, ay) = (x0.max(0), y0.max(0));
        let (bx, by) = ((x0 + w).min(fw as i32), (y0 + h).min(fh as i32));
        if ax >= bx || ay >= by {
            return;
        }
        use windows::Win32::Graphics::Gdi::GdiFlush;
        use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx, HICON};
        let patch = unsafe { std::slice::from_raw_parts_mut(self.bits, (PATCH * PATCH * 4) as usize) };
        // frame (RGBA) -> patch (BGRA), draw the real cursor over it with GDI, then copy back.
        let copy = |patch: &mut [u8], frame: &mut [u8], back: bool| {
            for y in ay..by {
                for x in ax..bx {
                    let f = ((y as u32 * fw + x as u32) * 4) as usize;
                    let p = (((y - y0) * PATCH + (x - x0)) * 4) as usize;
                    if back {
                        frame[f] = patch[p + 2];
                        frame[f + 1] = patch[p + 1];
                        frame[f + 2] = patch[p];
                    } else {
                        patch[p] = frame[f + 2];
                        patch[p + 1] = frame[f + 1];
                        patch[p + 2] = frame[f];
                        patch[p + 3] = 255;
                    }
                }
            }
        };
        copy(patch, frame, false);
        unsafe {
            if DrawIconEx(self.dc, 0, 0, HICON(sig.handle as _), w, h, 0, None, DI_NORMAL).is_err() {
                return;
            }
            let _ = GdiFlush();
        }
        copy(patch, frame, true);
    }
}

impl Drop for CursorPainter {
    fn drop(&mut self) {
        use windows::Win32::Graphics::Gdi::{DeleteDC, DeleteObject, SelectObject};
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

// ---------------------------------------------------------------------------

/// Headless recording for testing:
/// `framegrab --record-test <seconds> <path.mp4> [tone] [mic] [system] [x y w h]`.
pub fn cli_test(args: &[String]) -> anyhow::Result<()> {
    let secs: f32 = args.first().and_then(|s| s.parse().ok()).unwrap_or(3.0);
    let path = PathBuf::from(args.get(1).cloned().unwrap_or_else(|| "framegrab-test.mp4".into()));
    let flags: Vec<&str> = args.iter().skip(2).map(|s| s.as_str()).collect();
    let nums: Vec<i32> = flags.iter().filter_map(|s| s.parse().ok()).collect();
    let mon = xcap::Monitor::all()?.into_iter().next().ok_or_else(|| anyhow!("no monitor"))?;
    let region = match nums.as_slice() {
        [x, y, w, h] => PxRect { x: *x, y: *y, w: *w, h: *h },
        _ => PxRect { x: 0, y: 0, w: mon.width()? as i32, h: mon.height()? as i32 },
    };
    let opts = RecOptions {
        monitor: 0,
        region,
        scale: mon.scale_factor().unwrap_or(1.0),
        fps: 30,
        pointer: PointerFx {
            halo: flags.contains(&"halo"),
            style: fx::ClickStyle::ALL.into_iter().find(|s| flags.contains(&s.label().to_lowercase().as_str())).unwrap_or(fx::ClickStyle::Ripple),
            ..Default::default()
        },
        live_fx: flags.contains(&"live"),
        audio: AudioOptions {
            mic: flags.contains(&"mic").then(String::new),
            system: flags.contains(&"system"),
            tone: flags.contains(&"tone"),
        },
        path,
    };
    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    let mut rec = start(opts, Box::new(move |r| {
        let _ = tx.send(r);
    }))?;
    println!("recording started after {:?}", started.elapsed());
    std::thread::sleep(Duration::from_secs_f32(secs));
    rec.stop();
    match rx.recv()? {
        Ok(Some(r)) => {
            println!("saved {} ({:.2}s, audio {}, warnings {:?})", r.path.display(), r.duration.as_secs_f32(), r.has_audio, r.warnings);
            Ok(())
        }
        Ok(None) => bail!("cancelled"),
        Err(e) => bail!(e),
    }
}
