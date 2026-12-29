//! The dock at the right: the part or net that was clicked, with everything a bench would show about it.
use crate::app::{App, Meter};
use crate::controls::{self, Sliders};
use crate::glance::{amps, count, hand_name, is_supply, level, plain, volts, watts};
use crate::hands::Finger;
use crate::icons::{self, Icon};
use crate::live::{Board, Grip, Now};
use crate::stage::Thing;
use crate::theme;
use crate::tools::Tool;
use crate::widgets::{cut_label, dim, line, link, mono, net_link, part_link, rule};
use crate::words::{facts, number, ranges};
use board::PartSpec;
use eframe::egui;
use egui::{Align, Button, Grid, Layout, RichText, ScrollArea, Ui};
use serde_json::{Value, json};
use std::time::Duration;

/// Between two measurements of currents, power and temperature.
const EVERY: Duration = Duration::from_secs(1);
/// Lines of a state that are shown at once.
const FIRST: usize = 14;
/// What is shown elsewhere, or says nothing to somebody at a bench.
const HIDDEN: [&str; 27] = [
    "pins",
    "cores",
    "console",
    "time_ns",
    "instructions",
    "cycles",
    "name",
    "leaves_out",
    "closed",
    "latching",
    "connected",
    "lit",
    "lit_ns",
    "lit_since",
    "color",
    "junctions",
    "registers",
    "flash",
    "pc",
    "lockup",
    "crash",
    "trouble",
    "position",
    "loose",
    "powered",
    "resets",
    "supplies",
];

/// What was asked about the chosen thing.
#[derive(Default)]
pub struct Detail {
    /// The value of the part while somebody writes another one.
    value: Option<String>,
    /// Something is about to be plugged into the connector.
    pub connect: Option<crate::connect::Connect>,
    part: Meter,
    usb: Meter,
    pub sliders: Sliders,
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    let Some(thing) = app.chosen.clone() else {
        let text = dim(ui, "Click a part or a trace on the board.");
        ui.label(text);
        return;
    };
    let mut to = None;
    let (title, about) = match &thing {
        Thing::Part { name, .. } => (name.clone(), board.part(name).map_or_default(|part| part.value.clone())),
        Thing::Net(name) => (
            plain(name).to_owned(),
            if board.net(name).is_some_and(|net| is_supply(board, net)) { "supply".into() } else { "net".into() },
        ),
    };
    let mut close = false;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            close = icons::button(ui, Icon::Close, "Close", &app.keys.words(crate::keys::Action::Close), false).clicked();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.label(RichText::new(&title).font(theme::strong()));
                match &thing {
                    Thing::Part { name, .. } if board.part(name).is_some_and(|part| !part.external) => {
                        value(app, ui, name, about);
                    }
                    _ => {
                        let text = dim(ui, about);
                        cut_label(ui, text);
                    }
                }
            });
        });
    });
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        to = match &thing {
            Thing::Part { name, pad } => part(app, ui, board, now, name, pad.as_deref()),
            Thing::Net(name) => net(app, ui, board, now, name),
        };
    });
    if close {
        app.chosen = None;
        app.docks.right = false;
    } else if to.is_some() {
        app.choose(to);
    }
}

/// What stands beside the reference on the schematic. A click makes it a field, for what the drawing does not say or for a try.
fn value(app: &mut App, ui: &mut Ui, name: &str, now: String) {
    let Some(text) = &mut app.detail.value else {
        let shown = dim(ui, if now.is_empty() { "no value" } else { now.as_str() });
        let label = ui.add(egui::Label::new(shown).truncate().sense(egui::Sense::click()));
        label.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Value {now}")));
        let label = label
            .on_hover_cursor(egui::CursorIcon::Text)
            .on_hover_text("Click to say another value. The KiCad files stay as they are");
        if label.clicked() {
            app.detail.value = Some(now);
        }
        return;
    };
    let field = ui.add(egui::TextEdit::singleline(text).desired_width(ui.available_width() - 8.0).margin(egui::vec2(6.0, 3.0)));
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Another value"));
    if field.lost_focus() {
        let text = text.trim().to_owned();
        if ui.input(|input| input.key_pressed(egui::Key::Enter)) && text != now && !text.is_empty() {
            app.tell("value", json!({ "part": name, "value": text }));
        }
        app.detail.value = None;
    } else if !field.has_focus() {
        field.request_focus();
    }
}

