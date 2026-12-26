//! Pointer effects for recordings: a halo that follows the cursor and an effect on every
//! click. One description of each effect (a list of discs) is rendered two ways: into
//! recorded frames (pixels) and into the UI (egui), so the settings preview matches the video.

use eframe::egui::{self, Color32, Pos2, Stroke};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClickStyle {
    /// Rings that spread out and fade.
    Ripple,
    /// A ring with a light fill while the button is down.
    Ring,
    /// A solid dot under the pointer.
    Dot,
    /// A soft glow.
    Glow,
}

impl ClickStyle {
    pub const ALL: [ClickStyle; 4] = [ClickStyle::Ripple, ClickStyle::Ring, ClickStyle::Dot, ClickStyle::Glow];
    pub fn label(self) -> &'static str {
        match self {
            ClickStyle::Ripple => "Ripple",
            ClickStyle::Ring => "Ring",
            ClickStyle::Dot => "Dot",
            ClickStyle::Glow => "Glow",
        }
    }
}

/// Swatches offered in the settings and on the recording bar.
pub const SWATCHES: [[u8; 3]; 8] = [
    [255, 196, 0],   // yellow
    [255, 69, 58],   // red
    [255, 55, 160],  // pink
    [175, 82, 222],  // purple
    [10, 132, 255],  // blue
    [48, 209, 88],   // green
    [255, 255, 255], // white
    [30, 30, 30],    // black
];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PointerFx {
    /// Draw the mouse cursor itself.
    pub cursor: bool,
    /// Show an effect when a mouse button is pressed.
    pub clicks: bool,
    pub style: ClickStyle,
    pub left_color: [u8; 3],
    pub right_color: [u8; 3],
    /// Effect radius in points.
    pub size: f32,
    /// A soft circle that always follows the pointer.
    pub halo: bool,
    pub halo_color: [u8; 3],
    pub halo_size: f32,
}

impl Default for PointerFx {
    fn default() -> Self {
        Self {
            cursor: true,
            clicks: true,
            style: ClickStyle::Ripple,
            left_color: SWATCHES[0],
            right_color: SWATCHES[4],
            size: 24.0,
            halo: false,
            halo_color: SWATCHES[0],
            halo_size: 26.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DiscKind {
    Fill,
    /// Ring of this width (points).
    Stroke(f32),
    /// Radial gradient, strongest in the centre.
    Glow,
}

/// One round shape centred on the pointer, sizes in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Disc {
    pub r: f32,
    pub color: [u8; 3],
    pub alpha: f32,
    pub kind: DiscKind,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Button {
    held: bool,
    pressed: Option<Instant>,
    released: Option<Instant>,
}

impl Button {
    fn update(&mut self, down: bool, now: Instant) {
        if down && !self.held {
            self.pressed = Some(now);
            self.released = None;
        } else if !down && self.held {
            self.released = Some(now);
        }
        self.held = down;
    }
}

/// Mouse-button state over time, turned into effect shapes.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClickTracker {
    pub left: Button,
    pub right: Button,
}

impl ClickTracker {
    pub fn update(&mut self, left: bool, right: bool, now: Instant) {
        self.left.update(left, now);
        self.right.update(right, now);
    }

    /// Read the real mouse buttons (works whatever window is in front).
    pub fn poll(&mut self, now: Instant) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
        let down = |vk: i32| unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };
        self.update(down(VK_LBUTTON.0 as i32), down(VK_RBUTTON.0 as i32), now);
    }

    /// Shapes to draw now (halo first, then click effects), and whether anything is
    /// still animating, which means the picture changes even if the pointer is still.
    pub fn shapes(&self, fx: &PointerFx, now: Instant) -> (Vec<Disc>, bool) {
        let mut out = Vec::new();
        if fx.halo {
            out.push(Disc { r: fx.halo_size, color: fx.halo_color, alpha: 0.30, kind: DiscKind::Fill });
        }
        let mut animating = false;
        if fx.clicks {
            for (b, color) in [(&self.left, fx.left_color), (&self.right, fx.right_color)] {
                animating |= click_shapes(fx.style, fx.size, color, b, now, &mut out);
            }
        }
        (out, animating)
    }
}

