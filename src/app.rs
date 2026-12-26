//! Application controller: tray, hotkeys, capture overlay, quick access, pins, settings, toasts.

use crate::capture::{self, MonitorShot, PxRect, WindowInfo};
use crate::config::{Config, ImageFormat};
use crate::audio::{self, AudioOptions};
use std::sync::atomic::AtomicBool;
use crate::editor::Editor;
use crate::fx::{self, ClickStyle, PointerFx};
use crate::icons::{self, Icon};
use crate::media::{self, ExportHandle, ExportJob, Exported};
use crate::output;
use crate::record::{self, RecFormat, RecOptions, RecResult};
use crate::theme::{Palette, Theme};
use crate::trim::{self, TrimEditor};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle,
    TextureOptions, Vec2, ViewportBuilder, ViewportCommand, ViewportId,
};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use image::RgbaImage;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

// ---------------------------------------------------------------------------

const T_CARDS: &str = "Framegrab quick access";
const T_TOAST: &str = "Framegrab toast";
const T_REC_FRAME: &str = "Framegrab recording frame";
const T_REC_BAR: &str = "Framegrab recording controls";
/// Our windows that never show up in screenshots or recordings.
const EXCLUDED: [&str; 4] = [T_CARDS, T_TOAST, T_REC_FRAME, T_REC_BAR];

pub fn texture(ctx: &egui::Context, name: &str, img: &RgbaImage, opts: TextureOptions) -> TextureHandle {
    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
    ctx.load_texture(name, ci, opts)
}

fn uv01() -> Rect {
    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Area,
    Window,
    Fullscreen,
    PreviousArea,
    Ocr,
    RecordVideo,
    RecordGif,
    StopRecording,
    AnnotateFile,
    OpenFolder,
    Settings,
    Quit,
}

impl Command {
    fn menu_id(self) -> &'static str {
        match self {
            Command::Area => "area",
            Command::Window => "window",
            Command::Fullscreen => "fullscreen",
            Command::PreviousArea => "previous",
            Command::Ocr => "ocr",
            Command::RecordVideo => "record-video",
            Command::RecordGif => "record-gif",
            Command::StopRecording => "record-stop",
            Command::AnnotateFile => "annotate-file",
            Command::OpenFolder => "open-folder",
            Command::Settings => "settings",
            Command::Quit => "quit",
        }
    }
    fn from_menu_id(id: &str) -> Option<Self> {
        [
            Command::Area,
            Command::Window,
            Command::Fullscreen,
            Command::PreviousArea,
            Command::Ocr,
            Command::RecordVideo,
            Command::RecordGif,
            Command::StopRecording,
            Command::AnnotateFile,
            Command::OpenFolder,
            Command::Settings,
            Command::Quit,
        ]
        .into_iter()
        .find(|c| c.menu_id() == id)
    }
}

enum Msg {
    Hotkey(u32),
    Menu(String),
    TrayClick,
    OcrDone(Result<String, String>),
    RecordStarted(Result<record::Recording, String>),
    RecordDone(Result<Option<RecResult>, String>),
}

/// Things UI pieces ask the controller to do (processed after drawing).
pub enum Action {
    Copy(Arc<RgbaImage>, Option<u64>),
    Save(Arc<RgbaImage>, Option<u64>),
    SaveAs(Arc<RgbaImage>, Option<u64>),
    Pin(Arc<RgbaImage>, Option<Pos2>),
    Edit(Arc<RgbaImage>),
    OpenFile(PathBuf),
    RevealFile(PathBuf),
    CopyFile(PathBuf),
    SaveFileAs(PathBuf),
    Trim(PathBuf),
}

// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum OverlayKind {
    Image,
    Ocr,
    Record(RecFormat),
}

struct OverlayScreen {
    shot: MonitorShot,
    tex: TextureHandle,
}

struct Overlay {
    kind: OverlayKind,
    window_mode: bool,
    screens: Vec<OverlayScreen>,
    windows: Vec<WindowInfo>,
    /// (screen index, start px, current px) in monitor-local pixels.
    drag: Option<(usize, Pos2, Pos2)>,
    result: Option<(usize, PxRect)>,
    cancelled: bool,
    focused: bool,
}

struct Card {
    id: u64,
    img: Arc<RgbaImage>,
    tex: TextureHandle,
    created: Instant,
    origin: Option<Pos2>,
    /// Set for recordings: the file and its length.
    video: Option<(PathBuf, Duration)>,
}

enum RecPhase {
    /// Area chosen, waiting for the user to press Start.
    Ready,
    Starting,
    Active(record::Recording),
    Saving,
}

struct RecSession {
    phase: RecPhase,
    opts: Option<RecOptions>,
    format: RecFormat,
    /// Recorded area and its monitor, in points.
    rect: Rect,
    screen: Rect,
    full: bool,
    cancel_requested: bool,
}

enum BarCmd {
    StartNow,
    Pause(bool),
    Stop,
    Cancel,
    TogglePanel,
    Pointer,
    MuteMic(bool),
    MuteSystem(bool),
    SetMic(bool),
    SetSystem(bool),
    SetLive(bool),
}

struct Pin {
    id: u64,
    img: Arc<RgbaImage>,
    tex: TextureHandle,
    size: Vec2,
    pos: Option<Pos2>,
    opacity: f32,
    open: bool,
    resized: bool,
}

struct Toast {
    text: String,
    until: Instant,
}

struct Geometry {
    /// Primary monitor size in points.
    primary: Vec2,
    scale: f32,
}

pub struct FramegrabApp {
    cfg: Config,
    rx: mpsc::Receiver<Msg>,
    tx: mpsc::Sender<Msg>,
    ctx: egui::Context,
    tray: Option<TrayIcon>,
    stop_item: Option<MenuItem>,
    hotkeys: Option<GlobalHotKeyManager>,
    registered: Vec<(HotKey, Command)>,
    hotkey_errors: Vec<String>,
    font: Option<ab_glyph::FontArc>,
    geo: Geometry,

    overlay: Option<Overlay>,
    cards: Vec<Card>,
    editors: Vec<Editor>,
    pins: Vec<Pin>,
    toast: Option<Toast>,
    settings_open: bool,
    last_area: Option<(usize, PxRect)>,
    next_id: u64,
    /// Frames for which we force the hidden root to run its ui (to open/close child windows).
    wake_frames: u8,
    /// Frames during which new windows get hidden from capture.
    affinity_frames: u8,
    recording: Option<RecSession>,
    quit_after_record: bool,
    trims: Vec<TrimEditor>,
    /// Recordings being saved without the trim editor.
    saves: Vec<(ExportHandle, RecFormat)>,
    quit_after_save: bool,
    /// Second Quit within this time discards unsaved recordings.
    quit_armed: Option<Instant>,
    /// Pointer / sound panel on the recording bar.
    bar_panel: bool,
    fx_preview: fx::Preview,
    bar_preview: fx::Preview,
    mics: Option<Vec<audio::Device>>,
    /// Debug builds: FRAMEGRAB_SELFTEST_SETTINGS=<png> opens Settings, saves a picture of it, quits.
    settings_shot: Option<(PathBuf, u32, Arc<AtomicBool>)>,
    /// Debug builds: FRAMEGRAB_SELFTEST_CARDS="<png>;<mp4>;<shot.png>" shows sample cards, saves a picture.
    cards_shot: Option<(PathBuf, u32, Arc<AtomicBool>)>,
    selftest_ready_done: Arc<AtomicBool>,
    /// Debug builds: FRAMEGRAB_SELFTEST_RECORD=<seconds> records the first monitor, then quits.
    selftest: Option<(f32, bool)>,
}

