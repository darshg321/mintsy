//! A supply on the bench for a board that nothing feeds: two contacts and a voltage.
use crate::app::App;
use crate::glance::plain;
use crate::live::{Board, Now, Problem, Weight};
use crate::theme;
use crate::widgets::dim;
use eframe::egui;
use egui::{Button, ComboBox, DragValue, RichText, Ui};
use serde_json::json;

/// What was chosen. Until then it is guessed.
#[derive(Debug, Default)]
pub struct Feed {
    plus: Option<String>,
    ground: Option<String>,
    volts: Option<f64>,
}
/// A pin that a wire can go to, and its net.
#[derive(Debug, Clone, PartialEq)]
struct Contact {
    pin: String,
    net: String,
}
impl Contact {
    fn says(&self) -> String {
        format!("{}  {}", self.pin, plain(&self.net))
    }
}

/// The problem that nothing feeds the board at all: it names no part and no net.
pub fn is_unfed(problem: &Problem) -> bool {
    problem.kind == "power" && problem.weight == Weight::Error && problem.parts.is_empty() && problem.nets.is_empty()
}
pub fn is_needed(now: &Now) -> bool {
    now.problems.iter().any(is_unfed)
}

fn is_ground(net: &str) -> bool {
    let name = plain(net).trim_start_matches('/').to_ascii_uppercase();
    ["GND", "VSS", "0V", "GROUND"].iter().any(|word| name.contains(word))
}
/// Volts that a name speaks of: "+12V", "3V3", "+8/12V". A battery is one lithium cell, and 5 V is what most boards take.
pub fn volts_of(net: &str) -> Option<f64> {
    let name = plain(net).to_ascii_uppercase();
    if name.contains("BAT") {
        return Some(3.7);
    }
    let at = name.char_indices().find(|(at, c)| *c == 'V' && name[..*at].ends_with(|c: char| c.is_ascii_digit()))?.0;
    let start = name[..at].trim_end_matches(|c: char| c.is_ascii_digit() || c == '.').len();
    let behind: String = name[at + 1..].chars().take_while(char::is_ascii_digit).collect();
    let whole = name[start..at].trim_matches('.');
    if behind.is_empty() { whole.parse().ok() } else { format!("{whole}.{behind}").parse().ok() }
}
/// How likely a supply goes in there: where the net is called so, or into a connector of two or three pins with a ground.
fn is_like_a_supply(board: &Board, contact: &Contact) -> u8 {
    let net = contact.net.as_str();
    let part = contact.pin.split('.').next().and_then(|part| board.part(part));
    let is_small = part.is_some_and(|part| {
        (2..=3).contains(&part.pins.len()) && part.pins.iter().filter_map(|pin| pin.net.as_ref()).any(|net| is_ground(net))
    });
    let name = plain(net).to_ascii_uppercase();
    let is_named = ["VIN", "VCC", "VDD", "VBUS", "VBAT", "VSYS", "PWR", "VOUT"].iter().any(|word| name.contains(word));
    let is_known = board.net(net).is_some_and(|net| board.supplies.contains(&net));
    let is_told = name.starts_with('+') || volts_of(net).is_some();
    5 * u8::from(is_told) + 4 * u8::from(is_small) + 2 * u8::from(is_named) + u8::from(is_known)
}

