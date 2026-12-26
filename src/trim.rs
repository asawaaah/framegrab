//! Trim editor: preview a recording, drag its start and end, and save it as MP4 or GIF.
//!
//! A player thread decodes frames on demand (seeking to the keyframe before, then
//! reading forward) and plays in real time; a second thread fills the film strip.

use crate::media::{self, ExportHandle, ExportJob, Exported, Format, Item, Reader};
use eframe::egui::{
    self, Align2, Color32, ColorImage, CursorIcon, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle,
    TextureOptions, Vec2,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PREVIEW_MAX: (u32, u32) = (1280, 800);
const STRIP: usize = 12;
const YELLOW: Color32 = Color32::from_rgb(255, 196, 0);
/// Shortest selection, in seconds.
const MIN_LEN: f64 = 0.2;

#[derive(Clone, Copy)]
struct Info {
    w: u32,
    h: u32,
    duration: f64,
    fps: u32,
    has_audio: bool,
}

#[derive(Default)]
struct Shared {
    info: Mutex<Option<Info>>,
    error: Mutex<Option<String>>,
    frame: Mutex<Option<(f64, ColorImage)>>,
    frame_gen: AtomicU64,
    strip: Mutex<Vec<Option<ColorImage>>>,
    strip_gen: AtomicU64,
    quit: AtomicBool,
    /// "Include sound" is off: play the preview without sound.
    muted: AtomicBool,
}

#[derive(Clone, Copy)]
enum Cmd {
    Seek(f64),
    Play(f64, f64),
    Pause,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Start,
    End,
    Head,
}

/// What the editor wants the app to do with a finished export.
pub enum Done {
    Saved(Exported),
    Discarded,
}

pub struct TrimEditor {
    pub id: u64,
    pub open: bool,
    src: PathBuf,
    /// The source is a temporary master: delete it when the editor closes.
    temp: bool,
    shared: Arc<Shared>,
    cmd: Sender<Cmd>,
    /// Same commands, for the sound player.
    acmd: Sender<Cmd>,
    threads: Vec<std::thread::JoinHandle<()>>,
    tex: Option<TextureHandle>,
    tex_gen: u64,
    strip_tex: Vec<Option<TextureHandle>>,
    strip_gen: u64,
    info: Option<Info>,
    start: f64,
    end: f64,
    pos: f64,
    /// While playing: when it started, from which time, and where it stops.
    play: Option<(Instant, f64, f64)>,
    drag: Option<Drag>,
    pub format: Format,
    pub gif_fps: u32,
    pub gif_width: u32,
    pub keep_audio: bool,
    export: Option<(ExportHandle, Instant)>,
    status: String,
    confirm_discard: bool,
    first_frame: bool,
    /// Set when the editor is done; the app takes it.
    pub done: Option<Done>,
    /// The app fills these in before saving.
    pub dest_dir: PathBuf,
    /// Testing: (start, end, format) to apply and save automatically.
    pub auto: Option<(f64, f64, Format)>,
    pub screenshot_to: Option<PathBuf>,
    shot_requested: bool,
    shot_done: Arc<AtomicBool>,
    opened: Instant,
    auto_played: bool,
    /// Testing: when the seek before the screenshot was made.
    seeked: Option<Instant>,
}

impl TrimEditor {
    pub fn new(ctx: &egui::Context, id: u64, src: PathBuf, temp: bool, format: Format, gif_fps: u32, gif_width: u32, dest_dir: PathBuf) -> Self {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let (atx, arx) = mpsc::channel();
        let mut threads = Vec::new();
        {
            let (shared, src) = (shared.clone(), src.clone());
            if let Ok(t) = std::thread::Builder::new().name("framegrab-sound".into()).spawn(move || sound_player(&src, &shared, arx)) {
                threads.push(t);
            }
        }
        {
            let (shared, ctx, src) = (shared.clone(), ctx.clone(), src.clone());
            if let Ok(t) = std::thread::Builder::new().name("framegrab-player".into()).spawn(move || player(&src, &shared, rx, &ctx)) {
                threads.push(t);
            }
        }
        {
            let (shared, ctx, src) = (shared.clone(), ctx.clone(), src.clone());
            if let Ok(t) = std::thread::Builder::new().name("framegrab-strip".into()).spawn(move || strip(&src, &shared, &ctx)) {
                threads.push(t);
            }
        }
        Self {
            id,
            open: true,
            src,
            temp,
            shared,
            cmd: tx,
            acmd: atx,
            threads,
            tex: None,
            tex_gen: 0,
            strip_tex: Vec::new(),
            strip_gen: 0,
            info: None,
            start: 0.0,
            end: 0.0,
            pos: 0.0,
            play: None,
            drag: None,
            format,
            gif_fps,
            gif_width,
            keep_audio: true,
            export: None,
            status: String::new(),
            confirm_discard: false,
            first_frame: true,
            done: None,
            dest_dir,
            auto: None,
            screenshot_to: None,
            shot_requested: false,
            shot_done: Arc::default(),
            opened: Instant::now(),
            auto_played: false,
            seeked: None,
        }
    }

    pub fn viewport_builder(&self) -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title("Framegrab — Trim recording")
            .with_inner_size([980.0, 700.0])
            .with_min_inner_size([640.0, 460.0])
    }

    /// A temporary recording that has not been saved yet.
    pub fn unsaved(&self) -> bool {
        self.temp && self.done.is_none()
    }

    fn duration(&self) -> f64 {
        self.info.map(|i| i.duration).unwrap_or(0.0)
    }

    fn send(&self, c: Cmd) {
        let _ = self.cmd.send(c);
        let _ = self.acmd.send(c);
    }

    fn playing(&self) -> bool {
        self.play.is_some()
    }

    fn seek(&mut self, t: f64) {
        self.pos = t.clamp(0.0, self.duration());
        self.play = None;
        self.send(Cmd::Seek(self.pos));
    }

    fn toggle_play(&mut self) {
        if self.playing() {
            self.play = None;
            self.send(Cmd::Pause);
        } else {
            let from = if self.pos >= self.end - 0.05 || self.pos < self.start { self.start } else { self.pos };
            self.pos = from;
            self.play = Some((Instant::now(), from, self.end));
            self.send(Cmd::Play(from, self.end));
        }
    }

    fn save(&mut self, dest: PathBuf, ctx: &egui::Context) {
        if self.playing() {
            self.toggle_play();
        }
        let whole = self.start < 0.01 && self.end > self.duration() - 0.01;
        let job = ExportJob {
            src: self.src.clone(),
            dest,
            start: self.start,
            end: if whole { f64::MAX } else { self.end },
            format: self.format,
            gif_fps: self.gif_fps,
            gif_max_width: self.gif_width,
            audio: self.keep_audio,
            delete_src: false,
        };
        let c = ctx.clone();
        self.export = Some((media::spawn_export(job, move || c.request_repaint()), Instant::now()));
        self.status.clear();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.first_frame {
            self.first_frame = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.temp && self.export.is_none() {
                self.confirm_discard = true;
            } else {
                self.open = false;
            }
        }
        self.pull(&ctx);
        self.finish_export();
        self.run_auto(&ctx);

        let busy = self.export.is_some();
        let dur = self.duration();

        // ---------- keyboard
        if !busy && !self.confirm_discard && self.info.is_some() {
            let step = 1.0 / self.info.map(|i| i.fps.max(1)).unwrap_or(30) as f64;
            let (space, left, right, shift, home, end, i, o) = ctx.input(|i| {
                (
                    i.key_pressed(Key::Space),
                    i.key_pressed(Key::ArrowLeft),
                    i.key_pressed(Key::ArrowRight),
                    i.modifiers.shift,
                    i.key_pressed(Key::Home),
                    i.key_pressed(Key::End),
                    i.key_pressed(Key::I),
                    i.key_pressed(Key::O),
                )
            });
            let jump = if shift { 1.0 } else { step };
            if space {
                self.toggle_play();
            }
            if left {
                self.seek(self.pos - jump);
            }
            if right {
                self.seek(self.pos + jump);
            }
            if home {
                self.seek(self.start);
            }
            if end {
                self.seek(self.end);
            }
            if i {
                self.start = self.pos.min(self.end - MIN_LEN).max(0.0);
            }
            if o {
                self.end = self.pos.max(self.start + MIN_LEN).min(dur);
            }
        }

        // ---------- bottom: timeline and actions
        egui::Panel::bottom(egui::Id::unique(("trim-bottom", self.id))).show(ui, |ui| {
            ui.add_space(8.0);
            self.transport(ui);
            ui.add_space(6.0);
            self.timeline(ui);
            ui.add_space(8.0);
            ui.separator();
            self.actions(ui, &ctx);
            ui.add_space(6.0);
        });

        // ---------- preview
        let media_bg = crate::theme::Palette::of(ui).media_bg;
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(media_bg)).show(ui, |ui| {
            let area = ui.available_rect_before_wrap().shrink(12.0);
            let resp = ui.interact(area, egui::Id::unique(("trim-preview", self.id)), Sense::click());
            if let Some(err) = self.shared.error.lock().ok().and_then(|e| e.clone()) {
                ui.painter().text(area.center(), Align2::CENTER_CENTER, format!("Could not open the recording: {err}"), FontId::proportional(15.0), ui.visuals().error_fg_color);
                return;
            }
            match (&self.tex, self.info) {
                (Some(tex), Some(info)) => {
                    let isz = Vec2::new(info.w as f32, info.h as f32);
                    let f = (area.width() / isz.x).min(area.height() / isz.y).min(1.0 / ctx.pixels_per_point().max(0.1) * 2.0);
                    let r = Rect::from_center_size(area.center(), isz * f);
                    ui.painter().image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    if resp.hovered() && !busy {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                        if !self.playing() {
                            let c = r.center();
                            ui.painter().circle_filled(c, 30.0, Color32::from_black_alpha(140));
                            let tri = vec![c + Vec2::new(-9.0, -14.0), c + Vec2::new(15.0, 0.0), c + Vec2::new(-9.0, 14.0)];
                            ui.painter().add(egui::Shape::convex_polygon(tri, Color32::WHITE, Stroke::NONE));
                        }
                    }
                }
                _ => {
                    ui.painter().text(area.center(), Align2::CENTER_CENTER, "Loading…", FontId::proportional(16.0), Color32::from_gray(160));
                }
            }
            if resp.clicked() && !busy && self.info.is_some() {
                self.toggle_play();
            }
        });

        if self.confirm_discard {
            let modal = egui::Modal::new(egui::Id::unique(("trim-discard", self.id))).show(&ctx, |ui| {
                ui.set_width(300.0);
                ui.heading("Discard this recording?");
                ui.add_space(4.0);
                ui.label("It has not been saved. Discarding deletes it.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Keep editing").clicked() {
                        self.confirm_discard = false;
                    }
                    let b = egui::Button::new(egui::RichText::new("Discard").color(Color32::WHITE)).fill(Color32::from_rgb(200, 50, 45));
                    if ui.add(b).clicked() {
                        self.confirm_discard = false;
                        self.done = Some(Done::Discarded);
                        self.open = false;
                    }
                });
            });
            if modal.should_close() {
                self.confirm_discard = false;
            }
        }

        if self.playing() || busy {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    /// Take new frames, film-strip pictures and playback state from the threads.
    fn pull(&mut self, ctx: &egui::Context) {
        self.shared.muted.store(!self.keep_audio, Ordering::Relaxed);
        if self.info.is_none() {
            if let Some(info) = self.shared.info.lock().ok().and_then(|i| *i) {
                self.info = Some(info);
                self.start = 0.0;
                self.end = info.duration;
                self.keep_audio = info.has_audio;
            }
        }
        let g = self.shared.frame_gen.load(Ordering::Acquire);
        if g != self.tex_gen {
            self.tex_gen = g;
            if let Some((_, img)) = self.shared.frame.lock().ok().and_then(|mut f| f.take()) {
                match &mut self.tex {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => self.tex = Some(ctx.load_texture(format!("trim-{}", self.id), img, TextureOptions::LINEAR)),
                }
            }
        }
        let sg = self.shared.strip_gen.load(Ordering::Acquire);
        if sg != self.strip_gen {
            self.strip_gen = sg;
            if let Ok(strip) = self.shared.strip.lock() {
                self.strip_tex.resize(strip.len(), None);
                for (i, img) in strip.iter().enumerate() {
                    if let (Some(img), None) = (img, &self.strip_tex[i]) {
                        self.strip_tex[i] = Some(ctx.load_texture(format!("trim-{}-strip-{i}", self.id), img.clone(), TextureOptions::LINEAR));
                    }
                }
            }
        }
        if let Some((t0, from, to)) = self.play {
            self.pos = from + t0.elapsed().as_secs_f64();
            if self.pos >= to {
                self.pos = to;
                self.play = None;
            }
        }
    }

    fn finish_export(&mut self) {
        let Some((h, _)) = &self.export else { return };
        let Some(res) = h.take() else { return };
        self.export = None;
        match res {
            Ok(Some(e)) => {
                self.done = Some(Done::Saved(e));
                self.open = false;
            }
            Ok(None) => self.status = "Saving cancelled".into(),
            Err(e) => self.status = format!("Saving failed: {e}"),
        }
    }

    fn run_auto(&mut self, ctx: &egui::Context) {
        let Some((a, b, fmt)) = self.auto else { return };
        if self.info.is_none() || self.tex.is_none() || self.export.is_some() {
            return;
        }
        let strip_ready = self.strip_tex.len() == STRIP && self.strip_tex.iter().all(Option::is_some);
        if strip_ready && !self.shot_requested {
            eprintln!("selftest: film strip ready after {:.1}s", self.opened.elapsed().as_secs_f32());
        }
        if !self.shot_requested && !strip_ready && self.opened.elapsed() < Duration::from_secs(20) {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        if self.seeked.is_none() {
            self.start = a.min(self.duration());
            self.end = b.min(self.duration()).max(self.start + MIN_LEN);
            self.format = fmt;
            self.seek(self.start);
            self.seeked = Some(Instant::now());
        }
        if !self.shot_requested && self.seeked.is_some_and(|t| t.elapsed() < Duration::from_millis(1200)) {
            // let the player show the new position first
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        }
        if !self.shot_requested {
            match self.screenshot_to.take() {
                Some(path) => {
                    let (done, c) = (self.shot_done.clone(), ctx.clone());
                    ctx.request_screenshot(move |img| {
                        let px: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                        if let Some(rgba) = image::RgbaImage::from_raw(img.resolution()[0] as u32, img.resolution()[1] as u32, px) {
                            let _ = rgba.save(&path);
                            eprintln!("selftest: editor screenshot {}", path.display());
                        }
                        done.store(true, Ordering::SeqCst);
                        c.request_repaint();
                    });
                }
                None => self.shot_done.store(true, Ordering::SeqCst),
            }
            self.shot_requested = true;
            return;
        }
        if !self.shot_done.load(Ordering::SeqCst) {
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        }
        // selftest: play the selection once (with its sound) before saving
        if std::env::var("FRAMEGRAB_SELFTEST_PLAY").is_ok() {
            if !self.auto_played {
                self.auto_played = true;
                eprintln!("selftest: playing {:.1}..{:.1}", self.start, self.end);
                self.toggle_play();
            }
            if self.playing() {
                ctx.request_repaint_after(Duration::from_millis(50));
                return;
            }
        }
        {
            self.auto = None;
            let dest = crate::output::unique_path(&self.dest_dir, &crate::output::recording_file_name(self.format.ext()));
            self.save(dest, ctx);
        }
    }

    fn transport(&mut self, ui: &mut egui::Ui) {
        let busy = self.export.is_some();
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!busy && self.info.is_some(), |ui| {
                let label = if self.playing() { "⏸  Pause" } else { "▶  Play" };
                if ui.add_sized([86.0, 26.0], egui::Button::new(label)).on_hover_text("Space").clicked() {
                    self.toggle_play();
                }
                ui.label(egui::RichText::new(format!("{} / {}", clock(self.pos), clock(self.duration()))).monospace());
                ui.add_space(12.0);
                if ui.button("Set start here").on_hover_text("I").clicked() {
                    self.start = self.pos.min(self.end - MIN_LEN).max(0.0);
                }
                if ui.button("Set end here").on_hover_text("O").clicked() {
                    self.end = self.pos.max(self.start + MIN_LEN).min(self.duration());
                }
                let trimmed = self.start > 0.0 || self.end < self.duration();
                if ui.add_enabled(trimmed, egui::Button::new("Reset")).clicked() {
                    self.start = 0.0;
                    self.end = self.duration();
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!("Keeping {}  ({} → {})", clock(self.end - self.start), clock(self.start), clock(self.end)))
                        .color(if ui.visuals().dark_mode { YELLOW } else { Color32::from_rgb(166, 110, 0) }),
                );
            });
        });
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let dur = self.duration();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), Sense::click_and_drag());
        let track = Rect::from_min_max(rect.min + Vec2::new(10.0, 8.0), rect.max - Vec2::new(10.0, 4.0));
        let p = ui.painter();
        let pal = crate::theme::Palette::of(ui);
        p.rect_filled(track, 6.0, pal.track);
        // film strip
        if !self.strip_tex.is_empty() {
            let n = self.strip_tex.len();
            let cw = track.width() / n as f32;
            for (i, t) in self.strip_tex.iter().enumerate() {
                let Some(t) = t else { continue };
                let cell = Rect::from_min_size(Pos2::new(track.min.x + i as f32 * cw, track.min.y), Vec2::new(cw, track.height()));
                // centre-crop the picture to the cell's shape
                let [tw, th] = t.resolution();
                let (ta, ca) = (tw as f32 / th as f32, cw / track.height());
                let uv = if ta > ca {
                    let u = ca / ta;
                    Rect::from_min_max(Pos2::new(0.5 - u / 2.0, 0.0), Pos2::new(0.5 + u / 2.0, 1.0))
                } else {
                    let v = ta / ca;
                    Rect::from_min_max(Pos2::new(0.0, 0.5 - v / 2.0), Pos2::new(1.0, 0.5 + v / 2.0))
                };
                p.image(t.id(), cell, uv, Color32::WHITE);
            }
        }
        if dur <= 0.0 {
            return;
        }
        let x_of = |t: f64| track.min.x + (t / dur) as f32 * track.width();
        let t_of = |x: f32| (((x - track.min.x) / track.width()) as f64 * dur).clamp(0.0, dur);
        let (xs, xe) = (x_of(self.start), x_of(self.end));
        // dim what is cut away
        let shade = Color32::from_black_alpha(175);
        p.rect_filled(Rect::from_min_max(track.min, Pos2::new(xs, track.max.y)), 0.0, shade);
        p.rect_filled(Rect::from_min_max(Pos2::new(xe, track.min.y), track.max), 0.0, shade);
        // kept range frame and handles
        let keep = Rect::from_min_max(Pos2::new(xs, track.min.y), Pos2::new(xe, track.max.y));
        p.rect_stroke(keep, 4.0, Stroke::new(3.0, YELLOW), StrokeKind::Inside);
        for x in [xs, xe] {
            let h = Rect::from_center_size(Pos2::new(x, track.center().y), Vec2::new(12.0, track.height() + 6.0));
            p.rect_filled(h, 4.0, YELLOW);
            for dx in [-2.0, 2.0] {
                p.line_segment(
                    [Pos2::new(h.center().x + dx, h.center().y - 8.0), Pos2::new(h.center().x + dx, h.center().y + 8.0)],
                    Stroke::new(1.2, Color32::from_black_alpha(160)),
                );
            }
        }
        // playhead
        let xp = x_of(self.pos);
        p.line_segment([Pos2::new(xp, rect.min.y), Pos2::new(xp, track.max.y)], Stroke::new(2.0, pal.playhead));
        p.circle_filled(Pos2::new(xp, rect.min.y + 3.0), 5.0, pal.playhead);

        if self.export.is_some() {
            return;
        }
        // interaction
        let near = |x: f32, at: f32| (x - at).abs() <= 9.0;
        if let Some(hp) = resp.hover_pos() {
            if near(hp.x, xs) || near(hp.x, xe) {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
        }
        if resp.drag_started() || resp.clicked() {
            if let Some(pp) = resp.interact_pointer_pos() {
                self.drag = Some(if near(pp.x, xs) && !near(pp.x, xe) {
                    Drag::Start
                } else if near(pp.x, xe) {
                    Drag::End
                } else {
                    Drag::Head
                });
            }
        }
        if let (Some(d), Some(pp)) = (self.drag, resp.interact_pointer_pos()) {
            if resp.dragged() || resp.clicked() || resp.drag_started() {
                let t = t_of(pp.x);
                match d {
                    Drag::Start => {
                        self.start = t.min(self.end - MIN_LEN).max(0.0);
                        self.seek(self.start);
                    }
                    Drag::End => {
                        self.end = t.max(self.start + MIN_LEN).min(dur);
                        self.seek(self.end);
                    }
                    Drag::Head => self.seek(t),
                }
            }
        }
        if resp.drag_stopped() || resp.clicked() {
            self.drag = None;
        }
    }

    fn actions(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let has_audio = self.info.map(|i| i.has_audio).unwrap_or(false);
        ui.horizontal(|ui| {
            if let Some((h, since)) = &self.export {
                let f = h.fraction();
                let left = if f > 0.05 { since.elapsed().as_secs_f32() * (1.0 - f) / f } else { 0.0 };
                let text = if f > 0.05 && left > 1.5 { format!("Saving {}… {:.0}%  (about {:.0} s left)", self.format.label(), f * 100.0, left) } else { format!("Saving {}… {:.0}%", self.format.label(), f * 100.0) };
                ui.add(egui::ProgressBar::new(f).desired_width(ui.available_width() - 100.0).text(text));
                if ui.button("Cancel").clicked() {
                    h.cancel.store(true, Ordering::Relaxed);
                }
                return;
            }
            ui.label("Save as");
            ui.selectable_value(&mut self.format, Format::Mp4, "MP4 video");
            ui.selectable_value(&mut self.format, Format::Gif, "GIF");
            ui.add_space(8.0);
            match self.format {
                Format::Mp4 => {
                    if has_audio {
                        ui.checkbox(&mut self.keep_audio, "Include sound");
                    }
                }
                Format::Gif => {
                    ui.add(egui::DragValue::new(&mut self.gif_fps).range(5..=30).suffix(" fps"));
                    ui.label("max width");
                    ui.add(egui::DragValue::new(&mut self.gif_width).range(0..=3840).suffix(" px"));
                    if has_audio {
                        ui.label(egui::RichText::new("(GIFs have no sound)").weak());
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = self.info.is_some();
                let save = egui::Button::new(egui::RichText::new("Save").strong().color(Color32::WHITE)).fill(Color32::from_rgb(10, 110, 220));
                if ui.add_enabled(ready, save).on_hover_text("Save to the capture folder").clicked() {
                    let dest = crate::output::unique_path(&self.dest_dir, &crate::output::recording_file_name(self.format.ext()));
                    self.save(dest, ctx);
                }
                if ui.add_enabled(ready, egui::Button::new("Save as…")).clicked() {
                    let name = crate::output::recording_file_name(self.format.ext());
                    let (label, ext) = (self.format.label(), self.format.ext());
                    if let Some(p) = rfd::FileDialog::new().set_directory(&self.dest_dir).set_file_name(&name).add_filter(label, &[ext]).save_file() {
                        self.save(p, ctx);
                    }
                }
                if self.temp && ui.button("Discard").on_hover_text("Delete this recording").clicked() {
                    self.confirm_discard = true;
                }
                if !self.status.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &self.status);
                }
            });
        });
    }
}