fn humanize(hk: &str) -> String {
    hk.split('+')
        .map(|p| {
            let p = p.trim();
            let p = p.strip_prefix("Digit").or_else(|| p.strip_prefix("Key")).unwrap_or(p);
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn primary_geometry() -> Geometry {
    let mut geo = Geometry { primary: Vec2::new(1920.0, 1080.0), scale: 1.0 };
    if let Ok(mons) = xcap::Monitor::all() {
        if let Some(m) = mons.iter().find(|m| m.is_primary().unwrap_or(false)).or(mons.first()) {
            let s = m.scale_factor().unwrap_or(1.0).max(0.5);
            geo = Geometry {
                primary: Vec2::new(m.width().unwrap_or(1920) as f32 / s, m.height().unwrap_or(1080) as f32 / s),
                scale: s,
            };
        }
    }
    geo
}

impl FramegrabApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> anyhow::Result<Self> {
        let ctx = cc.egui_ctx.clone();

        // Fonts: the annotation font is a system TTF so the preview matches the exported pixels.
        let mut fonts = egui::FontDefinitions::default();
        let font_bytes = crate::annotate::load_font_bytes();
        let family = egui::FontFamily::Name(crate::annotate::ANNOT_FONT.into());
        if let Some(bytes) = &font_bytes {
            fonts.font_data.insert(
                crate::annotate::ANNOT_FONT.into(),
                Arc::new(egui::FontData::from_owned(bytes.clone())),
            );
            fonts.families.insert(family, vec![crate::annotate::ANNOT_FONT.into()]);
        } else {
            let prop = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
            fonts.families.insert(family, prop);
        }
        ctx.set_fonts(fonts);
        let font = font_bytes.and_then(|b| ab_glyph::FontArc::try_from_vec(b).ok());

        let (tx, rx) = mpsc::channel();
        {
            let (tx, c) = (tx.clone(), ctx.clone());
            GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
                if e.state() == HotKeyState::Pressed {
                    let _ = tx.send(Msg::Hotkey(e.id()));
                    c.request_repaint();
                }
            }));
        }
        {
            let (tx, c) = (tx.clone(), ctx.clone());
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
                let _ = tx.send(Msg::Menu(e.id.0.clone()));
                c.request_repaint();
            })));
        }
        {
            let (tx, c) = (tx.clone(), ctx.clone());
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = e
                {
                    let _ = tx.send(Msg::TrayClick);
                    c.request_repaint();
                }
            }));
        }

        let cfg = Config::load();
        let mut app = Self {
            cfg,
            rx,
            tx,
            ctx,
            tray: None,
            stop_item: None,
            hotkeys: GlobalHotKeyManager::new().map_err(|e| eprintln!("hotkeys unavailable: {e}")).ok(),
            registered: Vec::new(),
            hotkey_errors: Vec::new(),
            font,
            geo: primary_geometry(),
            overlay: None,
            cards: Vec::new(),
            editors: Vec::new(),
            pins: Vec::new(),
            toast: None,
            settings_open: false,
            last_area: None,
            next_id: 1,
            wake_frames: 0,
            affinity_frames: 0,
            recording: None,
            quit_after_record: false,
            trims: Vec::new(),
            saves: Vec::new(),
            quit_after_save: false,
            quit_armed: None,
            bar_panel: false,
            fx_preview: fx::Preview::default(),
            bar_preview: fx::Preview::default(),
            mics: None,
            selftest_ready_done: Arc::default(),
            cards_shot: None,
            settings_shot: if cfg!(debug_assertions) {
                std::env::var("FRAMEGRAB_SELFTEST_SETTINGS").ok().map(|p| (PathBuf::from(p), 0, Arc::default()))
            } else {
                None
            },
            selftest: if cfg!(debug_assertions) {
                std::env::var("FRAMEGRAB_SELFTEST_RECORD").ok().and_then(|v| v.parse().ok()).map(|s| (s, false))
            } else {
                None
            },
        };
        if cfg!(debug_assertions) {
            // keep test output out of the real folders
            if let Ok(d) = std::env::var("FRAMEGRAB_SELFTEST_DIR") {
                app.cfg.save_dir = PathBuf::from(d);
                if app.selftest.is_some() {
                    app.cfg.copy_to_clipboard = false;
                }
            }
        }
        if app.settings_shot.is_some() {
            app.settings_open = true;
        }
        if cfg!(debug_assertions) {
            // selftests: try a theme without touching the saved settings
            match std::env::var("FRAMEGRAB_SELFTEST_THEME").as_deref() {
                Ok("light") => app.cfg.theme = Theme::Light,
                Ok("dark") => app.cfg.theme = Theme::Dark,
                _ => {}
            }
        }
        app.cfg.theme.apply(&app.ctx);
        if cfg!(debug_assertions) {
            // selftests for the docs pictures:
            // FRAMEGRAB_SELFTEST_EDITOR="<image.png>;<shot.png>" opens the editor with sample annotations
            if let Some((src, shot)) = std::env::var("FRAMEGRAB_SELFTEST_EDITOR").ok().as_deref().and_then(|s| s.split_once(';')) {
                if let Ok(img) = image::open(src) {
                    app.open_editor(Arc::new(img.to_rgba8()));
                    if let Some(ed) = app.editors.last_mut() {
                        ed.demo();
                        ed.shot = Some((PathBuf::from(shot), 0, Arc::default()));
                    }
                }
            }
            // FRAMEGRAB_SELFTEST_CARDS="<image.png>;<video.mp4>;<shot.png>": a screenshot card and a
            // recording card (the first one drawn as if the pointer were on it)
            if let Some(spec) = std::env::var("FRAMEGRAB_SELFTEST_CARDS").ok() {
                let parts: Vec<&str> = spec.split(';').collect();
                if let ([_, video, shot], Ok(pic)) = (&parts[..], image::open(parts[0])) {
                    let pic = Arc::new(pic.to_rgba8());
                    for (k, vid) in [(0u64, Some((PathBuf::from(video), Duration::from_secs(8)))), (1, None)] {
                        let tex = texture(&app.ctx, &format!("card-demo-{k}"), &pic, TextureOptions::LINEAR);
                        app.cards.insert(0, Card { id: 900 + k, img: pic.clone(), tex, created: Instant::now(), origin: None, video: vid });
                    }
                    app.cards_shot = Some((PathBuf::from(shot), 0, Arc::default()));
                }
            }
            // FRAMEGRAB_SELFTEST_TRIMFILE=<file.mp4> opens the trim editor on a file
            // (with FRAMEGRAB_SELFTEST_TRIM / _SHOT as after a recording)
            if let Ok(src) = std::env::var("FRAMEGRAB_SELFTEST_TRIMFILE") {
                app.open_trim(PathBuf::from(src), false, RecFormat::Mp4);
                let spec = std::env::var("FRAMEGRAB_SELFTEST_TRIM").unwrap_or_else(|_| "1,6,mp4".into());
                if let Some(ed) = app.trims.last_mut() {
                    let parts: Vec<&str> = spec.split(',').collect();
                    let num = |i: usize| parts.get(i).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                    let fmt = if parts.get(2) == Some(&"gif") { RecFormat::Gif } else { RecFormat::Mp4 };
                    ed.auto = Some((num(0), num(1), fmt));
                    ed.screenshot_to = std::env::var("FRAMEGRAB_SELFTEST_SHOT").ok().map(PathBuf::from);
                }
            }
        }
        app.register_hotkeys();
        app.build_tray()?;
        std::thread::spawn(output::clean_recordings_cache);
        let hk = humanize(&app.cfg.hotkeys.area);
        app.show_toast(format!("Framegrab is running — {hk} to capture an area"));
        Ok(app)
    }

    fn build_tray(&mut self) -> anyhow::Result<()> {
        let h = &self.cfg.hotkeys;
        let item = |c: Command, label: &str, hk: Option<&str>| {
            let text = match hk {
                Some(hk) => format!("{label}\t{}", humanize(hk)),
                None => label.to_string(),
            };
            MenuItem::with_id(c.menu_id(), text, true, None)
        };
        let stop = item(Command::StopRecording, "Stop Recording", None);
        stop.set_enabled(self.recording.is_some());
        let menu = Menu::new();
        menu.append_items(&[
            &item(Command::Area, "Capture Area", Some(&h.area)),
            &item(Command::Window, "Capture Window", Some(&h.window)),
            &item(Command::Fullscreen, "Capture Fullscreen", Some(&h.fullscreen)),
            &item(Command::PreviousArea, "Capture Previous Area", Some(&h.previous_area)),
            &item(Command::Ocr, "Capture Text (OCR)", Some(&h.ocr)),
            &PredefinedMenuItem::separator(),
            &item(Command::RecordVideo, "Record Screen (MP4)", Some(&h.record_video)),
            &item(Command::RecordGif, "Record GIF", Some(&h.record_gif)),
            &stop,
            &PredefinedMenuItem::separator(),
            &item(Command::AnnotateFile, "Annotate Image…", None),
            &item(Command::OpenFolder, "Open Capture Folder", None),
            &item(Command::Settings, "Settings…", None),
            &PredefinedMenuItem::separator(),
            &item(Command::Quit, "Quit Framegrab", None),
        ])?;
        let icon = tray_icon::Icon::from_rgba(crate::make_icon(32), 32, 32)?;
        self.stop_item = Some(stop.clone());
        self.tray = Some(
            TrayIconBuilder::new()
                .with_tooltip("Framegrab — click to capture an area")
                .with_icon(icon)
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .build()?,
        );
        if self.recording.is_some() {
            self.set_tray_recording(true);
        }
        Ok(())
    }

    fn set_tray_recording(&mut self, on: bool) {
        if let Some(item) = &self.stop_item {
            item.set_enabled(on);
        }
        if let Some(tray) = &self.tray {
            let rgba = if on { crate::make_recording_icon(32) } else { crate::make_icon(32) };
            if let Ok(icon) = tray_icon::Icon::from_rgba(rgba, 32, 32) {
                let _ = tray.set_icon(Some(icon));
            }
            let tip = if on { "Framegrab — recording (click to stop)" } else { "Framegrab — click to capture an area" };
            let _ = tray.set_tooltip(Some(tip));
        }
    }

    fn register_hotkeys(&mut self) {
        let Some(mgr) = &self.hotkeys else { return };
        for (hk, _) in self.registered.drain(..) {
            let _ = mgr.unregister(hk);
        }
        self.hotkey_errors.clear();
        let h = self.cfg.hotkeys.clone();
        for (s, cmd) in [
            (h.area, Command::Area),
            (h.window, Command::Window),
            (h.fullscreen, Command::Fullscreen),
            (h.previous_area, Command::PreviousArea),
            (h.ocr, Command::Ocr),
            (h.record_video, Command::RecordVideo),
            (h.record_gif, Command::RecordGif),
        ] {
            if s.trim().is_empty() {
                continue;
            }
            match HotKey::from_str(&s) {
                Ok(hk) => match mgr.register(hk) {
                    Ok(()) => self.registered.push((hk, cmd)),
                    Err(e) => self.hotkey_errors.push(format!("{}: {e}", humanize(&s))),
                },
                Err(e) => self.hotkey_errors.push(format!("\"{s}\": {e}")),
            }
        }
        for e in &self.hotkey_errors {
            eprintln!("hotkey: {e}");
        }
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn wake(&mut self) {
        self.wake_frames = 3;
        self.affinity_frames = 12;
        self.ctx.request_repaint();
    }

    fn show_toast(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast { text: text.into(), until: Instant::now() + Duration::from_millis(2200) });
        self.wake();
    }

    // ------------------------------------------------------------------ commands

    fn run(&mut self, cmd: Command) {
        if self.overlay.is_some() && !matches!(cmd, Command::Quit) {
            return;
        }
        if self.recording.is_some() {
            match cmd {
                Command::RecordVideo | Command::RecordGif => {
                    // the record shortcut starts a waiting recording, and stops a running one
                    if matches!(self.recording.as_ref().map(|r| &r.phase), Some(RecPhase::Ready)) {
                        return self.begin_recording();
                    }
                    return self.stop_recording();
                }
                Command::StopRecording => return self.stop_recording(),
                Command::Area | Command::Window | Command::Fullscreen | Command::PreviousArea | Command::Ocr => {
                    return self.show_toast("Stop the recording first");
                }
                Command::Quit => {
                    self.quit_after_record = true;
                    let active = matches!(self.recording.as_ref().map(|r| &r.phase), Some(RecPhase::Active(_)));
                    if active {
                        self.stop_recording();
                        return self.show_toast("Saving the recording before quitting…");
                    }
                    self.cancel_recording();
                    if self.recording.is_some() {
                        return; // starting: quit once the recorder has shut down
                    }
                }
                _ => {}
            }
        }
        match cmd {
            Command::Area => self.start_overlay(OverlayKind::Image, false),
            Command::Window => self.start_overlay(OverlayKind::Image, true),
            Command::Ocr => self.start_overlay(OverlayKind::Ocr, false),
            Command::RecordVideo => self.start_overlay(OverlayKind::Record(RecFormat::Mp4), false),
            Command::RecordGif => self.start_overlay(OverlayKind::Record(RecFormat::Gif), false),
            Command::StopRecording => {}
            Command::Fullscreen => match capture::capture_monitors() {
                Ok(shots) => {
                    let cur = capture::cursor_pos().unwrap_or((0, 0));
                    let shot = shots.iter().find(|s| s.bounds.contains(cur.0, cur.1)).unwrap_or(&shots[0]);
                    let origin = Pos2::new(shot.bounds.x as f32 / shot.scale, shot.bounds.y as f32 / shot.scale);
                    let img = (*shot.image).clone();
                    self.handle_capture(img, Some(origin));
                }
                Err(e) => self.show_toast(format!("Capture failed: {e}")),
            },
            Command::PreviousArea => match self.last_area {
                None => self.start_overlay(OverlayKind::Image, false),
                Some((idx, r)) => match capture::capture_monitors() {
                    Ok(shots) => match shots.iter().find(|s| s.index == idx) {
                        Some(shot) => {
                            let img = capture::crop(&shot.image, r.x as u32, r.y as u32, r.w as u32, r.h as u32);
                            let origin = Pos2::new(
                                (shot.bounds.x + r.x) as f32 / shot.scale,
                                (shot.bounds.y + r.y) as f32 / shot.scale,
                            );
                            self.handle_capture(img, Some(origin));
                        }
                        None => self.start_overlay(OverlayKind::Image, false),
                    },
                    Err(e) => self.show_toast(format!("Capture failed: {e}")),
                },
            },
            Command::AnnotateFile => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg"])
                    .pick_file()
                {
                    match image::open(&path) {
                        Ok(img) => self.open_editor(Arc::new(img.to_rgba8())),
                        Err(e) => self.show_toast(format!("Could not open image: {e}")),
                    }
                }
            }
            Command::OpenFolder => output::open_folder(&self.cfg.save_dir),
            Command::Settings => {
                self.settings_open = true;
                self.wake();
            }
            Command::Quit => {
                let unsaved = self.trims.iter().any(|t| t.unsaved());
                let armed = self.quit_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(6));
                if (unsaved || !self.saves.is_empty()) && !armed {
                    self.quit_armed = Some(Instant::now());
                    let what = if unsaved { "A recording is open and not saved" } else { "A recording is still being saved" };
                    return self.show_toast(format!("{what} — choose Quit again to quit anyway"));
                }
                self.ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            }
        }
    }

    fn start_overlay(&mut self, kind: OverlayKind, window_mode: bool) {
        // Freeze the screens first, before any of our windows appear.
        let shots = match capture::capture_monitors() {
            Ok(s) => s,
            Err(e) => return self.show_toast(format!("Capture failed: {e}")),
        };
        let windows = capture::list_windows();
        let screens = shots
            .into_iter()
            .map(|shot| {
                let tex = texture(&self.ctx, &format!("overlay-{}", shot.index), &shot.image, TextureOptions::NEAREST);
                OverlayScreen { shot, tex }
            })
            .collect();
        self.overlay = Some(Overlay {
            kind,
            window_mode,
            screens,
            windows,
            drag: None,
            result: None,
            cancelled: false,
            focused: false,
        });
        self.wake();
    }

    fn handle_capture(&mut self, img: RgbaImage, origin: Option<Pos2>) {
        let img = Arc::new(img);
        let mut notes = Vec::new();
        if self.cfg.copy_to_clipboard {
            match output::copy_image(&img) {
                Ok(()) => notes.push("copied".to_string()),
                Err(e) => notes.push(format!("copy failed: {e}")),
            }
        }
        if self.cfg.save_to_disk {
            match output::save_auto(&img, &self.cfg) {
                Ok(p) => notes.push(format!("saved {}", p.file_name().unwrap_or_default().to_string_lossy())),
                Err(e) => notes.push(format!("save failed: {e}")),
            }
        }
        if self.cfg.show_quick_access {
            let id = self.alloc_id();
            let tex = texture(&self.ctx, &format!("card-{id}"), &img, TextureOptions::LINEAR);
            self.cards.insert(0, Card { id, img: img.clone(), tex, created: Instant::now(), origin, video: None });
            self.cards.truncate(4);
        }
        if self.cfg.open_editor {
            self.open_editor(img.clone());
        }
        if !self.cfg.show_quick_access && !notes.is_empty() {
            let mut t = notes.join(", ");
            if let Some(f) = t.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            self.show_toast(t);
        }
        self.wake();
    }

    fn open_editor(&mut self, img: Arc<RgbaImage>) {
        let id = self.alloc_id();
        self.editors.push(Editor::new(&self.ctx, id, img));
        self.wake();
    }

    fn open_pin(&mut self, img: Arc<RgbaImage>, pos: Option<Pos2>) {
        let id = self.alloc_id();
        let tex = texture(&self.ctx, &format!("pin-{id}"), &img, TextureOptions::LINEAR);
        let mut size = Vec2::new(img.width() as f32, img.height() as f32) / self.geo.scale;
        let max = self.geo.primary * 0.7;
        let fit = (max.x / size.x).min(max.y / size.y).min(1.0);
        size *= fit;
        let pos = pos.or(Some(((self.geo.primary - size) / 2.0).to_pos2()));
        self.pins.push(Pin { id, img, tex, size, pos, opacity: 1.0, open: true, resized: false });
        self.wake();
    }

    fn process(&mut self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Copy(img, editor) => {
                    let msg = match output::copy_image(&img) {
                        Ok(()) => "Copied to clipboard".to_string(),
                        Err(e) => format!("Copy failed: {e}"),
                    };
                    self.report(editor, msg);
                }
                Action::Save(img, editor) => {
                    let msg = match output::save_auto(&img, &self.cfg) {
                        Ok(p) => format!("Saved to {}", p.display()),
                        Err(e) => format!("Save failed: {e}"),
                    };
                    self.report(editor, msg);
                }
                Action::SaveAs(img, editor) => match output::save_as(&img, &self.cfg) {
                    Ok(Some(p)) => self.report(editor, format!("Saved to {}", p.display())),
                    Ok(None) => {}
                    Err(e) => self.report(editor, format!("Save failed: {e}")),
                },
                Action::Pin(img, pos) => self.open_pin(img, pos),
                Action::Edit(img) => self.open_editor(img),
                Action::OpenFile(p) => output::open_file(&p),
                Action::RevealFile(p) => output::reveal_file(&p),
                Action::CopyFile(p) => match output::copy_file(&p) {
                    Ok(()) => self.show_toast("Copied the file — paste it anywhere"),
                    Err(e) => self.show_toast(format!("Copy failed: {e}")),
                },
                Action::SaveFileAs(p) => {
                    let ext = p.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
                    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let dest = rfd::FileDialog::new()
                        .set_directory(&self.cfg.save_dir)
                        .set_file_name(&name)
                        .add_filter(ext.to_uppercase(), &[ext.as_str()])
                        .save_file();
                    if let Some(dest) = dest {
                        match std::fs::copy(&p, &dest) {
                            Ok(_) => self.show_toast(format!("Saved to {}", dest.display())),
                            Err(e) => self.show_toast(format!("Save failed: {e}")),
                        }
                    }
                }
                Action::Trim(p) => self.open_trim(p, false, RecFormat::Mp4),
            }
        }
    }

    fn report(&mut self, editor: Option<u64>, msg: String) {
        match editor.and_then(|id| self.editors.iter_mut().find(|e| e.id == id)) {
            Some(ed) => ed.status = msg,
            None => self.show_toast(msg),
        }
    }

    fn has_windows(&self) -> bool {
        self.overlay.is_some()
            || !self.cards.is_empty()
            || !self.editors.is_empty()
            || !self.pins.is_empty()
            || self.toast.is_some()
            || self.settings_open
            || self.recording.is_some()
            || !self.trims.is_empty()
            || !self.saves.is_empty()
    }

    // ------------------------------------------------------------------ overlay

    fn overlay_ui(&mut self) {
        let Some(ov) = self.overlay.as_mut() else { return };
        let show_mag = self.cfg.show_magnifier;
        let ctx = self.ctx.clone();
        let cursor = capture::cursor_pos();
        for si in 0..ov.screens.len() {
            let index = ov.screens[si].shot.index;
            let builder = ViewportBuilder::default()
                .with_title("Framegrab capture")
                .with_decorations(false)
                .with_monitor(index)
                .with_always_on_top()
                .with_taskbar(false)
                .with_resizable(false);
            ctx.show_viewport_immediate(ViewportId::from_hash_of(("overlay", index)), builder, |ui, _| {
                overlay_screen(ui, ov, si, show_mag);
            });
            if !ov.focused {
                if let Some((cx, cy)) = cursor {
                    if ov.screens[si].shot.bounds.contains(cx, cy) {
                        ctx.send_viewport_cmd_to(ViewportId::from_hash_of(("overlay", index)), ViewportCommand::Focus);
                        ov.focused = true;
                    }
                }
            }
        }

        if ov.cancelled {
            self.overlay = None;
            self.wake();
        } else if let Some((si, r)) = ov.result.take() {
            let ov = self.overlay.take().unwrap();
            let shot = &ov.screens[si].shot;
            let img = capture::crop(&shot.image, r.x as u32, r.y as u32, r.w as u32, r.h as u32);
            let origin = Pos2::new((shot.bounds.x + r.x) as f32 / shot.scale, (shot.bounds.y + r.y) as f32 / shot.scale);
            match ov.kind {
                OverlayKind::Image => {
                    self.last_area = Some((shot.index, r));
                    self.handle_capture(img, Some(origin));
                }
                OverlayKind::Record(format) => {
                    let (index, bounds, scale) = (shot.index, shot.bounds, shot.scale);
                    self.start_session(index, bounds, scale, r, format);
                }
                OverlayKind::Ocr => {
                    let (tx, c) = (self.tx.clone(), self.ctx.clone());
                    std::thread::spawn(move || {
                        let res = output::ocr(&img).map_err(|e| e.to_string()).and_then(|text| {
                            if !text.trim().is_empty() {
                                output::copy_text(&text).map_err(|e| e.to_string())?;
                            }
                            Ok(text)
                        });
                        let _ = tx.send(Msg::OcrDone(res));
                        c.request_repaint();
                    });
                    self.show_toast("Recognizing text…");
                }
            }
            self.wake();
        }
    }

    // ------------------------------------------------------------------ quick access

    fn quick_access_ui(&mut self, actions: &mut Vec<Action>) {
        if self.cards.is_empty() {
            return;
        }
        let timeout = self.cfg.quick_access_timeout;
        const W: f32 = 300.0;
        const THUMB_H: f32 = 150.0;
        const BAR_H: f32 = 34.0;
        const CARD_H: f32 = 8.0 + THUMB_H + 4.0 + BAR_H + 4.0;
        const GAP: f32 = 10.0;
        let h = self.cards.len() as f32 * (CARD_H + GAP) + GAP;
        let pos = Pos2::new(16.0, (self.geo.primary.y - h - 56.0).max(0.0));
        let builder = ViewportBuilder::default()
            .with_title(T_CARDS)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_position(pos)
            .with_inner_size([W, h]);
        let ctx = self.ctx.clone();
        let mut remove = Vec::new();
        let mut hovered_any = false;
        let shot = &mut self.cards_shot;
        ctx.show_viewport_immediate(ViewportId::from_hash_of("quick-access"), builder, |ui, _| {
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                remove.extend(self.cards.iter().map(|c| c.id));
            }
            hovered_any = ui.ctx().input(|i| i.pointer.hover_pos().is_some());
            let pal = Palette::of(ui);
            let weak = ui.visuals().weak_text_color();
            for (n, card) in self.cards.iter().enumerate() {
                let top = GAP + n as f32 * (CARD_H + GAP);
                let rect = Rect::from_min_size(Pos2::new(GAP, top), Vec2::new(W - 2.0 * GAP, CARD_H));
                let p = ui.painter();
                p.rect_filled(rect, 12.0, pal.hud_bg);
                p.rect_stroke(rect, 12.0, Stroke::new(1.0, pal.hud_border), StrokeKind::Inside);

                // ---- thumbnail
                let tb = Rect::from_min_size(rect.min + Vec2::splat(8.0), Vec2::new(rect.width() - 16.0, THUMB_H));
                let isz = Vec2::new(card.img.width() as f32, card.img.height() as f32);
                let f = (tb.width() / isz.x).min(tb.height() / isz.y);
                let tr = Rect::from_center_size(tb.center(), isz * f);
                p.rect_filled(tb, 8.0, pal.media_bg);
                p.image(card.tex.id(), tr, uv01(), Color32::WHITE);
                let mp4 = card.video.as_ref().is_some_and(|(path, _)| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")));
                let thumb = ui.interact(tb, egui::Id::unique(("thumb", card.id)), Sense::click());
                let over = ui.rect_contains_pointer(tb) || shot.is_some();
                if card.video.is_some() && !over {
                    // play badge: this one is a video
                    let c = tr.center();
                    ui.painter().circle_filled(c, 19.0, Color32::from_black_alpha(150));
                    icons::paint(ui.painter(), Icon::Play, Rect::from_center_size(c + Vec2::new(1.5, 0.0), Vec2::splat(22.0)), Color32::WHITE);
                }
                let thumb_tip = match &card.video {
                    None => "Click to annotate",
                    Some(_) if mp4 => "Click to trim and play",
                    Some(_) => "Click to open",
                };
                let mut chip_clicked = false;
                if over {
                    ui.painter().rect_filled(tb, 8.0, Color32::from_black_alpha(110));
                    ui.painter().rect_stroke(tb, 8.0, Stroke::new(2.0, Color32::from_rgb(10, 132, 255)), StrokeKind::Inside);
                    let cw = 104.0;
                    let ch = 32.0;
                    let c = tb.center();
                    let left = Rect::from_center_size(c - Vec2::new(cw / 2.0 + 5.0, 0.0), Vec2::new(cw, ch));
                    let right = Rect::from_center_size(c + Vec2::new(cw / 2.0 + 5.0, 0.0), Vec2::new(cw, ch));
                    let copy = icons::chip(ui, left, egui::Id::unique(("chip-copy", card.id)), Icon::Copy, "Copy");
                    let save_label = if card.video.is_some() { "Save as…" } else { "Save" };
                    let save = icons::chip(ui, right, egui::Id::unique(("chip-save", card.id)), Icon::Save, save_label);
                    match &card.video {
                        None => {
                            if copy.on_hover_text("Copy the picture").clicked() {
                                actions.push(Action::Copy(card.img.clone(), None));
                                chip_clicked = true;
                            }
                            if save.on_hover_text("Save to the capture folder").clicked() {
                                actions.push(Action::Save(card.img.clone(), None));
                                chip_clicked = true;
                            }
                        }
                        Some((path, _)) => {
                            if copy.on_hover_text("Copy the file, to paste in a chat, mail or folder").clicked() {
                                actions.push(Action::CopyFile(path.clone()));
                                chip_clicked = true;
                            }
                            if save.on_hover_text("Save a copy somewhere else").clicked() {
                                actions.push(Action::SaveFileAs(path.clone()));
                                chip_clicked = true;
                            }
                        }
                    }
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if !chip_clicked && thumb.on_hover_text(thumb_tip).clicked() {
                    match &card.video {
                        None => {
                            actions.push(Action::Edit(card.img.clone()));
                            remove.push(card.id);
                        }
                        Some((path, _)) if mp4 => actions.push(Action::Trim(path.clone())),
                        Some((path, _)) => actions.push(Action::OpenFile(path.clone())),
                    }
                }

                // ---- bottom bar: what it is, then icon buttons on one line
                let bar = Rect::from_min_max(Pos2::new(rect.min.x + 8.0, tb.max.y + 4.0), Pos2::new(rect.max.x - 8.0, rect.max.y - 4.0));
                let label = match &card.video {
                    None => format!("{} × {}", card.img.width(), card.img.height()),
                    Some((path, dur)) => {
                        let ext = path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
                        let secs = dur.as_secs();
                        format!("{ext} · {}:{:02}", secs / 60, secs % 60)
                    }
                };
                ui.painter().text(bar.left_center() + Vec2::new(4.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(13.0), weak);
                let buttons: Vec<(Icon, &str)> = match &card.video {
                    None => vec![(Icon::Copy, "Copy"), (Icon::Save, "Save"), (Icon::Edit, "Annotate"), (Icon::Pin, "Pin to the screen"), (Icon::Close, "Close")],
                    Some(_) if mp4 => vec![(Icon::Edit, "Trim and play"), (Icon::Play, "Open in your video player"), (Icon::Folder, "Show in folder"), (Icon::Copy, "Copy the file"), (Icon::Close, "Close")],
                    Some(_) => vec![(Icon::Play, "Open"), (Icon::Folder, "Show in folder"), (Icon::Copy, "Copy the file"), (Icon::Close, "Close")],
                };
                let bs = 30.0;
                let mut x = bar.max.x - buttons.len() as f32 * (bs + 2.0) + 2.0;
                for (icon, tip) in buttons {
                    let br = Rect::from_min_size(Pos2::new(x, bar.center().y - bs / 2.0), Vec2::splat(bs));
                    x += bs + 2.0;
                    if !icons::button(ui, br, egui::Id::unique(("btn", card.id, tip)), icon, tip, pal.hud_text).clicked() {
                        continue;
                    }
                    match (&card.video, icon) {
                        (_, Icon::Close) => remove.push(card.id),
                        (None, Icon::Copy) => actions.push(Action::Copy(card.img.clone(), None)),
                        (None, Icon::Save) => actions.push(Action::Save(card.img.clone(), None)),
                        (None, Icon::Edit) => {
                            actions.push(Action::Edit(card.img.clone()));
                            remove.push(card.id);
                        }
                        (None, Icon::Pin) => {
                            actions.push(Action::Pin(card.img.clone(), card.origin));
                            remove.push(card.id);
                        }
                        (Some((path, _)), Icon::Edit) => actions.push(Action::Trim(path.clone())),
                        (Some((path, _)), Icon::Play) => actions.push(Action::OpenFile(path.clone())),
                        (Some((path, _)), Icon::Folder) => actions.push(Action::RevealFile(path.clone())),
                        (Some((path, _)), Icon::Copy) => actions.push(Action::CopyFile(path.clone())),
                        _ => {}
                    }
                }
            }
            // debug selftest: picture of the cards, then quit
            if let Some((path, frames, done)) = shot {
                *frames += 1;
                if *frames == 30 {
                    let (path, done, c) = (path.clone(), done.clone(), ui.ctx().clone());
                    ui.ctx().request_screenshot(move |img| {
                        let px: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                        if let Some(rgba) = image::RgbaImage::from_raw(img.resolution()[0] as u32, img.resolution()[1] as u32, px) {
                            let _ = rgba.save(&path);
                        }
                        done.store(true, std::sync::atomic::Ordering::SeqCst);
                        c.request_repaint();
                    });
                }
                if done.load(std::sync::atomic::Ordering::SeqCst) {
                    eprintln!("selftest: cards screenshot {}", path.display());
                    ui.ctx().send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
                }
                ui.ctx().request_repaint();
            }
        });
        if timeout > 0 && !hovered_any {
            let limit = Duration::from_secs(timeout as u64);
            remove.extend(self.cards.iter().filter(|c| c.created.elapsed() > limit).map(|c| c.id));
            self.ctx.request_repaint_after(Duration::from_millis(500));
        }
        if !remove.is_empty() {
            self.cards.retain(|c| !remove.contains(&c.id));
            self.wake();
        }
    }

    // ------------------------------------------------------------------ pins

    fn pins_ui(&mut self, actions: &mut Vec<Action>) {
        let ctx = self.ctx.clone();
        for pin in &mut self.pins {
            let mut builder = ViewportBuilder::default()
                .with_title("Framegrab pin")
                .with_decorations(false)
                .with_transparent(true)
                .with_always_on_top()
                .with_taskbar(false)
                .with_inner_size(pin.size);
            if let Some(p) = pin.pos {
                builder = builder.with_position(p);
            }
            ctx.show_viewport_immediate(ViewportId::from_hash_of(("pin", pin.id)), builder, |ui, _| {
                let c = ui.ctx().clone();
                if c.input(|i| i.viewport().close_requested()) {
                    pin.open = false;
                }
                let rect = c.content_rect();
                let resp = ui.interact(rect, egui::Id::unique(("pin", pin.id)), Sense::click_and_drag());
                let tint = Color32::from_white_alpha((pin.opacity * 255.0) as u8);
                ui.painter().image(pin.tex.id(), rect, uv01(), tint);
                ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, Color32::from_rgb(10, 132, 255)), StrokeKind::Inside);
                if resp.drag_started() {
                    c.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if resp.double_clicked() || c.input(|i| i.key_pressed(Key::Escape)) {
                    pin.open = false;
                }
                // scroll = zoom, ctrl+scroll = opacity
                let (scroll, ctrl) = c.input(|i| (i.smooth_scroll_delta.y, i.modifiers.ctrl));
                if resp.hovered() && scroll != 0.0 {
                    if ctrl {
                        pin.opacity = (pin.opacity + scroll * 0.002).clamp(0.2, 1.0);
                    } else {
                        let f = (1.0 + scroll * 0.002).clamp(0.8, 1.25);
                        let new = pin.size * f;
                        if new.x >= 48.0 && new.y >= 32.0 && new.x < 8000.0 {
                            pin.size = new;
                            pin.resized = true;
                        }
                    }
                }
                if pin.resized {
                    c.send_viewport_cmd(ViewportCommand::InnerSize(pin.size));
                    pin.resized = false;
                }
                // hover toolbar
                if resp.hovered() || resp.contains_pointer() {
                    let bar = Rect::from_min_size(rect.min + Vec2::splat(6.0), Vec2::new(176.0_f32.min(rect.width() - 12.0), 26.0));
                    ui.painter().rect_filled(bar, 6.0, Color32::from_black_alpha(170));
                    let labels = ["Copy", "Save", "Edit", "✕"];
                    let bw = bar.width() / labels.len() as f32;
                    for (k, l) in labels.iter().enumerate() {
                        let br = Rect::from_min_size(Pos2::new(bar.min.x + k as f32 * bw, bar.min.y), Vec2::new(bw, bar.height()));
                        if ui.put(br.shrink(2.0), egui::Button::new(*l).small().frame(false)).clicked() {
                            match k {
                                0 => actions.push(Action::Copy(pin.img.clone(), None)),
                                1 => actions.push(Action::SaveAs(pin.img.clone(), None)),
                                2 => actions.push(Action::Edit(pin.img.clone())),
                                _ => pin.open = false,
                            }
                        }
                    }
                }
                resp.on_hover_text("Drag to move · Scroll to zoom · Ctrl+Scroll for opacity · Double-click to close");
            });
            pin.pos = None; // only apply the initial position once
        }
        let before = self.pins.len();
        self.pins.retain(|p| p.open);
        if self.pins.len() != before {
            self.wake();
        }
    }

    // ------------------------------------------------------------------ editors

    fn editors_ui(&mut self, actions: &mut Vec<Action>) {
        let ctx = self.ctx.clone();
        let font = self.font.as_ref();
        let scale = self.geo.scale;
        for ed in &mut self.editors {
            let builder = ed.viewport_builder(scale);
            ctx.show_viewport_immediate(ViewportId::from_hash_of(("editor", ed.id)), builder, |ui, _| {
                ed.ui(ui, font, actions);
            });
        }
        let before = self.editors.len();
        self.editors.retain(|e| e.open);
        if self.editors.len() != before {
            self.wake();
        }
    }

    // ------------------------------------------------------------------ trim editors

    fn open_trim(&mut self, src: PathBuf, temp: bool, format: RecFormat) {
        let id = self.alloc_id();
        let ed = TrimEditor::new(&self.ctx, id, src, temp, format, self.cfg.gif_fps, self.cfg.gif_max_width, self.cfg.save_dir.clone());
        self.trims.push(ed);
        self.wake();
    }

    fn trims_ui(&mut self) {
        let ctx = self.ctx.clone();
        for ed in &mut self.trims {
            let builder = ed.viewport_builder();
            ctx.show_viewport_immediate(ViewportId::from_hash_of(("trim", ed.id)), builder, |ui, _| ed.ui(ui));
        }
        let mut finished = Vec::new();
        for ed in &mut self.trims {
            if let Some(d) = ed.done.take() {
                finished.push(d);
            }
        }
        let before = self.trims.len();
        self.trims.retain(|e| e.open);
        for d in finished {
            match d {
                trim::Done::Saved(e) => self.on_exported(e),
                trim::Done::Discarded => self.show_toast("Recording discarded"),
            }
        }
        if self.trims.len() != before {
            self.wake();
            if self.selftest.is_some() && self.trims.is_empty() {
                eprintln!("selftest: editor closed");
                self.ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            }
        }
    }

    /// Save a recording straight away (trim editor turned off, or quitting).
    fn start_direct_save(&mut self, src: PathBuf, format: RecFormat) {
        let job = ExportJob {
            dest: output::unique_path(&self.cfg.save_dir, &output::recording_file_name(format.ext())),
            src,
            start: 0.0,
            end: f64::MAX,
            format,
            gif_fps: self.cfg.gif_fps,
            gif_max_width: self.cfg.gif_max_width,
            audio: true,
            delete_src: true,
        };
        let c = self.ctx.clone();
        self.saves.push((media::spawn_export(job, move || c.request_repaint()), format));
        if format == RecFormat::Gif {
            self.show_toast("Making the GIF…");
        }
    }

    fn poll_saves(&mut self) {
        let mut done = Vec::new();
        self.saves.retain(|(h, _)| match h.take() {
            Some(r) => {
                done.push(r);
                false
            }
            None => true,
        });
        for r in done {
            match r {
                Ok(Some(e)) => self.on_exported(e),
                Ok(None) => {}
                Err(e) => self.show_toast(format!("Saving the recording failed: {e}")),
            }
        }
        if self.quit_after_save && self.saves.is_empty() {
            self.ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        }
        if !self.saves.is_empty() {
            self.ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// A recording has been written to its final file.
    fn on_exported(&mut self, e: Exported) {
        if self.selftest.is_some() {
            eprintln!("selftest: exported {} ({:.2}s, {} bytes)", e.path.display(), e.duration.as_secs_f32(), e.bytes);
        }
        let name = e.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut note = format!("Saved {name} — {:.1} s, {:.1} MB", e.duration.as_secs_f32(), e.bytes as f64 / 1e6);
        if self.cfg.copy_to_clipboard {
            if let Err(err) = output::copy_file(&e.path) {
                note = format!("{note} (copy failed: {err})");
            }
        }
        if self.cfg.show_quick_access {
            let id = self.alloc_id();
            let img = Arc::new(e.thumb);
            let tex = texture(&self.ctx, &format!("card-{id}"), &img, TextureOptions::LINEAR);
            self.cards.insert(0, Card { id, img, tex, created: Instant::now(), origin: None, video: Some((e.path, e.duration)) });
            self.cards.truncate(4);
            self.wake();
        } else {
            self.show_toast(note);
        }
    }

    // ------------------------------------------------------------------ settings

    fn settings_ui(&mut self) {
        if !self.settings_open {
            return;
        }
        let ctx = self.ctx.clone();
        let builder = ViewportBuilder::default()
            .with_title("Framegrab Settings")
            .with_inner_size([620.0, 860.0])
            .with_min_inner_size([520.0, 480.0]);
        let before = serde_json::to_string(&self.cfg).unwrap_or_default();
        let mut apply_hotkeys = false;
        let mut close = false;
        ctx.show_viewport_immediate(ViewportId::from_hash_of("settings"), builder, |ui, _| {
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                close = true;
            }
            if let Some((path, frames, done)) = &mut self.settings_shot {
                *frames += 1;
                if *frames == 40 {
                    let (path, done, c) = (path.clone(), done.clone(), ui.ctx().clone());
                    ui.ctx().request_screenshot(move |img| {
                        let px: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                        if let Some(rgba) = image::RgbaImage::from_raw(img.resolution()[0] as u32, img.resolution()[1] as u32, px) {
                            let _ = rgba.save(&path);
                        }
                        done.store(true, std::sync::atomic::Ordering::SeqCst);
                        c.request_repaint();
                    });
                }
                if done.load(std::sync::atomic::Ordering::SeqCst) {
                    eprintln!("selftest: settings screenshot {}", path.display());
                    ui.ctx().send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
                }
                ui.ctx().request_repaint();
            }
            egui::CentralPanel::default().show(ui, |ui| {
              egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.heading("Framegrab");
                ui.add_space(8.0);
                egui::Grid::new("settings-grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Appearance");
                    ui.horizontal(|ui| {
                        for t in Theme::ALL {
                            if ui.selectable_value(&mut self.cfg.theme, t, t.label()).changed() {
                                t.apply(ui.ctx());
                            }
                        }
                    });
                    ui.end_row();

                    ui.label("Save folder");
                    ui.horizontal(|ui| {
                        let mut s = self.cfg.save_dir.display().to_string();
                        if ui.add(egui::TextEdit::singleline(&mut s).desired_width(240.0)).changed() {
                            self.cfg.save_dir = PathBuf::from(s);
                        }
                        if ui.button("Browse…").clicked() {
                            if let Some(d) = rfd::FileDialog::new().set_directory(&self.cfg.save_dir).pick_folder() {
                                self.cfg.save_dir = d;
                            }
                        }
                        if ui.button("Open").clicked() {
                            output::open_folder(&self.cfg.save_dir);
                        }
                    });
                    ui.end_row();

                    ui.label("File format");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.cfg.format, ImageFormat::Png, "PNG");
                        ui.radio_value(&mut self.cfg.format, ImageFormat::Jpeg, "JPEG");
                        if self.cfg.format == ImageFormat::Jpeg {
                            ui.add(egui::Slider::new(&mut self.cfg.jpeg_quality, 40..=100).text("quality"));
                        }
                    });
                    ui.end_row();

                    ui.label("After capture");
                    ui.vertical(|ui| {
                        ui.checkbox(&mut self.cfg.copy_to_clipboard, "Copy to clipboard");
                        ui.checkbox(&mut self.cfg.save_to_disk, "Save to the folder");
                        ui.checkbox(&mut self.cfg.show_quick_access, "Show the quick-access card");
                        ui.checkbox(&mut self.cfg.open_editor, "Open the annotation editor");
                    });
                    ui.end_row();

                    ui.label("Card auto-close");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut self.cfg.quick_access_timeout).range(0..=600).suffix(" s"));
                        ui.label(egui::RichText::new("0 = keep until closed").weak());
                    });
                    ui.end_row();

                    ui.label("Capture overlay");
                    ui.checkbox(&mut self.cfg.show_magnifier, "Show magnifier");
                    ui.end_row();

                    ui.label("Recording");
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label("MP4");
                            ui.add(egui::DragValue::new(&mut self.cfg.video_fps).range(5..=60).suffix(" fps"));
                            ui.add_space(12.0);
                            ui.label("GIF");
                            ui.add(egui::DragValue::new(&mut self.cfg.gif_fps).range(5..=30).suffix(" fps"));
                        });
                        ui.horizontal(|ui| {
                            ui.label("Scale GIFs down to at most");
                            ui.add(egui::DragValue::new(&mut self.cfg.gif_max_width).range(0..=3840).suffix(" px"));
                            ui.label(egui::RichText::new("wide (0 = full size)").weak());
                        });
                        ui.checkbox(&mut self.cfg.open_trim_editor, "Open the trim editor when a recording stops")
                            .on_hover_text("Cut the start and end, then save as MP4 or GIF. Off: save straight away.");
                        ui.label(egui::RichText::new("Recordings are saved to the folder above.").weak());
                    });
                    ui.end_row();

                    ui.label("Sound");
                    ui.vertical(|ui| {
                        ui.checkbox(&mut self.cfg.record_mic, "Record my microphone");
                        if self.cfg.record_mic {
                            let mics = self.mics.get_or_insert_with(audio::list_microphones);
                            let current = if self.cfg.mic_device.is_empty() {
                                "Windows default microphone".to_string()
                            } else {
                                mics.iter().find(|d| d.id == self.cfg.mic_device).map(|d| d.name.clone()).unwrap_or_else(|| "(not connected)".into())
                            };
                            let mut refresh = false;
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                egui::ComboBox::from_id_salt("mic-device").width(280.0).selected_text(current).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.cfg.mic_device, String::new(), "Windows default microphone");
                                    for d in mics.iter() {
                                        ui.selectable_value(&mut self.cfg.mic_device, d.id.clone(), &d.name);
                                    }
                                });
                                refresh = ui.button("⟳").on_hover_text("Look for microphones again").clicked();
                            });
                            if refresh {
                                self.mics = None;
                            }
                        }
                        ui.checkbox(&mut self.cfg.record_system_audio, "Record the computer's sound")
                            .on_hover_text("Everything you hear: videos, calls, notifications…");
                        ui.label(egui::RichText::new("Both off by default. Sound goes into MP4s; GIFs have none.").weak());
                    });
                    ui.end_row();

                    ui.label("Pointer");
                    ui.vertical(|ui| {
                        let p = &mut self.cfg.pointer;
                        // whatever option is under the pointer is shown in the preview below
                        let mut hover: Option<fx::Hover> = None;
                        if ui.checkbox(&mut p.cursor, "Show the mouse cursor").hovered() {
                            hover = Some(fx::Hover::new(PointerFx { cursor: true, ..*p }, false, "cursor"));
                        }
                        if ui.checkbox(&mut p.halo, "Highlight the pointer all the time").hovered() {
                            hover = Some(fx::Hover::new(PointerFx { halo: true, ..*p }, false, "halo"));
                        }
                        if p.halo {
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                if let (_, Some(c)) = fx::swatches(ui, &mut p.halo_color, true) {
                                    hover = Some(fx::Hover::new(PointerFx { halo_color: c, ..*p }, false, "halo colour"));
                                }
                                if ui.add(egui::Slider::new(&mut p.halo_size, 12.0..=60.0).text("size").show_value(false)).hovered() {
                                    hover = Some(fx::Hover::new(*p, false, "halo size"));
                                }
                            });
                        }
                        ui.checkbox(&mut self.cfg.live_effects, "Also show the effects on my screen while recording")
                            .on_hover_text("Not only in the video: you see your halo and clicks as you record");
                        let p = &mut self.cfg.pointer;
                        if ui.checkbox(&mut p.clicks, "Show my clicks").hovered() {
                            hover = Some(fx::Hover::new(PointerFx { clicks: true, ..*p }, false, "clicks"));
                        }
                        if p.clicks {
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                ui.label("Effect");
                                for s in ClickStyle::ALL {
                                    if ui.selectable_value(&mut p.style, s, s.label()).hovered() {
                                        hover = Some(fx::Hover::new(PointerFx { style: s, ..*p }, false, s.label()));
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                ui.label("Left click ");
                                if let (_, Some(c)) = fx::swatches(ui, &mut p.left_color, true) {
                                    hover = Some(fx::Hover::new(PointerFx { left_color: c, ..*p }, false, "left click"));
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                ui.label("Right click");
                                if let (_, Some(c)) = fx::swatches(ui, &mut p.right_color, true) {
                                    hover = Some(fx::Hover::new(PointerFx { right_color: c, ..*p }, true, "right click"));
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                if ui.add(egui::Slider::new(&mut p.size, 10.0..=56.0).text("size").show_value(false)).hovered() {
                                    hover = Some(fx::Hover::new(*p, false, "size"));
                                }
                            });
                        }
                        ui.add_space(4.0);
                        let fxv = self.cfg.pointer;
                        if self.settings_shot.is_some() && hover.is_none() {
                            // selftest: show what hovering "Glow" looks like
                            hover = Some(fx::Hover::new(PointerFx { style: ClickStyle::Glow, ..fxv }, false, "Glow"));
                        }
                        self.fx_preview.show(ui, &fxv, hover, Vec2::new(330.0, 110.0));
                        ui.label(egui::RichText::new("You can also change these during a recording (⚙ on the recording bar).").weak());
                    });
                    ui.end_row();


                });

                ui.add_space(12.0);
                ui.separator();
                ui.label(egui::RichText::new("Global shortcuts").strong());
                ui.label(
                    egui::RichText::new("Format: ctrl+shift+Digit4, alt+KeyQ, PrintScreen, ctrl+F1 …").weak(),
                );
                egui::Grid::new("hotkey-grid").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    let h = &mut self.cfg.hotkeys;
                    for (label, v) in [
                        ("Capture area", &mut h.area),
                        ("Capture window", &mut h.window),
                        ("Capture fullscreen", &mut h.fullscreen),
                        ("Previous area", &mut h.previous_area),
                        ("Capture text (OCR)", &mut h.ocr),
                        ("Record screen (MP4)", &mut h.record_video),
                        ("Record GIF", &mut h.record_gif),
                    ] {
                        ui.label(label);
                        ui.add(egui::TextEdit::singleline(v).desired_width(220.0));
                        ui.end_row();
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Apply shortcuts").clicked() {
                        apply_hotkeys = true;
                    }
                    if ui.button("Reset to defaults").clicked() {
                        self.cfg.hotkeys = Default::default();
                        apply_hotkeys = true;
                    }
                });
                for e in &self.hotkey_errors {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
              });
            });
        });
        if apply_hotkeys {
            self.register_hotkeys();
            if let Err(e) = self.build_tray() {
                eprintln!("tray: {e}");
            }
        }
        if serde_json::to_string(&self.cfg).unwrap_or_default() != before {
            if let Err(e) = self.cfg.save() {
                eprintln!("config: save failed: {e}");
            }
        }
        if close {
            self.settings_open = false;
            self.wake();
        }
    }

    // ------------------------------------------------------------------ recording

    fn start_session(&mut self, index: usize, b: PxRect, s: f32, r: PxRect, format: RecFormat) {
        let rect = Rect::from_min_size(
            Pos2::new((b.x + r.x) as f32 / s, (b.y + r.y) as f32 / s),
            Vec2::new(r.w as f32 / s, r.h as f32 / s),
        );
        let screen = Rect::from_min_size(
            Pos2::new(b.x as f32 / s, b.y as f32 / s),
            Vec2::new(b.w as f32 / s, b.h as f32 / s),
        );
        let full = r.x <= 0 && r.y <= 0 && r.w >= b.w && r.h >= b.h;
        let opts = RecOptions {
            monitor: index,
            region: r,
            scale: s,
            fps: self.cfg.video_fps,
            pointer: self.cfg.pointer,
            live_fx: self.cfg.live_effects,
            audio: AudioOptions {
                mic: self.cfg.record_mic.then(|| self.cfg.mic_device.clone()),
                system: self.cfg.record_system_audio,
                tone: self.selftest.is_some() && std::env::var("FRAMEGRAB_SELFTEST_TONE").is_ok(),
            },
            path: output::new_master_path(),
        };
        // Nothing starts by itself: the bar waits for Start (or the record shortcut again).
        self.bar_panel = false;
        self.recording = Some(RecSession {
            phase: RecPhase::Ready,
            opts: Some(opts),
            format,
            rect,
            screen,
            full,
            cancel_requested: false,
        });
        self.set_tray_recording(true);
        self.wake();
    }

    fn begin_recording(&mut self) {
        let Some(rs) = self.recording.as_mut() else { return };
        let Some(opts) = rs.opts.take() else { return };
        rs.phase = RecPhase::Starting;
        let (tx, c) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let (dtx, dc) = (tx.clone(), c.clone());
            let done: record::DoneFn = Box::new(move |res| {
                let _ = dtx.send(Msg::RecordDone(res));
                dc.request_repaint();
            });
            let res = record::start(opts, done).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::RecordStarted(res));
            c.request_repaint();
        });
    }

    fn on_record_started(&mut self, res: Result<record::Recording, String>) {
        let Some(rs) = self.recording.as_mut() else {
            // Session was dropped meanwhile: throw the recording away.
            if let Ok(mut rec) = res {
                rec.cancel();
            }
            return;
        };
        match res {
            Ok(mut rec) => {
                if rs.cancel_requested {
                    rec.cancel();
                    rs.phase = RecPhase::Saving;
                } else {
                    rs.phase = RecPhase::Active(rec);
                }
            }
            Err(e) => {
                self.end_session();
                self.show_toast(format!("Could not start recording: {e}"));
            }
        }
        self.wake();
    }

    fn on_record_done(&mut self, res: Result<Option<RecResult>, String>) {
        let format = self.recording.as_ref().map(|r| r.format).unwrap_or(RecFormat::Mp4);
        self.end_session();
        if self.selftest.is_some() {
            match &res {
                Ok(Some(r)) => eprintln!("selftest: recorded {} ({:.1}s, audio {}, {:?})", r.path.display(), r.duration.as_secs_f32(), r.has_audio, r.warnings),
                Ok(None) => eprintln!("selftest: discarded"),
                Err(e) => eprintln!("selftest: failed: {e}"),
            }
        }
        match res {
            Ok(Some(r)) => {
                if !r.warnings.is_empty() {
                    self.show_toast(format!("Recorded, but {}", r.warnings.join("; ")));
                }
                let auto = self.selftest.and(std::env::var("FRAMEGRAB_SELFTEST_TRIM").ok());
                if self.quit_after_record && auto.is_none() {
                    // quitting: no editor, just keep the recording
                    self.quit_after_save = true;
                    self.start_direct_save(r.path, format);
                } else if self.cfg.open_trim_editor || auto.is_some() {
                    self.open_trim(r.path, true, format);
                    if let (Some(spec), Some(ed)) = (auto, self.trims.last_mut()) {
                        // "start,end,mp4|gif"
                        let parts: Vec<&str> = spec.split(',').collect();
                        let num = |i: usize| parts.get(i).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                        let fmt = if parts.get(2) == Some(&"gif") { RecFormat::Gif } else { RecFormat::Mp4 };
                        ed.auto = Some((num(0), num(1), fmt));
                        ed.screenshot_to = std::env::var("FRAMEGRAB_SELFTEST_SHOT").ok().map(PathBuf::from);
                    }
                } else {
                    self.start_direct_save(r.path, format);
                }
            }
            Ok(None) => {
                self.show_toast("Recording discarded");
                if self.quit_after_record {
                    self.ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
                }
            }
            Err(e) => {
                self.show_toast(format!("Recording failed: {e}"));
                if self.quit_after_record {
                    self.ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
                }
            }
        }
        self.wake();
    }

    fn end_session(&mut self) {
        self.recording = None;
        self.set_tray_recording(false);
        self.wake();
    }

    /// Stop and keep the recording (or call off one that has not started).
    fn stop_recording(&mut self) {
        let Some(rs) = self.recording.as_mut() else { return };
        match std::mem::replace(&mut rs.phase, RecPhase::Saving) {
            RecPhase::Ready => self.end_session(),
            RecPhase::Starting => {
                rs.phase = RecPhase::Starting;
                rs.cancel_requested = true;
            }
            RecPhase::Active(mut rec) => rec.stop(),
            RecPhase::Saving => {}
        }
        self.wake();
    }

    /// Stop and delete the recording.
    fn cancel_recording(&mut self) {
        let Some(rs) = self.recording.as_mut() else { return };
        match std::mem::replace(&mut rs.phase, RecPhase::Saving) {
            RecPhase::Ready => {
                self.end_session();
                if self.quit_after_record {
                    self.ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
                }
            }
            RecPhase::Starting => {
                rs.phase = RecPhase::Starting;
                rs.cancel_requested = true;
            }
            RecPhase::Active(mut rec) => rec.cancel(),
            RecPhase::Saving => {}
        }
        self.wake();
    }

    fn recording_ui(&mut self) {
        let Some(rs) = self.recording.as_mut() else { return };
        let ctx = self.ctx.clone();
        let red = Color32::from_rgb(255, 69, 58);

        // Frame around the recorded area: four thin strips just outside it, so nothing
        // ever covers what is being recorded (and clicks go straight through to it).
        if !rs.full {
            const M: f32 = 3.0;
            let col = match &rs.phase {
                RecPhase::Active(r) if !r.is_paused() => red,
                RecPhase::Ready | RecPhase::Starting => Color32::from_rgb(10, 132, 255),
                _ => Color32::from_gray(150),
            };
            let o = rs.rect.expand(M);
            let r = rs.rect;
            let strips = [
                Rect::from_min_max(o.min, Pos2::new(o.max.x, r.min.y)),
                Rect::from_min_max(Pos2::new(o.min.x, r.max.y), o.max),
                Rect::from_min_max(Pos2::new(o.min.x, r.min.y), Pos2::new(r.min.x, r.max.y)),
                Rect::from_min_max(Pos2::new(r.max.x, r.min.y), Pos2::new(o.max.x, r.max.y)),
            ];
            for (i, strip) in strips.iter().enumerate() {
                let builder = ViewportBuilder::default()
                    .with_title(T_REC_FRAME)
                    .with_decorations(false)
                    .with_always_on_top()
                    .with_taskbar(false)
                    .with_resizable(false)
                    .with_active(false)
                    .with_mouse_passthrough(true)
                    .with_position(strip.min)
                    .with_inner_size(strip.size());
                ctx.show_viewport_immediate(ViewportId::from_hash_of(("rec-frame", i)), builder, |ui, _| {
                    ui.painter().rect_filled(ui.ctx().content_rect().expand(2.0), 0.0, col);
                });
            }
        }

        // Controls bar: under the area, else above it, else inside at the bottom.
        // The pointer / sound panel opens on the side away from the area.
        const BAR: Vec2 = Vec2::new(480.0, 44.0);
        let panel_h = if self.bar_panel { 258.0 } else { 0.0 };
        let (mic_on, sys_on, live_on) = (self.cfg.record_mic, self.cfg.record_system_audio, self.cfg.live_effects);
        let size = BAR + Vec2::new(0.0, panel_h);
        let mut pos = Pos2::new(rs.rect.center().x - size.x / 2.0, rs.rect.max.y + 12.0);
        let mut panel_above = false;
        if pos.y + size.y > rs.screen.max.y - 8.0 {
            pos.y = rs.rect.min.y - size.y - 12.0;
            panel_above = true;
            if pos.y < rs.screen.min.y + 8.0 {
                pos.y = rs.rect.max.y - size.y - 56.0;
            }
        }
        pos.x = pos.x.clamp(rs.screen.min.x + 8.0, (rs.screen.max.x - size.x - 8.0).max(rs.screen.min.x));
        pos.y = pos.y.clamp(rs.screen.min.y + 8.0, (rs.screen.max.y - size.y - 8.0).max(rs.screen.min.y));
        let show_panel = self.bar_panel;
        let pointer = &mut self.cfg.pointer;
        let bar_preview = &mut self.bar_preview;
        let builder = ViewportBuilder::default()
            .with_title(T_REC_BAR)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_active(false)
            .with_position(pos)
            .with_inner_size(size);
        let mut cmd = None;
        let format = rs.format;
        let phase = &rs.phase;
        let bar_shot = if self.selftest.is_some() && show_panel { std::env::var("FRAMEGRAB_SELFTEST_PANEL").ok() } else { None };
        let ready_shot = if self.selftest.is_some() { std::env::var("FRAMEGRAB_SELFTEST_READY").ok() } else { None };
        let ready_done = self.selftest_ready_done.clone();
        ctx.show_viewport_immediate(ViewportId::from_hash_of("rec-bar"), builder, |ui, _| {
            if let (Some(path), RecPhase::Active(r)) = (&bar_shot, phase) {
                let t = r.elapsed().as_secs_f32();
                static TAKEN: AtomicBool = AtomicBool::new(false);
                if t >= 2.0 && !TAKEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    let path = path.clone();
                    ui.ctx().request_screenshot(move |img| {
                        let px: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                        if let Some(rgba) = image::RgbaImage::from_raw(img.resolution()[0] as u32, img.resolution()[1] as u32, px) {
                            let _ = rgba.save(&path);
                            eprintln!("selftest: bar screenshot {path}");
                        }
                    });
                }
                ui.ctx().request_repaint();
            }
            if let (Some(path), RecPhase::Ready) = (&ready_shot, phase) {
                static FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let n = FRAMES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 30 {
                    let (path, done) = (path.clone(), ready_done.clone());
                    ui.ctx().request_screenshot(move |img| {
                        let px: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                        if let Some(rgba) = image::RgbaImage::from_raw(img.resolution()[0] as u32, img.resolution()[1] as u32, px) {
                            let _ = rgba.save(&path);
                            eprintln!("selftest: ready bar screenshot {path}");
                        }
                        done.store(true, std::sync::atomic::Ordering::SeqCst);
                    });
                }
                if ready_done.load(std::sync::atomic::Ordering::SeqCst) {
                    cmd = Some(BarCmd::Cancel);
                }
                ui.ctx().request_repaint();
            }
            let full = ui.ctx().content_rect().shrink(1.0);
            let (bar, panel) = if panel_above {
                (Rect::from_min_max(Pos2::new(full.min.x, full.max.y - BAR.y + 2.0), full.max), Rect::from_min_max(full.min, Pos2::new(full.max.x, full.max.y - BAR.y - 2.0)))
            } else {
                (Rect::from_min_max(full.min, Pos2::new(full.max.x, full.min.y + BAR.y - 2.0)), Rect::from_min_max(Pos2::new(full.min.x, full.min.y + BAR.y + 2.0), full.max))
            };
            let pal = Palette::of(ui);
            for r in if show_panel { vec![bar, panel] } else { vec![bar] } {
                ui.painter().rect_filled(r, 12.0, pal.hud_bg);
                ui.painter().rect_stroke(r, 12.0, Stroke::new(1.0, pal.hud_border), StrokeKind::Inside);
            }
            if show_panel {
                let inner = panel.shrink2(Vec2::new(14.0, 10.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                    ui.spacing_mut().item_spacing.y = 7.0;
                    let before = *pointer;
                    let mut hover: Option<fx::Hover> = None;
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut pointer.cursor, "Cursor").hovered() {
                            hover = Some(fx::Hover::new(PointerFx { cursor: true, ..*pointer }, false, "cursor"));
                        }
                        if ui.checkbox(&mut pointer.halo, "Halo").hovered() {
                            hover = Some(fx::Hover::new(PointerFx { halo: true, ..*pointer }, false, "halo"));
                        }
                        if ui.checkbox(&mut pointer.clicks, "Clicks").hovered() {
                            hover = Some(fx::Hover::new(PointerFx { clicks: true, ..*pointer }, false, "clicks"));
                        }
                        let mut live = live_on;
                        if ui.checkbox(&mut live, "Also on my screen").on_hover_text("Show the halo and click effects on your screen while recording, not only in the video").changed() {
                            cmd = Some(BarCmd::SetLive(live));
                        }
                    });
                    ui.add_enabled_ui(pointer.clicks, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Effect");
                            for st in ClickStyle::ALL {
                                if ui.selectable_value(&mut pointer.style, st, st.label()).hovered() {
                                    hover = Some(fx::Hover::new(PointerFx { style: st, ..*pointer }, false, st.label()));
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Colour");
                            let mut c = pointer.left_color;
                            let (changed, over) = fx::swatches(ui, &mut c, false);
                            if changed {
                                pointer.left_color = c;
                                pointer.halo_color = c;
                            }
                            if let Some(c) = over {
                                hover = Some(fx::Hover::new(PointerFx { left_color: c, halo_color: c, ..*pointer }, false, "colour"));
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Size");
                            if ui.add(egui::Slider::new(&mut pointer.size, 10.0..=56.0).show_value(false)).hovered() {
                                hover = Some(fx::Hover::new(*pointer, false, "size"));
                            }
                        });
                    });
                    if *pointer != before {
                        cmd = Some(BarCmd::Pointer);
                    }
                    if bar_shot.is_some() && hover.is_none() {
                        hover = Some(fx::Hover::new(PointerFx { style: ClickStyle::Ring, ..*pointer }, false, "Ring"));
                    }
                    let fxv = *pointer;
                    bar_preview.show(ui, &fxv, hover, Vec2::new(ui.available_width(), 76.0));
                    match phase {
                        RecPhase::Ready => {
                            ui.horizontal(|ui| {
                                ui.label("Sound");
                                let (mut m, mut sy) = (mic_on, sys_on);
                                if ui.checkbox(&mut m, "Microphone").changed() {
                                    cmd = Some(BarCmd::SetMic(m));
                                }
                                if ui.checkbox(&mut sy, "Computer sound").changed() {
                                    cmd = Some(BarCmd::SetSystem(sy));
                                }
                            });
                        }
                        RecPhase::Active(r) => {
                            ui.horizontal(|ui| {
                                ui.label("Sound");
                                if r.has_mic {
                                    let m = r.mic_muted();
                                    if ui.selectable_label(m, if m { "🎤 Mic muted" } else { "🎤 Mic on" }).clicked() {
                                        cmd = Some(BarCmd::MuteMic(!m));
                                    }
                                }
                                if r.has_system {
                                    let m = r.system_muted();
                                    if ui.selectable_label(m, if m { "🔈 Sound muted" } else { "🔊 Sound on" }).clicked() {
                                        cmd = Some(BarCmd::MuteSystem(!m));
                                    }
                                }
                                if !r.has_mic && !r.has_system {
                                    ui.label(egui::RichText::new("none (choose it before pressing Start)").weak());
                                }
                            });
                        }
                        _ => {}
                    }
                });
            }
            let inner = bar.shrink2(Vec2::new(12.0, 6.0));
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(layout), |ui| {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                let (blink, label) = match phase {
                    RecPhase::Ready => (false, format!("{}  ready", format.label())),
                    RecPhase::Starting => (false, "Starting…".to_string()),
                    RecPhase::Active(r) => {
                        let s = r.elapsed().as_secs();
                        let t = format!("{:02}:{:02}  {}", s / 60, s % 60, format.label());
                        if r.is_paused() { (false, format!("{t}  paused")) } else { (true, t) }
                    }
                    RecPhase::Saving => (false, "Saving…".to_string()),
                };
                let on = !blink || ((ui.input(|i| i.time) / 0.6) as u64) % 2 == 0;
                ui.painter().circle_filled(dot.center(), 6.0, if on { red } else { red.gamma_multiply(0.35) });
                ui.label(egui::RichText::new(label).monospace().color(pal.hud_text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match phase {
                    RecPhase::Ready => {
                        if ui.selectable_label(show_panel, "⚙").on_hover_text("Pointer and sound").clicked() {
                            cmd = Some(BarCmd::TogglePanel);
                        }
                        if ui.button("Cancel").clicked() {
                            cmd = Some(BarCmd::Cancel);
                        }
                        let start = egui::Button::new(egui::RichText::new("●  Start").color(Color32::WHITE).strong()).fill(red.gamma_multiply(0.85));
                        if ui.add(start).on_hover_text("Start recording (or press the record shortcut again)").clicked() {
                            cmd = Some(BarCmd::StartNow);
                        }
                        ui.add_space(6.0);
                        if ui.selectable_label(sys_on, "🔊 Sound").on_hover_text("Record the computer's sound (click to turn on or off)").clicked() {
                            cmd = Some(BarCmd::SetSystem(!sys_on));
                        }
                        if ui.selectable_label(mic_on, "🎤 Mic").on_hover_text("Record your microphone (click to turn on or off)").clicked() {
                            cmd = Some(BarCmd::SetMic(!mic_on));
                        }
                    }
                    RecPhase::Starting => {
                        if ui.button("Cancel").clicked() {
                            cmd = Some(BarCmd::Cancel);
                        }
                    }
                    RecPhase::Active(r) => {
                        if ui.selectable_label(show_panel, "⚙").on_hover_text("Pointer and sound").clicked() {
                            cmd = Some(BarCmd::TogglePanel);
                        }
                        if ui.button("Discard").on_hover_text("Stop and delete the recording").clicked() {
                            cmd = Some(BarCmd::Cancel);
                        }
                        let stop = egui::Button::new(egui::RichText::new("Stop").color(Color32::WHITE)).fill(red.gamma_multiply(0.8));
                        if ui.add(stop).on_hover_text("Stop and save").clicked() {
                            cmd = Some(BarCmd::Stop);
                        }
                        let paused = r.is_paused();
                        if ui.button(if paused { "Resume" } else { "Pause" }).clicked() {
                            cmd = Some(BarCmd::Pause(!paused));
                        }
                        ui.add_space(6.0);
                        if r.has_system {
                            let m = r.system_muted();
                            if ui.selectable_label(!m, if m { "🔈" } else { "🔊" }).on_hover_text(if m { "Computer sound muted: click to record it again" } else { "Recording the computer's sound: click to mute" }).clicked() {
                                cmd = Some(BarCmd::MuteSystem(!m));
                            }
                        }
                        if r.has_mic {
                            let m = r.mic_muted();
                            if ui.selectable_label(!m, if m { "🎤 off" } else { "🎤" }).on_hover_text(if m { "Microphone muted: click to record it again" } else { "Recording your microphone: click to mute" }).clicked() {
                                cmd = Some(BarCmd::MuteMic(!m));
                            }
                        }
                    }
                    RecPhase::Saving => {}
                });
            });
        });
        match cmd {
            Some(BarCmd::StartNow) => {
                if matches!(rs.phase, RecPhase::Ready) {
                    self.begin_recording();
                    return;
                }
            }
            Some(BarCmd::Pause(p)) => {
                if let RecPhase::Active(r) = &mut rs.phase {
                    r.set_paused(p);
                }
            }
            Some(BarCmd::Stop) => self.stop_recording(),
            Some(BarCmd::Cancel) => self.cancel_recording(),
            Some(BarCmd::TogglePanel) => {
                self.bar_panel = !self.bar_panel;
                self.wake();
            }
            Some(BarCmd::Pointer) => {
                let p = self.cfg.pointer;
                match &mut rs.phase {
                    RecPhase::Active(r) => r.set_pointer(p),
                    _ => {
                        if let Some(o) = rs.opts.as_mut() {
                            o.pointer = p;
                        }
                    }
                }
                if let Err(e) = self.cfg.save() {
                    eprintln!("config: save failed: {e}");
                }
            }
            Some(BarCmd::SetMic(on)) => {
                self.cfg.record_mic = on;
                let dev = self.cfg.mic_device.clone();
                if let Some(o) = rs.opts.as_mut() {
                    o.audio.mic = on.then_some(dev);
                }
                let _ = self.cfg.save();
            }
            Some(BarCmd::SetSystem(on)) => {
                self.cfg.record_system_audio = on;
                if let Some(o) = rs.opts.as_mut() {
                    o.audio.system = on;
                }
                let _ = self.cfg.save();
            }
            Some(BarCmd::SetLive(on)) => {
                self.cfg.live_effects = on;
                match &rs.phase {
                    RecPhase::Active(r) => r.set_live_fx(on),
                    _ => {
                        if let Some(o) = rs.opts.as_mut() {
                            o.live_fx = on;
                        }
                    }
                }
                let _ = self.cfg.save();
            }
            Some(BarCmd::MuteMic(m)) => {
                if let RecPhase::Active(r) = &rs.phase {
                    r.set_mic_muted(m);
                }
            }
            Some(BarCmd::MuteSystem(m)) => {
                if let RecPhase::Active(r) = &rs.phase {
                    r.set_system_muted(m);
                }
            }
            None => {}
        }
        // Keep our controls out of the picture, and tick the timer.
        capture::exclude_own_windows(&[T_REC_FRAME, T_REC_BAR]);
        self.ctx.request_repaint_after(Duration::from_millis(200));
    }

    // ------------------------------------------------------------------ toast

    fn toast_ui(&mut self) {
        let Some(t) = &self.toast else { return };
        if Instant::now() > t.until {
            self.toast = None;
            self.wake();
            return;
        }
        let text = t.text.clone();
        let w = (text.chars().count() as f32 * 7.6 + 48.0).clamp(220.0, 640.0);
        let size = Vec2::new(w, 44.0);
        let pos = Pos2::new((self.geo.primary.x - w) / 2.0, self.geo.primary.y - 44.0 - 90.0);
        let builder = ViewportBuilder::default()
            .with_title(T_TOAST)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_mouse_passthrough(true)
            .with_position(pos)
            .with_inner_size(size);
        let ctx = self.ctx.clone();
        ctx.show_viewport_immediate(ViewportId::from_hash_of("toast"), builder, |ui, _| {
            let rect = ui.ctx().content_rect().shrink(2.0);
            let pal = Palette::of(ui);
            ui.painter().rect_filled(rect, 20.0, pal.hud_bg);
            ui.painter().rect_stroke(rect, 20.0, Stroke::new(1.0, pal.hud_border), StrokeKind::Inside);
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, &text, FontId::proportional(14.0), pal.hud_text);
        });
        self.ctx.request_repaint_after(Duration::from_millis(250));
    }
}

