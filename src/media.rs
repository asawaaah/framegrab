//! Video files: H.264/AAC MP4 writing and reading through Media Foundation, GIF writing,
//! and exporting a trimmed part of a recording as MP4 or GIF.

use crate::audio;
use anyhow::{Context, anyhow, bail};
use image::RgbaImage;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

pub fn hns(d: Duration) -> i64 {
    (d.as_nanos() / 100) as i64
}

fn pack(a: u32, b: u32) -> u64 {
    ((a as u64) << 32) | b as u64
}

/// COM + Media Foundation for the current thread, released on drop (same thread).
pub struct MfGuard {
    com: bool,
}

impl MfGuard {
    pub fn new() -> anyhow::Result<Self> {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
            if com {
                unsafe { windows::Win32::System::Com::CoUninitialize() };
            }
            return Err(e.into());
        }
        Ok(Self { com })
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            if self.com {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Encoders

pub trait Encoder {
    /// Add an RGBA frame shown from `at` until the next one.
    fn push(&mut self, rgba: &[u8], at: Duration) -> anyhow::Result<()>;
    /// Write everything out; the last frame lasts until `end`.
    fn finish(&mut self, end: Duration) -> anyhow::Result<()>;
}

pub struct Mp4Encoder {
    writer: Option<IMFSinkWriter>,
    video: u32,
    audio: Option<u32>,
    pub w: u32,
    pub h: u32,
    frame: i64,
    pending: Option<(IMFSample, i64)>,
    // Declared last: shut Media Foundation down after the writer is gone.
    _mf: MfGuard,
}

impl Mp4Encoder {
    /// `audio`: add a 48 kHz stereo AAC track fed with `push_audio`.
    pub fn new(path: &Path, w: u32, h: u32, fps: u32, audio: bool) -> anyhow::Result<Self> {
        let mf = MfGuard::new()?;
        let mut enc = Mp4Encoder { writer: None, video: 0, audio: None, w, h, frame: 10_000_000 / fps.max(1) as i64, pending: None, _mf: mf };
        // Hardware encoders are faster but some refuse odd setups; fall back to software.
        if let Err(e) = enc.open(path, fps, audio, true) {
            eprintln!("media: hardware H.264 encoder unavailable ({e}); using software");
            enc.writer = None;
            let _ = std::fs::remove_file(path);
            enc.open(path, fps, audio, false)?;
        }
        Ok(enc)
    }

    fn open(&mut self, path: &Path, fps: u32, audio: bool, hardware: bool) -> anyhow::Result<()> {
        use windows::core::HSTRING;
        let (w, h) = (self.w, self.h);
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes returned nothing"))?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware as u32)?;
            let url = HSTRING::from(path.to_string_lossy().as_ref());
            let writer = MFCreateSinkWriterFromURL(&url, None::<&IMFByteStream>, &attrs)?;

            // Screen content is mostly flat, but text needs bits: ~0.15 bit per pixel per frame.
            let bitrate = ((w as f64 * h as f64 * fps as f64 * 0.15) as u64).clamp(2_000_000, 60_000_000) as u32;
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
            out.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            let video = writer.AddStream(&out)?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?; // positive stride = top-down rows
            // A keyframe every second keeps seeking in the trim editor quick.
            let mut params: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut params, 1)?;
            let params = params.ok_or_else(|| anyhow!("MFCreateAttributes returned nothing"))?;
            params.SetUINT32(&CODECAPI_AVEncMPVGOPSize, fps.max(1))?;
            writer.SetInputMediaType(video, &input, &params)?;

            if audio {
                let out = MFCreateMediaType()?;
                out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, audio::RATE)?;
                out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, audio::CHANNELS)?;
                out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?; // 192 kbit/s
                let stream = writer.AddStream(&out)?;
                writer.SetInputMediaType(stream, &pcm_type()?, None::<&IMFAttributes>)?;
                self.audio = Some(stream);
            }
            writer.BeginWriting()?;
            self.writer = Some(writer);
            self.video = video;
        }
        Ok(())
    }

    fn write_pending(&mut self, until: i64) -> anyhow::Result<()> {
        if let (Some((sample, t)), Some(writer)) = (self.pending.take(), &self.writer) {
            unsafe {
                sample.SetSampleDuration((until - t).max(1))?;
                writer.WriteSample(self.video, &sample)?;
            }
        }
        Ok(())
    }

    /// Add a frame; `fill` writes w×h top-down BGRA pixels into the buffer it is given.
    pub fn push_with(&mut self, at: Duration, fill: impl FnOnce(&mut [u8])) -> anyhow::Result<()> {
        let t = hns(at);
        self.write_pending(t)?;
        let len = self.w * self.h * 4;
        unsafe {
            let buf = MFCreateMemoryBuffer(len)?;
            let mut p: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            fill(std::slice::from_raw_parts_mut(p, len as usize));
            buf.Unlock()?;
            buf.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(t)?;
            sample.SetSampleDuration(self.frame)?;
            self.pending = Some((sample, t));
        }
        Ok(())
    }

    /// Interleaved stereo 16-bit samples starting at `at`.
    pub fn push_audio(&mut self, pcm: &[i16], at: Duration) -> anyhow::Result<()> {
        let (Some(stream), Some(writer)) = (self.audio, &self.writer) else { return Ok(()) };
        if pcm.is_empty() {
            return Ok(());
        }
        let len = (pcm.len() * 2) as u32;
        unsafe {
            let buf = MFCreateMemoryBuffer(len)?;
            let mut p: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, p, len as usize);
            buf.Unlock()?;
            buf.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(hns(at))?;
            sample.SetSampleDuration((pcm.len() / 2) as i64 * 10_000_000 / audio::RATE as i64)?;
            writer.WriteSample(stream, &sample)?;
        }
        Ok(())
    }
}

