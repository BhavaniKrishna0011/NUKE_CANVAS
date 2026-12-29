//! Thin stroke icons on a 24×24 grid, matching the SVG paths in `docs/redesign/design`,
//! and the shared button that draws them.

use crate::theme::{self, ACCENT, ICON, SELECTED_ROW, TEXT};
use egui::{Color32, Painter, Pos2, Rect, Response, Rounding, Sense, Shape, Stroke, Ui, Vec2};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Compose,
    Search,
    Terminal,
    Panel,
    Sidebar,
    More,
    Select,
    Note,
    Shape,
    Pen,
    Expand,
    Collapse,
    Branch,
    Send,
    Arrow,
}

/// Polylines in 24×24 space.
fn strokes(icon: Icon) -> &'static [&'static [(f32, f32)]] {
    match icon {
        Icon::Compose => &[
            &[(12.0, 20.0), (20.0, 20.0)],
            &[(16.5, 3.5), (18.0, 3.0), (20.0, 4.0), (20.5, 5.5), (19.5, 6.5), (7.0, 19.0), (3.0, 20.0), (4.0, 16.0), (16.5, 3.5)],
        ],
        Icon::Search => &[&[(16.5, 16.5), (20.0, 20.0)]],
        Icon::Terminal => &[&[(7.0, 10.0), (10.0, 12.0), (7.0, 14.0)], &[(13.0, 15.0), (17.0, 15.0)]],
        Icon::Panel => &[&[(14.0, 4.0), (14.0, 20.0)]],
        Icon::Sidebar => &[&[(9.0, 4.0), (9.0, 20.0)]],
        Icon::More => &[],
        Icon::Select => &[&[(5.0, 3.0), (19.0, 11.0), (13.0, 13.0), (11.0, 19.0), (5.0, 3.0)]],
        Icon::Note => &[
            &[(5.0, 4.0), (19.0, 4.0), (19.0, 15.0), (14.0, 20.0), (5.0, 20.0), (5.0, 4.0)],
            &[(14.0, 20.0), (14.0, 15.0), (19.0, 15.0)],
        ],
        Icon::Shape => &[],
        Icon::Pen => &[
            &[(4.0, 20.0), (8.0, 18.0), (13.0, 11.0), (16.0, 14.0), (9.0, 17.0), (4.0, 20.0)],
            &[(14.0, 9.0), (17.0, 6.0), (20.0, 9.0), (17.0, 12.0)],
        ],
        Icon::Expand => &[
            &[(14.0, 4.0), (20.0, 4.0), (20.0, 10.0)],
            &[(10.0, 20.0), (4.0, 20.0), (4.0, 14.0)],
            &[(20.0, 4.0), (13.0, 11.0)],
            &[(4.0, 20.0), (11.0, 13.0)],
        ],
        Icon::Collapse => &[
            &[(19.0, 11.0), (13.0, 11.0), (13.0, 5.0)],
            &[(5.0, 13.0), (11.0, 13.0), (11.0, 19.0)],
            &[(13.0, 11.0), (20.0, 4.0)],
            &[(11.0, 13.0), (4.0, 20.0)],
        ],
        Icon::Arrow => &[&[(5.0, 12.0), (18.0, 12.0)], &[(13.0, 6.0), (19.0, 12.0), (13.0, 18.0)]],
        Icon::Send => &[&[(12.0, 19.0), (12.0, 5.0)], &[(5.0, 12.0), (12.0, 5.0), (19.0, 12.0)]],
        Icon::Branch => &[&[(6.0, 4.0), (6.0, 14.0), (7.0, 16.5), (10.0, 18.0), (18.0, 18.0)]],
    }
}

/// Paints `icon` to fill the square `r`.
pub fn paint(painter: &Painter, r: Rect, icon: Icon, color: Color32) {
    let k = r.width() / 24.0;
    let at = |x: f32, y: f32| Pos2::new(r.left() + x * k, r.top() + y * k);
    let st = Stroke::new((1.9 * k).max(1.2), color);
    for line in strokes(icon) {
        painter.add(Shape::line(line.iter().map(|&(x, y)| at(x, y)).collect(), st));
    }
    let frame = |a: (f32, f32), b: (f32, f32), round: f32| {
        painter.rect_stroke(Rect::from_min_max(at(a.0, a.1), at(b.0, b.1)), Rounding::same(round * k), st);
    };
    match icon {
        Icon::Search => {
            painter.circle_stroke(at(11.0, 11.0), 7.0 * k, st);
        }
        Icon::Terminal | Icon::Panel | Icon::Sidebar => frame((3.0, 4.0), (21.0, 20.0), 3.0),
        Icon::Shape => frame((4.0, 6.0), (20.0, 18.0), 2.0),
        Icon::More => {
            for x in [6.0, 12.0, 18.0] {
                painter.circle_filled(at(x, 12.0), 1.6 * k, color);
            }
        }
        _ => {}
    }
}

/// Gives a hand-painted widget an accessible label and a visible keyboard focus ring.
pub fn finish(ui: &Ui, resp: Response, label: &str, rounding: f32) -> Response {
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    if resp.has_focus() {
        ui.painter().rect_stroke(resp.rect.expand(1.0), Rounding::same(rounding), Stroke::new(2.0_f32, ACCENT));
    }
    resp
}

/// An icon-only button with a hover tooltip and accessible label.
pub fn button(ui: &mut Ui, icon: Icon, label: &str, size: Vec2, pressed: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if pressed {
        SELECTED_ROW
    } else if resp.hovered() {
        theme::FILL_CONTROL
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(r, Rounding::same(8.0), bg);
    let glyph = if size.x >= 32.0 { 18.0 } else { 14.0 };
    let col = if pressed { TEXT } else { ICON };
    paint(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(glyph)), icon, col);
    finish(ui, resp, label, 8.0).on_hover_text(label)
}