/// Problems that name it, without its own name again.
fn problems(app: &mut App, ui: &mut Ui, board: &Board, now: &Now, name: &str) {
    let mut reply = None;
    for problem in now.problems_at(name) {
        reply = crate::tools::problems::one(ui, board, now, problem, Some(name), false).or(reply);
    }
    app.answer(reply);
}

fn net(app: &mut App, ui: &mut Ui, board: &Board, now: &Now, name: &str) -> Option<Thing> {
    let Some(net) = board.net(name) else {
        ui.label("It is not on this board.");
        return None;
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(volts(now.volts(net))).font(egui::FontId::monospace(23.0)));
        let text = dim(ui, level(board, now, net));
        ui.label(text);
        if Tool::Signals.is_offered(board, now) {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(Button::new("Record")).on_hover_text("Add it to the recorder").clicked() {
                    app.record(&[name.to_owned()]);
                }
                let about = "What every pin on it sees when it moves, with the copper between them";
                if board.laid && !is_supply(board, net) && ui.add(Button::new("Edges")).on_hover_text(about).clicked() {
                    app.show_edge(name);
                }
                crate::layers::net_colour(app, ui, name);
            });
        }
    });
    rule(ui);
    problems(app, ui, board, now, name);
    let mut to = None;
    let pins = board.pins_on(net);
    let text = dim(ui, count(pins.len(), "pin"));
    ui.label(text);
    Grid::new("pins of the net").num_columns(3).spacing([10.0, 3.0]).show(ui, |ui| {
        for (part, pin) in pins.take(300) {
            to = part_link(ui, &part.reference).or(to.take());
            ui.label(mono(if pin.name == pin.number { pin.number.clone() } else { format!("{} {}", pin.number, pin.name) }));
            let text = dim(ui, &part.value);
            cut_label(ui, text);
            ui.end_row();
        }
    });
    to
}