fn pcm_type() -> anyhow::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, audio::RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, audio::CHANNELS)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, audio::CHANNELS * 2)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, audio::RATE * audio::CHANNELS * 2)?;
        Ok(t)
    }
}

impl Encoder for Mp4Encoder {
    fn push(&mut self, rgba: &[u8], at: Duration) -> anyhow::Result<()> {
        self.push_with(at, |dst| {
            for (d, s) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        })
    }

    fn finish(&mut self, end: Duration) -> anyhow::Result<()> {
        let last = self.pending.as_ref().map(|p| p.1).unwrap_or(0);
        self.write_pending(hns(end).max(last + self.frame))?;
        if let Some(writer) = self.writer.take() {
            unsafe { writer.Finalize()? };
        }
        Ok(())
    }
}

impl Drop for Mp4Encoder {
    fn drop(&mut self) {
        self.pending = None;
        self.writer = None;
    }
}

/// One GIF frame for the writer thread: pixels of the changed rectangle and its delay.
struct GifFrame {
    px: Vec<u8>,
    rect: (u16, u16, u16, u16),
    delay: u16,
}

pub struct GifEncoder {
    tx: Option<SyncSender<GifFrame>>,
    writer: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
    w: u32,
    h: u32,
    prev: Vec<u8>,
    /// Frame waiting for its delay (known once the next change arrives).
    pending: Option<(Vec<u8>, (u16, u16, u16, u16), u64)>,
}

impl GifEncoder {
    pub fn new(path: &Path, w: u32, h: u32) -> anyhow::Result<Self> {
        if w > u16::MAX as u32 || h > u16::MAX as u32 {
            bail!("the area is too large for a GIF");
        }
        let file = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
        let (tx, rx) = mpsc::sync_channel::<GifFrame>(12);
        let writer = std::thread::Builder::new().name("framegrab-gif".into()).spawn(move || -> anyhow::Result<()> {
            use std::io::Write;
            let mut enc = gif::Encoder::new(std::io::BufWriter::new(file), w as u16, h as u16, &[])?;
            enc.set_repeat(gif::Repeat::Infinite)?;
            for mut f in rx {
                let (l, t, fw, fh) = f.rect;
                let mut frame = gif::Frame::from_rgba_speed(fw, fh, &mut f.px, 10);
                frame.left = l;
                frame.top = t;
                frame.delay = f.delay;
                frame.dispose = gif::DisposalMethod::Keep;
                enc.write_frame(&frame)?;
            }
            enc.into_inner()?.flush()?;
            Ok(())
        })?;
        Ok(Self { tx: Some(tx), writer: Some(writer), w, h, prev: Vec::new(), pending: None })
    }

    fn send(&mut self, until_cs: u64) -> anyhow::Result<()> {
        if let Some((px, rect, at)) = self.pending.take() {
            let delay = until_cs.saturating_sub(at).clamp(2, u16::MAX as u64) as u16;
            let ok = self.tx.as_ref().is_some_and(|tx| tx.send(GifFrame { px, rect, delay }).is_ok());
            if !ok {
                return self.join().and_then(|()| Err(anyhow!("the GIF writer stopped")));
            }
        }
        Ok(())
    }

