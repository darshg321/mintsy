//! The real shape of an edge: what every pin on a net sees when one of them moves it, and what the wires beside it get.
use crate::app::App;
use crate::glance::plain;
use crate::link::{Asked, Link};
use crate::live::Board;
use crate::plot::{self, Plot};
use crate::stage::Thing;
use crate::theme::{self, Colours};
use crate::widgets::{cut_label, dim, link, row};
use eframe::egui;
use egui::{Align2, RichText, ScrollArea, Stroke, Ui, vec2};
use serde_json::{Value, json};

/// Width of the list of pins.
const LIST: f32 = 300.0;

#[derive(Default)]
pub struct Edge {
    /// The net, which way, and for which build of the board: another question needs another answer.
    asks: Option<(String, bool, u64)>,
    pub falls: bool,
    asked: Option<Asked>,
    answer: Option<Result<Shown, String>>,
}

/// One end of a wire with the voltage there.
#[derive(Debug, Clone, PartialEq)]
struct End {
    pin: String,
    net: String,
    /// How often an input there changes its mind. One is right for the net itself, none for its neighbours.
    changes: usize,
    lowest: f64,
    highest: f64,
    step_ns: f64,
    volts: Vec<f32>,
}
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    about: String,
    pins: Vec<End>,
    neighbours: Vec<End>,
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}
fn end(value: &Value) -> End {
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
    End {
        pin: text("pin"),
        net: text("net"),
        changes: value["sees"].as_array().map_or(0, Vec::len),
        lowest: number(&value["lowest"]),
        highest: number(&value["highest"]),
        step_ns: number(&value["step_ns"]),
        volts: value["volts"].as_array().into_iter().flatten().map(|volts| number(volts) as f32).collect(),
    }
}
impl Shown {
    fn read(value: &Value) -> Self {
        let ends = |key: &str| value[key].as_array().into_iter().flatten().map(end).collect();
        let from = value["from"].as_str().unwrap_or_default();
        let (ohms, rise, volts) = (number(&value["ohms"]), number(&value["rise_ns"]), number(&value["volts"]));
        Self {
            about: format!("{from} moves it with {ohms:.0} Ω in {rise:.1} ns, to {volts:.1} V"),
            pins: ends("arrives"),
            neighbours: ends("neighbours"),
        }
    }
}
/// What is wrong with it there, if anything.
fn trouble(end: &End, is_neighbour: bool) -> Option<String> {
    match (end.changes, is_neighbour) {
        (0, true) | (1, false) => None,
        (0, false) => Some("no edge".into()),
        (changes, _) => Some(crate::glance::count(changes, "edge")),
    }
}

impl Edge {
    fn follow(&mut self, link: &Link, board: &Board, net: &str) {
        let asks = (net.to_owned(), self.falls, board.generation);
        if self.asks.as_ref() != Some(&asks) {
            self.answer = None;
            self.asked =
                Some(link.ask("edge", json!({ "net": net, "way": if self.falls { "down" } else { "up" }, "volts": true })));
            self.asks = Some(asks);
        }
        if let Some(answer) = self.asked.as_ref().and_then(Asked::take) {
            self.asked = None;
            self.answer = Some(answer.map(|value| Shown::read(&value)));
        }
    }
    /// A pin may have moved the net since then.
    pub fn ask_again(&mut self) {
        self.asks = None;
    }
}

/// The net of the last choice, or the first of the recorder.
pub fn show(app: &mut App, ui: &mut Ui, board: &Board) {
    let c = theme::of(ui);
    let chosen = if let Some(Thing::Net(net)) = &app.chosen { Some(net.clone()) } else { None };
    let last = app.signals.edge.asks.as_ref().map(|(net, ..)| net.clone()).filter(|net| board.net(net).is_some());
    let Some(net) = chosen.or(last).or_else(|| app.signals.nets.first().cloned()) else {
        let text = dim(ui, "Click a trace on the board: here stands what every pin on it sees when it moves.");
        ui.label(text);
        return;
    };
    let edge = &mut app.signals.edge;
    edge.follow(&app.link, board, &net);
    let shown = match &edge.answer {
        None => {
            let text = dim(ui, "Working it out");
            ui.label(text);
            return;
        }
        Some(Err(why)) => {
            let why = why.clone();
            ui.label(RichText::new(plain(&net)).font(theme::strong()));
            let text = dim(ui, crate::glance::sentence(&why));
            ui.add(egui::Label::new(text).wrap());
            if link(ui, "Look again").clicked() {
                edge.ask_again();
            }
            return;
        }
        Some(Ok(shown)) => shown.clone(),
    };
    let mut to = None;
    let mut pointed = None;
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.allocate_ui(vec2(LIST.min(ui.available_width() * 0.4), height), |ui| {
            ui.set_width(LIST.min(ui.available_width()));
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(RichText::new(plain(&net)).font(theme::strong()));
                    let text = dim(ui, &shown.about);
                    ui.add(egui::Label::new(text).wrap());
                    ui.add_space(4.0);
                    for (index, end) in shown.pins.iter().enumerate() {
                        if line(ui, end, false, c).hovered() {
                            pointed = Some(index);
                        }
                    }
                    if !shown.neighbours.is_empty() {
                        ui.add_space(6.0);
                        let text = dim(ui, "Beside it, while they rest low");
                        ui.label(text);
                    }
                    for (index, end) in shown.neighbours.iter().enumerate() {
                        let response = line(ui, end, true, c);
                        if response.hovered() {
                            pointed = Some(shown.pins.len() + index);
                        }
                        if response.clicked() {
                            to = Some(Thing::Net(end.net.clone()));
                        }
                    }
                })
            });
        });
        draw(ui, &shown, pointed, c);
    });
    if to.is_some() {
        app.choose(to);
    }
}