impl Drop for TrimEditor {
    fn drop(&mut self) {
        if let Some((h, _)) = &self.export {
            h.cancel.store(true, Ordering::Relaxed);
        }
        self.shared.quit.store(true, Ordering::SeqCst);
        // dropping the sender wakes the player
        let (dead, _) = mpsc::channel();
        self.cmd = dead;
        let (dead, _) = mpsc::channel();
        self.acmd = dead;
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        if self.temp {
            // An export still running holds the file open; wait for it to notice the cancel.
            if let Some((h, _)) = self.export.take() {
                let t0 = Instant::now();
                while h.result.lock().map(|r| r.is_none()).unwrap_or(false) && t0.elapsed() < Duration::from_secs(5) {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            let _ = std::fs::remove_file(&self.src);
        }
    }
}

fn clock(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor() as u64;
    format!("{m}:{:04.1}", t - m as f64 * 60.0)
}

// ---------------------------------------------------------------------------
// Threads

/// Scale factor so a w×h video fits the preview size.
fn preview_k(w: u32, h: u32, max: (u32, u32)) -> u32 {
    w.div_ceil(max.0).max(h.div_ceil(max.1)).max(1)
}

fn to_image(f: &media::Bgra, k: u32) -> ColorImage {
    let (ow, oh) = ((f.w / k).max(1), (f.h / k).max(1));
    let mut px = vec![0u8; (ow * oh * 4) as usize];
    f.to_rgba(k, &mut px, ow, oh);
    ColorImage::from_rgba_unmultiplied([ow as usize, oh as usize], &px)
}

/// Picture for a frame met while reading up to time `t` after a seek. Only a frame that is
/// probably the one on screen at `t` gets the full-quality conversion; the others (normally
/// replaced by a later frame) get a quick point-sampled one, so seeks don't spend their time
/// converting pictures that are thrown away.
fn seek_image(f: &media::Bgra, k: u32, ft: f64, t: f64, fps: u32) -> ColorImage {
    if ft + 1.5 / fps.max(1) as f64 > t {
        return to_image(f, k);
    }
    let (ow, oh) = ((f.w / k).max(1), (f.h / k).max(1));
    let mut px = Vec::with_capacity((ow * oh * 4) as usize);
    for y in 0..oh {
        let row = f.row((y * k + k / 2).min(f.h - 1));
        for x in 0..ow {
            let i = ((x * k + k / 2).min(f.w - 1) * 4) as usize;
            px.extend_from_slice(&[row[i + 2], row[i + 1], row[i], 255]);
        }
    }
    ColorImage::from_rgba_unmultiplied([ow as usize, oh as usize], &px)
}

fn player(src: &Path, shared: &Shared, rx: Receiver<Cmd>, ctx: &egui::Context) {
    let rd = match Reader::open(src, true) {
        Ok(r) => r,
        Err(e) => {
            if let Ok(mut s) = shared.error.lock() {
                *s = Some(format!("{e:#}"));
            }
            ctx.request_repaint();
            return;
        }
    };
    let has_audio = rd.has_audio;
    drop(rd);
    let mut rd = match Reader::open(src, false) {
        Ok(r) => r,
        Err(_) => return,
    };
    let info = Info { w: rd.w, h: rd.h, duration: rd.duration, fps: rd.fps, has_audio };
    if let Ok(mut i) = shared.info.lock() {
        *i = Some(info);
    }
    let k = preview_k(rd.w, rd.h, PREVIEW_MAX);
    let publish = |t: f64, img: ColorImage| {
        if let Ok(mut f) = shared.frame.lock() {
            *f = Some((t, img));
        }
        shared.frame_gen.fetch_add(1, Ordering::Release);
        ctx.request_repaint();
    };
    let quit = || shared.quit.load(Ordering::SeqCst);
    // Last decoded frame time (seconds), to read on instead of seeking when close.
    let mut last_t: Option<f64> = None;
    let mut pending: Option<Cmd> = Some(Cmd::Seek(0.0));

    'outer: loop {
        let cmd = match pending.take() {
            Some(c) => c,
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => break,
            },
        };
        // Only the latest request matters.
        let mut cmd = cmd;
        while let Ok(c) = rx.try_recv() {
            cmd = c;
        }
        if quit() {
            break;
        }
        match cmd {
            Cmd::Pause => {}
            Cmd::Seek(t) => {
                // Decode up to the frame on screen at `t`. Close ahead of the last frame
                // read, just read on (that frame is on screen already).
                let forward = last_t.is_some_and(|l| t >= l && t - l < 1.0);
                if !forward && rd.seek(t).is_err() {
                    continue;
                }
                let mut shown: Option<(f64, ColorImage)> = None;
                loop {
                    if quit() {
                        break 'outer;
                    }
                    if let Ok(c) = rx.try_recv() {
                        pending = Some(c); // a newer request: drop this one
                        last_t = None;
                        continue 'outer;
                    }
                    match rd.next() {
                        Ok(Item::Video(ts, f)) => {
                            let ft = ts as f64 / 1e7;
                            if ft > t + 1e-4 && (shown.is_some() || forward) {
                                // passed it: the picture on screen at `t` is already known
                                last_t = None;
                                break;
                            }
                            last_t = Some(ft);
                            shown = Some((ft, seek_image(&f, k, ft, t, info.fps)));
                            if ft > t + 1e-4 {
                                break;
                            }
                        }
                        Ok(Item::End) | Err(_) => {
                            last_t = None;
                            break;
                        }
                        Ok(_) => {}
                    }
                }
                if let Some((ft, img)) = shown {
                    publish(ft, img);
                }
            }
            Cmd::Play(from, to) => {
                if rd.seek(from).is_err() {
                    continue;
                }
                last_t = None;
                let t0 = Instant::now();
                loop {
                    if quit() {
                        break 'outer;
                    }
                    match rd.next() {
                        Ok(Item::Video(ts, f)) => {
                            let ft = ts as f64 / 1e7;
                            if ft < from - 1e-4 {
                                // before the start: only the last one matters
                                continue;
                            }
                            if ft >= to {
                                break;
                            }
                            let img = to_image(&f, k);
                            let due = t0 + Duration::from_secs_f64((ft - from).max(0.0));
                            // wait until it is due, staying responsive
                            loop {
                                if quit() {
                                    break 'outer;
                                }
                                if let Ok(c) = rx.try_recv() {
                                    pending = Some(c);
                                    continue 'outer;
                                }
                                let now = Instant::now();
                                if now >= due {
                                    break;
                                }
                                std::thread::sleep((due - now).min(Duration::from_millis(15)));
                            }
                            // far behind (slow decode): skip showing to catch up
                            if Instant::now().saturating_duration_since(due) < Duration::from_millis(250) {
                                publish(ft, img);
                            }
                        }
                        Ok(Item::End) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
                // hold the last picture until the selection ends
                let end = t0 + Duration::from_secs_f64((to - from).max(0.0));
                loop {
                    if quit() {
                        break 'outer;
                    }
                    if let Ok(c) = rx.try_recv() {
                        pending = Some(c);
                        continue 'outer;
                    }
                    let now = Instant::now();
                    if now >= end {
                        break;
                    }
                    std::thread::sleep((end - now).min(Duration::from_millis(15)));
                }
                ctx.request_repaint();
            }
        }
    }
}

/// Plays the sound of the selection along with the picture.
fn sound_player(src: &Path, shared: &Shared, rx: Receiver<Cmd>) {
    use std::sync::mpsc::TryRecvError;
    let Ok(Some(mut rd)) = media::AudioReader::open(src) else { return };
    let mut out: Option<crate::audio::Playback> = None;
    let mut failed = false;
    // (from, to) while playing
    let mut playing: Option<(f64, f64)> = None;
    loop {
        if shared.quit.load(Ordering::SeqCst) {
            break;
        }
        // newest command wins; block only while idle
        let mut cmd = if playing.is_some() {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };
        while let Ok(c) = rx.try_recv() {
            cmd = Some(c);
        }
        match cmd {
            Some(Cmd::Play(from, to)) => {
                if out.is_none() && !failed {
                    match crate::audio::Playback::start() {
                        Ok(p) => out = Some(p),
                        Err(e) => {
                            eprintln!("preview sound: {e:#}");
                            failed = true;
                        }
                    }
                }
                if let Some(o) = &out {
                    o.clear();
                }
                playing = if out.is_some() && rd.seek(from).is_ok() { Some((from, to)) } else { None };
            }
            Some(Cmd::Seek(_)) | Some(Cmd::Pause) => {
                if let Some(o) = &out {
                    o.clear();
                }
                playing = None;
            }
            None => {}
        }
        let (Some((from, to)), Some(o)) = (playing, out.as_ref()) else { continue };
        if o.queued() > 0.25 {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        match rd.next() {
            Ok(Some((ts, pcm))) => {
                let rate = crate::audio::RATE as f64;
                let ch = crate::audio::CHANNELS as usize;
                let t0 = ts as f64 / 1e7;
                let frames = pcm.len() / ch;
                let a = (((from - t0) * rate).round().max(0.0) as usize).min(frames);
                let b = (((to - t0) * rate).round().max(0.0) as usize).min(frames);
                if b > a {
                    if shared.muted.load(Ordering::Relaxed) {
                        o.push_silence(b - a);
                    } else {
                        o.push(&pcm[a * ch..b * ch]);
                    }
                }
                if t0 + frames as f64 / rate >= to {
                    playing = None; // the rest just plays out
                }
            }
            _ => playing = None,
        }
    }
}

fn strip(src: &Path, shared: &Shared, ctx: &egui::Context) {
    let Ok(mut rd) = Reader::open(src, false) else { return };
    let dur = rd.duration.max(0.001);
    let fps = rd.fps;
    let k = preview_k(rd.w, rd.h, (240, 72));
    if let Ok(mut s) = shared.strip.lock() {
        *s = vec![None; STRIP];
    }
    for i in 0..STRIP {
        if shared.quit.load(Ordering::SeqCst) {
            return;
        }
        let t = (i as f64 + 0.5) * dur / STRIP as f64;
        if rd.seek(t).is_err() {
            continue;
        }
        let mut img = None;
        loop {
            match rd.next() {
                Ok(Item::Video(ts, f)) => {
                    let ft = ts as f64 / 1e7;
                    if ft > t && img.is_some() {
                        break;
                    }
                    img = Some(seek_image(&f, k, ft, t, fps));
                    if ft > t {
                        break;
                    }
                }
                Ok(Item::End) | Err(_) => break,
                Ok(_) => {}
            }
        }
        if let (Some(img), Ok(mut s)) = (img, shared.strip.lock()) {
            s[i] = Some(img);
        }
        shared.strip_gen.fetch_add(1, Ordering::Release);
        ctx.request_repaint();
    }
}
