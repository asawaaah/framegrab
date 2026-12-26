//! The annotation editor window.

use crate::annotate::{self, Annotation, Shape};
use crate::app::Action;
use eframe::egui::{
    self, Color32, CursorIcon, Event, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind,
    TextureHandle, Vec2,
};
use image::RgbaImage;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Arrow,
    Line,
    Rect,
    Ellipse,
    Pen,
    Highlighter,
    Text,
    Counter,
    Pixelate,
    Crop,
}

impl Tool {
    const ALL: [Tool; 10] = [
        Tool::Arrow,
        Tool::Line,
        Tool::Rect,
        Tool::Ellipse,
        Tool::Pen,
        Tool::Highlighter,
        Tool::Text,
        Tool::Counter,
        Tool::Pixelate,
        Tool::Crop,
    ];
    fn label(self) -> &'static str {
        match self {
            Tool::Arrow => "↗ Arrow",
            Tool::Line => "╱ Line",
            Tool::Rect => "▭ Box",
            Tool::Ellipse => "◯ Oval",
            Tool::Pen => "✎ Pen",
            Tool::Highlighter => "▌ Marker",
            Tool::Text => "T Text",
            Tool::Counter => "① Step",
            Tool::Pixelate => "▦ Blur",
            Tool::Crop => "⛶ Crop",
        }
    }
    fn key(self) -> Key {
        match self {
            Tool::Arrow => Key::A,
            Tool::Line => Key::L,
            Tool::Rect => Key::R,
            Tool::Ellipse => Key::O,
            Tool::Pen => Key::P,
            Tool::Highlighter => Key::H,
            Tool::Text => Key::T,
            Tool::Counter => Key::N,
            Tool::Pixelate => Key::B,
            Tool::Crop => Key::C,
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Tool::Arrow => "Arrow (A)",
            Tool::Line => "Line (L)",
            Tool::Rect => "Rectangle (R)",
            Tool::Ellipse => "Ellipse (O)",
            Tool::Pen => "Freehand pen (P)",
            Tool::Highlighter => "Highlighter (H)",
            Tool::Text => "Text (T)",
            Tool::Counter => "Numbered step (N)",
            Tool::Pixelate => "Pixelate / redact (B)",
            Tool::Crop => "Crop (C)",
        }
    }
}

const PALETTE: [Color32; 8] = [
    Color32::from_rgb(255, 59, 48),
    Color32::from_rgb(255, 149, 0),
    Color32::from_rgb(255, 214, 10),
    Color32::from_rgb(52, 199, 89),
    Color32::from_rgb(10, 132, 255),
    Color32::from_rgb(175, 82, 222),
    Color32::WHITE,
    Color32::BLACK,
];

pub struct Editor {
    pub id: u64,
    pub base: Arc<RgbaImage>,
    tex: TextureHandle,
    anns: Vec<Annotation>,
    redo: Vec<Annotation>,
    tool: Tool,
    color: Color32,
    width: f32,
    text_size: f32,
    filled: bool,
    drawing: Option<Annotation>,
    text_edit: Option<(Pos2, String, bool)>,
    crop: Option<Rect>,
    crop_drag: Option<Pos2>,
    drag_origin: Pos2,
    pub status: String,
    pub open: bool,
    first_frame: bool,
    /// Debug selftest: save a picture of the window to this file, then quit.
    pub shot: Option<(std::path::PathBuf, u32, Arc<std::sync::atomic::AtomicBool>)>,
}

impl Editor {
    pub fn new(ctx: &egui::Context, id: u64, base: Arc<RgbaImage>) -> Self {
        let tex = crate::app::texture(ctx, &format!("editor-{id}"), &base, egui::TextureOptions::LINEAR);
        Self {
            id,
            base,
            tex,
            anns: Vec::new(),
            redo: Vec::new(),
            tool: Tool::Arrow,
            color: PALETTE[0],
            width: 4.0,
            text_size: 28.0,
            filled: false,
            drawing: None,
            text_edit: None,
            crop: None,
            crop_drag: None,
            drag_origin: Pos2::ZERO,
            status: String::new(),
            open: true,
            first_frame: true,
            shot: None,
        }
    }