fn secs(since: Option<Instant>, now: Instant) -> f32 {
    since.map(|t| now.saturating_duration_since(t).as_secs_f32()).unwrap_or(f32::MAX)
}

/// Push the shapes for one button; returns true while the effect is visible.
fn click_shapes(style: ClickStyle, r: f32, color: [u8; 3], b: &Button, now: Instant, out: &mut Vec<Disc>) -> bool {
    if b.pressed.is_none() {
        return false;
    }
    let age = secs(b.pressed, now);
    let since_release = if b.held { 0.0 } else { secs(b.released, now) };
    // Held strength: 1 while down, fading out after release.
    let hold = |fade: f32| if b.held { 1.0 } else { (1.0 - since_release / fade).max(0.0) };
    // Quick pop-in when the button goes down.
    let pop = 0.75 + 0.25 * (age / 0.08).min(1.0);
    match style {
        ClickStyle::Ripple => {
            let mut any = false;
            for delay in [0.0, 0.14] {
                let p = (age - delay) / 0.6;
                if (0.0..1.0).contains(&p) {
                    let ease = 1.0 - (1.0 - p).powi(3);
                    out.push(Disc { r: r * (0.3 + 0.95 * ease), color, alpha: 0.95 * (1.0 - p), kind: DiscKind::Stroke(1.0 + 2.5 * (1.0 - p)) });
                    any = true;
                } else if p < 0.0 {
                    any = true;
                }
            }
            let s = hold(0.15);
            if s > 0.0 {
                out.push(Disc { r: r * 0.28, color, alpha: 0.7 * s, kind: DiscKind::Fill });
                any = true;
            }
            any
        }
        ClickStyle::Ring => {
            let s = hold(0.3);
            if s <= 0.0 {
                return false;
            }
            out.push(Disc { r: r * pop, color, alpha: 0.25 * s, kind: DiscKind::Fill });
            out.push(Disc { r: r * pop, color, alpha: 0.9 * s, kind: DiscKind::Stroke(2.5) });
            true
        }
        ClickStyle::Dot => {
            let s = hold(0.25);
            if s <= 0.0 {
                return false;
            }
            out.push(Disc { r: r * 0.55 * pop, color, alpha: 0.75 * s, kind: DiscKind::Fill });
            out.push(Disc { r: r * 0.55 * pop, color: [255, 255, 255], alpha: 0.7 * s, kind: DiscKind::Stroke(1.5) });
            true
        }
        ClickStyle::Glow => {
            let s = hold(0.4);
            if s <= 0.0 {
                return false;
            }
            out.push(Disc { r: r * 1.3 * pop, color, alpha: 0.75 * s, kind: DiscKind::Glow });
            true
        }
    }
}

/// Blend the shapes into an RGBA frame, centred at (cx, cy) pixels; `scale` = pixels per point.
pub fn paint_pixels(frame: &mut [u8], fw: u32, fh: u32, cx: f32, cy: f32, discs: &[Disc], scale: f32) {
    paint_with(frame, fw, fh, cx, cy, discs, scale, |px, col, a| {
        for c in 0..3 {
            px[c] = (px[c] as f32 * (1.0 - a) + col[c] * a) as u8;
        }
    });
}

