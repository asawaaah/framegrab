//! Sound for recordings: the microphone and/or what the computer plays (WASAPI loopback),
//! converted and mixed into 48 kHz stereo 16-bit PCM.
//!
//! The mixer runs on the wall clock, like the video: every 10 ms it emits the samples that
//! are due (minus a small safety delay), taking what each source has captured and filling
//! gaps with silence. Loopback delivers nothing while the computer is quiet, and devices
//! drift slightly, so a clock-driven mix keeps sound and picture in step.

use anyhow::{Context, anyhow, bail};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::{GUID, HSTRING};

pub const RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
/// Samples are emitted this late so slow devices have time to deliver (frames).
const LATENCY: i64 = (RATE / 20) as i64; // 50 ms
/// A source more than this far ahead of the mix has its oldest audio dropped (frames).
const MAX_BACKLOG: usize = (RATE / 5) as usize; // 200 ms

const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const SUBTYPE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

#[derive(Clone, Debug, Default)]
pub struct AudioOptions {
    /// None = no microphone; Some("") = the default microphone; Some(id) = that device.
    pub mic: Option<String>,
    pub system: bool,
    /// Testing only: a 440 Hz tone instead of real devices.
    pub tone: bool,
}

impl AudioOptions {
    pub fn any(&self) -> bool {
        self.mic.is_some() || self.system || self.tone
    }
}

/// Live switches shared with the UI.
#[derive(Default)]
pub struct AudioCtl {
    pub paused: AtomicBool,
    pub mic_muted: AtomicBool,
    pub system_muted: AtomicBool,
    /// Set when the video clock starts: sound before that is thrown away, so both begin together.
    pub running: AtomicBool,
    stop: AtomicBool,
}

pub struct AudioCapture {
    ctl: Arc<AudioCtl>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Interleaved stereo 16-bit chunks, in order, with no gaps.
    pub rx: Receiver<Vec<i16>>,
    /// Sources that could not be opened (the others still record).
    pub warnings: Vec<String>,
}

impl AudioCapture {
    /// Stop capturing; the last chunk (up to the current time) is still delivered on `rx`.
    pub fn stop(&mut self) {
        self.ctl.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct Device {
    pub id: String,
    pub name: String,
}

/// Microphones that are plugged in and enabled.
pub fn list_microphones() -> Vec<Device> {
    // On its own thread: the UI thread's COM apartment belongs to the windowing library.
    std::thread::spawn(|| {
        let _com = ComGuard::new();
        let list = || -> anyhow::Result<Vec<Device>> {
            unsafe {
                let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let col = en.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
                let mut out = Vec::new();
                for i in 0..col.GetCount()? {
                    let dev = col.Item(i)?;
                    let id = dev.GetId()?;
                    let id_s = id.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(id.0 as *const _));
                    out.push(Device { name: friendly_name(&dev).unwrap_or_else(|| id_s.clone()), id: id_s });
                }
                Ok(out)
            }
        };
        list().unwrap_or_default()
    })
    .join()
    .unwrap_or_default()
}

fn friendly_name(dev: &IMMDevice) -> Option<String> {
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
    unsafe {
        let store = dev.OpenPropertyStore(STGM_READ).ok()?;
        let mut v = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let s = PropVariantToStringAlloc(&v).ok();
        let _ = PropVariantClear(&mut v);
        let s = s?;
        let text = s.to_string().ok();
        CoTaskMemFree(Some(s.0 as *const _));
        text
    }
}

struct ComGuard(bool);
impl ComGuard {
    fn new() -> Self {
        ComGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() })
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Start capturing. Fails only if no source at all could be opened.
pub fn start(opts: AudioOptions, ctl: Arc<AudioCtl>) -> anyhow::Result<AudioCapture> {
    let (tx, rx) = mpsc::channel::<Vec<i16>>();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<Vec<String>, String>>(1);
    let thread = {
        let ctl = ctl.clone();
        std::thread::Builder::new().name("framegrab-audio".into()).spawn(move || {
            let _com = ComGuard::new();
            let mut warnings = Vec::new();
            let mut sources = Vec::new();
            if opts.tone {
                sources.push(Source::tone());
            }
            if let Some(id) = &opts.mic {
                match Source::open(id, false) {
                    Ok(s) => sources.push(s),
                    Err(e) => warnings.push(format!("microphone unavailable ({e:#})")),
                }
            }
            if opts.system {
                match Source::open("", true) {
                    Ok(s) => sources.push(s),
                    Err(e) => warnings.push(format!("system sound unavailable ({e:#})")),
                }
            }
            if sources.is_empty() {
                let _ = ready_tx.send(Err(warnings.join("; ")));
                return;
            }
            let _ = ready_tx.send(Ok(warnings));
            mix(sources, &ctl, &tx);
        })?
    };
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(warnings)) => Ok(AudioCapture { ctl, thread: Some(thread), rx, warnings }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(anyhow!(if e.is_empty() { "no sound source".into() } else { e }))
        }
        Err(_) => {
            ctl.stop.store(true, Ordering::SeqCst);
            Err(anyhow!("the sound devices did not respond"))
        }
    }
}

