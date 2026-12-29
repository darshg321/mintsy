//! Plugging something new into a connector that has nothing: a supply, or a module, with a wire from each of its contacts to a pin.
use crate::app::App;
use crate::glance::plain;
use crate::link::{Asked, Link};
use crate::live::{Board, Now, Plug};
use crate::theme;
use crate::tools::feed;
use crate::widgets::{caption, dim};
use eframe::egui;
use egui::{Button, ComboBox, DragValue, Label, PopupCloseBehavior, RichText, TextEdit, Ui};
use serde_json::{Map, Value, json};

const NAMES: f32 = 84.0;

#[derive(Debug)]
pub struct Connect {
    at: String,
    asked: Option<Asked>,
    /// As `plugs` says it.
    reads: Value,
    /// Contact and pin.
    wires: Vec<(String, Option<String>)>,
    volts: f64,
    amps: Option<f64>,
    failed: Option<String>,
    /// What is looked for in the list of things.
    search: String,
}

/// Whether something can be plugged in there by hand.
pub fn fits(board: &Board, now: &Now, part: &str) -> bool {
    let is_connector =
        board.part(part).is_some_and(|part| !part.external && ["Connector", "UsbConnector"].contains(&part.model.as_str()));
    // what is only offered for it leaves room for something else
    let is_taken = |plug: &Plug| now.is_in(&plug.name) && plug.at.first().is_some_and(|at| at == part);
    is_connector && !board.plugs.iter().any(is_taken)
}

/// What its button is called: where something definite is offered already, it is the second choice.
pub fn words(board: &Board, part: &str) -> &'static str {
    let is_offered = board.plugs.iter().any(|plug| plug.at.first().is_some_and(|at| at == part));
    if is_offered { ELSE } else { "Plug something in" }
}
pub const ELSE: &str = "Plug something else in";

impl Connect {
    pub fn new(link: &Link, at: &str) -> Self {
        // what most connectors without a plug of their own are for
        let asked = Some(link.ask("plugs", json!({ "at": at, "model": "Supply" })));
        Self {
            at: at.to_owned(),
            asked,
            reads: Value::Null,
            wires: Vec::new(),
            volts: 5.0,
            amps: None,
            failed: None,
            search: String::new(),
        }
    }
    fn catch_up(&mut self, board: &Board) {
        let Some(answer) = self.asked.as_ref().and_then(Asked::take) else { return };
        self.asked = None;
        match answer {
            Ok(reads) => {
                let text = |value: &Value| value.as_str().map(str::to_owned);
                let contacts = reads["contacts"].as_array().into_iter().flatten();
                self.wires = contacts.map(|own| (text(&own["contact"]).unwrap_or_default(), text(&own["pin"]))).collect();
                let plus = self.wires.first().and_then(|(_, pin)| pin.as_deref());
                let net = reads["pins"].as_array().into_iter().flatten().find(|own| own["pin"].as_str() == plus);
                let named = net.and_then(|own| feed::volts_of(own["net"].as_str()?));
                // the value of a connector is often what goes in there
                let usual = || reads["figures"]["volts"].as_f64();
                self.volts = named.or_else(|| feed::volts_of(&board.part(&self.at)?.value)).or_else(usual).unwrap_or(5.0);
                self.amps = reads["figures"]["amps_max"].as_f64();
                self.reads = reads;
            }
            Err(why) => self.failed = Some(why),
        }
    }
}

