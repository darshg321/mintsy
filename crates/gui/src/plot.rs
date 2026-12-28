//! A curve with numbers beside it: what an edge looks like at a pin, or how strong a field is at which frequency.
use crate::theme::{self, Colours};
use eframe::egui;
use egui::epaint::Mesh;
use egui::{Align2, Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, WidgetInfo, pos2, vec2};

/// What runs along one side: from where to where, and how its numbers are written.
#[derive(Clone, Copy)]
pub struct Axis {
    pub from: f64,
    pub to: f64,
    /// Every power of ten takes the same room.
    pub is_log: bool,
    /// `step` is the distance of two numbers, which tells how many digits it takes.
    pub says: fn(value: f64, step: f64) -> String,
}
impl Axis {
    fn share(&self, value: f64) -> f64 {
        if self.is_log {
            (value.max(self.from * 1e-3).ln() - self.from.ln()) / (self.to.ln() - self.from.ln())
        } else {
            (value - self.from) / (self.to - self.from)
        }
    }
    fn at(&self, share: f64) -> f64 {
        if self.is_log { self.from * (self.to / self.from).powf(share) } else { self.from + share * (self.to - self.from) }
    }
    /// Round numbers, no more than `most` of them, with the step between two.
    fn marks(&self, most: usize) -> Vec<(f64, f64)> {
        if self.is_log {
            let powers = (self.from.log10().floor() as i32)..=(self.to.log10().ceil() as i32);
            let tight = (self.to / self.from).log10() * 3.0 <= most as f64;
            let digits: &[f64] = if tight { &[1.0, 2.0, 5.0] } else { &[1.0] };
            let all = powers.flat_map(|power| digits.iter().map(move |digit| digit * 10_f64.powi(power)));
            return all.filter(|value| (self.from..=self.to).contains(value)).map(|value| (value, value)).collect();
        }
        let step = nice((self.to - self.from) / most.max(1) as f64);
        let first = (self.from / step - 1e-9).ceil();
        (0..=most as u32).map(|index| ((first + f64::from(index)) * step, step)).filter(|(value, _)| *value <= self.to).collect()
    }
}
fn nice(rough: f64) -> f64 {
    let power = 10_f64.powf(rough.max(1e-12).log10().floor());
    [1.0, 2.0, 5.0].into_iter().map(|digit| digit * power).find(|step| *step >= rough * 0.999).unwrap_or(power * 10.0)
}

/// Room for the numbers at the left and below.
const LEFT: f32 = 46.0;
const BELOW: f32 = 20.0;

/// The field of a drawing with its axes. Everything else is painted into it by whoever knows what it means.
pub struct Plot {
    pub field: Rect,
    pub painter: Painter,
    pub response: Response,
    x: Axis,
    y: Axis,
}

impl Plot {
    pub fn new(ui: &mut Ui, size: egui::Vec2, x: Axis, y: Axis, says: &str) -> Self {
        let c = theme::of(ui);
        let (whole, response) = ui.allocate_exact_size(size, Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, says));
        let field = Rect::from_min_max(whole.min + vec2(LEFT, 6.0), whole.max - vec2(10.0, BELOW));
        let plot = Self { field, painter: ui.painter_at(whole), response, x, y };
        for (value, step) in y.marks((field.height() / 34.0).max(2.0) as usize) {
            let at = plot.at([x.from, value]).y;
            plot.painter.hline(field.x_range(), at, Stroke::new(1.0, c.line));
            plot.painter.text(pos2(field.left() - 7.0, at), Align2::RIGHT_CENTER, (y.says)(value, step), theme::small(), c.dim);
        }
        for (value, step) in x.marks((field.width() / 90.0).max(2.0) as usize) {
            let at = plot.at([value, y.from]).x;
            plot.painter.vline(at, field.y_range(), Stroke::new(1.0, c.line.gamma_multiply(0.6)));
            let text = plot.painter.layout_no_wrap((x.says)(value, step), theme::small(), c.dim);
            let left = (at - text.size().x / 2.0).min(whole.right() - text.size().x);
            plot.painter.galley(pos2(left, field.bottom() + 4.0), text, c.dim);
        }
        plot
    }

    pub fn at(&self, [x, y]: [f64; 2]) -> Pos2 {
        pos2(
            self.field.left() + self.x.share(x) as f32 * self.field.width(),
            self.field.bottom() - self.y.share(y) as f32 * self.field.height(),
        )
    }
    pub fn line(&self, points: impl IntoIterator<Item = [f64; 2]>, stroke: Stroke) {
        let points: Vec<Pos2> = points.into_iter().map(|point| self.at(point)).collect();
        if points.len() > 1 {
            self.painter.with_clip_rect(self.field.expand(1.0)).add(Shape::line(points, stroke));
        }
    }
    /// All that lies between two lines: x, the lower and the upper one.
    pub fn band(&self, points: impl IntoIterator<Item = [f64; 3]>, colour: Color32) {
        let mut mesh = Mesh::default();
        for [x, low, high] in points {
            let next = mesh.vertices.len() as u32;
            mesh.colored_vertex(self.at([x, low]), colour);
            mesh.colored_vertex(self.at([x, high]), colour);
            if next > 0 {
                mesh.add_triangle(next - 2, next - 1, next);
                mesh.add_triangle(next - 1, next, next + 1);
            }
        }
        self.painter.with_clip_rect(self.field).add(Shape::mesh(mesh));
    }
    /// What a line is, written at a point of it on a plate of its own.
    pub fn name(&self, at: [f64; 2], align: Align2, text: &str, colour: Color32, c: &Colours) {
        let at = self.at(at);
        let text = self.painter.layout_no_wrap(text.to_owned(), theme::small(), colour);
        let mut place = align.anchor_size(at, text.size());
        place =
            place.translate(vec2((self.field.left() + 4.0 - place.left()).max(0.0), (self.field.top() - place.top()).max(0.0)));
        place = place.translate(vec2(
            (self.field.right() - 4.0 - place.right()).min(0.0),
            (self.field.bottom() - place.bottom()).min(0.0),
        ));
        self.painter.rect_filled(place.expand2(vec2(3.0, 0.0)), 2.0, c.panel.gamma_multiply(0.85));
        self.painter.galley(place.min, text, colour);
    }
    /// Where the mouse is along the drawing, with a line there.
    pub fn cursor(&self, c: &Colours) -> Option<f64> {
        let at = self.response.hover_pos().filter(|at| self.field.x_range().contains(at.x))?;
        self.painter.vline(at.x, self.field.y_range(), Stroke::new(1.0, c.dim));
        Some(self.x.at(f64::from((at.x - self.field.left()) / self.field.width())))
    }
}