    fn join(&mut self) -> anyhow::Result<()> {
        self.tx = None;
        match self.writer.take() {
            Some(h) => h.join().map_err(|_| anyhow!("the GIF writer crashed"))?,
            None => Ok(()),
        }
    }

    /// Bounding box of the pixels that differ from the previous frame.
    fn changed(&self, rgba: &[u8]) -> Option<(u32, u32, u32, u32)> {
        let stride = self.w as usize * 4;
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        for y in 0..self.h as usize {
            let (a, b) = (&self.prev[y * stride..][..stride], &rgba[y * stride..][..stride]);
            if a == b {
                continue;
            }
            let first = a.chunks_exact(4).zip(b.chunks_exact(4)).position(|(p, q)| p != q).unwrap_or(0) as u32;
            let last = a.chunks_exact(4).zip(b.chunks_exact(4)).rposition(|(p, q)| p != q).unwrap_or(0) as u32;
            x0 = x0.min(first);
            x1 = x1.max(last);
            y0 = y0.min(y as u32);
            y1 = y as u32;
        }
        (x0 != u32::MAX).then(|| (x0, y0, x1 - x0 + 1, y1 - y0 + 1))
    }
}

impl Encoder for GifEncoder {
    fn push(&mut self, rgba: &[u8], at: Duration) -> anyhow::Result<()> {
        let cs = at.as_millis() as u64 / 10;
        let (x, y, w, h) = if self.prev.is_empty() {
            (0, 0, self.w, self.h)
        } else {
            match self.changed(rgba) {
                Some(r) => r,
                None => return Ok(()), // identical: the previous frame lasts longer
            }
        };
        self.send(cs)?;
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for row in y..y + h {
            px.extend_from_slice(&rgba[((row * self.w + x) * 4) as usize..][..(w * 4) as usize]);
        }
        self.pending = Some((px, (x as u16, y as u16, w as u16, h as u16), cs));
        self.prev.clear();
        self.prev.extend_from_slice(rgba);
        Ok(())
    }

    fn finish(&mut self, end: Duration) -> anyhow::Result<()> {
        self.send(end.as_millis() as u64 / 10)?;
        self.join()
    }
}

// ---------------------------------------------------------------------------
// Reading

/// A decoded frame, top-down BGRX rows.
pub struct Bgra<'a> {
    base: *const u8,
    pitch: isize,
    pub w: u32,
    pub h: u32,
    _life: std::marker::PhantomData<&'a [u8]>,
}

impl Bgra<'_> {
    pub fn row(&self, y: u32) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.base.offset(y as isize * self.pitch), self.w as usize * 4) }
    }

    /// RGBA, scaled down by a whole factor `k` (box filter), into `out` (ow × oh).
    pub fn to_rgba(&self, k: u32, out: &mut [u8], ow: u32, oh: u32) {
        let k = k.max(1) as usize;
        let (ow, oh) = (ow as usize, oh as usize);
        if k == 1 {
            for y in 0..oh.min(self.h as usize) {
                let src = self.row(y as u32);
                let dst = &mut out[y * ow * 4..][..ow * 4];
                for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
            return;
        }
        let n = (k * k) as u32;
        let mut acc = vec![[0u32; 3]; ow];
        for oy in 0..oh {
            acc.iter_mut().for_each(|a| *a = [0; 3]);
            for yy in oy * k..(oy * k + k).min(self.h as usize) {
                let row = self.row(yy as u32);
                for (ox, a) in acc.iter_mut().enumerate() {
                    for px in row[ox * k * 4..][..k * 4].chunks_exact(4) {
                        a[0] += px[2] as u32;
                        a[1] += px[1] as u32;
                        a[2] += px[0] as u32;
                    }
                }
            }
            let dst = &mut out[oy * ow * 4..][..ow * 4];
            for (d, a) in dst.chunks_exact_mut(4).zip(&acc) {
                d[0] = (a[0] / n) as u8;
                d[1] = (a[1] / n) as u8;
                d[2] = (a[2] / n) as u8;
                d[3] = 255;
            }
        }
    }
}