    /// Debug selftest: a few sample annotations (made for the 1280×800 demo picture).
    pub fn demo(&mut self) {
        let p = Pos2::new;
        let red = PALETTE[0];
        let blue = PALETTE[4];
        let block = 9.0;
        let field = Rect::from_min_max(p(938.0, 409.0), p(1214.0, 447.0));
        let cells = annotate::pixelate_cells(&self.base, field, block);
        for a in [
            Annotation { shape: Shape::Highlighter { pts: (0..=26).map(|i| p(282.0 + i as f32 * 5.0, 337.0)).collect() }, color: Color32::from_rgba_unmultiplied(255, 214, 10, 110), width: 24.0 },
            Annotation { shape: Shape::Rect { r: Rect::from_min_max(p(578.0, 162.0), p(900.0, 290.0)), filled: false }, color: red, width: 5.0 },
            Annotation { shape: Shape::Arrow { a: p(985.0, 132.0), b: p(1112.0, 56.0) }, color: red, width: 5.0 },
            Annotation { shape: Shape::Text { pos: p(700.0, 96.0), text: "New: one-click export".into() }, color: red, width: 28.0 },
            Annotation { shape: Shape::Counter { pos: p(662.0, 368.0), n: 1 }, color: blue, width: 28.0 },
            Annotation { shape: Shape::Counter { pos: p(748.0, 384.0), n: 2 }, color: blue, width: 28.0 },
            Annotation { shape: Shape::Pixelate { r: field, cells }, color: red, width: 5.0 },
            Annotation { shape: Shape::Ellipse { r: Rect::from_min_max(p(460.0, 692.0), p(656.0, 740.0)) }, color: PALETTE[3], width: 4.0 },
        ] {
            self.push(a);
        }
    }

    pub fn viewport_builder(&self, scale: f32) -> egui::ViewportBuilder {
        let (w, h) = (self.base.width() as f32 / scale, self.base.height() as f32 / scale);
        let size = Vec2::new((w + 48.0).clamp(760.0, 1500.0), (h + 140.0).clamp(480.0, 950.0));
        egui::ViewportBuilder::default()
            .with_title("Framegrab — Annotate")
            .with_inner_size(size)
            .with_min_inner_size([640.0, 400.0])
    }

    /// Render the image with every annotation and the crop applied.
    pub fn export(&self, font: Option<&ab_glyph::FontArc>) -> RgbaImage {
        annotate::render(&self.base, &self.anns, self.crop, font)
    }

    fn push(&mut self, a: Annotation) {
        self.anns.push(a);
        self.redo.clear();
    }

