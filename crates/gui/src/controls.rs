//! A control for a setting of a part: a tick, a slider, three numbers, a colour or a line of text.
use crate::clock::Instant;
use crate::link::{Asked, Link};
use crate::live::{Board, Kind, Now, Setting};
use crate::theme;
use crate::widgets::dim;
use eframe::egui;
use egui::{Align, Button, DragValue, Layout, Slider, TextEdit, Ui};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

/// What hands do to settings: the newest value wins, and one is on its way at a time.
#[derive(Default)]
pub struct Sliders {
    moved: BTreeMap<String, Moved>,
    texts: BTreeMap<String, String>,
}
struct Moved {
    value: Value,
    when: Instant,
    /// Not yet told to the board.
    waits: bool,
    asked: Vec<Asked>,
}
/// So long the hand is right and not the board, which may show what was before.
const HAND: Duration = Duration::from_millis(600);

impl Sliders {
    fn set(&mut self, key: &str, value: Value) {
        let moved = self.moved.entry(key.to_owned()).or_insert_with(|| Moved {
            value: Value::Null,
            when: Instant::now(),
            waits: true,
            asked: Vec::new(),
        });
        (moved.value, moved.when, moved.waits) = (value, Instant::now(), true);
    }
    fn shown<'a>(&'a self, key: &str, now: &'a Value) -> &'a Value {
        self.moved.get(key).map_or(now, |moved| &moved.value)
    }
    fn send(&mut self, link: &Link, key: &str, parts: &[String], setting: &str) {
        let Some(moved) = self.moved.get_mut(key) else { return };
        moved.asked.retain(|asked| asked.take().is_none());
        if !moved.asked.is_empty() {
            return;
        }
        if moved.waits {
            moved.waits = false;
            moved.asked =
                parts.iter().map(|part| link.ask("set", json!({ "part": part, "key": setting, "value": moved.value }))).collect();
        } else if moved.when.elapsed() > HAND {
            self.moved.remove(key);
        }
    }
}

/// Digits after the point that a step needs.
fn digits(step: f64) -> usize {
    (-step.log10() - 1e-9).ceil().clamp(0.0, 6.0) as usize
}

/// A number with its slider: lowest, highest and the step between. Returns another value if a hand has changed it.
pub fn number(ui: &mut Ui, name: &str, unit: &str, (min, max, step): (f64, f64, f64), now: f64) -> Option<f64> {
    let mut value = now;
    ui.horizontal(|ui| {
        let name = dim(ui, name);
        ui.label(name);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                DragValue::new(&mut value).range(min..=max).speed(step).fixed_decimals(digits(step)).suffix(if unit.is_empty() {
                    String::new()
                } else {
                    format!(" {unit}")
                }),
            );
        });
    });
    // over a wide range the steps grow with the value, as eyes and ears take it
    let is_wide = min <= step && max / step > 5000.0;
    ui.spacing_mut().slider_width = ui.available_width();
    let slider = Slider::new(&mut value, min..=max).step_by(step).show_value(false).logarithmic(is_wide).smallest_positive(step);
    let response = ui.add(slider);
    response.widget_info(|| egui::WidgetInfo::slider(true, now, name));
    ((value - now).abs() > step / 2.0).then_some(value)
}