/// Same shapes into a transparent premultiplied BGRA picture (for a layered window).
pub fn paint_premul_bgra(frame: &mut [u8], fw: u32, fh: u32, cx: f32, cy: f32, discs: &[Disc], scale: f32) {
    paint_with(frame, fw, fh, cx, cy, discs, scale, |px, col, a| {
        for (c, v) in [col[2], col[1], col[0]].into_iter().enumerate() {
            px[c] = (v * a + px[c] as f32 * (1.0 - a)).round() as u8;
        }
        px[3] = (255.0 * a + px[3] as f32 * (1.0 - a)).round() as u8;
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_with(frame: &mut [u8], fw: u32, fh: u32, cx: f32, cy: f32, discs: &[Disc], scale: f32, blend: impl Fn(&mut [u8], [f32; 3], f32)) {
    for d in discs {
        let r = d.r * scale;
        let extra = match d.kind {
            DiscKind::Stroke(w) => w * scale / 2.0 + 1.0,
            _ => 1.0,
        };
        let ro = r + extra;
        let (x0, x1) = ((cx - ro).floor().max(0.0) as i32, (cx + ro).ceil().min(fw as f32 - 1.0) as i32);
        let (y0, y1) = ((cy - ro).floor().max(0.0) as i32, (cy + ro).ceil().min(fh as f32 - 1.0) as i32);
        let col = [d.color[0] as f32, d.color[1] as f32, d.color[2] as f32];
        for y in y0..=y1 {
            for x in x0..=x1 {
                let dist = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let cov = match d.kind {
                    DiscKind::Fill => (r - dist + 0.5).clamp(0.0, 1.0),
                    DiscKind::Stroke(w) => (w * scale / 2.0 - (dist - r).abs() + 0.5).clamp(0.0, 1.0),
                    DiscKind::Glow => (1.0 - dist / r.max(1.0)).max(0.0).powi(2),
                };
                let a = cov * d.alpha;
                if a <= 0.002 {
                    continue;
                }
                let i = ((y as u32 * fw + x as u32) * 4) as usize;
                blend(&mut frame[i..i + 4], col, a);
            }
        }
    }
}

fn c32(c: [u8; 3], a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], (a.clamp(0.0, 1.0) * 255.0) as u8)
}

/// Draw the shapes with egui (settings preview), centred at `center`.
pub fn paint_egui(painter: &egui::Painter, center: Pos2, discs: &[Disc]) {
    for d in discs {
        match d.kind {
            DiscKind::Fill => {
                painter.circle_filled(center, d.r, c32(d.color, d.alpha));
            }
            DiscKind::Stroke(w) => {
                painter.circle_stroke(center, d.r, Stroke::new(w, c32(d.color, d.alpha)));
            }
            DiscKind::Glow => {
                // Fan with alpha falling off as (1 - t)^2 from the centre.
                let mut mesh = egui::Mesh::default();
                mesh.colored_vertex(center, c32(d.color, d.alpha));
                const SEG: usize = 48;
                const RINGS: [f32; 3] = [0.35, 0.7, 1.0];
                for (k, &f) in RINGS.iter().enumerate() {
                    let a = d.alpha * (1.0 - f).powi(2);
                    for s in 0..SEG {
                        let ang = s as f32 / SEG as f32 * std::f32::consts::TAU;
                        mesh.colored_vertex(center + egui::vec2(ang.cos(), ang.sin()) * d.r * f, c32(d.color, a));
                    }
                    let base = 1 + (k * SEG) as u32;
                    for s in 0..SEG as u32 {
                        let n = (s + 1) % SEG as u32;
                        if k == 0 {
                            mesh.add_triangle(0, base + s, base + n);
                        } else {
                            let inner = base - SEG as u32;
                            mesh.add_triangle(inner + s, base + s, base + n);
                            mesh.add_triangle(inner + s, base + n, inner + n);
                        }
                    }
                }
                painter.add(egui::Shape::mesh(mesh));
            }
        }
    }
}

/// A plain arrow pointer for the preview.
pub fn paint_arrow(painter: &egui::Painter, tip: Pos2) {
    let pts = [(0.0, 0.0), (0.0, 17.0), (4.2, 13.2), (7.0, 19.5), (9.6, 18.4), (6.9, 12.3), (12.2, 12.3)];
    let p: Vec<Pos2> = pts.iter().map(|(x, y)| tip + egui::vec2(*x, *y)).collect();
    // The outline is concave: fill it in convex pieces, then draw the edge.
    for piece in [vec![p[0], p[1], p[2]], vec![p[0], p[2], p[6]], vec![p[2], p[5], p[6]], vec![p[2], p[3], p[4], p[5]]] {
        painter.add(egui::Shape::convex_polygon(piece, Color32::WHITE, Stroke::NONE));
    }
    painter.add(egui::Shape::closed_line(p, Stroke::new(1.2, Color32::BLACK)));
}

/// What the pointer is hovering in a settings list, to show in the preview box
/// before it is chosen.
pub struct Hover {
    pub fx: PointerFx,
    /// Demonstrate with the right button (for right-click colours).
    pub right: bool,
    pub label: String,
}

impl Hover {
    pub fn new(fx: PointerFx, right: bool, label: impl Into<String>) -> Self {
        Self { fx, right, label: label.into() }
    }
}

/// A small box that shows the pointer effects. Point at it and click to try them; while
/// an option is hovered elsewhere (`Hover`), it shows that option with a click every second.
#[derive(Default)]
pub struct Preview {
    tracker: ClickTracker,
    key: Option<(String, bool)>,
    since: f64,
}

impl Preview {
    pub fn show(&mut self, ui: &mut egui::Ui, base: &PointerFx, hover: Option<Hover>, size: egui::Vec2) {
        let time = ui.input(|i| i.time);
        let key = hover.as_ref().map(|h| (h.label.clone(), h.right));
        if key != self.key {
            // a new option under the pointer: show its click right away
            self.key = key;
            self.since = time;
        }
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let pal = crate::theme::Palette::of(ui);
        painter.rect_filled(rect, 8.0, pal.preview_bg);
        // a little "document" behind, so colours can be judged on content
        let rows = ((rect.height() - 24.0) / 16.0).floor().clamp(1.0, 4.0) as usize;
        for i in 0..rows {
            let y = rect.min.y + 14.0 + i as f32 * 16.0;
            let w = (rect.width() - 32.0) * [0.7, 0.55, 0.8, 0.4][i];
            painter.rect_filled(egui::Rect::from_min_size(Pos2::new(rect.min.x + 16.0, y), egui::vec2(w, 7.0)), 3.0, pal.preview_lines);
        }
        let now = Instant::now();
        let mouse = resp.hover_pos();
        let (fx, pos, left, right, note) = match (&hover, mouse) {
            (Some(h), _) => {
                let down = (time - self.since) % 1.1 < 0.18;
                (h.fx, rect.center(), down && !h.right, down && h.right, format!("Preview: {}", h.label))
            }
            (None, Some(p)) => {
                let (l, r) = ui.input(|i| (i.pointer.primary_down(), i.pointer.secondary_down()));
                (*base, p, l, r, String::new())
            }
            (None, None) => {
                // demo: a click every 1.4 s in the middle
                let t = time % 1.4;
                (*base, rect.center(), t < 0.25, false, "point at an option, or click here to try".into())
            }
        };
        self.tracker.update(left, right, now);
        let (discs, _) = self.tracker.shapes(&fx, now);
        paint_egui(&painter, pos, &discs);
        if fx.cursor {
            paint_arrow(&painter, pos);
        }
        if !note.is_empty() {
            painter.text(rect.max - egui::vec2(8.0, 6.0), egui::Align2::RIGHT_BOTTOM, note, egui::FontId::proportional(11.0), pal.preview_note);
        }
        if mouse.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        }
        ui.ctx().request_repaint();
    }
}

/// A row of colour swatches plus a custom colour button. Returns whether the colour
/// changed, and the swatch under the pointer (for a preview).
pub fn swatches(ui: &mut egui::Ui, color: &mut [u8; 3], custom: bool) -> (bool, Option<[u8; 3]>) {
    let mut changed = false;
    let mut hovered = None;
    for c in SWATCHES {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
        if resp.hovered() {
            hovered = Some(c);
        }
        let selected = *color == c;
        ui.painter().circle_filled(rect.center(), 8.0, Color32::from_rgb(c[0], c[1], c[2]));
        let pal = crate::theme::Palette::of(ui);
        let ring = if selected { Stroke::new(2.0, pal.ring_on) } else { Stroke::new(1.0, pal.ring_off) };
        ui.painter().circle_stroke(rect.center(), if selected { 9.0 } else { 8.0 }, ring);
        if resp.clicked() {
            *color = c;
            changed = true;
        }
    }
    if custom {
        let mut rgb = *color;
        if ui.color_edit_button_srgb(&mut rgb).on_hover_text("Any colour").changed() {
            *color = rgb;
            changed = true;
        }
    }
    (changed, hovered)
}