fn line(ui: &mut Ui, end: &End, is_neighbour: bool, c: &Colours) -> egui::Response {
    let trouble = trouble(end, is_neighbour);
    let name = if is_neighbour { format!("{} at {}", plain(&end.net), end.pin) } else { end.pin.clone() };
    let response = row(ui, &name, false, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let range = format!("{:.1} to {:.1} V", end.lowest, end.highest);
            ui.label(RichText::new(range).font(theme::mono()).color(c.dim));
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                cut_label(ui, RichText::new(&name));
                if let Some(trouble) = &trouble {
                    cut_label(ui, RichText::new(trouble).color(c.warning));
                }
            });
        });
    });
    match trouble {
        Some(trouble) => response
            .on_hover_text(format!("An input there sees {trouble} instead of {}", if is_neighbour { "none" } else { "one" })),
        None => response,
    }
}

fn draw(ui: &mut Ui, shown: &Shown, pointed: Option<usize>, c: &Colours) {
    let ends = || shown.pins.iter().chain(&shown.neighbours);
    let length = ends().map(|end| end.step_ns * (end.volts.len().max(2) - 1) as f64).fold(0.0, f64::max);
    if length <= 0.0 {
        return;
    }
    let (x, y) = plot::room(length, ends().map(|end| &end.volts[..]));
    let plot = Plot::new(ui, ui.available_size(), x, y, "The voltage at every pin after the edge");
    // the worst pin stands out until the mouse asks for another one
    let swing = |end: &End| end.highest - end.lowest;
    let worst = (0..shown.pins.len()).max_by(|a, b| {
        let key = |index: usize| (shown.pins[index].changes, swing(&shown.pins[index]));
        key(*a).0.cmp(&key(*b).0).then(key(*a).1.total_cmp(&key(*b).1))
    });
    let bright = pointed.or(worst);
    let points =
        |end: &End| end.volts.iter().enumerate().map(|(i, v)| [i as f64 * end.step_ns, f64::from(*v)]).collect::<Vec<_>>();
    for (index, end) in ends().enumerate().filter(|(index, _)| Some(*index) != bright) {
        let ink = c.ink.gamma_multiply(if index < shown.pins.len() { 0.45 } else { 0.25 });
        plot.line(points(end), Stroke::new(1.0, ink));
    }
    let Some(end) = bright.and_then(|index| ends().nth(index)) else { return };
    plot.line(points(end), Stroke::new(1.8, c.accent));
    let is_neighbour = bright.is_some_and(|index| index >= shown.pins.len());
    let name = if is_neighbour { plain(&end.net).to_owned() } else { end.pin.clone() };
    match plot.cursor(c) {
        Some(at) => {
            if let Some(volts) = end.volts.get((at / end.step_ns).round() as usize) {
                let text = format!("{name}  {volts:.2} V after {}", plot::nanoseconds(at, 0.1));
                plot.name([at, f64::from(*volts)], Align2::LEFT_BOTTOM, &text, c.ink, c);
            }
        }
        // in the corner that edges leave free: they have settled by then
        None => plot.name([x.to, y.to], Align2::RIGHT_TOP, &name, c.accent, c),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edge_says_where_it_goes_wrong() {
        let shown = Shown::read(&json!({
            "from": "U1.12 GPIO12", "ohms": 28.4, "rise_ns": 1.24, "volts": 3.3,
            "arrives": [
                { "pin": "U1.12", "net": "/CLK", "sees": [[0.6, "high"]], "lowest": 0.0, "highest": 3.4, "step_ns": 0.5, "volts": [0.0, 3.4] },
                { "pin": "U2.6", "net": "/CLK", "sees": [[2.0, "high"], [4.0, "low"], [6.0, "high"]], "lowest": -0.4, "highest": 5.1, "step_ns": 0.5, "volts": [0.0, 5.1] },
            ],
            "neighbours": [{ "pin": "U2.5", "net": "/MOSI", "sees": [], "lowest": -0.2, "highest": 0.3, "step_ns": 0.5, "volts": [0.0, 0.3] }],
        }));
        assert_eq!(shown.about, "U1.12 GPIO12 moves it with 28 Ω in 1.2 ns, to 3.3 V");
        assert_eq!(shown.pins.iter().map(|end| trouble(end, false)).collect::<Vec<_>>(), [None, Some("3 edges".into())]);
        assert_eq!(trouble(&shown.neighbours[0], true), None);
        assert_eq!(shown.neighbours[0].volts, [0.0, 0.3]);
    }
}
