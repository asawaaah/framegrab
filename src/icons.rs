//! Small line icons painted with egui shapes (crisp at any scale, same look in every font).

use eframe::egui::{self, Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Copy,
    Save,
    Edit,
    Pin,
    Folder,
    Play,
    Close,
}

/// Paint `icon` centred in `rect`, drawn on a 16-point grid.
pub fn paint(p: &Painter, icon: Icon, rect: Rect, color: Color32) {
    let c = rect.center();
    let k = rect.width().min(rect.height()) / 18.0;
    let pt = |x: f32, y: f32| c + Vec2::new(x, y) * k;
    let s = Stroke::new(1.6 * k.max(0.8), color);
    let line = |pts: &[Pos2]| {
        p.add(Shape::line(pts.to_vec(), s));
    };
    match icon {
        Icon::Copy => {
            p.rect_stroke(Rect::from_min_max(pt(-3.0, -2.5), pt(6.5, 7.0)), 2.0 * k, s, egui::StrokeKind::Middle);
            line(&[pt(-6.5, 3.5), pt(-6.5, -6.5), pt(3.0, -6.5)]);
        }
        Icon::Save => {
            line(&[pt(0.0, -7.0), pt(0.0, 3.0)]);
            line(&[pt(-4.0, -1.0), pt(0.0, 3.0), pt(4.0, -1.0)]);
            line(&[pt(-7.0, 2.5), pt(-7.0, 7.0), pt(7.0, 7.0), pt(7.0, 2.5)]);
        }
        Icon::Edit => {
            // a pencil from bottom-left (tip) to top-right
            let d = Vec2::new(1.0, -1.0).normalized();
            let n = Vec2::new(1.0, 1.0).normalized();
            let tip = pt(-7.0, 7.0);
            let b0 = tip + d * 4.5 * k;
            let b1 = pt(5.5, -5.5);
            let w = 2.6 * k;
            p.add(Shape::closed_line(vec![tip, b0 + n * w, b1 + n * w, b1 - n * w, b0 - n * w], s));
            line(&[b1 - d * 3.0 * k + n * w, b1 - d * 3.0 * k - n * w]);
        }
        Icon::Pin => {
            // a push pin, tilted like one stuck in a board
            let (sn, cs) = 0.62f32.sin_cos();
            let r = |x: f32, y: f32| pt(x * cs - y * sn + 1.0, x * sn + y * cs);
            p.add(Shape::closed_line(vec![r(-3.0, -7.5), r(3.0, -7.5), r(2.5, -2.0), r(-2.5, -2.0)], s));
            line(&[r(-5.5, -1.0), r(5.5, -1.0)]);
            line(&[r(0.0, -1.0), r(0.0, 7.0)]);
        }
        Icon::Folder => {
            p.add(Shape::closed_line(
                vec![pt(-7.5, -5.5), pt(-2.5, -5.5), pt(-0.5, -3.5), pt(7.5, -3.5), pt(7.5, 6.0), pt(-7.5, 6.0)],
                s,
            ));
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(vec![pt(-4.0, -6.5), pt(6.5, 0.0), pt(-4.0, 6.5)], color, Stroke::NONE));
        }
        Icon::Close => {
            line(&[pt(-5.0, -5.0), pt(5.0, 5.0)]);
            line(&[pt(5.0, -5.0), pt(-5.0, 5.0)]);
        }
    }
}

/// A square icon-only button with a tooltip.
pub fn button(ui: &mut Ui, rect: Rect, id: egui::Id, icon: Icon, tip: &str, color: Color32) -> Response {
    let resp = ui.interact(rect, id, Sense::click());
    if resp.hovered() {
        let bg = ui.visuals().widgets.hovered.weak_bg_fill;
        ui.painter().rect_filled(rect, 7.0, bg);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    paint(ui.painter(), icon, rect.shrink(rect.width() * 0.2), color);
    resp.on_hover_text(tip)
}

/// A rounded "icon + label" button, used on top of thumbnails.
pub fn chip(ui: &mut Ui, rect: Rect, id: egui::Id, icon: Icon, label: &str) -> Response {
    let resp = ui.interact(rect, id, Sense::click());
    let (bg, fg) = if resp.hovered() {
        (Color32::from_rgb(10, 132, 255), Color32::WHITE)
    } else {
        (Color32::from_rgba_unmultiplied(255, 255, 255, 240), Color32::from_gray(20))
    };
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    p.rect_filled(rect, rect.height() / 2.0, bg);
    let galley = p.layout_no_wrap(label.to_owned(), egui::FontId::proportional(13.5), fg);
    let isz = 15.0;
    let total = isz + 6.0 + galley.size().x;
    let x0 = rect.center().x - total / 2.0;
    paint(p, icon, Rect::from_center_size(Pos2::new(x0 + isz / 2.0, rect.center().y), Vec2::splat(isz)), fg);
    p.galley(Pos2::new(x0 + isz + 6.0, rect.center().y - galley.size().y / 2.0), galley, fg);
    resp
}