fn mix(mut sources: Vec<Source>, ctl: &AudioCtl, tx: &mpsc::Sender<Vec<i16>>) {
    for s in &mut sources {
        s.start();
    }
    // Wait for the go signal, keeping the device buffers empty meanwhile.
    while !ctl.running.load(Ordering::SeqCst) && !ctl.stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(2));
        let now = Instant::now();
        for s in &mut sources {
            s.pull(true, now);
            s.buf.clear();
        }
    }
    for s in &mut sources {
        if let Some(t) = &mut s.tone {
            *t = (0, Instant::now());
        }
    }
    let mut active = Duration::ZERO;
    let mut last = Instant::now();
    let mut emitted: i64 = 0;
    loop {
        let stopping = ctl.stop.load(Ordering::SeqCst);
        if !stopping {
            std::thread::sleep(Duration::from_millis(10));
        }
        let now = Instant::now();
        for s in &mut sources {
            let muted = match s.kind {
                Kind::Mic => ctl.mic_muted.load(Ordering::Relaxed),
                Kind::System => ctl.system_muted.load(Ordering::Relaxed),
                Kind::Tone => false,
            };
            s.pull(muted, now);
        }
        if ctl.paused.load(Ordering::SeqCst) {
            for s in &mut sources {
                s.buf.clear();
            }
            last = now;
            if stopping {
                break;
            }
            continue;
        }
        active += now - last;
        last = now;
        // At the end, emit everything up to now so the sound lasts as long as the video.
        let due = (active.as_secs_f64() * RATE as f64) as i64 - if stopping { 0 } else { LATENCY };
        let need = due - emitted;
        if need > 0 {
            let n = need as usize;
            let mut acc = vec![0f32; n * 2];
            for s in &mut sources {
                let have = s.buf.len() / 2;
                if have > n + MAX_BACKLOG {
                    s.buf.drain(..(have - n - MAX_BACKLOG / 2) * 2);
                }
                for (a, v) in acc.iter_mut().zip(s.buf.drain(..(n * 2).min(s.buf.len()))) {
                    *a += v;
                }
            }
            let out: Vec<i16> = acc.iter().map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
            emitted = due;
            if tx.send(out).is_err() {
                break;
            }
        }
        if stopping {
            break;
        }
    }
    for s in &mut sources {
        s.stop();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Mic,
    System,
    Tone,
}

#[derive(Clone, Copy)]
enum Sample {
    F32,
    I16,
    I32,
}

struct Source {
    kind: Kind,
    client: Option<IAudioClient>,
    capture: Option<IAudioCaptureClient>,
    channels: usize,
    sample: Sample,
    block: usize,
    resampler: Resampler,
    /// Interleaved stereo at RATE.
    buf: VecDeque<f32>,
    /// Tone source: frames generated so far and when it started.
    tone: Option<(u64, Instant)>,
}

impl Source {
    fn tone() -> Source {
        Source {
            kind: Kind::Tone,
            client: None,
            capture: None,
            channels: 2,
            sample: Sample::F32,
            block: 8,
            resampler: Resampler::new(RATE),
            buf: VecDeque::new(),
            tone: None,
        }
    }