pub enum Item<'a> {
    /// Presentation time (100 ns units) and the picture.
    Video(i64, Bgra<'a>),
    /// Time and interleaved stereo 16-bit samples.
    Audio(i64, &'a [i16]),
    /// Nothing this time (a gap or a format change); read again.
    Skip,
    End,
}

pub struct Reader {
    r: IMFSourceReader,
    /// Displayed size.
    pub w: u32,
    pub h: u32,
    /// Decoded buffer layout.
    stride: i32,
    frame_h: u32,
    off: (u32, u32),
    pub duration: f64,
    pub fps: u32,
    pub has_audio: bool,
    video_done: bool,
    audio_done: bool,
    held: Option<(IMFMediaBuffer, Option<IMF2DBuffer>)>,
    pcm: Vec<i16>,
    _mf: MfGuard,
}

/// Reads only the sound of a file, as 48 kHz stereo 16-bit PCM (for playback).
pub struct AudioReader {
    r: IMFSourceReader,
    pcm: Vec<i16>,
    done: bool,
    _mf: MfGuard,
}

impl AudioReader {
    /// None if the file has no sound.
    pub fn open(path: &Path) -> anyhow::Result<Option<Self>> {
        use windows::core::HSTRING;
        let mf = MfGuard::new()?;
        unsafe {
            let url = HSTRING::from(path.to_string_lossy().as_ref());
            let r = MFCreateSourceReaderFromURL(&url, None).with_context(|| format!("opening {}", path.display()))?;
            r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            if r.SetStreamSelection(AUDIO, true).is_err() || r.SetCurrentMediaType(AUDIO, None, &pcm_type()?).is_err() {
                return Ok(None);
            }
            Ok(Some(Self { r, pcm: Vec::new(), done: false, _mf: mf }))
        }
    }

    pub fn seek(&mut self, secs: f64) -> anyhow::Result<()> {
        use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
        use windows::Win32::System::Variant::VT_I8;
        let mut pv = PROPVARIANT::default();
        unsafe {
            let inner = &mut *pv.Anonymous.Anonymous;
            inner.vt = VT_I8;
            inner.Anonymous.hVal = (secs.max(0.0) * 1e7) as i64;
            self.r.SetCurrentPosition(&windows::core::GUID::zeroed(), &pv)?;
        }
        self.done = false;
        Ok(())
    }

    /// Next block of sound: its start time (100 ns units) and interleaved samples.
    /// None at the end.
    pub fn next(&mut self) -> anyhow::Result<Option<(i64, &[i16])>> {
        loop {
            if self.done {
                return Ok(None);
            }
            let (mut flags, mut ts) = (0u32, 0i64);
            let mut sample: Option<IMFSample> = None;
            unsafe {
                self.r.ReadSample(AUDIO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                self.done = true;
                return Ok(None);
            }
            let Some(sample) = sample else { continue };
            unsafe {
                let buf = sample.ConvertToContiguousBuffer()?;
                let mut p: *mut u8 = std::ptr::null_mut();
                let mut len = 0u32;
                buf.Lock(&mut p, None, Some(&mut len))?;
                self.pcm.clear();
                self.pcm.extend(std::slice::from_raw_parts(p as *const i16, len as usize / 2));
                buf.Unlock()?;
            }
            return Ok(Some((ts, &self.pcm)));
        }
    }
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

impl Reader {
    /// Open a video file; `audio` = also decode its sound (if it has any).
    pub fn open(path: &Path, audio: bool) -> anyhow::Result<Self> {
        use windows::core::HSTRING;
        let mf = MfGuard::new()?;
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes returned nothing"))?;
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let url = HSTRING::from(path.to_string_lossy().as_ref());
            let r = MFCreateSourceReaderFromURL(&url, &attrs).with_context(|| format!("opening {}", path.display()))?;
            r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            r.SetStreamSelection(VIDEO, true).context("the file has no video")?;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            r.SetCurrentMediaType(VIDEO, None, &t).context("this video cannot be decoded")?;

            let mut has_audio = false;
            if audio && r.SetStreamSelection(AUDIO, true).is_ok() {
                has_audio = r.SetCurrentMediaType(AUDIO, None, &pcm_type()?).is_ok();
                if !has_audio {
                    let _ = r.SetStreamSelection(AUDIO, false);
                }
            }
            let pv = r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
            let duration = pv.Anonymous.Anonymous.Anonymous.uhVal as f64 / 1e7;
            let mut me = Reader {
                r,
                w: 0,
                h: 0,
                stride: 0,
                frame_h: 0,
                off: (0, 0),
                duration,
                fps: 30,
                has_audio,
                video_done: false,
                audio_done: !has_audio,
                held: None,
                pcm: Vec::new(),
                _mf: mf,
            };
            me.read_format()?;
            Ok(me)
        }
    }

    fn read_format(&mut self) -> anyhow::Result<()> {
        unsafe {
            let t = self.r.GetCurrentMediaType(VIDEO)?;
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (fw, fh) = ((size >> 32) as u32, size as u32);
            let (mut w, mut h, mut off) = (fw, fh, (0, 0));
            let mut area = MFVideoArea::default();
            let bytes = std::slice::from_raw_parts_mut(&mut area as *mut _ as *mut u8, std::mem::size_of::<MFVideoArea>());
            if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).is_ok() && area.Area.cx > 0 && area.Area.cy > 0 {
                off = (area.OffsetX.value.max(0) as u32, area.OffsetY.value.max(0) as u32);
                w = (area.Area.cx as u32).min(fw - off.0);
                h = (area.Area.cy as u32).min(fh - off.1);
            }
            self.stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or((fw * 4) as i32);
            if let Ok(rate) = t.GetUINT64(&MF_MT_FRAME_RATE) {
                let (n, d) = ((rate >> 32) as u32, (rate as u32).max(1));
                self.fps = (n as f64 / d as f64).round().clamp(1.0, 120.0) as u32;
            }
            self.w = w;
            self.h = h;
            self.frame_h = fh;
            self.off = off;
        }
        Ok(())
    }

    /// Jump to just before `secs` (the previous keyframe); read on to reach it exactly.
    pub fn seek(&mut self, secs: f64) -> anyhow::Result<()> {
        use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
        use windows::Win32::System::Variant::VT_I8;
        self.release();
        let mut pv = PROPVARIANT::default();
        unsafe {
            let inner = &mut *pv.Anonymous.Anonymous;
            inner.vt = VT_I8;
            inner.Anonymous.hVal = (secs.max(0.0) * 1e7) as i64;
            self.r.SetCurrentPosition(&windows::core::GUID::zeroed(), &pv)?;
        }
        self.video_done = false;
        self.audio_done = !self.has_audio;
        Ok(())
    }

    fn release(&mut self) {
        if let Some((buf, b2)) = self.held.take() {
            unsafe {
                match b2 {
                    Some(b2) => {
                        let _ = b2.Unlock2D();
                    }
                    None => {
                        let _ = buf.Unlock();
                    }
                }
            }
        }
    }

    /// Next decoded item. Video frames borrow the reader until the next call.
    pub fn next(&mut self) -> anyhow::Result<Item<'_>> {
        self.release();
        if self.video_done && self.audio_done {
            return Ok(Item::End);
        }
        let stream = if self.has_audio && !self.audio_done && !self.video_done {
            MF_SOURCE_READER_ANY_STREAM.0 as u32
        } else if !self.video_done {
            VIDEO
        } else {
            AUDIO
        };
        let (mut actual, mut flags, mut ts) = (0u32, 0u32, 0i64);
        let mut sample: Option<IMFSample> = None;
        unsafe {
            self.r.ReadSample(stream, 0, Some(&mut actual), Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
        }
        let video_stream = unsafe { self.stream_is_video(actual) };
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            if video_stream {
                self.video_done = true;
            } else {
                self.audio_done = true;
            }
            return Ok(Item::Skip);
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 && video_stream {
            self.read_format()?;
        }
        let Some(sample) = sample else { return Ok(Item::Skip) };
        unsafe {
            let buf = sample.ConvertToContiguousBuffer()?;
            if !video_stream {
                let mut p: *mut u8 = std::ptr::null_mut();
                let mut len = 0u32;
                buf.Lock(&mut p, None, Some(&mut len))?;
                self.pcm.clear();
                self.pcm.extend(std::slice::from_raw_parts(p as *const i16, len as usize / 2));
                buf.Unlock()?;
                return Ok(Item::Audio(ts, &self.pcm));
            }
            let (mut base, mut pitch): (*mut u8, i32) = (std::ptr::null_mut(), 0);
            let b2 = buf.cast::<IMF2DBuffer>().ok();
            match &b2 {
                Some(b2) => b2.Lock2D(&mut base, &mut pitch)?,
                None => {
                    buf.Lock(&mut base, None, None)?;
                    pitch = self.stride;
                    if pitch < 0 {
                        // bottom-up: the first row in memory is the last on screen
                        base = base.offset((self.frame_h as isize - 1) * (-pitch) as isize);
                    }
                }
            }
            let start = base.offset(self.off.1 as isize * pitch as isize + self.off.0 as isize * 4);
            self.held = Some((buf, b2));
            Ok(Item::Video(ts, Bgra { base: start, pitch: pitch as isize, w: self.w, h: self.h, _life: std::marker::PhantomData }))
        }
    }

    unsafe fn stream_is_video(&self, index: u32) -> bool {
        match unsafe { self.r.GetCurrentMediaType(index) } {
            Ok(t) => unsafe { t.GetGUID(&MF_MT_MAJOR_TYPE) }.map(|g| g == MFMediaType_Video).unwrap_or(true),
            Err(_) => true,
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.release();
    }
}

/// First frame of a video, as RGBA scaled to at most `max_w` wide.
pub fn first_frame(path: &Path, max_w: u32) -> anyhow::Result<RgbaImage> {
    let mut rd = Reader::open(path, false)?;
    loop {
        match rd.next()? {
            Item::Video(_, f) => {
                let k = f.w.div_ceil(max_w.max(1)).max(1);
                let (ow, oh) = ((f.w / k).max(1), (f.h / k).max(1));
                let mut out = vec![0u8; (ow * oh * 4) as usize];
                f.to_rgba(k, &mut out, ow, oh);
                return RgbaImage::from_raw(ow, oh, out).ok_or_else(|| anyhow!("bad frame"));
            }
            Item::End => bail!("the video has no frames"),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Export

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Format {
    Mp4,
    Gif,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Mp4 => "mp4",
            Format::Gif => "gif",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Format::Mp4 => "MP4",
            Format::Gif => "GIF",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExportJob {
    pub src: PathBuf,
    pub dest: PathBuf,
    /// Seconds; `end` past the length means "to the end".
    pub start: f64,
    pub end: f64,
    pub format: Format,
    pub gif_fps: u32,
    /// GIFs wider than this are scaled down by a whole factor (0 = full size).
    pub gif_max_width: u32,
    /// MP4: keep the sound.
    pub audio: bool,
    /// Remove `src` once the export has succeeded.
    pub delete_src: bool,
}

pub struct Exported {
    pub path: PathBuf,
    pub thumb: RgbaImage,
    pub duration: Duration,
    pub bytes: u64,
}

pub type ExportResult = Result<Option<Exported>, String>;

/// A running export: progress in thousandths, a cancel switch and the result once done.
#[derive(Clone)]
pub struct ExportHandle {
    pub progress: Arc<AtomicU32>,
    pub cancel: Arc<AtomicBool>,
    pub result: Arc<Mutex<Option<ExportResult>>>,
}

impl ExportHandle {
    pub fn fraction(&self) -> f32 {
        self.progress.load(Ordering::Relaxed) as f32 / 1000.0
    }
    pub fn take(&self) -> Option<ExportResult> {
        self.result.lock().ok()?.take()
    }
}

/// Run `export` on a background thread; `wake` is called when it finishes.
pub fn spawn_export(job: ExportJob, wake: impl Fn() + Send + 'static) -> ExportHandle {
    let h = ExportHandle { progress: Arc::default(), cancel: Arc::default(), result: Arc::default() };
    let h2 = h.clone();
    let spawned = std::thread::Builder::new().name("framegrab-export".into()).spawn(move || {
        let res = export(&job, &h2.progress, &h2.cancel).map_err(|e| format!("{e:#}"));
        if let Ok(mut slot) = h2.result.lock() {
            *slot = Some(res);
        }
        wake();
    });
    if let Err(e) = spawned {
        if let Ok(mut slot) = h.result.lock() {
            *slot = Some(Err(format!("could not start saving: {e}")));
        }
    }
    h
}

/// Write `job.start..job.end` of the source as MP4 or GIF. Ok(None) = cancelled.
pub fn export(job: &ExportJob, progress: &AtomicU32, cancel: &AtomicBool) -> anyhow::Result<Option<Exported>> {
    if let Some(dir) = job.dest.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let probe = Reader::open(&job.src, true)?;
    let (len, src_audio) = (probe.duration, probe.has_audio);
    drop(probe);
    let start = job.start.clamp(0.0, len);
    let end = if job.end <= start || job.end > len { len } else { job.end };
    let whole = start < 0.01 && end > len - 0.01;

    let res = if job.format == Format::Mp4 && whole && (job.audio || !src_audio) {
        // Nothing to cut: the recording is already the file we want.
        let moved = job.delete_src && std::fs::rename(&job.src, &job.dest).is_ok();
        if !moved {
            std::fs::copy(&job.src, &job.dest).with_context(|| format!("writing {}", job.dest.display()))?;
        }
        progress.store(1000, Ordering::Relaxed);
        let thumb = first_frame(&job.dest, 640)?;
        Some(Exported { path: job.dest.clone(), thumb, duration: Duration::from_secs_f64(end - start), bytes: 0 })
    } else {
        let r = match job.format {
            Format::Mp4 => encode_mp4(job, start, end, job.audio && src_audio, progress, cancel),
            Format::Gif => encode_gif(job, start, end, progress, cancel),
        };
        match r {
            Ok(Some(e)) => Some(e),
            Ok(None) => {
                let _ = std::fs::remove_file(&job.dest);
                return Ok(None);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&job.dest);
                return Err(e);
            }
        }
    };
    let mut out = res.expect("set above");
    out.bytes = std::fs::metadata(&out.path).map(|m| m.len()).unwrap_or(0);
    if job.delete_src {
        let _ = std::fs::remove_file(&job.src);
    }
    Ok(Some(out))
}

fn to_hns(s: f64) -> i64 {
    (s * 1e7) as i64
}

fn report(progress: &AtomicU32, t: i64, a: i64, b: i64) {
    let f = ((t - a) as f64 / (b - a).max(1) as f64).clamp(0.0, 1.0);
    progress.store((f * 990.0) as u32, Ordering::Relaxed);
}

fn encode_mp4(job: &ExportJob, start: f64, end: f64, audio: bool, progress: &AtomicU32, cancel: &AtomicBool) -> anyhow::Result<Option<Exported>> {
    let mut rd = Reader::open(&job.src, audio)?;
    let (w, h) = (rd.w & !1, rd.h & !1);
    let mut enc = Mp4Encoder::new(&job.dest, w, h, rd.fps.clamp(1, 60), rd.has_audio)?;
    let (a, b) = (to_hns(start), to_hns(end));
    let at = |t: i64| Duration::from_nanos(((t - a).max(0) as u64) * 100);
    rd.seek(start)?;
    // The picture on screen at `start` is the last frame before it.
    let mut before: Option<Vec<u8>> = None;
    let mut started = false;
    let mut thumb: Option<RgbaImage> = None;
    let mut video_over = false;
    let copy = |f: &Bgra, dst: &mut [u8]| {
        for y in 0..h {
            dst[(y * w * 4) as usize..][..(w * 4) as usize].copy_from_slice(&f.row(y)[..(w * 4) as usize]);
        }
    };
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        match rd.next()? {
            Item::Video(t, f) => {
                if video_over {
                    continue;
                }
                if t < a {
                    let mut v = before.take().unwrap_or_else(|| vec![0u8; (w * h * 4) as usize]);
                    copy(&f, &mut v);
                    before = Some(v);
                    continue;
                }
                if t >= b {
                    video_over = true;
                    if !audio {
                        break;
                    }
                    continue;
                }
                if !started {
                    thumb = Some(bgra_thumb(&f, 640));
                    started = true;
                    if let Some(v) = before.take().filter(|_| t > a) {
                        enc.push_with(Duration::ZERO, |d| d.copy_from_slice(&v))?;
                        thumb = Some(vec_thumb(&v, w, h, 640));
                    }
                }
                enc.push_with(at(t), |d| copy(&f, d))?;
                report(progress, t, a, b);
            }
            Item::Audio(t, pcm) => {
                let frames = (pcm.len() / 2) as i64;
                let dur = frames * 10_000_000 / audio::RATE as i64;
                if t + dur <= a {
                    continue;
                }
                if t >= b {
                    if video_over {
                        break;
                    }
                    continue;
                }
                let skip = if t < a { ((a - t) * audio::RATE as i64 / 10_000_000) as usize } else { 0 };
                let keep = (((b - t) * audio::RATE as i64 / 10_000_000) as usize).min(frames as usize);
                if keep > skip {
                    enc.push_audio(&pcm[skip * 2..keep * 2], at(t.max(a)))?;
                }
            }
            Item::Skip => {}
            Item::End => break,
        }
    }
    if !started {
        if let Some(v) = before.take() {
            enc.push_with(Duration::ZERO, |d| d.copy_from_slice(&v))?;
            thumb = Some(vec_thumb(&v, w, h, 640));
        }
    }
    enc.finish(at(b))?;
    drop(enc);
    progress.store(1000, Ordering::Relaxed);
    Ok(Some(Exported {
        path: job.dest.clone(),
        thumb: thumb.unwrap_or_else(|| RgbaImage::new(w, h)),
        duration: Duration::from_secs_f64(end - start),
        bytes: 0,
    }))
}

/// Thumbnail of a top-down BGRX buffer.
fn vec_thumb(v: &[u8], w: u32, h: u32, max_w: u32) -> RgbaImage {
    let f = Bgra { base: v.as_ptr(), pitch: (w * 4) as isize, w, h, _life: std::marker::PhantomData };
    bgra_thumb(&f, max_w)
}

fn bgra_thumb(f: &Bgra, max_w: u32) -> RgbaImage {
    let k = f.w.div_ceil(max_w.max(1)).max(1);
    let (ow, oh) = ((f.w / k).max(1), (f.h / k).max(1));
    let mut out = vec![0u8; (ow * oh * 4) as usize];
    f.to_rgba(k, &mut out, ow, oh);
    RgbaImage::from_raw(ow, oh, out).unwrap_or_else(|| RgbaImage::new(1, 1))
}

fn encode_gif(job: &ExportJob, start: f64, end: f64, progress: &AtomicU32, cancel: &AtomicBool) -> anyhow::Result<Option<Exported>> {
    let mut rd = Reader::open(&job.src, false)?;
    let k = if job.gif_max_width > 0 { rd.w.div_ceil(job.gif_max_width).max(1) } else { 1 };
    let (ow, oh) = ((rd.w / k).max(1), (rd.h / k).max(1));
    let mut enc = GifEncoder::new(&job.dest, ow, oh)?;
    let (a, b) = (to_hns(start), to_hns(end));
    let step = 10_000_000 / job.gif_fps.clamp(1, 50) as i64;
    // GIF frames sit on a fixed grid; a frame shows from the first grid time after it appears.
    let grid = |t: i64| a + ((t - a).max(0) + step - 1) / step * step;
    let at = |g: i64| Duration::from_nanos(((g - a).max(0) as u64) * 100);
    rd.seek(start)?;
    let mut pending: Option<(Vec<u8>, i64)> = None;
    let mut spare: Vec<u8> = Vec::new();
    let mut thumb: Option<RgbaImage> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        match rd.next()? {
            Item::Video(t, f) => {
                let g = if t <= a { a } else { grid(t) };
                if g >= b && pending.is_some() {
                    break;
                }
                if let Some((img, pg)) = pending.take() {
                    if pg < g {
                        if thumb.is_none() {
                            thumb = RgbaImage::from_raw(ow, oh, img.clone());
                        }
                        enc.push(&img, at(pg))?;
                    }
                    spare = img;
                }
                spare.resize((ow * oh * 4) as usize, 0);
                f.to_rgba(k, &mut spare, ow, oh);
                pending = Some((std::mem::take(&mut spare), g));
                report(progress, t, a, b);
            }
            Item::Skip | Item::Audio(..) => {}
            Item::End => break,
        }
    }
    if let Some((img, pg)) = pending.take() {
        if thumb.is_none() {
            thumb = RgbaImage::from_raw(ow, oh, img.clone());
        }
        enc.push(&img, at(pg.min(b)))?;
    }
    enc.finish(at(b))?;
    progress.store(1000, Ordering::Relaxed);
    Ok(Some(Exported {
        path: job.dest.clone(),
        thumb: thumb.unwrap_or_else(|| RgbaImage::new(ow, oh)),
        duration: Duration::from_secs_f64(end - start),
        bytes: 0,
    }))
}

/// `framegrab --export-test <src.mp4> <start> <end> <mp4|gif> <dest>`
pub fn cli_export(args: &[String]) -> anyhow::Result<()> {
    let get = |i: usize| args.get(i).cloned().ok_or_else(|| anyhow!("usage: --export-test <src> <start> <end> <mp4|gif> <dest>"));
    let job = ExportJob {
        src: PathBuf::from(get(0)?),
        start: get(1)?.parse()?,
        end: get(2)?.parse()?,
        format: if get(3)? == "gif" { Format::Gif } else { Format::Mp4 },
        dest: PathBuf::from(get(4)?),
        gif_fps: 15,
        gif_max_width: 1280,
        audio: true,
        delete_src: false,
    };
    let t = std::time::Instant::now();
    let p = AtomicU32::new(0);
    match export(&job, &p, &AtomicBool::new(false))? {
        Some(e) => println!(
            "exported {} ({:.2}s, {} bytes, thumb {}x{}) in {:.2?}",
            e.path.display(),
            e.duration.as_secs_f32(),
            e.bytes,
            e.thumb.width(),
            e.thumb.height(),
            t.elapsed()
        ),
        None => println!("cancelled"),
    }
    Ok(())
}
