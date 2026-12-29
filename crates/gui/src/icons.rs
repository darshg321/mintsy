//! Small pictures for buttons, drawn from a few lines each on a field of 16 by 16.
use crate::theme;
use eframe::egui;
use egui::{Color32, Pos2, Rect, Response, Role, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Run,
    Pause,
    Plug,
    Unplugged,
    Left,
    Bottom,
    Right,
    Search,
    Turn,
    Whole,
    Error,
    Warning,
    Good,
    Close,
    Menu,
    Eye,
    HalfEye,
    NoEye,
    Ruler,
    Smaller,
    Larger,
    Open,
    Shut,
    More,
    Computer,
    /// As far as boardsim goes.
    Limit,
}

pub fn draw(painter: &egui::Painter, field: Rect, icon: Icon, colour: Color32) {
    let scale = field.width() / 16.0;
    let at = |x: f32, y: f32| pos2(field.left() + x * scale, field.top() + y * scale);
    let pen = Stroke::new(1.3 * scale, colour);
    let line = |points: &[(f32, f32)]| {
        painter.add(Shape::line(points.iter().map(|(x, y)| at(*x, *y)).collect(), pen));
    };
    let area = |points: &[(f32, f32)]| {
        painter.add(Shape::convex_polygon(points.iter().map(|(x, y)| at(*x, *y)).collect(), colour, Stroke::NONE));
    };
    let window = |fill: Option<Rect>| {
        painter.rect_stroke(Rect::from_min_max(at(2.0, 3.0), at(14.0, 13.0)), 1.5 * scale, pen, StrokeKind::Middle);
        if let Some(fill) = fill {
            painter.rect_filled(fill, 0.5 * scale, colour);
        }
    };
    let ring = |x: f32, y: f32, r: f32| {
        painter.circle_stroke(at(x, y), r * scale, pen);
    };
    match icon {
        Icon::Run => area(&[(5.0, 3.0), (13.0, 8.0), (5.0, 13.0)]),
        Icon::Computer => {
            painter.rect_stroke(Rect::from_min_max(at(2.0, 3.0), at(14.0, 11.0)), 1.2 * scale, pen, StrokeKind::Middle);
            line(&[(8.0, 11.0), (8.0, 13.5)]);
            line(&[(5.0, 13.5), (11.0, 13.5)]);
        }
        Icon::More => {
            for x in [3.5, 8.0, 12.5] {
                painter.circle_filled(at(x, 8.0), 1.2 * scale, colour);
            }
        }
        Icon::Pause => {
            area(&[(4.5, 3.5), (7.0, 3.5), (7.0, 12.5), (4.5, 12.5)]);
            area(&[(9.5, 3.5), (12.0, 3.5), (12.0, 12.5), (9.5, 12.5)]);
        }
        // a plug in its socket, and one beside it
        Icon::Plug | Icon::Unplugged => {
            let gap = if icon == Icon::Plug { 0.0 } else { 1.5 };
            line(&[(1.0 - gap / 2.0, 8.0), (3.5 - gap, 8.0)]);
            area(&[(3.5 - gap, 5.0), (7.5 - gap, 5.0), (7.5 - gap, 11.0), (3.5 - gap, 11.0)]);
            line(&[(7.5 - gap, 6.6), (9.0 - gap, 6.6)]);
            line(&[(7.5 - gap, 9.4), (9.0 - gap, 9.4)]);
            line(&[(12.5 + gap, 4.6), (9.0 + gap, 4.6), (9.0 + gap, 11.4), (12.5 + gap, 11.4), (12.5 + gap, 4.6)]);
            line(&[(12.5 + gap, 8.0), (15.0 + gap / 2.0, 8.0)]);
        }
        Icon::Left => window(Some(Rect::from_min_max(at(3.4, 4.4), at(6.4, 11.6)))),
        Icon::Right => window(Some(Rect::from_min_max(at(9.6, 4.4), at(12.6, 11.6)))),
        Icon::Bottom => window(Some(Rect::from_min_max(at(3.4, 8.9), at(12.6, 11.6)))),
        Icon::Search => {
            ring(7.0, 7.0, 4.2);
            line(&[(10.2, 10.2), (13.6, 13.6)]);
        }
        // the two sides of a board, and the way around its edge
        Icon::Turn => {
            line(&[(8.0, 2.0), (8.0, 14.0)]);
            line(&[(5.8, 4.0), (2.0, 4.0), (2.0, 12.0), (5.8, 12.0)]);
            area(&[(10.2, 3.4), (14.0, 3.4), (14.0, 12.6), (10.2, 12.6)]);
        }
        Icon::Whole => {
            for (x, y) in [(2.5, 2.5), (13.5, 2.5), (2.5, 13.5), (13.5, 13.5)] {
                let (dx, dy) = (if x < 8.0 { 3.5 } else { -3.5 }, if y < 8.0 { 3.5 } else { -3.5 });
                line(&[(x + dx, y), (x, y), (x, y + dy)]);
            }
        }
        Icon::Error => {
            ring(8.0, 8.0, 5.6);
            line(&[(6.0, 6.0), (10.0, 10.0)]);
            line(&[(10.0, 6.0), (6.0, 10.0)]);
        }
        Icon::Warning => {
            line(&[(8.0, 2.4), (14.2, 13.2), (1.8, 13.2), (8.0, 2.4), (14.2, 13.2)]);
            line(&[(8.0, 6.4), (8.0, 9.6)]);
            painter.circle_filled(at(8.0, 11.3), 0.9 * scale, colour);
        }
        Icon::Good => {
            ring(8.0, 8.0, 5.6);
            line(&[(5.4, 8.2), (7.2, 10.0), (10.6, 6.2)]);
        }
        Icon::Limit => {
            line(&[(3.0, 3.0), (3.0, 13.0)]);
            line(&[(13.0, 3.0), (13.0, 13.0)]);
            line(&[(6.0, 8.0), (10.0, 8.0)]);
        }
        Icon::Close => {
            line(&[(4.0, 4.0), (12.0, 12.0)]);
            line(&[(12.0, 4.0), (4.0, 12.0)]);
        }
        Icon::Eye | Icon::HalfEye | Icon::NoEye => {
            let lid = |up: f32| {
                let turn = |i: i32| std::f32::consts::PI * i as f32 / 8.0;
                (0..=8).map(move |i| (1.5 + 13.0 * i as f32 / 8.0, 8.0 + up * 4.2 * turn(i).sin())).collect::<Vec<_>>()
            };
            line(&lid(-1.0));
            line(&lid(1.0));
            match icon {
                Icon::Eye => _ = painter.circle_filled(at(8.0, 8.0), 2.2 * scale, colour),
                Icon::HalfEye => ring(8.0, 8.0, 1.8),
                _ => line(&[(3.0, 13.5), (13.0, 2.5)]),
            }
        }
        Icon::Ruler => {
            line(&[(1.5, 5.0), (14.5, 5.0), (14.5, 11.0), (1.5, 11.0), (1.5, 5.0)]);
            for x in [4.5, 8.0, 11.5] {
                line(&[(x, 5.0), (x, 8.0)]);
            }
        }
        Icon::Menu => [4.5, 8.0, 11.5].iter().for_each(|y| line(&[(2.5, *y), (13.5, *y)])),
        Icon::Smaller => line(&[(4.0, 8.5), (12.0, 8.5)]),
        Icon::Larger => {
            painter.rect_stroke(Rect::from_min_max(at(4.0, 4.0), at(12.0, 12.0)), 1.0 * scale, pen, StrokeKind::Middle);
        }
        Icon::Open => line(&[(4.5, 6.5), (8.0, 10.0), (11.5, 6.5)]),
        Icon::Shut => line(&[(6.5, 4.5), (10.0, 8.0), (6.5, 11.5)]),
    }
}