// ---------------------------------------------------------------------------
// Overlay drawing for one monitor.

fn overlay_screen(ui: &mut egui::Ui, ov: &mut Overlay, si: usize, show_mag: bool) {
    let ctx = ui.ctx().clone();
    let rect = ctx.content_rect();
    let scr = &ov.screens[si];
    let (iw, ih) = (scr.shot.image.width() as f32, scr.shot.image.height() as f32);
    let s = iw / rect.width(); // image px per point
    let to_px = |p: Pos2| {
        let v = (p - rect.min) * s;
        Pos2::new(v.x.clamp(0.0, iw), v.y.clamp(0.0, ih))
    };
    let to_pt = |p: Pos2| rect.min + p.to_vec2() / s;
    let bounds = scr.shot.bounds;

    let resp = ui.interact(rect, egui::Id::unique(("overlay", si)), Sense::click_and_drag());
    let painter = ui.painter();
    painter.image(scr.tex.id(), rect, uv01(), Color32::WHITE);

    let (esc, space, enter) =
        ctx.input(|i| (i.key_pressed(Key::Escape), i.key_pressed(Key::Space), i.key_pressed(Key::Enter)));
    if esc || resp.secondary_clicked() {
        ov.cancelled = true;
        return;
    }
    if space && ov.kind != OverlayKind::Ocr {
        ov.window_mode = !ov.window_mode;
        ov.drag = None;
    }
    if enter {
        ov.result = Some((si, PxRect { x: 0, y: 0, w: iw as i32, h: ih as i32 }));
        return;
    }

    let hover = resp.hover_pos().or_else(|| ctx.input(|i| i.pointer.latest_pos()));
    let hover_px = hover.map(to_px);

    // window under cursor (monitor-local px)
    let hovered_window = hover_px.and_then(|p| {
        let (gx, gy) = (bounds.x + p.x as i32, bounds.y + p.y as i32);
        ov.windows
            .iter()
            .find(|w| w.bounds.contains(gx, gy))
            .and_then(|w| w.bounds.intersect(&bounds).map(|r| (r, w.title.as_str())))
            .map(|(r, t)| (PxRect { x: r.x - bounds.x, y: r.y - bounds.y, w: r.w, h: r.h }, t))
    });
    let hovered_title = hovered_window.map(|(_, t)| t.to_owned());
    let hovered_window = hovered_window.map(|(r, _)| r);

    // ---- input
    let allow_drag = !ov.window_mode;
    if allow_drag && resp.drag_started() {
        if let Some(p) = resp.interact_pointer_pos() {
            let p = to_px(p);
            ov.drag = Some((si, p, p));
        }
    }
    if let Some((dsi, _, cur)) = ov.drag.as_mut() {
        if *dsi == si {
            if let Some(p) = resp.interact_pointer_pos() {
                *cur = to_px(p);
            }
        }
    }
    if resp.drag_stopped() {
        if let Some((dsi, a, b)) = ov.drag.take() {
            let r = Rect::from_two_pos(a, b);
            if dsi == si && r.width() >= 3.0 && r.height() >= 3.0 {
                ov.result = Some((
                    si,
                    PxRect {
                        x: r.min.x.round() as i32,
                        y: r.min.y.round() as i32,
                        w: r.width().round() as i32,
                        h: r.height().round() as i32,
                    },
                ));
                return;
            }
        }
    }
    if resp.clicked() && ov.drag.is_none() {
        if let Some(w) = hovered_window {
            ov.result = Some((si, w));
            return;
        }
    }

    // ---- selection to show
    let dragging_here = ov.drag.filter(|d| d.0 == si).map(|(_, a, b)| Rect::from_two_pos(a, b));
    let window_sel = if dragging_here.is_none() && ov.drag.is_none() && ov.kind != OverlayKind::Ocr {
        hovered_window.map(|w| {
            Rect::from_min_size(Pos2::new(w.x as f32, w.y as f32), Vec2::new(w.w as f32, w.h as f32))
        })
    } else {
        None
    };
    let sel_px = dragging_here.or(if ov.window_mode || dragging_here.is_none() { window_sel } else { None });
    let dim = Color32::from_black_alpha(110);
    match sel_px {
        Some(sp) => {
            let sr = Rect::from_min_max(to_pt(sp.min), to_pt(sp.max));
            for r in [
                Rect::from_min_max(rect.min, Pos2::new(rect.max.x, sr.min.y)),
                Rect::from_min_max(Pos2::new(rect.min.x, sr.max.y), rect.max),
                Rect::from_min_max(Pos2::new(rect.min.x, sr.min.y), Pos2::new(sr.min.x, sr.max.y)),
                Rect::from_min_max(Pos2::new(sr.max.x, sr.min.y), Pos2::new(rect.max.x, sr.max.y)),
            ] {
                painter.rect_filled(r, 0.0, dim);
            }
            let is_window = dragging_here.is_none();
            let col = if is_window { Color32::from_rgb(10, 132, 255) } else { Color32::WHITE };
            painter.rect_stroke(sr, 0.0, Stroke::new(if is_window { 3.0 } else { 1.0 }, col), StrokeKind::Outside);
            if is_window {
                painter.rect_filled(sr, 0.0, Color32::from_rgba_unmultiplied(10, 132, 255, 28));
            }
            // size label (plus the window title when picking a window)
            let mut label = format!("{} × {}", sp.width().round(), sp.height().round());
            if is_window {
                if let Some(t) = &hovered_title {
                    let t: String = t.chars().take(48).collect();
                    label = format!("{t}   {label}");
                }
            }
            let lp = Pos2::new(sr.max.x, (sr.max.y + 8.0).min(rect.max.y - 26.0));
            pill(painter, lp, Align2::RIGHT_TOP, &label);
        }
        None => {
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(60));
        }
    }

    // crosshair + magnifier
    if let (Some(h), Some(hp)) = (hover, hover_px) {
        if !ov.window_mode && resp.hovered() || ov.drag.is_some() {
            let st = Stroke::new(1.0, Color32::from_white_alpha(110));
            painter.hline(rect.x_range(), h.y, st);
            painter.vline(h.x, rect.y_range(), st);
            ctx.set_cursor_icon(CursorIcon::Crosshair);
        } else {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }
        if show_mag && resp.hovered() {
            magnifier(painter, scr, rect, h, hp, iw, ih);
        }
    }

    // hint bar
    let hint = match (ov.kind, ov.window_mode) {
        (OverlayKind::Ocr, _) => "Drag over text to copy it   ·   Esc to cancel",
        (OverlayKind::Record(_), true) => "Click a window to record it   ·   Space: area mode   ·   Esc to cancel",
        (OverlayKind::Record(_), false) => {
            "Drag an area to record   ·   Click a window   ·   Enter: whole screen   ·   Esc to cancel"
        }
        (_, true) => "Click a window to capture it   ·   Space: area mode   ·   Esc to cancel",
        (_, false) => "Drag to capture an area   ·   Click a window   ·   Space: window mode   ·   Enter: whole screen   ·   Esc",
    };
    pill(painter, Pos2::new(rect.center().x, rect.min.y + 18.0), Align2::CENTER_TOP, hint);
    ctx.request_repaint();
}

