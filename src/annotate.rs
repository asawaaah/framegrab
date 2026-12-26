//! Annotation model, on-screen preview (egui) and final rasterisation (tiny-skia + ab_glyph).
//! All annotation geometry is stored in image pixel coordinates.

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use eframe::egui;
use eframe::egui::{Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect, Shape as EShape, Stroke, Vec2};
use image::RgbaImage;

pub const ANNOT_FONT: &str = "annot";

#[derive(Clone, Debug)]
pub enum Shape {
    Arrow { a: Pos2, b: Pos2 },
    Line { a: Pos2, b: Pos2 },
    Rect { r: Rect, filled: bool },
    Ellipse { r: Rect },
    Pen { pts: Vec<Pos2> },
    Highlighter { pts: Vec<Pos2> },
    Text { pos: Pos2, text: String },
    Counter { pos: Pos2, n: u32 },
    Pixelate { r: Rect, cells: Vec<(Rect, Color32)> },
}

#[derive(Clone, Debug)]
pub struct Annotation {
    pub shape: Shape,
    pub color: Color32,
    /// Stroke width in image pixels (font size for text / counters).
    pub width: f32,
}

pub fn load_font_bytes() -> Option<Vec<u8>> {
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    ["segoeuib.ttf", "seguisb.ttf", "arialbd.ttf", "segoeui.ttf", "arial.ttf"]
        .iter()
        .find_map(|f| std::fs::read(format!("{dir}\\Fonts\\{f}")).ok())
}

fn arrow_geometry(a: Pos2, b: Pos2, width: f32) -> (Pos2, [Pos2; 3]) {
    let v = b - a;
    let len = v.length().max(0.001);
    let dir = v / len;
    let head = (width * 4.0).max(12.0).min(len * 0.9 + 1.0);
    let perp = Vec2::new(-dir.y, dir.x);
    let base = b - dir * head;
    let half = head * 0.55;
    (base, [b, base + perp * half, base - perp * half])
}

/// Average-colour mosaic over `r` (clamped to the image).
pub fn pixelate_cells(img: &RgbaImage, r: Rect, block: f32) -> Vec<(Rect, Color32)> {
    let block = block.max(4.0) as u32;
    let x0 = r.min.x.max(0.0) as u32;
    let y0 = r.min.y.max(0.0) as u32;
    let x1 = (r.max.x.max(0.0) as u32).min(img.width());
    let y1 = (r.max.y.max(0.0) as u32).min(img.height());
    let mut cells = Vec::new();
    let mut by = y0;
    while by < y1 {
        let bh = block.min(y1 - by);
        let mut bx = x0;
        while bx < x1 {
            let bw = block.min(x1 - bx);
            let (mut sr, mut sg, mut sb, mut n) = (0u64, 0u64, 0u64, 0u64);
            for y in by..by + bh {
                for x in bx..bx + bw {
                    let p = img.get_pixel(x, y).0;
                    sr += p[0] as u64;
                    sg += p[1] as u64;
                    sb += p[2] as u64;
                    n += 1;
                }
            }
            let n = n.max(1);
            cells.push((
                Rect::from_min_size(Pos2::new(bx as f32, by as f32), Vec2::new(bw as f32, bh as f32)),
                Color32::from_rgb((sr / n) as u8, (sg / n) as u8, (sb / n) as u8),
            ));
            bx += bw;
        }
        by += bh;
    }
    cells
}

// ---------------------------------------------------------------------------
// Preview

