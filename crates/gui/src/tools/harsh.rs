//! What a board has to stand outside of the laboratory: static electricity at its contacts, and a transmitter beside it.
use crate::app::App;
use crate::controls::number;
use crate::glance::{plain, volts};
use crate::link::Asked;
use crate::live::Board;
use crate::theme;
use crate::widgets::{dim, net_link};
use eframe::egui;
use egui::{Button, ComboBox, RichText, Ui};
use serde_json::{Value, json};

/// Pins or nets that are named of all that were reached.
const SHOWN: usize = 6;

pub struct Harsh {
    net: Option<String>,
    kilovolts: f64,
    struck: Option<Asked>,
    /// What the last discharge reached, or why there was none.
    reached: Option<Result<Vec<Reached>, String>>,
    volts_per_metre: f64,
    mhz: f64,
    around: Option<Asked>,
    /// The slider has gone on since the last answer.
    waits: bool,
    picked_up: Vec<(String, f64)>,
}
impl Default for Harsh {
    fn default() -> Self {
        Self {
            net: None,
            kilovolts: 4.0,
            struck: None,
            reached: None,
            volts_per_metre: 0.0,
            mhz: 900.0,
            around: None,
            waits: false,
            picked_up: Vec::new(),
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
struct Reached {
    pin: String,
    volts: f64,
    breaks: bool,
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}
fn reached(answer: &Value) -> Vec<Reached> {
    let one = |at: &Value| Reached {
        pin: at["pin"].as_str().unwrap_or_default().to_owned(),
        volts: at["volts"].as_f64().unwrap_or(0.0),
        breaks: at["breaks"] == true,
    };
    let mut all: Vec<Reached> = list(&answer["reaches"]).map(one).collect();
    all.sort_by(|a, b| b.breaks.cmp(&a.breaks).then(b.volts.abs().total_cmp(&a.volts.abs())));
    all
}

/// Volts of a discharge: thousands of them where it goes in.
fn high(volts: f64) -> String {
    match volts.abs() {
        v if v >= 1000.0 => format!("{:.1} kV", volts / 1000.0),
        v if v >= 10.0 => format!("{volts:.0} V"),
        _ => format!("{volts:.1} V"),
    }
}

/// Nets that a finger or a cable can touch, with where: those of connectors and test points.
fn contacts(board: &Board) -> Vec<(String, String)> {
    const TOUCHED: [&str; 3] = ["Connector", "UsbConnector", "TestPoint"];
    let mut found: Vec<(String, String)> = Vec::new();
    for part in board.spec.parts.iter().filter(|part| TOUCHED.contains(&part.model.as_str())) {
        for net in part.pins.iter().filter_map(|pin| pin.net.as_ref()) {
            let is_signal = board.net(net).is_some_and(|index| !crate::glance::is_supply(board, index));
            if is_signal && !found.iter().any(|(known, _)| known == net) {
                found.push((net.clone(), part.reference.clone()));
            }
        }
    }
    found
}
pub fn is_offered(board: &Board) -> bool {
    board.laid
}

pub fn discharge(app: &mut App, ui: &mut Ui, board: &Board) {
    let c = theme::of(ui);
    let own = &mut app.harsh;
    if let Some(answer) = own.struck.as_ref().and_then(Asked::take) {
        own.struck = None;
        own.reached = Some(answer.map(|answer| reached(&answer)));
    }
    ui.label(RichText::new("Static electricity").font(theme::strong()));
    let contacts = contacts(board);
    if own.net.as_ref().is_none_or(|net| board.net(net).is_none()) {
        own.net = contacts.first().map(|(net, _)| net.clone());
    }
    let Some(net) = own.net.clone() else {
        let text = dim(ui, "This board has no contacts with signals.");
        ui.label(text);
        return;
    };
    ui.horizontal(|ui| {
        let text = dim(ui, "Into");
        ui.label(text);
        ComboBox::from_id_salt("contact").selected_text(plain(&net)).width(ui.available_width() - 74.0).show_ui(ui, |ui| {
            for (other, part) in &contacts {
                if ui.selectable_label(*other == net, format!("{} at {part}", plain(other))).clicked() {
                    own.net = Some(other.clone());
                    own.reached = None;
                }
            }
        });
        if ui.add_enabled(own.struck.is_none(), Button::new("Strike")).clicked() {
            own.struck = Some(app.link.ask("strike", json!({ "net": net, "kv": own.kilovolts })));
        }
    });
    if let Some(to) = number(ui, "Voltage", "kV", (1.0, 15.0, 1.0), own.kilovolts) {
        own.kilovolts = to;
    }
    match &own.reached {
        None => {
            let text =
                dim(ui, "A person who touches it on a dry day: 2 to 8 kV. A chip that breaks goes on here, with a problem.");
            ui.add(egui::Label::new(text).wrap());
        }
        Some(Err(why)) => _ = ui.add(egui::Label::new(dim(ui, why)).wrap()),
        Some(Ok(all)) => {
            let broken = all.iter().filter(|at| at.breaks).count();
            let says = match broken {
                0 => "Every chip stands it.".to_owned(),
                _ => format!("{} would break.", crate::glance::count(broken, "pin")),
            };
            ui.label(RichText::new(says).color(if broken > 0 { c.warning } else { c.ink }));
            for at in all.iter().take(SHOWN) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&at.pin).color(if at.breaks { c.warning } else { c.dim }));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(high(at.volts)).font(theme::mono()));
                    });
                });
            }
        }
    }
}