    fn open(id: &str, loopback: bool) -> anyhow::Result<Source> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let dev = if loopback {
                en.GetDefaultAudioEndpoint(eRender, eConsole).context("no speakers or headphones")?
            } else if id.is_empty() {
                en.GetDefaultAudioEndpoint(eCapture, eConsole).context("no microphone")?
            } else {
                en.GetDevice(&HSTRING::from(id)).context("that microphone is not connected")?
            };
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            let fmt = client.GetMixFormat()?;
            let parsed = parse_format(fmt);
            let init = parsed.as_ref().ok().map(|_| {
                let flags = if loopback { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, fmt, None)
            });
            CoTaskMemFree(Some(fmt as *const _));
            let (rate, channels, sample, block) = parsed?;
            init.unwrap_or(Ok(()))?;
            let capture: IAudioCaptureClient = client.GetService()?;
            Ok(Source {
                kind: if loopback { Kind::System } else { Kind::Mic },
                client: Some(client),
                capture: Some(capture),
                channels,
                sample,
                block,
                resampler: Resampler::new(rate),
                buf: VecDeque::new(),
                tone: None,
            })
        }
    }

    fn start(&mut self) {
        if let Some(c) = &self.client {
            if let Err(e) = unsafe { c.Start() } {
                eprintln!("audio: start failed: {e}");
            }
        }
        if self.kind == Kind::Tone {
            self.tone = Some((0, Instant::now()));
        }
    }

    fn stop(&mut self) {
        if let Some(c) = &self.client {
            let _ = unsafe { c.Stop() };
        }
    }

    /// Move everything the device has captured into `buf`.
    fn pull(&mut self, muted: bool, now: Instant) {
        if let Some((done, t0)) = &mut self.tone {
            let due = (now.duration_since(*t0).as_secs_f64() * RATE as f64) as u64;
            for i in *done..due {
                let v = (i as f64 * 440.0 * std::f64::consts::TAU / RATE as f64).sin() as f32 * 0.25;
                self.buf.push_back(v);
                self.buf.push_back(v);
            }
            *done = due;
            return;
        }
        let Some(cap) = &self.capture else { return };
        let mut frames: Vec<[f32; 2]> = Vec::new();
        unsafe {
            loop {
                match cap.GetNextPacketSize() {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let (mut n, mut flags) = (0u32, 0u32);
                if cap.GetBuffer(&mut data, &mut n, &mut flags, None, None).is_err() {
                    break;
                }
                let silent = muted || (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null();
                if silent {
                    frames.extend(std::iter::repeat_n([0.0, 0.0], n as usize));
                } else {
                    let bytes = std::slice::from_raw_parts(data, n as usize * self.block);
                    for f in bytes.chunks_exact(self.block) {
                        frames.push(self.to_stereo(f));
                    }
                }
                let _ = cap.ReleaseBuffer(n);
            }
        }
        self.resampler.process(&frames, &mut self.buf);
    }

    fn to_stereo(&self, f: &[u8]) -> [f32; 2] {
        let ch = |i: usize| -> f32 {
            match self.sample {
                Sample::F32 => f32::from_le_bytes(f[i * 4..i * 4 + 4].try_into().unwrap()),
                Sample::I16 => i16::from_le_bytes(f[i * 2..i * 2 + 2].try_into().unwrap()) as f32 / 32768.0,
                Sample::I32 => i32::from_le_bytes(f[i * 4..i * 4 + 4].try_into().unwrap()) as f32 / 2_147_483_648.0,
            }
        };
        match self.channels {
            1 => [ch(0), ch(0)],
            2 => [ch(0), ch(1)],
            // 5.1 / 7.1: FL FR FC LFE BL BR ...: fold the centre and back channels in.
            n if n >= 6 => {
                let c = ch(2) * 0.707;
                [(ch(0) + c + ch(4) * 0.5) * 0.6, (ch(1) + c + ch(5) * 0.5) * 0.6]
            }
            _ => [ch(0), ch(1)],
        }
    }
}

/// (rate, channels, sample kind, bytes per frame) of a device mix format.
unsafe fn parse_format(fmt: *const WAVEFORMATEX) -> anyhow::Result<(u32, usize, Sample, usize)> {
    if fmt.is_null() {
        bail!("the device gave no format");
    }
    let wf = unsafe { std::ptr::read_unaligned(fmt) };
    let (tag, bits) = (wf.wFormatTag, wf.wBitsPerSample);
    let sample = match tag {
        3 => Sample::F32,
        1 if bits == 16 => Sample::I16,
        1 if bits == 32 => Sample::I32,
        0xFFFE => {
            let ext = unsafe { std::ptr::read_unaligned(fmt as *const WAVEFORMATEXTENSIBLE) };
            let sub = ext.SubFormat;
            match (sub, bits) {
                (s, 32) if s == SUBTYPE_FLOAT => Sample::F32,
                (s, 16) if s == SUBTYPE_PCM => Sample::I16,
                (s, 32) if s == SUBTYPE_PCM => Sample::I32,
                _ => bail!("unsupported sound format ({bits}-bit)"),
            }
        }
        _ => bail!("unsupported sound format (tag {tag})"),
    };
    let channels = wf.nChannels.max(1) as usize;
    let block = wf.nBlockAlign as usize;
    let need = channels * if matches!(sample, Sample::I16) { 2 } else { 4 };
    if block < need {
        bail!("unexpected sound frame size");
    }
    Ok((wf.nSamplesPerSec, channels, sample, block))
}

/// Linear-interpolation resampler to RATE, stereo.
struct Resampler {
    step: f64,
    /// Position of the next output frame; 0 = `prev`, 1 = first new input frame.
    t: f64,
    prev: [f32; 2],
}

impl Resampler {
    fn new(rate_in: u32) -> Self {
        Self { step: rate_in as f64 / RATE as f64, t: 1.0, prev: [0.0; 2] }
    }

    fn process(&mut self, input: &[[f32; 2]], out: &mut VecDeque<f32>) {
        if input.is_empty() {
            return;
        }
        if self.step == 1.0 {
            for f in input {
                out.push_back(f[0]);
                out.push_back(f[1]);
            }
            return;
        }
        let n = input.len();
        let at = |i: usize| if i == 0 { self.prev } else { input[i - 1] };
        while self.t < n as f64 {
            let i = self.t.floor() as usize;
            let f = (self.t - i as f64) as f32;
            let (a, b) = (at(i), at(i + 1));
            out.push_back(a[0] + (b[0] - a[0]) * f);
            out.push_back(a[1] + (b[1] - a[1]) * f);
            self.t += self.step;
        }
        self.t -= n as f64;
        self.prev = input[n - 1];
    }
}

// ---------------------------------------------------------------------------
// Playback (trim editor preview)

/// Plays 48 kHz stereo 16-bit sound on the default speakers or headphones.
pub struct Playback {
    queue: Arc<std::sync::Mutex<VecDeque<i16>>>,
    flush: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Playback {
    pub fn start() -> anyhow::Result<Self> {
        let queue = Arc::new(std::sync::Mutex::new(VecDeque::new()));
        let (flush, stop) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (tx, rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let (q, f, s) = (queue.clone(), flush.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("framegrab-playback".into()).spawn(move || {
            if let Err(e) = render(&q, &f, &s, &tx) {
                let _ = tx.send(Err(format!("{e:#}")));
            }
        })?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self { queue, flush, stop, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(anyhow!(e))
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err(anyhow!("the speakers did not open in time"))
            }
        }
    }

    pub fn push(&self, pcm: &[i16]) {
        if let Ok(mut q) = self.queue.lock() {
            q.extend(pcm.iter().copied());
        }
    }

    /// Push this many frames of silence.
    pub fn push_silence(&self, frames: usize) {
        if let Ok(mut q) = self.queue.lock() {
            q.extend(std::iter::repeat_n(0i16, frames * CHANNELS as usize));
        }
    }

    /// Stop what is playing right away (pause, seek).
    pub fn clear(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
        self.flush.store(true, Ordering::SeqCst);
    }

    /// Seconds of sound waiting to be played.
    pub fn queued(&self) -> f64 {
        self.queue.lock().map(|q| q.len()).unwrap_or(0) as f64 / (RATE * CHANNELS) as f64
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn render(queue: &std::sync::Mutex<VecDeque<i16>>, flush: &AtomicBool, stop: &AtomicBool, ready: &mpsc::SyncSender<Result<(), String>>) -> anyhow::Result<()> {
    let _com = ComGuard::new();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).context("no speakers or headphones")?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let block = (CHANNELS * 2) as u16;
        let fmt = WAVEFORMATEX {
            wFormatTag: 1, // PCM
            nChannels: CHANNELS as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * block as u32,
            nBlockAlign: block,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // Windows converts to the device's own format and rate.
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &fmt, None).context("the speakers refused the sound format")?;
        let size = client.GetBufferSize()?;
        let out: IAudioRenderClient = client.GetService()?;
        client.Start()?;
        let _ = ready.send(Ok(()));
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
            if flush.swap(false, Ordering::SeqCst) {
                // drop what the device still holds, so a pause is silent at once
                let _ = client.Stop();
                let _ = client.Reset();
                let _ = client.Start();
            }
            let padding = client.GetCurrentPadding().unwrap_or(size);
            let free = size.saturating_sub(padding);
            if free == 0 {
                continue;
            }
            let Ok(p) = out.GetBuffer(free) else { continue };
            let dst = std::slice::from_raw_parts_mut(p as *mut i16, (free * CHANNELS) as usize);
            let mut n = 0;
            if let Ok(mut q) = queue.lock() {
                for d in dst.iter_mut() {
                    match q.pop_front() {
                        Some(v) => *d = v,
                        None => break,
                    }
                    n += 1;
                }
            }
            dst[n..].fill(0);
            let _ = out.ReleaseBuffer(free, 0);
        }
        let _ = client.Stop();
    }
    Ok(())
}