pub fn paint(ann: &Annotation, painter: &Painter, origin: Pos2, zoom: f32) {
    let t = |p: Pos2| origin + p.to_vec2() * zoom;
    let tr = |r: Rect| Rect::from_min_max(t(r.min), t(r.max));
    let c = ann.color;
    let stroke = Stroke::new((ann.width * zoom).max(1.0), c);
    match &ann.shape {
        Shape::Arrow { a, b } => {
            let (base, tri) = arrow_geometry(*a, *b, ann.width);
            if (*b - *a).length() > (base - *b).length() {
                painter.line_segment([t(*a), t(base)], stroke);
            }
            painter.add(EShape::convex_polygon(tri.iter().map(|p| t(*p)).collect(), c, Stroke::NONE));
        }
        Shape::Line { a, b } => {
            painter.line_segment([t(*a), t(*b)], stroke);
        }
        Shape::Rect { r, filled } => {
            if *filled {
                painter.rect_filled(tr(*r), 0.0, c);
            } else {
                painter.rect_stroke(tr(*r), 0.0, stroke, egui::StrokeKind::Middle);
            }
        }
        Shape::Ellipse { r } => {
            let r = tr(*r);
            painter.add(EShape::ellipse_stroke(r.center(), r.size() / 2.0, stroke));
        }
        Shape::Pen { pts } | Shape::Highlighter { pts } => {
            if pts.len() == 1 {
                painter.circle_filled(t(pts[0]), stroke.width / 2.0, c);
            } else {
                painter.add(EShape::line(pts.iter().map(|p| t(*p)).collect(), stroke));
            }
        }
        Shape::Text { pos, text } => {
            painter.text(
                t(*pos),
                Align2::LEFT_TOP,
                text,
                FontId::new((ann.width * zoom).max(1.0), FontFamily::Name(ANNOT_FONT.into())),
                c,
            );
        }
        Shape::Counter { pos, n } => {
            let radius = counter_radius(ann.width) * zoom;
            painter.circle_filled(t(*pos), radius, c);
            painter.text(
                t(*pos),
                Align2::CENTER_CENTER,
                n.to_string(),
                FontId::new((ann.width * zoom).max(1.0), FontFamily::Name(ANNOT_FONT.into())),
                contrast_text(c),
            );
        }
        Shape::Pixelate { cells, .. } => {
            for (r, col) in cells {
                painter.rect_filled(tr(*r).expand(0.5), 0.0, *col);
            }
        }
    }
}

fn counter_radius(size: f32) -> f32 {
    size * 0.85
}

fn contrast_text(c: Color32) -> Color32 {
    let l = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
    if l > 160.0 { Color32::BLACK } else { Color32::WHITE }
}

// ---------------------------------------------------------------------------
// Export

use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Transform};

fn paint_of(c: Color32) -> Paint<'static> {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    let mut p = Paint::default();
    p.set_color_rgba8(r, g, b, a);
    p.anti_alias = true;
    p
}

fn sk_stroke(width: f32) -> tiny_skia::Stroke {
    tiny_skia::Stroke {
        width: width.max(1.0),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }
}

fn sk_rect(r: Rect) -> Option<tiny_skia::Rect> {
    let r = Rect::from_two_pos(r.min, r.max);
    tiny_skia::Rect::from_ltrb(r.min.x, r.min.y, r.max.x.max(r.min.x + 1.0), r.max.y.max(r.min.y + 1.0))
}

fn polyline(pts: &[Pos2]) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].x, pts[0].y);
    if pts.len() == 1 {
        pb.line_to(pts[0].x + 0.01, pts[0].y);
    }
    for p in &pts[1..] {
        pb.line_to(p.x, p.y);
    }
    pb.finish()
}

fn blend_px(pm: &mut Pixmap, x: i32, y: i32, c: [u8; 4], coverage: f32) {
    if x < 0 || y < 0 || x >= pm.width() as i32 || y >= pm.height() as i32 {
        return;
    }
    let a = (coverage.clamp(0.0, 1.0) * c[3] as f32 / 255.0).clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let i = (y as usize * pm.width() as usize + x as usize) * 4;
    let d = &mut pm.data_mut()[i..i + 4];
    for k in 0..3 {
        d[k] = (c[k] as f32 * a + d[k] as f32 * (1.0 - a)).round() as u8;
    }
    d[3] = (255.0 * a + d[3] as f32 * (1.0 - a)).round() as u8;
}

fn text_width(font: &FontArc, size: f32, text: &str) -> f32 {
    let sf = font.as_scaled(PxScale::from(size));
    let mut w: f32 = 0.0;
    let mut prev = None;
    for ch in text.chars() {
        let id = font.glyph_id(ch);
        if let Some(p) = prev {
            w += sf.kern(p, id);
        }
        w += sf.h_advance(id);
        prev = Some(id);
    }
    w
}

fn draw_text(pm: &mut Pixmap, font: &FontArc, size: f32, top_left: Pos2, text: &str, color: Color32) {
    let scale = PxScale::from(size);
    let sf = font.as_scaled(scale);
    let col = color.to_srgba_unmultiplied();
    let line_h = sf.height() + sf.line_gap();
    for (li, line) in text.lines().enumerate() {
        let baseline = top_left.y + sf.ascent() + li as f32 * line_h;
        let mut x = top_left.x;
        let mut prev = None;
        for ch in line.chars() {
            let id = font.glyph_id(ch);
            if let Some(p) = prev {
                x += sf.kern(p, id);
            }
            let glyph = id.with_scale_and_position(scale, ab_glyph::point(x, baseline));
            x += sf.h_advance(id);
            prev = Some(id);
            if let Some(og) = font.outline_glyph(glyph) {
                let b = og.px_bounds();
                og.draw(|gx, gy, cov| {
                    blend_px(pm, b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32, col, cov);
                });
            }
        }
    }
}

