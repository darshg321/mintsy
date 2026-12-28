//! What the board sends out as radio noise, against the limits for homes: over the frequency, and wire by wire.
use crate::app::App;
use crate::glance::plain;
use crate::icons::{self, Icon};
use crate::link::Asked;
use crate::live::Board;
use crate::plot::{Axis, Plot};
use crate::stage::Thing;
use crate::theme::{self, Colours};
use crate::widgets::{cut_label, dim, row};
use eframe::egui;
use egui::{Align, Align2, Button, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui, vec2};
use serde_json::{Value, json};

/// Board time in which edges are counted.
const MS: u32 = 500;
/// Width of the list of nets.
const LIST: f32 = 380.0;

#[derive(Default)]
pub struct Radiation {
    asked: Option<Asked>,
    /// With the build of the board that it was measured on.
    seen: Option<(u64, Seen)>,
    says: Option<String>,
}

/// One frequency: the field in dBµV/m as low, likely and high as it may be, and the limits there.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Line {
    mhz: f64,
    field: [f64; 3],
    limits: [Option<f64>; 2],
}
#[derive(Debug, Clone, PartialEq)]
struct Wire {
    net: String,
    does: String,
    says: String,
    /// Decibels above the lower limit, where that is worst.
    over: f64,
}
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    verdict: String,
    worst: String,
    names: Vec<String>,
    lines: Vec<Line>,
    wires: Vec<Wire>,
    about: String,
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}
fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}
impl Seen {
    fn read(value: &Value) -> Self {
        let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let line = |line: &Value| Line {
            mhz: number(&line[0]),
            field: [number(&line[1]), number(&line[2]), number(&line[3])],
            limits: [line[4].as_f64(), line[5].as_f64()],
        };
        // no minus before a zero
        let decibels = |value: &Value| number(&value["dbuv_per_m"]).round() + 0.0;
        let strongest = |value: &Value| format!("{} dBµV/m at {}", decibels(value), hertz(number(&value["mhz"]), 0.0));
        let wire = |wire: &Value| Wire {
            net: text(&wire["net"]),
            does: format!("{}, {}", text(&wire["from"]), text(&wire["does"])),
            says: strongest(wire),
            over: number(&wire["over"]),
        };
        let between = [number(&value["between"][0]), number(&value["between"][1])];
        let worst = format!(
            "Closest to the limit: {}, somewhere between {:.0} and {:.0}. The limit there is {:.0}.",
            strongest(value),
            between[0],
            between[1],
            number(&value["limit"])
        );
        Self {
            verdict: text(&value["verdict"]),
            worst,
            names: list(&value["limits"]).iter().map(text).collect(),
            lines: list(&value["spectrum"]).iter().map(line).collect(),
            wires: list(&value["wires"]).iter().filter(|wire| wire["net"].is_string()).map(wire).collect(),
            about: text(&value["about"]),
        }
    }
    const fn is_quiet(&self) -> bool {
        self.lines.is_empty() || self.wires.is_empty()
    }
}

fn hertz(mhz: f64, _step: f64) -> String {
    if mhz >= 1000.0 { format!("{} GHz", (mhz / 100.0).round() / 10.0) } else { format!("{} MHz", mhz.round()) }
}
fn level(value: f64, _step: f64) -> String {
    format!("{value:.0}")
}

impl Radiation {
    fn measure(&mut self, link: &crate::link::Link) {
        self.says = None;
        self.asked = Some(link.ask("spectrum", json!({ "ms": MS, "all": true })));
    }
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board) {
    let c = theme::of(ui);
    let own = &mut app.radiation;
    if let Some(answer) = own.asked.as_ref().and_then(Asked::take) {
        own.asked = None;
        match answer {
            Ok(value) => own.seen = Some((board.generation, Seen::read(&value))),
            Err(why) => own.says = Some(why),
        }
    }
    let seen = own.seen.clone().filter(|(generation, _)| *generation == board.generation).map(|(_, seen)| seen);
    ui.horizontal(|ui| {
        let busy = own.asked.is_some();
        let word = if busy {
            "Listening"
        } else if seen.is_some() {
            "Listen again"
        } else {
            "Listen"
        };
        if ui.add_enabled(!busy, Button::new(word).fill(c.chosen)).clicked() {
            own.measure(&app.link);
        }
        if let Some(seen) = &seen {
            if !seen.is_quiet() {
                verdict(ui, seen, c);
            }
        } else {
            let text = dim(
                ui,
                format!(
                    "To the radio noise of the board for {MS} ms, from its copper and the edges that its firmware really makes."
                ),
            );
            cut_label(ui, text);
        }
    });
    if let Some(says) = &own.says {
        let text = dim(ui, says);
        ui.add(egui::Label::new(text).wrap());
    }
    let Some(seen) = seen else { return };
    if seen.is_quiet() {
        let text = dim(ui, "No wire moved in that time, so nothing is radiated.");
        ui.label(text);
        return;
    }
    let mut to = None;
    let size = ui.available_size();
    ui.horizontal_top(|ui| {
        let list = LIST.min(size.x * 0.42);
        draw(ui, &seen, vec2(size.x - list - 16.0, size.y), c);
        ui.add_space(8.0);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let text = dim(ui, "The strongest wires");
                ui.label(text);
                for wire in &seen.wires {
                    let is_chosen = matches!(&app.chosen, Some(Thing::Net(net)) if *net == wire.net);
                    let line = row(ui, plain(&wire.net), is_chosen, |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let ink = if wire.over > 0.0 { c.warning } else { c.dim };
                            ui.label(RichText::new(&wire.says).font(theme::mono()).color(ink));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                cut_label(ui, RichText::new(plain(&wire.net)))
                            });
                        });
                    });
                    if line.on_hover_text(&wire.does).clicked() {
                        to = Some(Thing::Net(wire.net.clone()));
                    }
                }
                ui.add_space(8.0);
                let text = RichText::new(&seen.about).font(theme::small()).color(c.dim);
                ui.add(egui::Label::new(text).wrap());
            })
        });
    });
    if to.is_some() {
        app.choose(to);
    }
}