/// `parts`: all that get the value; the first one says what it is now.
pub fn show(sliders: &mut Sliders, link: &Link, ui: &mut Ui, now: &Now, parts: &[String], setting: &Setting) {
    let Some(first) = parts.first() else { return };
    let key = format!("{first} {}", setting.key);
    let shown = sliders.shown(&key, &now.state(first)[&setting.key]).clone();
    let mut to = None;
    match &setting.kind {
        Kind::Switch => {
            // a phone on the antenna is described by what it sees
            let mut on = if shown.is_object() { true } else { shown.as_bool().unwrap_or(false) };
            if ui.checkbox(&mut on, &setting.name).changed() {
                to = Some(json!(on));
            }
        }
        Kind::Number { min, max, step, unit } => {
            to = number(ui, &setting.name, unit, (*min, *max, *step), shown.as_f64().unwrap_or(*min)).map(Value::from);
        }
        Kind::Vector { min, max, step, unit } => {
            let mut values: Vec<f64> = (0..3).map(|i| shown[i].as_f64().unwrap_or(0.0)).collect();
            let before = values.clone();
            ui.horizontal(|ui| {
                let name = dim(ui, format!("{}, {unit}", setting.name));
                ui.label(name);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for (axis, value) in ["x", "y", "z"].iter().zip(&mut values).rev() {
                        ui.add(
                            DragValue::new(value)
                                .range(*min..=*max)
                                .speed(*step)
                                .fixed_decimals(digits(*step))
                                .prefix(format!("{axis} ")),
                        );
                    }
                });
            });
            if values != before {
                to = Some(json!(values));
            }
        }
        Kind::Color => {
            let mut colour: [f32; 3] = [0, 1, 2].map(|i| shown[i].as_f64().unwrap_or(1.0) as f32);
            ui.horizontal(|ui| {
                if ui.color_edit_button_rgb(&mut colour).changed() {
                    to = Some(json!(colour.map(|part| (f64::from(part) * 1000.0).round() / 1000.0)));
                }
                ui.label(&setting.name);
            });
        }
        Kind::Text => {
            ui.horizontal(|ui| {
                let text = sliders.texts.entry(key.clone()).or_default();
                let field = ui.add(
                    TextEdit::singleline(text)
                        .hint_text(&setting.name)
                        .font(theme::mono())
                        .desired_width(ui.available_width() - 56.0),
                );
                let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if (ui.add(Button::new("Send")).clicked() || entered) && !text.is_empty() {
                    let text = std::mem::take(text);
                    for part in parts {
                        link.ask("set", json!({ "part": part, "key": setting.key, "value": text }));
                    }
                }
            });
        }
    }
    if let Some(to) = to {
        sliders.set(&key, to);
    }
    sliders.send(link, &key, parts, &setting.key);
    if sliders.moved.contains_key(&key) {
        ui.request_repaint_after(HAND);
    }
}

/// Settings that say what is around a sensor. Sensors on one board share them, so each gets one control.
const AROUND: [&str; 13] = [
    "temperature_c",
    "humidity_rh",
    "pressure_pa",
    "altitude_m",
    "light_lux",
    "light_color",
    "ir_uw_cm2",
    "heading",
    "field_ut",
    "accel_g",
    "gyro_dps",
    "voc_ppb",
    "nox_ppb",
];
/// Settings with the parts that get them, together under a title.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub title: String,
    pub settings: Vec<(Setting, Vec<String>)>,
}

/// What is around the board, and the settings of single parts. Those that a hand moves on the board itself are not here.
pub fn groups(board: &Board) -> Vec<Group> {
    let mut shared: Vec<(Setting, Vec<String>)> = Vec::new();
    let mut groups = Vec::new();
    for part in board.spec.parts.iter().filter(|part| board.control(&part.reference).is_none()) {
        let mut own = Vec::new();
        for setting in board
            .settings
            .get(&part.reference)
            .into_iter()
            .flatten()
            .filter(|setting| !["connected", "turned"].contains(&setting.key.as_str()))
        {
            if !AROUND.contains(&setting.key.as_str()) {
                own.push((setting.clone(), vec![part.reference.clone()]));
            } else if let Some((known, parts)) = shared.iter_mut().find(|(known, _)| known.key == setting.key) {
                parts.push(part.reference.clone());
                join(known, setting);
            } else {
                shared.push((setting.clone(), vec![part.reference.clone()]));
            }
        }
        if !own.is_empty() {
            groups.push(Group { title: format!("{} {}", part.reference, part.value).trim().to_owned(), settings: own });
        }
    }
    if !shared.is_empty() {
        groups.insert(0, Group { title: "Around the board".into(), settings: shared });
    }
    groups
}
/// One control for two parts: a range that both take, and the plainer name.
fn join(known: &mut Setting, other: &Setting) {
    if other.name.len() < known.name.len() {
        known.name.clone_from(&other.name);
    }
    if let (Kind::Number { min, max, step, .. }, Kind::Number { min: low, max: high, step: other, .. }) =
        (&mut known.kind, &other.kind)
        && low < max
        && high > min
    {
        (*min, *max, *step) = (min.max(*low), max.min(*high), step.max(*other));
    }
}