/// A voltage beside an axis.
pub fn volts(value: f64, step: f64) -> String {
    let digits = usize::from(step < 0.99) + usize::from(step < 0.099);
    format!("{value:.digits$} V").replace("-0 V", "0 V")
}
pub fn nanoseconds(value: f64, step: f64) -> String {
    if value.abs() >= 1000.0 {
        return format!("{} µs", value / 1000.0);
    }
    let digits = usize::from(step < 0.99);
    format!("{value:.digits$} ns")
}

/// One course of a voltage, as it stands beside a problem.
pub fn course(ui: &mut Ui, step_ns: f64, samples: &[f32], says: &str) {
    let c = theme::of(ui);
    let (x, y) = room(step_ns * (samples.len().max(2) - 1) as f64, [samples]);
    let size = vec2(ui.available_width().min(460.0), 120.0);
    let plot = Plot::new(ui, size, x, y, says);
    let points = || samples.iter().enumerate().map(|(index, volts)| [index as f64 * step_ns, f64::from(*volts)]);
    plot.line(points(), Stroke::new(1.5, c.accent));
    if let Some(at) = plot.cursor(c)
        && let Some(volts) = samples.get((at / step_ns).round() as usize)
    {
        let text = format!("{volts:.2} V after {}", nanoseconds(at, 0.1));
        plot.name([at, f64::from(*volts)], Align2::LEFT_BOTTOM, &text, c.ink, c);
    }
}
/// Axes for courses of voltages of so many nanoseconds, with some room above and below.
pub fn room<'a>(length: f64, courses: impl IntoIterator<Item = &'a [f32]>) -> (Axis, Axis) {
    let (low, high) = courses
        .into_iter()
        .flatten()
        .fold((0.0_f64, 0.1_f64), |(low, high), volts| (low.min(f64::from(*volts)), high.max(f64::from(*volts))));
    let more = 0.06 * (high - low);
    let x = Axis { from: 0.0, to: length.max(1e-3), is_log: false, says: nanoseconds };
    (x, Axis { from: if low < 0.0 { low - more } else { low }, to: high + more, is_log: false, says: volts })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_numbers_beside_an_axis_are_round_and_few() {
        let axis = Axis { from: -0.4, to: 3.7, is_log: false, says: volts };
        let marks: Vec<String> = axis.marks(5).iter().map(|(value, step)| volts(*value, *step)).collect();
        assert_eq!(marks, ["0 V", "1 V", "2 V", "3 V"]);
        let axis = Axis { from: 30.0, to: 1000.0, is_log: true, says: volts };
        let marks: Vec<f64> = axis.marks(8).iter().map(|(value, _)| value.round()).collect();
        assert_eq!(marks, [50.0, 100.0, 200.0, 500.0, 1000.0]);
        assert!((axis.at(axis.share(173.0)) - 173.0).abs() < 1e-9);
        assert_eq!([nanoseconds(0.5, 0.5), nanoseconds(20.0, 5.0), nanoseconds(2000.0, 500.0)], ["0.5 ns", "20 ns", "2 µs"]);
    }

    #[test]
    fn a_dip_below_zero_is_in_sight() {
        let (x, y) = room(50.0, [&[0.0, 3.3, -0.8, 4.1][..]]);
        assert!(x.to == 50.0 && y.from < -0.8 && y.to > 4.1, "{} to {}", y.from, y.to);
    }
}