fn pill(painter: &egui::Painter, pos: Pos2, align: Align2, text: &str) {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(13.0), Color32::WHITE);
    let size = galley.size() + Vec2::new(18.0, 10.0);
    let r = align.anchor_size(pos, size);
    painter.rect_filled(r, 8.0, Color32::from_black_alpha(190));
    painter.galley(r.min + Vec2::new(9.0, 5.0), galley, Color32::WHITE);
}

fn magnifier(painter: &egui::Painter, scr: &OverlayScreen, rect: Rect, h: Pos2, hp: Pos2, iw: f32, ih: f32) {
    const BOX: f32 = 128.0;
    const PIX: f32 = 15.0; // image pixels across
    let mut origin = h + Vec2::new(24.0, 24.0);
    if origin.x + BOX > rect.max.x {
        origin.x = h.x - 24.0 - BOX;
    }
    if origin.y + BOX + 26.0 > rect.max.y {
        origin.y = h.y - 24.0 - BOX - 26.0;
    }
    let mr = Rect::from_min_size(origin, Vec2::splat(BOX));
    let (cx, cy) = (hp.x.floor().min(iw - 1.0), hp.y.floor().min(ih - 1.0));
    let half = (PIX / 2.0).floor();
    let uv = Rect::from_min_max(
        Pos2::new((cx - half) / iw, (cy - half) / ih),
        Pos2::new((cx + half + 1.0) / iw, (cy + half + 1.0) / ih),
    );
    painter.rect_filled(mr.expand(3.0), 6.0, Color32::from_black_alpha(200));
    painter.image(scr.tex.id(), mr, uv, Color32::WHITE);
    let cell = BOX / PIX;
    let center = Rect::from_min_size(mr.min + Vec2::splat(half * cell), Vec2::splat(cell));
    painter.rect_stroke(center, 0.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Outside);
    painter.rect_stroke(mr, 6.0, Stroke::new(1.0, Color32::from_white_alpha(80)), StrokeKind::Outside);
    let p = scr.shot.image.get_pixel(cx as u32, cy as u32).0;
    let label = format!("{}, {}   #{:02X}{:02X}{:02X}", cx as i32, cy as i32, p[0], p[1], p[2]);
    pill(painter, Pos2::new(mr.center().x, mr.max.y + 6.0), Align2::CENTER_TOP, &label);
}