/// The things that can be plugged in, as many as fit what is typed: the library knows more than anybody wants to read. Returns the chosen one.
fn choose(ui: &mut Ui, search: &mut String, all: &[Value], now: &str) -> Option<String> {
    let field = ui.add(TextEdit::singleline(search).hint_text("Search").desired_width(f32::INFINITY));
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SearchInput, true, "Search what goes in"));
    if ui.memory(|memory| memory.focused().is_none()) {
        field.request_focus();
    }
    let text = |thing: &Value, key: &str| thing[key].as_str().unwrap_or_default().to_owned();
    let is_found = |thing: &&Value| {
        let words = ["is", "model", "about"].map(|key| text(thing, key)).join(" ").to_lowercase();
        search.to_lowercase().split_whitespace().all(|word| words.contains(word))
    };
    let mut found = all.iter().filter(is_found).peekable();
    if found.peek().is_none() {
        let says = dim(ui, "Nothing here is called that");
        ui.label(says);
    }
    let first = found.peek().filter(|_| field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)));
    let mut wanted = first.map(|thing| text(thing, "model"));
    for thing in found {
        let model = text(thing, "model");
        let line = ui.selectable_label(model == now, text(thing, "is"));
        if line.clicked() {
            wanted = Some(model);
        }
        let about = text(thing, "about");
        if !about.is_empty() {
            line.on_hover_text(about);
        }
    }
    wanted
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board) {
    let Some(mut own) = app.detail.connect.take() else { return };
    own.catch_up(board);
    let pins: Vec<(&str, String)> = own.reads["pins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pin| {
            let (place, net) = (pin["pin"].as_str()?, pin["net"].as_str()?);
            let number = place.rsplit_once('.').map_or(place, |(_, number)| number);
            Some((place, format!("{number}  {}", plain(net))))
        })
        .collect();
    let model = own.reads["model"].as_str().unwrap_or_default();
    let all = own.reads["things"].as_array().map_or(&[][..], Vec::as_slice);
    let things = || all.iter().filter_map(|thing| Some((thing["is"].as_str()?, thing["model"].as_str()?)));
    let name = things().find(|(_, other)| *other == model).map_or("", |(is, _)| is);
    let gives_power = own.reads["gives_power"] == true;
    let mut wanted = None;
    let mut goes = false;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let what = dim(ui, "What");
        caption(ui, NAMES, what);
        let list = ComboBox::from_id_salt("what goes in")
            .selected_text(name)
            .width(ui.available_width() - 8.0)
            .height(360.0)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                wanted = choose(ui, &mut own.search, all, model);
                if wanted.is_some() {
                    ui.close();
                }
            });
        if list.inner.is_none() {
            own.search.clear();
        }
        list.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, format!("What goes in: {name}")));
    });
    for (contact, pin) in &mut own.wires {
        ui.horizontal(|ui| {
            let text = dim(ui, contact.as_str());
            caption(ui, NAMES, text);
            let says = pin
                .as_ref()
                .and_then(|pin| pins.iter().find(|(place, _)| place == pin))
                .map_or("not connected", |(_, says)| says.as_str());
            let list = ComboBox::from_id_salt(("contact", &*contact))
                .selected_text(says)
                .width(ui.available_width() - 8.0)
                .height(320.0);
            let list = list.show_ui(ui, |ui| {
                for (place, says) in &pins {
                    if ui.selectable_label(pin.as_deref() == Some(*place), says).clicked() {
                        *pin = Some((*place).to_owned());
                    }
                }
                if ui.selectable_label(pin.is_none(), "not connected").clicked() {
                    *pin = None;
                }
            });
            list.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, format!("{contact} {says}")));
        });
    }
    if gives_power {
        ui.horizontal(|ui| {
            let text = dim(ui, "Voltage");
            caption(ui, NAMES, text);
            ui.add(DragValue::new(&mut own.volts).range(0.5..=60.0).speed(0.1).max_decimals(2).suffix(" V"));
            if let Some(amps) = &mut own.amps {
                let text = dim(ui, "at most");
                ui.label(text);
                ui.add(DragValue::new(amps).range(0.05..=30.0).speed(0.05).max_decimals(2).suffix(" A"));
            }
        });
    }
    if let Some(failed) = &own.failed {
        ui.add(Label::new(RichText::new(crate::glance::sentence(failed)).color(theme::of(ui).warning)).wrap());
    }
    ui.horizontal(|ui| {
        let is_ready = own.asked.is_none() && own.wires.iter().filter(|(_, pin)| pin.is_some()).count() >= 2;
        goes =
            ui.add_enabled(is_ready, Button::new("Plug it in")).on_hover_text("The board is switched on again with it").clicked();
        if ui.add(Button::new("Cancel")).clicked() {
            wanted = None;
            own.at.clear();
        }
    });
    if goes {
        let kind = if gives_power { "SUPPLY" } else { model };
        let is_free = |name: &String| board.part(name).is_none();
        let first = format!("{}-{}", kind.to_uppercase(), own.at);
        let name = std::iter::once(first.clone())
            .chain((2..100).map(|number| format!("{first}-{number}")))
            .find(is_free)
            .unwrap_or(first);
        let wires: Map<String, Value> =
            own.wires.iter().filter_map(|(contact, pin)| Some((contact.clone(), json!(pin.as_ref()?)))).collect();
        let is = things().find(|(_, other)| *other == model).map_or(model, |(is, _)| is);
        let mut params = if gives_power { json!({ "volts": own.volts }) } else { json!({}) };
        if let Some(amps) = own.amps.filter(|_| gives_power) {
            params["amps_max"] = json!(amps);
        }
        app.tell("plug", json!({ "part": name, "model": model, "wires": wires, "params": params, "called": is }));
        return;
    }
    if own.at.is_empty() {
        return;
    }
    if let Some(model) = wanted {
        own.asked = Some(app.link.ask("plugs", json!({ "at": own.at, "model": model })));
        own.failed = None;
    }
    app.detail.connect = Some(own);
}