fn part(app: &mut App, ui: &mut Ui, board: &Board, now: &Now, name: &str, pad: Option<&str>) -> Option<Thing> {
    let Some(spec) = board.part(name) else {
        let lack = board.missing.iter().find(|lack| lack.parts.iter().any(|part| part == name));
        let says = lack.map_or_else(
            || "Only drawn: nothing to simulate.".to_owned(),
            |lack| format!("It is not in the library yet, so it does nothing here: {}.", lack.says().trim_end_matches('.')),
        );
        ui.add(egui::Label::new(says).wrap());
        if lack.is_some() {
            describe_link(app, ui, name);
        }
        return None;
    };
    let (says, is_bad) = sentence(board, now, name);
    let c = theme::of(ui);
    ui.add(egui::Label::new(RichText::new(says).color(if is_bad { c.warning } else { c.dim })).wrap());
    let is_lacking = board.lacks.contains(name);
    if is_lacking {
        describe_link(app, ui, name);
    }
    handles(app, ui, board, now, name);
    problems(app, ui, board, now, name);
    let mut to = inside(ui, board, name);
    if spec.model == "UsbHost" {
        usb(app, ui);
    }
    if let Some(settings) = board.settings.get(name) {
        // plugs and buttons have a place of their own
        let own: Vec<_> =
            settings.iter().filter(|setting| !["connected", "closed", "turned"].contains(&setting.key.as_str())).collect();
        if !own.is_empty() {
            rule(ui);
            for setting in own {
                controls::show(&mut app.detail.sliders, &app.link, ui, now, &[name.to_owned()], setting);
            }
        }
    }
    if app.stage.has_picture(name) {
        ui.add_space(4.0);
        let wide = ui.available_width();
        let (field, _) = ui.allocate_exact_size(egui::vec2(wide, wide * 0.75), egui::Sense::hover());
        ui.painter().rect_filled(field, 4.0, crate::signs::SCREEN);
        app.stage.show_picture(ui, name, field);
        if now.screens.contains_key(name) && link(ui, "Turn its picture").on_hover_text("By a quarter. It is kept").clicked() {
            app.carry_out(crate::menus::turn_picture(now, name));
        }
    }
    let reads =
        app.detail.part.look(&app.link, if now.running { EVERY } else { EVERY * 5 }, "part", || json!({ "part": name })).cloned();
    let reads = reads.unwrap_or_default();
    let mut lines = Vec::new();
    // a chip whose own need is not known seems to give what its pins do
    if let Some(power) = reads["watts"].as_f64().filter(|power| *power >= 0.0 && !is_lacking) {
        lines.push(("power".to_owned(), watts(power)));
    }
    if let Some(warm) = reads["celsius"].as_f64().filter(|_| !is_lacking) {
        lines.push(("temperature, roughly".to_owned(), format!("{warm:.0} °C")));
    }
    for lamp in now.lamps.get(name).into_iter().flatten() {
        let several = now.lamps[name].len() > 1;
        let light = if lamp.share > 0.995 {
            "on".to_owned()
        } else if lamp.share < 0.005 {
            "off".to_owned()
        } else {
            format!("{} %", number(f64::from(lamp.share) * 100.0))
        };
        lines.push((if several { lamp.colour.clone() } else { "light".into() }, light));
    }
    let own_settings = board.settings.get(name).map_or(&[][..], Vec::as_slice);
    let mut state = serde_json::Map::new();
    for source in [now.status(name), now.state(name)] {
        for (key, value) in source.as_object().into_iter().flatten() {
            if !HIDDEN.contains(&key.as_str()) && !own_settings.iter().any(|setting| setting.key == *key) {
                state.insert(key.clone(), value.clone());
            }
        }
    }
    if state.get("mode").is_some_and(|mode| mode == "holding") {
        state.remove("mode"); // the sentence above says so
        state.remove("target");
    }
    if state.get("state").is_some_and(|state| state == "running") {
        state.remove("state");
        state.remove("firmware");
    }
    let facts = facts(&state.into());
    let (clear, rest) = facts.split_at(facts.iter().position(|fact| !fact.is_clear).unwrap_or(facts.len()));
    let clear_lines = clear.iter().map(|fact| (fact.name.clone(), fact.value.clone()));
    lines.extend(clear_lines);
    if !lines.is_empty() {
        rule(ui);
        let first = if lines.len() > FIRST + 2 { FIRST } else { lines.len() };
        lines[..first].iter().for_each(|(name, value)| line(ui, name, value));
        let more = lines[first..].iter().cloned().chain(rest.iter().map(|fact| (fact.name.clone(), fact.value.clone())));
        let more: Vec<(String, String)> = more.collect();
        if !more.is_empty() {
            egui::CollapsingHeader::new(format!("{} more", more.len())).id_salt("more").show(ui, |ui| {
                for (name, value) in &more {
                    line(ui, name, value);
                }
            });
        }
    }
    if !spec.pins.is_empty() {
        rule(ui);
        to = pins(ui, board, now, name, pad, &reads).or(to);
    }
    library(app, ui, name, &reads);
    to
}

fn describe_link(app: &mut App, ui: &mut Ui, name: &str) {
    if link(ui, "Describe it").on_hover_text("Makes an entry for it in your own library, from its symbol").clicked() {
        app.describe(name);
    }
}