/// Burn annotations into a copy of `base`, then apply `crop` (image pixels).
pub fn render(base: &RgbaImage, anns: &[Annotation], crop: Option<Rect>, font: Option<&FontArc>) -> RgbaImage {
    let (w, h) = base.dimensions();
    let Some(mut pm) = tiny_skia::IntSize::from_wh(w, h).and_then(|s| Pixmap::from_vec(base.as_raw().clone(), s))
    else {
        return base.clone();
    };
    let id = Transform::identity();
    for ann in anns {
        let paint = paint_of(ann.color);
        let stroke = sk_stroke(ann.width);
        match &ann.shape {
            Shape::Arrow { a, b } => {
                let (base_pt, tri) = arrow_geometry(*a, *b, ann.width);
                if (*b - *a).length() > (base_pt - *b).length() {
                    if let Some(p) = polyline(&[*a, base_pt]) {
                        pm.stroke_path(&p, &paint, &stroke, id, None);
                    }
                }
                let mut pb = PathBuilder::new();
                pb.move_to(tri[0].x, tri[0].y);
                pb.line_to(tri[1].x, tri[1].y);
                pb.line_to(tri[2].x, tri[2].y);
                pb.close();
                if let Some(p) = pb.finish() {
                    pm.fill_path(&p, &paint, FillRule::Winding, id, None);
                }
            }
            Shape::Line { a, b } => {
                if let Some(p) = polyline(&[*a, *b]) {
                    pm.stroke_path(&p, &paint, &stroke, id, None);
                }
            }
            Shape::Rect { r, filled } => {
                if let Some(r) = sk_rect(*r) {
                    let p = PathBuilder::from_rect(r);
                    if *filled {
                        pm.fill_path(&p, &paint, FillRule::Winding, id, None);
                    } else {
                        let mut s = stroke.clone();
                        s.line_join = LineJoin::Miter;
                        pm.stroke_path(&p, &paint, &s, id, None);
                    }
                }
            }
            Shape::Ellipse { r } => {
                if let Some(p) = sk_rect(*r).and_then(PathBuilder::from_oval) {
                    pm.stroke_path(&p, &paint, &stroke, id, None);
                }
            }
            Shape::Pen { pts } | Shape::Highlighter { pts } => {
                if !pts.is_empty() {
                    if let Some(p) = polyline(pts) {
                        pm.stroke_path(&p, &paint, &stroke, id, None);
                    }
                }
            }
            Shape::Text { pos, text } => {
                if let Some(font) = font {
                    draw_text(&mut pm, font, ann.width, *pos, text, ann.color);
                }
            }
            Shape::Counter { pos, n } => {
                if let Some(p) = PathBuilder::from_circle(pos.x, pos.y, counter_radius(ann.width)) {
                    pm.fill_path(&p, &paint, FillRule::Winding, id, None);
                }
                if let Some(font) = font {
                    let label = n.to_string();
                    let sf = font.as_scaled(PxScale::from(ann.width));
                    let tw = text_width(font, ann.width, &label);
                    let th = sf.ascent() - sf.descent();
                    let tl = Pos2::new(pos.x - tw / 2.0, pos.y - th / 2.0);
                    draw_text(&mut pm, font, ann.width, tl, &label, contrast_text(ann.color));
                }
            }
            Shape::Pixelate { cells, .. } => {
                for (r, c) in cells {
                    if let Some(r) = sk_rect(*r) {
                        pm.fill_rect(r, &paint_of(*c), id, None);
                    }
                }
            }
        }
    }
    let out = RgbaImage::from_raw(w, h, pm.take()).unwrap_or_else(|| base.clone());
    match crop {
        Some(c) => {
            let c = Rect::from_two_pos(c.min, c.max)
                .intersect(Rect::from_min_size(Pos2::ZERO, Vec2::new(w as f32, h as f32)));
            if c.width() >= 1.0 && c.height() >= 1.0 {
                crate::capture::crop(
                    &out,
                    c.min.x.round() as u32,
                    c.min.y.round() as u32,
                    c.width().round() as u32,
                    c.height().round() as u32,
                )
            } else {
                out
            }
        }
        None => out,
    }
}