    fn next_counter(&self) -> u32 {
        self.anns
            .iter()
            .filter_map(|a| match a.shape {
                Shape::Counter { n, .. } => Some(n),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    fn commit_text(&mut self) {
        if let Some((pos, text, _)) = self.text_edit.take() {
            if !text.trim().is_empty() {
                self.push(Annotation {
                    shape: Shape::Text { pos, text },
                    color: self.color,
                    width: self.text_size,
                });
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, font: Option<&ab_glyph::FontArc>, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) {
            self.open = false;
        }
        if self.first_frame {
            self.first_frame = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if let Some((path, frames, done)) = &mut self.shot {
            use std::sync::atomic::Ordering;
            *frames += 1;
            if *frames == 30 {
                let (path, done, c) = (path.clone(), done.clone(), ctx.clone());
                ctx.request_screenshot(move |img| {
                    let px: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    if let Some(rgba) = RgbaImage::from_raw(img.resolution()[0] as u32, img.resolution()[1] as u32, px) {
                        let _ = rgba.save(&path);
                    }
                    done.store(true, Ordering::SeqCst);
                    c.request_repaint();
                });
            }
            if done.load(Ordering::SeqCst) {
                eprintln!("selftest: annotate screenshot {}", path.display());
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
        }

        // ---------- keyboard shortcuts
        let typing = self.text_edit.is_some() || ctx.egui_wants_keyboard_input();
        let mut do_copy = false;
        let mut do_save = false;
        if !typing {
            ctx.input_mut(|i| {
                if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y) {
                    if let Some(a) = self.redo.pop() {
                        self.anns.push(a);
                    }
                }
                if i.consume_key(Modifiers::COMMAND, Key::Z) {
                    if let Some(a) = self.anns.pop() {
                        self.redo.push(a);
                    }
                }
                if i.consume_key(Modifiers::COMMAND, Key::S) {
                    do_save = true;
                }
                if i.events.iter().any(|e| matches!(e, Event::Copy)) {
                    do_copy = true;
                }
                if i.modifiers.is_none() {
                    for t in Tool::ALL {
                        if i.key_pressed(t.key()) {
                            self.tool = t;
                        }
                    }
                    if i.key_pressed(Key::Escape) {
                        self.drawing = None;
                        self.crop_drag = None;
                    }
                }
            });
        }

        // ---------- toolbar
        egui::Panel::top(egui::Id::unique(("tools", self.id))).show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for t in Tool::ALL {
                    if ui.selectable_label(self.tool == t, t.label()).on_hover_text(t.hint()).clicked() {
                        self.commit_text();
                        self.tool = t;
                    }
                }
                ui.separator();
                for c in PALETTE {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                    let selected = self.color == c;
                    ui.painter().circle_filled(rect.center(), 8.0, c);
                    ui.painter().circle_stroke(
                        rect.center(),
                        if selected { 10.0 } else { 8.5 },
                        {
                            let pal = crate::theme::Palette::of(ui);
                            Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { pal.ring_on } else { pal.ring_off })
                        },
                    );
                    if resp.clicked() {
                        self.color = c;
                    }
                }
                egui::color_picker::color_edit_button_srgba(ui, &mut self.color, egui::color_picker::Alpha::OnlyBlend);
                ui.separator();
                if matches!(self.tool, Tool::Text | Tool::Counter) {
                    ui.add(egui::Slider::new(&mut self.text_size, 10.0..=120.0).text("size"));
                } else {
                    ui.add(egui::Slider::new(&mut self.width, 1.0..=40.0).text("width"));
                }
                if self.tool == Tool::Rect {
                    ui.checkbox(&mut self.filled, "Filled");
                }
                ui.separator();
                if ui.add_enabled(!self.anns.is_empty(), egui::Button::new("↶")).on_hover_text("Undo (Ctrl+Z)").clicked() {
                    if let Some(a) = self.anns.pop() {
                        self.redo.push(a);
                    }
                }
                if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("↷")).on_hover_text("Redo (Ctrl+Y)").clicked() {
                    if let Some(a) = self.redo.pop() {
                        self.anns.push(a);
                    }
                }
                if self.crop.is_some() && ui.button("Reset crop").clicked() {
                    self.crop = None;
                }
            });
            ui.add_space(4.0);
        });