/// The parts of a module like a Raspberry Pi Pico, which are parts of the board like all others, or the module that a part sits on.
fn inside(ui: &mut Ui, board: &Board, name: &str) -> Option<Thing> {
    const SMALL: [&str; 7] = ["Resistor", "Capacitor", "Ferrite", "Inductor", "Diode", "Crystal", "Connector"];
    let mut to = None;
    if let Some((module, _)) = name.split_once('/').filter(|(module, _)| board.part(module).is_some()) {
        ui.horizontal(|ui| {
            let text = dim(ui, "On");
            ui.label(text);
            to = part_link(ui, module);
        });
    }
    let own = board.spec.parts.iter().filter(|part| part.reference.split_once('/').is_some_and(|(module, _)| module == name));
    // chips, buttons and lights first, and what only stands beside them behind a word
    let (small, own): (Vec<&PartSpec>, Vec<&PartSpec>) = own.partition(|part| SMALL.contains(&part.model.as_str()));
    if small.is_empty() && own.is_empty() {
        return to;
    }
    rule(ui);
    let mut line = |ui: &mut Ui, part: &PartSpec| {
        ui.horizontal(|ui| {
            let text = part.reference.split_once('/').map_or(part.reference.as_str(), |(_, own)| own);
            if link(ui, text).clicked() {
                to = Some(Thing::part(&part.reference));
            }
            let text = dim(ui, &part.value);
            cut_label(ui, text);
        });
    };
    let title = dim(ui, "On this module");
    ui.label(title);
    for part in own {
        line(ui, part);
    }
    if !small.is_empty() {
        egui::CollapsingHeader::new(count(small.len(), "small part"))
            .id_salt("small")
            .show(ui, |ui| small.iter().for_each(|part| line(ui, part)));
    }
    to
}

/// How the part is, in one sentence, and whether that is bad.
fn sentence(board: &Board, now: &Now, name: &str) -> (String, bool) {
    let Some(spec) = board.part(name) else { return (String::new(), false) };
    let (state, status) = (now.state(name), now.status(name));
    let trouble = ["lockup", "crash", "trouble"].iter().find_map(|key| status[*key].as_str());
    let is_wrong = now.problems_at(name).next().is_some();
    let says = match () {
        () if spec.external && !now.is_in(name) => return ("Not plugged in.".into(), false),
        () if board.lacks.contains(name) => return ("It is not simulated, so it does nothing here.".into(), true),
        () if now.is_dead(name) => return ("It has no supply.".into(), true),
        () if trouble.is_some() => return (trouble.unwrap_or_default().to_owned(), true),
        () if is_wrong => return ("Something is wrong with it.".into(), true),
        () => "Nothing is wrong with it.",
    };
    if let Some(program) = status["firmware"].as_str().filter(|_| status["state"] == "running") {
        return (format!("Runs {program}."), false);
    }
    if let Some(target) = state["target"].as_f64().filter(|_| state["mode"] == "holding") {
        return (format!("Works, and holds {}.", volts(Some(target as f32))), false);
    }
    (says.to_owned(), false)
}