fn verdict(ui: &mut Ui, seen: &Seen, c: &Colours) {
    let (icon, colour) = match &seen.verdict {
        verdict if verdict.starts_with("fails") => (Icon::Error, c.error),
        verdict if verdict.starts_with("may") => (Icon::Warning, c.warning),
        _ => (Icon::Good, c.dim),
    };
    if seen.verdict.is_empty() {
        return;
    }
    let (field, _) = ui.allocate_exact_size(vec2(18.0, 21.0), Sense::hover());
    icons::draw(ui.painter(), Rect::from_center_size(field.center(), vec2(17.0, 17.0)), icon, colour);
    let mut capital = seen.verdict.chars();
    let says: String = capital.next().map_or_default(|first| first.to_uppercase().chain(capital).collect());
    ui.label(format!("{says}.")).on_hover_text(&seen.worst);
    let text = dim(ui, "Field in dBµV/m, 3 m away.");
    cut_label(ui, text);
}

fn draw(ui: &mut Ui, seen: &Seen, size: egui::Vec2, c: &Colours) {
    let (Some(first), Some(last)) = (seen.lines.first(), seen.lines.last()) else { return };
    let x = Axis { from: first.mhz.max(1.0), to: last.mhz.max(first.mhz + 1.0), is_log: true, says: hertz };
    let values = || seen.lines.iter().flat_map(|line| line.field.into_iter().skip(1).chain(line.limits.into_iter().flatten()));
    let top = values().fold(f64::NEG_INFINITY, f64::max) + 6.0;
    // far below the limits it does not matter how little it is
    let least = seen.lines.iter().map(|line| line.field[1]).fold(f64::INFINITY, f64::min);
    let y = Axis { from: least.max(top - 70.0).min(top - 40.0), to: top, is_log: false, says: level };
    let plot = Plot::new(ui, size, x, y, "Field over frequency, with the limits");
    plot.band(seen.lines.iter().map(|line| [line.mhz, line.field[0], line.field[2]]), c.accent.gamma_multiply(0.22));
    plot.line(seen.lines.iter().map(|line| [line.mhz, line.field[1]]), Stroke::new(1.5, c.accent));
    for (index, name) in seen.names.iter().enumerate().take(2) {
        let points: Vec<[f64; 2]> = seen.lines.iter().filter_map(|line| Some([line.mhz, line.limits[index]?])).collect();
        let ink = c.ink.gamma_multiply(if index == 0 { 0.85 } else { 0.5 });
        plot.line(points.iter().copied(), Stroke::new(1.2, ink));
        // far from each other, so that they never cover each other
        if let Some(at) = points.get(index * points.len() * 3 / 4) {
            plot.name(*at, if index == 0 { Align2::LEFT_TOP } else { Align2::CENTER_TOP }, name, ink, c);
        }
    }
    if let Some(at) = plot.cursor(c)
        && let Some(line) = seen.lines.iter().min_by(|a, b| (a.mhz - at).abs().total_cmp(&(b.mhz - at).abs()))
    {
        let [low, middle, high] = line.field;
        let text = format!("{}  {middle:.0}, between {low:.0} and {high:.0}", hertz(line.mhz, 0.0));
        plot.name([line.mhz, middle], Align2::LEFT_BOTTOM, &text, c.ink, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_becomes_lines_and_sentences() {
        let seen = Seen::read(&json!({
            "mhz": 143.9, "dbuv_per_m": 38.0, "between": [28.0, 48.0], "limit": 30.0, "over": 8.0,
            "verdict": "may fail: the limit lies within the range of the estimate", "limits": ["CISPR 32 class B", "FCC part 15 class B"],
            "wires": [{ "mhz": 1440.0, "dbuv_per_m": 38.0, "over": 8.0, "net": "/CLK", "from": "U1.12", "does": "clock of 48.000 MHz, 3.0 % of the time" }, {}],
            "spectrum": [[30, 1, 11, 21, 30, 40], [1500, 5, 15, 25, null, 54]], "about": "An estimate.",
        }));
        assert_eq!(seen.worst, "Closest to the limit: 38 dBµV/m at 144 MHz, somewhere between 28 and 48. The limit there is 30.");
        assert_eq!(seen.wires.len(), 1);
        assert_eq!((seen.wires[0].says.as_str(), seen.wires[0].over), ("38 dBµV/m at 1.4 GHz", 8.0));
        assert_eq!(seen.lines[1], Line { mhz: 1500.0, field: [5.0, 15.0, 25.0], limits: [None, Some(54.0)] });
        assert!(!seen.is_quiet());
        assert!(Seen::read(&json!({})).is_quiet(), "nothing moved");
    }
}
