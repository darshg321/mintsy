//! Measuring on the drawing: a line between two points, and where the mouse is, in the coordinates and units of `KiCad`.
use crate::paint::Place;
use crate::shape::Point;
use crate::theme::{self, Colours};
use eframe::egui;
use egui::{Painter, Rect, Stroke, pos2, vec2};

/// Millimetres or thousandths of an inch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Unit {
    #[default]
    Mm,
    Mil,
}
impl Unit {
    pub fn number(self, mm: f32) -> String {
        match self {
            Self::Mm => format!("{mm:.2}"),
            Self::Mil => format!("{:.1}", mm / 0.0254),
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mm => "mm",
            Self::Mil => "mil",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Ruler {
    /// Waits for the first point.
    #[default]
    Ready,
    /// The other end follows the mouse.
    From(Point),
    Done(Point, Point),
}
impl Ruler {
    pub fn click(&mut self, at: Point) {
        *self = match *self {
            Self::From(from) => Self::Done(from, at),
            Self::Ready | Self::Done(..) => Self::From(at),
        };
    }
    pub fn ends(self, mouse: Option<Point>) -> Option<(Point, Point)> {
        match self {
            Self::Ready => None,
            Self::From(from) => Some((from, mouse?)),
            Self::Done(from, to) => Some((from, to)),
        }
    }
}

/// "5.00 mm, 3.00 and 4.00, 53°"
pub fn says(from: Point, to: Point, unit: Unit) -> String {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    // up is up, as in KiCad
    let angle = (-dy + 0.0).atan2(dx).to_degrees().round() + 0.0;
    format!("{} {}   x {}   y {}   {angle:.0}°", unit.number(dx.hypot(dy)), unit.name(), unit.number(dx), unit.number(dy))
}

pub fn paint(painter: &Painter, place: Place, (from, to): (Point, Point), unit: Unit, colour: egui::Color32, c: &Colours) {
    let (a, b) = (place.to_screen(from), place.to_screen(to));
    let way = (b - a).normalized();
    let aside = vec2(-way.y, way.x);
    painter.line_segment([a, b], Stroke::new(4.0, c.panel));
    painter.line_segment([a, b], Stroke::new(1.8, colour));
    for end in [a, b] {
        painter.line_segment([end - aside * 7.0, end + aside * 7.0], Stroke::new(1.8, colour));
    }
    // a mark at every millimetre as long as they can be told apart, longer ones at every ten
    let step = [1.0, 10.0, 100.0].into_iter().find(|step| step * place.scale > 5.0);
    if let Some(step) = step {
        let count = ((b - a).length() / (step * place.scale)) as usize;
        for mark in 1..=count.min(2000) {
            let at = a + way * (mark as f32 * step * place.scale);
            let size = if mark % 10 == 0 { 6.0 } else { 3.0 };
            painter.line_segment([at, at + aside * size], Stroke::new(1.0, colour));
        }
    }
    let text = painter.layout_no_wrap(says(from, to, unit), theme::mono(), c.ink);
    let sight = painter.clip_rect().shrink(8.0);
    let at = b + vec2(16.0, 16.0);
    let at = pos2(
        at.x.min(sight.right() - text.size().x).max(sight.left()),
        at.y.min(sight.bottom() - text.size().y).max(sight.top()),
    );
    painter.rect(
        Rect::from_min_size(at, text.size()).expand2(vec2(8.0, 4.0)),
        5.0,
        c.panel,
        Stroke::new(1.0, c.line),
        egui::StrokeKind::Inside,
    );
    painter.galley(at, text, c.ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_in_both_units() {
        assert_eq!(says([1.0, 1.0], [4.0, -3.0], Unit::Mm), "5.00 mm   x 3.00   y -4.00   53°");
        assert_eq!(says([0.0, 0.0], [2.54, 0.0], Unit::Mil), "100.0 mil   x 100.0   y 0.0   0°");
        let mut ruler = Ruler::default();
        assert_eq!(ruler.ends(Some([9.0, 9.0])), None);
        ruler.click([0.0, 0.0]);
        assert_eq!(ruler.ends(Some([9.0, 9.0])), Some(([0.0, 0.0], [9.0, 9.0])));
        ruler.click([3.0, 4.0]);
        assert_eq!(ruler.ends(None), Some(([0.0, 0.0], [3.0, 4.0])));
        ruler.click([1.0, 1.0]);
        assert_eq!(ruler, Ruler::From([1.0, 1.0]), "a third click begins anew");
    }
}