// ---------------------------------------------------------------------------

impl eframe::App for FramegrabApp {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Hotkey(id) => {
                    if let Some(cmd) = self.registered.iter().find(|(hk, _)| hk.id() == id).map(|(_, c)| *c) {
                        self.run(cmd);
                    }
                }
                Msg::Menu(id) => {
                    if let Some(cmd) = Command::from_menu_id(&id) {
                        self.run(cmd);
                    }
                }
                Msg::TrayClick => {
                    if self.recording.is_some() {
                        self.stop_recording();
                    } else {
                        self.run(Command::Area);
                    }
                }
                Msg::RecordStarted(res) => self.on_record_started(res),
                Msg::RecordDone(res) => self.on_record_done(res),
                Msg::OcrDone(res) => match res {
                    Ok(t) if t.trim().is_empty() => self.show_toast("No text found"),
                    Ok(t) => {
                        let n = t.chars().count();
                        let preview: String = t.lines().next().unwrap_or("").chars().take(40).collect();
                        self.show_toast(format!("Copied {n} characters — “{preview}”"));
                    }
                    Err(e) => self.show_toast(format!("Text recognition failed: {e}")),
                },
            }
        }
        if let Some((secs, started)) = self.selftest {
            if !started {
                self.selftest = Some((secs, true));
                if let Ok(m) = xcap::Monitor::all().map(|m| m.into_iter().next()) {
                    if let Some(m) = m {
                        let b = PxRect { x: m.x().unwrap_or(0), y: m.y().unwrap_or(0), w: m.width().unwrap_or(0) as i32, h: m.height().unwrap_or(0) as i32 };
                        let mut r = PxRect { x: 0, y: 0, w: b.w, h: b.h };
                        // FRAMEGRAB_SELFTEST_REGION=x,y,w,h records part of the monitor
                        if let Ok(v) = std::env::var("FRAMEGRAB_SELFTEST_REGION") {
                            let n: Vec<i32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                            if let [x, y, w, h] = n[..] {
                                r = PxRect { x, y, w, h };
                            }
                        }
                        self.start_session(0, b, m.scale_factor().unwrap_or(1.0), r, RecFormat::Mp4);
                        if std::env::var("FRAMEGRAB_SELFTEST_READY").is_ok() {
                            // picture of the bar while it waits for Start, then cancel and quit
                            self.quit_after_record = true;
                        } else {
                            self.begin_recording();
                        }
                        if std::env::var("FRAMEGRAB_SELFTEST_PANEL").is_ok() {
                            self.bar_panel = true;
                        }
                    }
                }
            }
            if let Some(RecSession { phase: RecPhase::Active(rec), .. }) = &self.recording {
                if rec.elapsed().as_secs_f32() >= secs {
                    eprintln!("selftest: stopping");
                    self.quit_after_record = true;
                    self.stop_recording();
                }
            } else {
                self.ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        self.poll_saves();
        // The root window is hidden: ask eframe to run `ui` so child windows can be created/closed.
        if !self.trims.is_empty() || self.recording.is_some() || !self.saves.is_empty() {
            self.ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaintWhileHidden);
        }
        if self.wake_frames > 0 {
            self.wake_frames -= 1;
            self.ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaintWhileHidden);
            self.ctx.request_repaint();
        }
    }

    fn ui(&mut self, _ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut actions = Vec::new();
        self.overlay_ui();
        self.quick_access_ui(&mut actions);
        self.editors_ui(&mut actions);
        self.pins_ui(&mut actions);
        self.settings_ui();
        self.recording_ui();
        self.trims_ui();
        self.toast_ui();
        if self.affinity_frames > 0 {
            self.affinity_frames -= 1;
            capture::exclude_own_windows(&EXCLUDED);
        }
        if !actions.is_empty() {
            self.process(actions);
        }
        if !self.has_windows() {
            self.ctx.request_repaint_after(Duration::from_secs(3600));
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}
