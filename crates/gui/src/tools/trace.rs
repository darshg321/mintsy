//! A recording as lines on the screen. Several edges on one pixel become one bar, so that long ones are drawn as fast as short ones.
use super::signals::{AXIS, ROW};
use crate::glance::volts;
use crate::theme::{self, Colours};
use eframe::egui;
use egui::{Align2, Color32, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Low,
    High,
    /// Nothing drives it.
    Between,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub net: String,
    what: What,
}
#[derive(Debug, Clone)]
enum What {
    Levels { first: Level, edges: Vec<(f64, Level)>, bytes: Vec<(f64, f64, String)> },
    Volts { step: f64, low: f32, high: f32, samples: Vec<Option<f32>> },
}
impl Row {
    pub fn moves(&self) -> bool {
        match &self.what {
            What::Levels { edges, bytes, .. } => !edges.is_empty() || !bytes.is_empty(),
            What::Volts { low, high, .. } => high - low > 0.01,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Trace {
    /// Nanoseconds.
    pub length: f64,
    pub rows: Vec<Row>,
}

impl Trace {
    /// From the full result of `capture` or `scope`.
    pub fn read(result: &Value, is_volts: bool) -> Self {
        let number = |value: &Value| value.as_f64().unwrap_or(0.0);
        let level = |value: &Value| match (value.as_u64(), value.as_str()) {
            (Some(1), _) | (_, Some("high")) => Level::High,
            (Some(0), _) | (_, Some("low")) => Level::Low,
            _ => Level::Between,
        };
        let step = number(&result["step_nanoseconds"]);
        let rows = result["nets"].as_array().into_iter().flatten().map(|row| {
            let list = |key: &str| row[key].as_array().into_iter().flatten();
            let what = if is_volts {
                let volts = |key: &str| number(&row[key]) as f32;
                What::Volts {
                    step,
                    low: volts("lowest"),
                    high: volts("highest"),
                    samples: list("volts").map(|v| v.as_f64().map(|v| v as f32)).collect(),
                }
            } else {
                What::Levels {
                    first: level(&row["starts"]),
                    edges: list("edge_list").map(|edge| (number(&edge[0]), level(&edge[1]))).collect(),
                    bytes: list("byte_list")
                        .map(|byte| (number(&byte[0]), number(&byte[1]), byte[2].as_str().unwrap_or_default().to_owned()))
                        .collect(),
                }
            };
            Row { net: row["net"].as_str().unwrap_or_default().to_owned(), what }
        });
        let length = if is_volts { step * number(&result["samples"]) } else { number(&result["nanoseconds"]) };
        Self { rows: rows.collect(), length: length.max(1.0) }
    }

    pub fn paint(&self, painter: &Painter, field: Rect, nets: &[String], view: (f64, f64), cursor: Option<f32>, c: &Colours) {
        let scale = Scale { from: view.0, span: view.1 - view.0, left: field.left(), wide: field.width() };
        scale.axis(painter, field, c);
        for (index, net) in nets.iter().enumerate() {
            let Some(row) = self.rows.iter().find(|row| row.net == *net) else { continue };
            let top = field.top() + AXIS + ROW * index as f32;
            match &row.what {
                What::Levels { first, edges, bytes } => levels(painter, &scale, top, *first, edges, bytes, c),
                What::Volts { step, low, high, samples } => {
                    let place = Rect::from_min_size(pos2(field.left(), top), vec2(field.width(), ROW));
                    curve(painter, &scale, place, *step, (*low, *high), samples, cursor, c);
                }
            }
        }
        let Some(x) = cursor else { return };
        painter.vline(x, field.y_range(), Stroke::new(1.0, c.dim));
        let text = painter.layout_no_wrap(time(scale.at(x), scale.span / 200.0), theme::mono(), c.ink);
        let at = pos2((x + 6.0).min(field.right() - text.size().x - 4.0), field.top() + (AXIS - text.size().y) / 2.0);
        painter.rect_filled(Rect::from_min_size(at, text.size()).expand2(vec2(4.0, 1.0)), 3.0, c.panel);
        painter.galley(at, text, c.ink);
    }
}

struct Scale {
    from: f64,
    span: f64,
    left: f32,
    wide: f32,
}
impl Scale {
    fn x(&self, ns: f64) -> f32 {
        self.left + ((ns - self.from) / self.span * f64::from(self.wide)) as f32
    }
    fn at(&self, x: f32) -> f64 {
        self.from + f64::from((x - self.left) / self.wide) * self.span
    }
    fn axis(&self, painter: &Painter, field: Rect, c: &Colours) {
        let step = nice(self.span / f64::from(self.wide) * 120.0);
        let mut at = (self.from / step).ceil() * step;
        while at <= self.from + self.span {
            let x = self.x(at);
            painter.vline(x, field.top() + AXIS - 6.0..=field.bottom(), Stroke::new(1.0, c.line));
            if x < field.right() - 60.0 {
                painter.text(pos2(x + 5.0, field.top() + AXIS / 2.0), Align2::LEFT_CENTER, time(at, step), theme::small(), c.dim);
            }
            at += step;
        }
    }
}
fn nice(rough: f64) -> f64 {
    let power = 10_f64.powf(rough.max(1.0).log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * power).find(|step| *step >= rough).unwrap_or(power * 10.0)
}
/// A time with as many digits as the step between two of them needs.
fn time(ns: f64, step: f64) -> String {
    let (unit, name) = if step >= 1e5 {
        (1e6, "ms")
    } else if step >= 100.0 {
        (1e3, "µs")
    } else {
        (1.0, "ns")
    };
    let digits = (-(step / unit).log10() - 1e-9).ceil().clamp(0.0, 3.0) as usize;
    format!("{:.digits$} {name}", ns / unit)
}

fn levels(
    painter: &Painter,
    scale: &Scale,
    top: f32,
    first: Level,
    edges: &[(f64, Level)],
    bytes: &[(f64, f64, String)],
    c: &Colours,
) {
    let (from, to) = (scale.from, scale.from + scale.span);
    let height = |level: Level| match level {
        Level::High => top + 8.0,
        Level::Low => top + ROW - 8.0,
        Level::Between => top + ROW / 2.0,
    };
    let width = |(a, b, _): &(f64, f64, String)| ((b - a) / scale.span * f64::from(scale.wide)) as f32;
    let can_be_read = bytes.iter().any(|byte| width(byte) > 22.0);
    let mut last = f32::MIN;
    for byte in bytes.iter().filter(|(a, b, _)| *b >= from && *a <= to) {
        let (left, right) = (scale.x(byte.0), scale.x(byte.1));
        if left - last < 1.0 && !can_be_read {
            continue;
        }
        last = left;
        let bar = Rect::from_min_max(pos2(left, top + 5.0), pos2((right - 1.0).max(left + 1.0), top + ROW - 5.0));
        painter.rect_filled(bar, 2.0, c.accent.gamma_multiply(0.18));
    }
    let after = |at: f64, from: usize| from + edges[from..].partition_point(|(time, _)| *time <= at);
    let mut index = after(from, 0);
    let mut level = if index > 0 { edges[index - 1].1 } else { first };
    let mut line: Vec<Pos2> = vec![pos2(scale.left, height(level))];
    while let Some((at, next)) = edges.get(index).filter(|(at, _)| *at <= to) {
        let x = scale.x(*at);
        line.push(pos2(x, height(level)));
        level = *next;
        line.push(pos2(x, height(level)));
        // all that happens on this pixel
        let end = after(scale.at(x + 1.0), index);
        if end > index + 1 {
            level = edges[end - 1].1;
            line.extend([pos2(x, height(Level::Low)), pos2(x, height(Level::High)), pos2(x, height(level))]);
            index = end;
        } else {
            index += 1;
        }
    }
    line.push(pos2(scale.left + scale.wide, height(level)));
    let ink = if can_be_read { c.ink.gamma_multiply(0.45) } else { c.ink };
    painter.add(Shape::line(line, Stroke::new(1.2, ink)));
    for byte in bytes.iter().filter(|byte| can_be_read && byte.1 >= from && byte.0 <= to && width(byte) > 14.0) {
        let (left, right) = (scale.x(byte.0).max(scale.left), scale.x(byte.1).min(scale.left + scale.wide));
        let text = painter.layout_no_wrap(byte.2.clone(), theme::mono(), c.ink);
        if right - left < text.size().x + 4.0 {
            continue;
        }
        let at = pos2(f32::midpoint(left, right), top + ROW / 2.0) - text.size() / 2.0;
        // keeps the line off the digits
        painter.rect_filled(
            Rect::from_min_size(at, text.size()).expand2(vec2(2.0, -2.0)),
            2.0,
            theme::mix(c.panel, c.accent, 0.16),
        );
        painter.galley(at, text, Color32::WHITE);
    }
}

/// Between the lowest and the highest voltage, which are written at the end.
#[expect(clippy::too_many_arguments)]
fn curve(
    painter: &Painter,
    scale: &Scale,
    place: Rect,
    step: f64,
    (low, high): (f32, f32),
    samples: &[Option<f32>],
    cursor: Option<f32>,
    c: &Colours,
) {
    let (bottom, top) = if high - low > 0.05 { (low, high) } else { (low - 0.05, high + 0.05) };
    let y = |value: f32| place.bottom() - 7.0 - (value - bottom) / (top - bottom) * (place.height() - 14.0);
    let first = ((scale.from / step).floor().max(0.0) as usize).min(samples.len());
    let last = (((scale.from + scale.span) / step).ceil() as usize + 1).min(samples.len());
    // a net that floats has no voltage: a gap
    let points = samples[first..last.max(first)]
        .iter()
        .enumerate()
        .map(|(i, value)| value.map(|value| pos2(scale.x((first + i) as f64 * step), y(value))));
    let mut line: Vec<Pos2> = Vec::new();
    for point in points.chain([None]) {
        match point {
            Some(point) => line.push(point),
            None if !line.is_empty() => _ = painter.add(Shape::line(std::mem::take(&mut line), Stroke::new(1.5, c.accent))),
            None => {}
        }
    }
    let pointed = cursor.and_then(|x| samples.get((scale.at(x) / step).round() as usize).copied().flatten());
    let says = match pointed {
        Some(value) => volts(Some(value)),
        None if high - low > 0.05 => format!("{} to {}", volts(Some(low)), volts(Some(high))),
        None => volts(Some(high)),
    };
    let text = painter.layout_no_wrap(says, theme::mono(), c.ink);
    let at = pos2(place.right() - text.size().x - 8.0, place.center().y - text.size().y / 2.0);
    painter.rect_filled(Rect::from_min_size(at, text.size()).expand2(vec2(4.0, 0.0)), 3.0, c.panel.gamma_multiply(0.85));
    painter.galley(at, text, c.ink);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn times_have_the_digits_they_need() {
        assert_eq!(
            [time(1_500_000.0, 5e5), time(12_345.0, 100.0), time(7.0, 1.0), time(2_000_000.0, 1e6)],
            ["1.5 ms", "12.3 µs", "7 ns", "2 ms"]
        );
        assert_eq!([nice(3.0), nice(70.0), nice(120.0), nice(0.1)], [5.0, 100.0, 200.0, 1.0]);
    }

    #[test]
    fn both_kinds_of_recording_are_read() {
        let levels = Trace::read(
            &json!({ "nanoseconds": 1000, "nets": [
            { "net": "/SCL", "starts": "high", "edge_list": [[100, 0], [200, 1], [300, 2]], "byte_list": [[100, 900, "3C"]] },
            { "net": "/X", "starts": "floating", "edge_list": [], "byte_list": [] },
        ] }),
            false,
        );
        assert_eq!((levels.length, levels.rows[0].moves(), levels.rows[1].moves()), (1000.0, true, false));
        let What::Levels { first, edges, bytes } = &levels.rows[0].what else { panic!("levels") };
        assert_eq!((*first, edges[0], edges[2].1, bytes[0].2.as_str()), (Level::High, (100.0, Level::Low), Level::Between, "3C"));
        let volts = Trace::read(
            &json!({ "step_nanoseconds": 50, "samples": 4, "nets": [{ "net": "A", "lowest": 0.0, "highest": 3.3, "volts": [0.0, null, 3.3, 3.3] }] }),
            true,
        );
        assert_eq!((volts.length, volts.rows[0].moves()), (200.0, true));
    }
}