fn pins(ui: &mut Ui, board: &Board, now: &Now, name: &str, pad: Option<&str>, reads: &Value) -> Option<Thing> {
    let c = theme::of(ui);
    let mut to = None;
    let spec = board.part(name)?;
    let amps_of = |pin: &str| {
        reads["pins"].as_array().into_iter().flatten().find(|read| read["pin"] == pin).and_then(|read| read["amps"].as_f64())
    };
    let used = &now.status(name)["pins"];
    let wide = ui.available_width();
    let names = spec
        .pins
        .iter()
        .filter(|pin| pin.name != pin.number)
        .map(|pin| ui.painter().layout_no_wrap(pin.name.clone(), theme::text(), c.ink).size().x);
    let names = names.fold(0.0_f32, f32::max).min(0.24 * wide) + 36.0;
    // voltages and currents take what they need, and never less again, or the columns would tremble: all else is for the nets
    let width = |ui: &Ui, text: String| ui.painter().layout_no_wrap(text, theme::mono(), c.ink).size().x;
    let level = |pin: &board::PinSpec| pin.net.as_ref().and_then(|net| board.net(net)).map(|net| volts(now.volts(net)));
    let value = spec.pins.iter().filter_map(level).map(|text| width(ui, text)).fold(0.0, f32::max);
    let current =
        spec.pins.iter().filter_map(|pin| amps_of(&pin.number)).map(|amps| width(ui, self::amps(amps))).fold(0.0, f32::max);
    let kept = ui.scope_id().with(("columns", name));
    let [value, current] = ui.data_mut(|data| {
        let widest: &mut [f32; 2] = data.get_temp_mut_or_default(kept);
        *widest = [widest[0].max(value), widest[1].max(current)];
        *widest
    });
    let (value, current) = (value + 10.0, if current > 0.0 { current + 10.0 } else { 0.0 });
    let loose: Vec<&str> = spec.pins.iter().filter(|pin| pin.net.is_none()).map(|pin| pin.number.as_str()).collect();
    for pin in spec.pins.iter().filter(|pin| pin.net.is_some() || Some(pin.number.as_str()) == pad) {
        let is_chosen = Some(pin.number.as_str()) == pad;
        let (field, _) = ui.allocate_exact_size(egui::vec2(wide, 24.0), egui::Sense::hover());
        if is_chosen {
            ui.painter().rect_filled(field.expand2(egui::vec2(4.0, 0.0)), 4.0, c.chosen);
        }
        let column = |from: f32, to: f32| {
            egui::Rect::from_min_max(egui::pos2(field.left() + from, field.top()), egui::pos2(field.left() + to, field.bottom()))
        };
        let left = wide - value - current;
        let cell = |ui: &mut Ui, from: f32, to: f32, right: bool, add: &mut dyn FnMut(&mut Ui)| {
            let layout = if right { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) };
            let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(column(from, to)).layout(layout));
            inner.set_clip_rect(inner.clip_rect().intersect(column(from, to + 1.0)));
            add(&mut inner);
        };
        cell(ui, 0.0, 36.0, false, &mut |ui| _ = ui.label(mono(&pin.number).color(c.dim)));
        cell(ui, 36.0, names, false, &mut |ui| {
            if pin.name != pin.number {
                cut_label(ui, pin.name.as_str().into()).on_hover_text(
                    used[&pin.name].as_str().map_or_else(|| pin.name.clone(), |used| format!("{}: {used}", pin.name)),
                );
            }
        });
        let end = if pin.net.is_some() { left } else { wide };
        cell(ui, names + 10.0, end - 6.0, false, &mut |ui| to = net_link(ui, board, pin.net.as_deref()).or(to.take()));
        let net = pin.net.as_ref().and_then(|net| board.net(net));
        if let Some(net) = net {
            cell(ui, left, left + value, true, &mut |ui| _ = ui.label(mono(volts(now.volts(net)))));
            if let Some(through) = amps_of(&pin.number) {
                cell(ui, left + value, wide, true, &mut |ui| _ = ui.label(mono(amps(through)).color(c.dim)));
            }
        }
    }
    if !loose.is_empty() {
        ui.add(egui::Label::new(dim(ui, format!("{} not connected", ranges(&loose)))).wrap());
    }
    to
}