        // ---------- bottom actions
        egui::Panel::bottom(egui::Id::unique(("actions", self.id))).show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let out = (self.crop.unwrap_or(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(self.base.width() as f32, self.base.height() as f32),
                )))
                .size();
                ui.label(
                    egui::RichText::new(format!("{} × {} px   {}", out.x.round(), out.y.round(), self.status))
                        .color(Color32::from_gray(150)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Done").clicked() {
                        self.open = false;
                    }
                    if ui.button("Save As…").clicked() {
                        self.commit_text();
                        actions.push(Action::SaveAs(Arc::new(self.export(font)), Some(self.id)));
                    }
                    if ui.button("Save").on_hover_text("Ctrl+S").clicked() {
                        do_save = true;
                    }
                    if ui.button("Copy").on_hover_text("Ctrl+C").clicked() {
                        do_copy = true;
                    }
                    if ui.button("Pin").on_hover_text("Float on top of other windows").clicked() {
                        self.commit_text();
                        actions.push(Action::Pin(Arc::new(self.export(font)), None));
                    }
                });
            });
            ui.add_space(4.0);
        });

        if do_copy || do_save {
            self.commit_text();
            let img = Arc::new(self.export(font));
            if do_copy {
                actions.push(Action::Copy(img.clone(), Some(self.id)));
            }
            if do_save {
                actions.push(Action::Save(img, Some(self.id)));
            }
        }

        // ---------- canvas
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(if ui.visuals().dark_mode { Color32::from_gray(28) } else { Color32::from_gray(222) }))
            .show(ui, |ui| self.canvas(ui));
    }

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_rect_before_wrap();
        let ppp = ui.ctx().pixels_per_point();
        let (iw, ih) = (self.base.width() as f32, self.base.height() as f32);
        let zoom = ((avail.width() - 32.0) / iw)
            .min((avail.height() - 32.0) / ih)
            .min(1.0 / ppp)
            .max(0.01);
        let img_rect = Rect::from_center_size(avail.center(), Vec2::new(iw, ih) * zoom);
        let resp = ui.allocate_rect(avail, Sense::click_and_drag());
        let painter = ui.painter_at(avail);
        let to_img = |p: Pos2| {
            let v = (p - img_rect.min) / zoom;
            Pos2::new(v.x.clamp(0.0, iw), v.y.clamp(0.0, ih))
        };
        let to_scr = |p: Pos2| img_rect.min + p.to_vec2() * zoom;

        // drop shadow + image
        painter.rect_filled(img_rect.translate(Vec2::new(0.0, 4.0)).expand(2.0), 4.0, Color32::from_black_alpha(90));
        painter.image(
            self.tex.id(),
            img_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        let painter = painter.with_clip_rect(img_rect);
        for a in &self.anns {
            annotate::paint(a, &painter, img_rect.min, zoom);
        }
        if let Some(a) = &self.drawing {
            match &a.shape {
                Shape::Pixelate { r, .. } => {
                    let r = Rect::from_two_pos(to_scr(r.min), to_scr(r.max));
                    painter.rect_filled(r, 0.0, Color32::from_white_alpha(40));
                    painter.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::WHITE), StrokeKind::Inside);
                }
                _ => annotate::paint(a, &painter, img_rect.min, zoom),
            }
        }

        // crop overlay
        let crop_view = match (self.crop_drag, resp.interact_pointer_pos()) {
            (Some(start), Some(p)) if self.tool == Tool::Crop => Some(Rect::from_two_pos(start, to_img(p))),
            _ => self.crop,
        };
        if let Some(c) = crop_view {
            let c = Rect::from_two_pos(to_scr(c.min), to_scr(c.max));
            let dim = Color32::from_black_alpha(150);
            for r in [
                Rect::from_min_max(img_rect.min, Pos2::new(img_rect.max.x, c.min.y)),
                Rect::from_min_max(Pos2::new(img_rect.min.x, c.max.y), img_rect.max),
                Rect::from_min_max(Pos2::new(img_rect.min.x, c.min.y), Pos2::new(c.min.x, c.max.y)),
                Rect::from_min_max(Pos2::new(c.max.x, c.min.y), Pos2::new(img_rect.max.x, c.max.y)),
            ] {
                painter.rect_filled(r, 0.0, dim);
            }
            painter.rect_stroke(c, 0.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Outside);
        }

        if resp.hovered() {
            ui.ctx().set_cursor_icon(match self.tool {
                Tool::Text => CursorIcon::Text,
                _ => CursorIcon::Crosshair,
            });
        }

        // ---------- interaction
        let (color, width) = (self.color, self.width);
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let p = to_img(p);
                match self.tool {
                    Tool::Text => {
                        self.commit_text();
                        self.text_edit = Some((p, String::new(), true));
                    }
                    Tool::Counter => {
                        let n = self.next_counter();
                        self.push(Annotation {
                            shape: Shape::Counter { pos: p, n },
                            color,
                            width: self.text_size,
                        });
                    }
                    _ => {}
                }
            }
        }
        if resp.drag_started() {
            if let Some(p) = resp.interact_pointer_pos() {
                let p = to_img(p);
                self.commit_text();
                self.drag_origin = p;
                let shape = match self.tool {
                    Tool::Arrow => Some(Shape::Arrow { a: p, b: p }),
                    Tool::Line => Some(Shape::Line { a: p, b: p }),
                    Tool::Rect => Some(Shape::Rect { r: Rect::from_two_pos(p, p), filled: self.filled }),
                    Tool::Ellipse => Some(Shape::Ellipse { r: Rect::from_two_pos(p, p) }),
                    Tool::Pen => Some(Shape::Pen { pts: vec![p] }),
                    Tool::Highlighter => Some(Shape::Highlighter { pts: vec![p] }),
                    Tool::Pixelate => Some(Shape::Pixelate { r: Rect::from_two_pos(p, p), cells: Vec::new() }),
                    Tool::Crop => {
                        self.crop_drag = Some(p);
                        None
                    }
                    Tool::Text | Tool::Counter => None,
                };
                self.drawing = shape.map(|shape| {
                    let (color, width) = match self.tool {
                        Tool::Highlighter => (
                            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 110),
                            (width * 4.0).max(14.0),
                        ),
                        _ => (color, width),
                    };
                    Annotation { shape, color, width }
                });
            }
        }
        if resp.dragged() {
            if let (Some(p), Some(a)) = (resp.interact_pointer_pos(), self.drawing.as_mut()) {
                let p = to_img(p);
                let shift = ui.input(|i| i.modifiers.shift);
                match &mut a.shape {
                    Shape::Arrow { a, b } | Shape::Line { a, b } => {
                        *b = if shift { snap45(*a, p) } else { p };
                    }
                    Shape::Rect { r, .. } | Shape::Ellipse { r } | Shape::Pixelate { r, .. } => {
                        let start = self.drag_origin;
                        let end = if shift { square(start, p) } else { p };
                        *r = Rect::from_two_pos(start, end);
                    }
                    Shape::Pen { pts } | Shape::Highlighter { pts } => {
                        if pts.last().is_none_or(|l| l.distance(p) > 0.75 / zoom) {
                            pts.push(p);
                        }
                    }
                    _ => {}
                }
            }
        }
        if resp.drag_stopped() {
            if let Some(start) = self.crop_drag.take() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let r = Rect::from_two_pos(start, to_img(p));
                    if r.width() >= 4.0 && r.height() >= 4.0 {
                        self.crop = Some(r);
                    }
                }
            }
            if let Some(mut a) = self.drawing.take() {
                let keep = match &mut a.shape {
                    Shape::Arrow { a, b } | Shape::Line { a, b } => a.distance(*b) > 3.0,
                    Shape::Rect { r, .. } | Shape::Ellipse { r } => r.width() > 2.0 && r.height() > 2.0,
                    Shape::Pixelate { r, cells } => {
                        let r = Rect::from_two_pos(r.min, r.max);
                        let ok = r.width() > 2.0 && r.height() > 2.0;
                        if ok {
                            let block = (r.width().min(r.height()) / 6.0).clamp(8.0, 22.0);
                            *cells = annotate::pixelate_cells(&self.base, r, block);
                        }
                        ok
                    }
                    _ => true,
                };
                if keep {
                    self.push(a);
                }
            }
        }

        // ---------- inline text editing
        let mut commit = false;
        let mut cancel = false;
        if let Some((pos, text, focus)) = self.text_edit.as_mut() {
            let screen = to_scr(*pos);
            let font = egui::FontId::new(
                (self.text_size * zoom).max(8.0),
                egui::FontFamily::Name(annotate::ANNOT_FONT.into()),
            );
            egui::Area::new(egui::Id::unique(("text-edit", self.id)))
                .fixed_pos(screen)
                .order(egui::Order::Foreground)
                .show(ui.ctx(), |ui| {
                    let edit = egui::TextEdit::multiline(text)
                        .font(font)
                        .text_color(self.color)
                        .desired_rows(1)
                        .desired_width(f32::INFINITY.min(img_rect.max.x - screen.x).max(120.0))
                        .frame(egui::Frame::NONE.stroke(Stroke::new(1.0, Color32::from_white_alpha(120))))
                        .hint_text("Type, then Ctrl+Enter");
                    let r = ui.add(edit);
                    if *focus {
                        r.request_focus();
                        *focus = false;
                    }
                    ui.input(|i| {
                        if i.key_pressed(Key::Escape) {
                            cancel = true;
                        }
                        if i.key_pressed(Key::Enter) && i.modifiers.command {
                            commit = true;
                        }
                    });
                });
        }
        if cancel {
            self.text_edit = None;
        } else if commit {
            self.commit_text();
        }
    }
}

fn snap45(a: Pos2, p: Pos2) -> Pos2 {
    let v = p - a;
    let ang = v.y.atan2(v.x);
    let step = std::f32::consts::FRAC_PI_4;
    let snapped = (ang / step).round() * step;
    a + Vec2::angled(snapped) * v.length()
}

fn square(start: Pos2, p: Pos2) -> Pos2 {
    let v = p - start;
    let s = v.x.abs().max(v.y.abs());
    start + Vec2::new(s * v.x.signum(), s * v.y.signum())
}