pub fn transmitter(app: &mut App, ui: &mut Ui, board: &Board) {
    let mut to = None;
    let own = &mut app.harsh;
    if let Some(answer) = own.around.as_ref().and_then(Asked::take) {
        own.around = None;
        if let Ok(answer) = answer {
            let one = |at: &Value| Some((at["net"].as_str()?.to_owned(), at["millivolts"].as_f64()?));
            own.picked_up = list(&answer["picked_up"]).filter_map(one).collect();
        }
    }
    ui.label(RichText::new("A transmitter beside it").font(theme::strong()));
    if let Some(to) = number(ui, "Field", "V/m", (0.0, 30.0, 0.5), own.volts_per_metre) {
        (own.volts_per_metre, own.waits) = (to, true);
    }
    if let Some(to) = number(ui, "Frequency", "MHz", (1.0, 6000.0, 1.0), own.mhz) {
        (own.mhz, own.waits) = (to, true);
    }
    if own.waits && own.around.is_none() {
        own.waits = false;
        own.around = Some(app.link.ask("field", json!({ "volts_per_metre": own.volts_per_metre, "mhz": own.mhz })));
    }
    if own.volts_per_metre <= 0.0 || own.picked_up.is_empty() {
        let text = dim(
            ui,
            "Homes have 3 V/m to stand, a phone at arm's length makes about 10. Wires pick it up, and converters measure it.",
        );
        ui.add(egui::Label::new(text).wrap());
        return;
    }
    for (net, millivolts) in own.picked_up.iter().take(SHOWN) {
        ui.horizontal(|ui| {
            to = net_link(ui, board, Some(net)).or(to.take());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(volts(Some((millivolts / 1000.0) as f32))).font(theme::mono()));
            });
        });
    }
    if to.is_some() {
        app.choose(to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_breaks_comes_first() {
        let all = reached(&json!({ "reaches": [
            { "pin": "U1.14", "volts": 30.0, "changes_seen": 1, "breaks": false },
            { "pin": "U3.2", "volts": -12.5, "changes_seen": 1, "breaks": true },
        ] }));
        assert_eq!(all[0], Reached { pin: "U3.2".into(), volts: -12.5, breaks: true });
        assert_eq!(all.len(), 2);
        assert_eq!([4000.0, -38.4, 1.25].map(high), ["4.0 kV", "-38 V", "1.2 V"]);
    }
}