/// What can be done to it by hand, with the same words as on the board.
fn handles(app: &mut App, ui: &mut Ui, board: &Board, now: &Now, name: &str) {
    let is_button = board.control(name).is_some_and(|control| control.is == Grip::Button);
    let plugs: Vec<_> =
        board.plugs.iter().filter(|plug| plug.name == name || plug.at.first().is_some_and(|at| at == name)).collect();
    let is_processor = board.spec.processors.iter().any(|processor| processor == name) && Tool::Programs.is_offered(board, now);
    let speaks = board.part(name).is_some_and(|part| part.model.contains("Speaker"));
    let is_free = crate::connect::fits(board, now, name);
    if !is_button && plugs.is_empty() && !is_processor && !speaks && !is_free {
        return;
    }
    if app.detail.connect.is_some() {
        return crate::connect::show(app, ui, board);
    }
    let modules = "A supply, or a module on wires";
    let connect = crate::connect::words(board, name);
    ui.horizontal_wrapped(|ui| {
        if is_button {
            let held = app.hands.is_held(now, name);
            let press = ui.add(Button::new("Press").selected(app.hands.is_pressed(name)).sense(egui::Sense::click_and_drag()));
            let focus = press.has_focus()
                && ui.input(|input| input.focused && (input.key_down(egui::Key::Space) || input.key_down(egui::Key::Enter)));
            let on_it = press.is_pointer_button_down_on() || focus;
            if press.clicked() && !on_it && app.hands.is_new(name) {
                app.hands.tap(&app.link, now, name, Finger::Beside, false);
            }
            app.hands.finger(&app.link, now, name, Finger::Beside, on_it);
            press.on_hover_ui(|ui| {
                icons::hint(
                    ui,
                    &format!("{} is down for as long as you press", hand_name(board, name)),
                    &app.keys.words(crate::keys::Action::Press),
                );
            });
            let keep = held && !app.hands.is_pressed(name);
            let hold = ui.add(Button::new(if keep { "Let go" } else { "Hold down" }).selected(keep));
            if hold.clicked() {
                app.hands.hold(&app.link, now, name);
            }
            hold.on_hover_ui(|ui| {
                icons::hint(ui, "It stays down while you press another one", &app.keys.words(crate::keys::Action::Hold));
            });
        }
        for plug in plugs {
            let is_in = now.is_in(&plug.name);
            let what = if plug.name == name { String::new() } else { format!(" {}", plug.is) };
            if ui.add(Button::new(format!("{}{what}", if is_in { "Pull out" } else { "Plug in" }))).clicked() {
                app.hands.plug(&app.link, &plug.name, !is_in);
            }
            if plug.is_removable {
                let remove = Button::new(dim(ui, format!("Remove{what}")));
                if ui.add(remove).on_hover_text("Takes it off the board for good. The board starts again without it").clicked() {
                    app.carry_out(crate::menus::remove(&plug.name));
                }
            }
        }
        if is_free && connect != crate::connect::ELSE && ui.add(Button::new(connect)).on_hover_text(modules).clicked() {
            app.detail.connect = Some(crate::connect::Connect::new(&app.link, name));
        }
        if is_processor && ui.add(Button::new("Program")).clicked() {
            app.open(Some(Tool::Programs));
        }
        if speaks {
            crate::sound::listen(app, ui, name);
        }
    });
    // below what is made for it, and quieter
    if is_free && connect == crate::connect::ELSE {
        let quiet = Button::new(dim(ui, connect));
        if ui.add(quiet).on_hover_text(modules).clicked() {
            app.detail.connect = Some(crate::connect::Connect::new(&app.link, name));
        }
    }
}

/// What this computer sees of the board through a USB cable.
fn usb(app: &mut App, ui: &mut Ui) {
    let reads = app.detail.usb.look(&app.link, EVERY * 2, "usb", || json!({})).cloned().unwrap_or_default();
    rule(ui);
    ui.label(RichText::new("USB devices of the board").font(theme::strong()));
    let devices = reads["devices"].as_array().map_or(&[][..], Vec::as_slice);
    if devices.is_empty() {
        let text = dim(ui, "Nothing answers so far.");
        ui.label(text);
    }
    for device in devices {
        let name = device["name"].as_str().or_else(|| device["part"].as_str()).unwrap_or_default();
        let words = |value: &Value| {
            value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()
        };
        let files = if device["files"].is_array() { words(&device["files"]) } else { words(&device["serial_ports"]) };
        let more: Vec<String> = [&device["id"], &device["trouble"]]
            .into_iter()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .chain(files)
            .collect();
        ui.horizontal_wrapped(|ui| {
            ui.label(name);
            let text = dim(ui, more.join(", "));
            ui.label(text);
        });
    }
    if let Some(program) = reads["used_by"].as_str() {
        let text = dim(ui, format!("Used by {program}."));
        ui.label(text);
    }
    if let Some(why) = reads["why_not_connected"].as_str() {
        let text = dim(ui, format!("{why}."));
        ui.add(egui::Label::new(text).wrap());
    }
    let connected = reads["connected_to_this_computer"] == true;
    let (says, command) = if connected {
        ("Take them away from this computer", "usb disconnect")
    } else {
        ("Let every program use them", "usb connect")
    };
    if ui.add(Button::new(says)).clicked() {
        app.tell(command, json!({}));
        app.detail.usb.forget();
    }
    if !connected && link(ui, "What has to be allowed once").clicked() {
        app.palette = Some(crate::palette::Palette::form("setup usb"));
    }
}