/// A line around what the keyboard is at. Nothing else shows it as clearly.
pub fn focus_ring(ui: &Ui, response: &Response) {
    if response.has_focus() {
        ui.painter().rect_stroke(response.rect, 4.0, Stroke::new(1.5, theme::of(ui).accent), StrokeKind::Inside);
    }
}

/// A button that is only a picture. `says` is its name for the tooltip and for screen readers, `key` what does the same.
pub fn button(ui: &mut Ui, icon: Icon, says: &str, key: &str, is_on: bool) -> Response {
    let (field, response) = ui.allocate_exact_size(theme::BUTTON, Sense::click());
    paint_button(ui, field, &response, icon, is_on);
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_on, says));
    response.on_hover_ui(|ui| hint(ui, says, key))
}
pub fn paint_button(ui: &Ui, field: Rect, response: &Response, icon: Icon, is_on: bool) {
    let c = theme::of(ui);
    if response.is_pointer_button_down_on() || response.hovered() {
        ui.painter().rect_filled(field, 4.0, if response.is_pointer_button_down_on() { c.chosen } else { c.hover });
    }
    let colour = if is_on {
        c.accent
    } else if response.hovered() {
        c.ink
    } else {
        c.dim
    };
    draw(ui.painter(), Rect::from_center_size(field.center(), egui::Vec2::splat(theme::ICON)), icon, colour);
    focus_ring(ui, response);
}

/// What a tooltip says: a name, and the key for it.
pub fn hint(ui: &mut Ui, says: &str, key: &str) {
    ui.horizontal(|ui| {
        ui.label(says);
        if !key.is_empty() {
            ui.label(egui::RichText::new(key).color(theme::of(ui).dim));
        }
    });
}

/// A mark for a problem on the board, where it is told apart by its shape as well.
pub fn mark(painter: &egui::Painter, at: Pos2, is_error: bool, c: &theme::Colours) {
    let (r, colour, dark) = (7.5, if is_error { c.error } else { c.warning }, Color32::from_rgb(20, 14, 12));
    let edge = Stroke::new(1.5, dark);
    if is_error {
        painter.circle(at, r, colour, edge);
    } else {
        let points = vec![at + vec2(0.0, -r - 1.0), at + vec2(r + 1.0, r - 0.5), at + vec2(-r - 1.0, r - 0.5)];
        painter.add(Shape::convex_polygon(points, colour, edge));
    }
    let ink = Stroke::new(1.9, dark);
    let down = if is_error { 0.0 } else { 1.0 };
    painter.line_segment([at + vec2(0.0, -4.0 + down), at + vec2(0.0, 0.8 + down)], ink);
    painter.circle_filled(at + vec2(0.0, 3.7 + down * 0.4), 1.2, dark);
}