/// Pins of connectors, or of everything if the board has none.
fn contacts(board: &Board) -> Vec<Contact> {
    let pins = |is_wanted: &dyn Fn(&str) -> bool| -> Vec<Contact> {
        let parts = board.spec.parts.iter().filter(|part| !part.external && is_wanted(&part.model));
        parts
            .flat_map(|part| part.pins.iter().map(move |pin| (part, pin)))
            .filter_map(|(part, pin)| Some(Contact { pin: format!("{}.{}", part.reference, pin.number), net: pin.net.clone()? }))
            .collect()
    };
    let own = pins(&|model| ["Connector", "UsbConnector", "TestPoint"].contains(&model));
    if own.iter().any(|contact| is_ground(&contact.net)) && own.len() > 1 { own } else { pins(&|_| true) }
}
/// The two contacts and the voltage that are most likely meant. The ground is one of the same connector if it has one.
fn guess(board: &Board, contacts: &[Contact]) -> Option<(Contact, Contact)> {
    // the board makes the lower voltages from the highest one, and what is offered for a connector needs it itself
    let millivolts = |contact: &Contact| volts_of(&contact.net).map_or(0, |volts| (volts * 1000.0) as u32);
    let is_free =
        |contact: &Contact| !board.plugs.iter().any(|plug| plug.at.iter().any(|at| contact.pin.split('.').next() == Some(at)));
    let likely = |contact: &&Contact| (is_like_a_supply(board, contact), millivolts(contact), is_free(contact));
    let rest = contacts.iter().filter(|contact| !is_ground(&contact.net));
    // the first one of those that are as likely
    let plus = rest.rev().max_by_key(likely)?;
    let connector = |contact: &Contact| contact.pin.split('.').next().map(str::to_owned);
    let grounds = || contacts.iter().filter(|contact| is_ground(&contact.net));
    let ground = grounds().find(|ground| connector(ground) == connector(plus)).or_else(|| grounds().next())?;
    Some((plus.clone(), ground.clone()))
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board) {
    let contacts = contacts(board);
    let guess = guess(board, &contacts);
    let own = &mut app.feed;
    let known = |pin: &Option<String>| contacts.iter().find(|contact| Some(&contact.pin) == pin.as_ref()).cloned();
    let plus = known(&own.plus).or_else(|| guess.as_ref().map(|(plus, _)| plus.clone()));
    let ground = known(&own.ground).or_else(|| guess.map(|(_, ground)| ground));
    // the value of a connector is often what goes in there
    let value = |plus: &Contact| volts_of(&board.part(plus.pin.split('.').next()?)?.value);
    let named = plus.as_ref().and_then(|plus| volts_of(&plus.net).or_else(|| value(plus)));
    let volts = own.volts.or(named).unwrap_or(5.0);
    ui.label(RichText::new("Give it power").font(theme::strong()));
    let text = dim(ui, "Nothing feeds this board yet. Plug in one of the signs beside it, or connect a supply as on a bench:");
    ui.add(egui::Label::new(text).wrap());
    let mut goes = false;
    ui.horizontal_wrapped(|ui| {
        for (name, now, to) in [("Plus", &plus, &mut own.plus), ("Ground", &ground, &mut own.ground)] {
            let text = dim(ui, name);
            ui.label(text);
            let says = now.as_ref().map_or_else(|| "Choose a pin".into(), Contact::says);
            let list = ComboBox::from_id_salt(name).selected_text(&says).width(190.0).height(320.0).show_ui(ui, |ui| {
                for contact in &contacts {
                    if ui.selectable_label(Some(contact) == now.as_ref(), contact.says()).clicked() {
                        *to = Some(contact.pin.clone());
                    }
                }
            });
            list.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, format!("{name} {says}")));
        }
        let mut to = volts;
        if ui.add(DragValue::new(&mut to).range(0.5..=60.0).speed(0.1).max_decimals(2).suffix(" V")).changed() {
            own.volts = Some(to);
        }
        goes = ui.add_enabled(plus.is_some() && ground.is_some(), Button::new("Connect")).clicked();
    });
    ui.add_space(10.0);
    if let (true, Some(plus), Some(ground)) = (goes, plus, ground) {
        let is_free = |name: &String| board.part(name).is_none() && !board.plugs.iter().any(|plug| plug.name == *name);
        let name = (1..100).map(|number| format!("SUPPLY{number}")).find(is_free).unwrap_or_default();
        let wires = json!({ "POS": plus.pin, "NEG": ground.pin });
        app.tell(
            "plug",
            json!({ "part": name, "model": "Supply", "wires": wires, "params": { "volts": volts }, "called": "Supply" }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use board::{PartSpec, PinSpec};
    use std::sync::Arc;

    #[test]
    fn names_of_nets_say_their_voltage() {
        let volts = ["+12V", "/3V3", "+8/12V", "VBAT", "+1.8V", "VIN", "/EN"].map(volts_of);
        assert_eq!(volts, [Some(12.0), Some(3.3), Some(12.0), Some(3.7), Some(1.8), None, None]);
        assert_eq!(volts_of("/Netzgerät5V"), Some(5.0));
        assert_eq!(volts_of("/µ3V3"), Some(3.3), "a letter of two bytes right before it");
    }

    #[test]
    fn the_supply_goes_into_the_connector_with_a_supply_on_it() {
        let part = |reference: &str, model: &str, nets: &[&str]| PartSpec {
            reference: reference.into(),
            model: model.into(),
            pins: nets
                .iter()
                .enumerate()
                .map(|(i, net)| PinSpec { number: (i + 1).to_string(), net: Some((*net).into()), ..PinSpec::default() })
                .collect(),
            ..PartSpec::default()
        };
        let parts = vec![
            part("J1", "Connector", &["/TX", "GND"]),
            part("J2", "Connector", &["GND", "+12V"]),
            part("U1", "Reg", &["+12V"]),
        ];
        let board = Board { spec: Arc::new(board::BoardSpec { parts, ..board::BoardSpec::default() }), ..Board::default() };
        let contacts = contacts(&board);
        assert_eq!(contacts.len(), 4, "only what a wire can go to");
        let (plus, ground) = guess(&board, &contacts).unwrap();
        assert_eq!((plus.pin.as_str(), ground.pin.as_str()), ("J2.2", "J2.1"));

        // headers for sensors and a display: 5 V is what 3.3 V is made from, and the display keeps its own
        let header = |reference: &str, supply: &str| part(reference, "Connector", &[supply, "GND", "/SCL", "/SDA"]);
        let parts = vec![header("J1", "+3.3V"), header("J2", "+5V"), header("J3", "+5V")];
        let display = crate::live::Plug {
            name: "DISPLAY-J2".into(),
            is: "".into(),
            model: "SSD1306".into(),
            at: vec!["J2".into()],
            is_removable: false,
        };
        let spec = Arc::new(board::BoardSpec { parts, ..board::BoardSpec::default() });
        let board = Board { spec, plugs: vec![display], ..Board::default() };
        let (plus, ground) = guess(&board, &super::contacts(&board)).unwrap();
        assert_eq!((plus.pin.as_str(), ground.pin.as_str()), ("J3.1", "J3.2"));
    }
}