/// Where the figures come from, and what is left out.
fn library(app: &mut App, ui: &mut Ui, name: &str, reads: &Value) {
    let library = &reads["library"];
    let c = theme::of(ui);
    let mut shown = Vec::new();
    // a note that names this command is about a value that nobody could read
    let mut wants_value = false;
    if let Some(note) = reads["note"].as_str() {
        wants_value = note.contains("`value`");
        shown.push(crate::glance::sentence(note));
    }
    if let Some(leaves) =
        library["not_simulated"].as_str().or_else(|| reads["state"]["leaves_out"].as_str()).filter(|leaves| !leaves.is_empty())
    {
        shown.push(format!("Not simulated: {leaves}"));
    }
    // with the address, and what there is to say about it
    let sheets: Vec<(&str, &str, String)> = library["datasheets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|sheet| {
            let url = sheet["url"].as_str().filter(|url| url.starts_with("http"))?;
            Some((
                sheet["title"].as_str().unwrap_or("Datasheet"),
                url,
                sheet["gone"].as_str().map_or_else(|| url.to_owned(), crate::glance::sentence),
            ))
        })
        .collect();
    let figures = library["figures"].as_object();
    let own = library["entry"].as_str().filter(|_| library["is_your_own"] == true);
    if shown.is_empty() && sheets.is_empty() && own.is_none() && figures.is_none_or(serde_json::Map::is_empty) {
        return;
    }
    rule(ui);
    for text in shown {
        ui.add(egui::Label::new(RichText::new(text).color(c.dim)).wrap());
    }
    if wants_value && link(ui, "Give its value").clicked() {
        app.detail.value = Some(String::new());
    }
    if let Some(entry) = own
        && link(ui, "Edit its entry").on_hover_text("What your library says about it").clicked()
    {
        app.edit_entry(entry, library["library"].as_str(), Some(name));
    }
    for (title, url, about) in &sheets {
        if link(ui, title).on_hover_text(about).clicked() {
            ui.open_url(egui::OpenUrl::new_tab(*url));
        }
    }
    let Some(figures) = figures.filter(|figures| !figures.is_empty()) else { return };
    let title = if figures.len() == 1 {
        "1 figure from the datasheet".to_owned()
    } else {
        format!("{} figures from the datasheet", figures.len())
    };
    egui::CollapsingHeader::new(title).id_salt("figures").show(ui, |ui| {
        for (name, figure) in figures {
            let value = match &figure["value"] {
                Value::String(text) => text.clone(),
                Value::Number(value) => number(value.as_f64().unwrap_or(0.0)),
                other => other.to_string(),
            };
            line(ui, &name.replace('_', " "), &value);
            let page = figure["page"].as_u64();
            let source = figure["source"].as_str().unwrap_or_default();
            let cited = [source.to_owned(), page.map_or_else(String::new, |page| format!("page {page}"))];
            let cited = cited.iter().filter(|text| !text.is_empty()).cloned().collect::<Vec<_>>().join(", ");
            match (page, sheets.first()) {
                (Some(page), Some((_, url, _))) if !cited.is_empty() => {
                    if crate::widgets::link_in(ui, &cited, theme::small()).clicked() {
                        ui.open_url(egui::OpenUrl::new_tab(format!("{url}#page={page}")));
                    }
                }
                _ if !cited.is_empty() => _ = ui.label(RichText::new(cited).font(theme::small()).color(c.dim)),
                _ => {}
            }
        }
    });
}
