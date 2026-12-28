//! What is drawn on the board, as in the appearance panel of `KiCad`: layers and kinds of things, each shown, dimmed or hidden, nets
//! with colours of their own, and what a click may choose.
use crate::app::App;
use crate::glance::plain;
use crate::icons::{self, Icon};
use crate::live::Board;
use crate::stage::Thing;
use crate::theme;
use crate::widgets::{dim, link, row};
use eframe::egui;
use egui::{Align, Color32, Layout, RichText, ScrollArea, Sense, Ui, vec2};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shown {
    #[default]
    Full,
    Dim,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tracks,
    Planes,
    /// Copper of the side that is not seen, which shines through.
    Other,
    Silk,
    Parts,
    Labels,
    Plugs,
    Marks,
    Light,
}
/// Name, what it is called in the file, and whether it can be dimmed.
const KINDS: [(Kind, &str, &str, bool); 9] = [
    (Kind::Tracks, "Tracks and vias", "tracks", true),
    (Kind::Planes, "Copper areas", "planes", true),
    (Kind::Other, "Copper of the other side", "other", true),
    (Kind::Silk, "Silkscreen", "silk", true),
    (Kind::Parts, "Bodies of parts", "parts", true),
    (Kind::Labels, "Labels", "labels", false),
    (Kind::Plugs, "Plugs and their cables", "plugs", false),
    (Kind::Marks, "Marks of problems", "marks", false),
    (Kind::Light, "Light of LEDs", "light", false),
];

/// What a click chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picks {
    pub parts: bool,
    pub pads: bool,
    pub nets: bool,
}
impl Default for Picks {
    fn default() -> Self {
        Self { parts: true, pads: true, nets: true }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layers {
    shown: [Shown; KINDS.len()],
    /// Nets by name.
    pub colours: BTreeMap<String, Color32>,
    pub picks: Picks,
}
impl Default for Layers {
    fn default() -> Self {
        let mut shown = [Shown::Full; KINDS.len()];
        shown[Kind::Other as usize] = Shown::Off;
        Self { shown, colours: BTreeMap::new(), picks: Picks::default() }
    }
}

impl Layers {
    pub fn of(&self, kind: Kind) -> Shown {
        self.shown[kind as usize]
    }
    pub fn is_on(&self, kind: Kind) -> bool {
        self.of(kind) != Shown::Off
    }
    /// The colour that something of this kind gets on its ground, or `None` if it is hidden.
    pub fn tone(&self, kind: Kind, colour: Color32, ground: Color32) -> Option<Color32> {
        match self.of(kind) {
            Shown::Full => Some(colour),
            Shown::Dim => Some(theme::mix(ground, colour, 0.35)),
            Shown::Off => None,
        }
    }

    /// Only what is not as usual.
    pub fn write(&self) -> Value {
        let usual = Self::default();
        let words = |shown: Shown| match shown {
            Shown::Full => "shown",
            Shown::Dim => "dimmed",
            Shown::Off => "hidden",
        };
        let kinds = KINDS.iter().filter(|(kind, ..)| self.of(*kind) != usual.of(*kind));
        let mut table: Map<String, Value> =
            kinds.map(|(kind, _, name, _)| ((*name).to_owned(), json!(words(self.of(*kind))))).collect();
        if !self.colours.is_empty() {
            let hex = |c: &Color32| json!(format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b()));
            table.insert(
                "nets".into(),
                self.colours.iter().map(|(net, colour)| (net.clone(), hex(colour))).collect::<Map<_, _>>().into(),
            );
        }
        let Picks { parts, pads, nets } = self.picks;
        if self.picks != usual.picks {
            table.insert("click".into(), json!({ "parts": parts, "pads": pads, "nets": nets }));
        }
        table.into()
    }
    pub fn read(table: &Value) -> Self {
        let mut layers = Self::default();
        for (kind, _, name, can_dim) in KINDS {
            let shown = match table[name].as_str() {
                Some("shown") => Shown::Full,
                Some("dimmed") if can_dim => Shown::Dim,
                Some("hidden") => Shown::Off,
                _ => continue,
            };
            layers.shown[kind as usize] = shown;
        }
        for (net, colour) in table["nets"].as_object().into_iter().flatten() {
            let number = colour.as_str().and_then(|text| u32::from_str_radix(text.strip_prefix('#')?, 16).ok());
            if let Some(number) = number {
                layers.colours.insert(net.clone(), Color32::from_rgb((number >> 16) as u8, (number >> 8) as u8, number as u8));
            }
        }
        let click = |name: &str| table["click"][name].as_bool().unwrap_or(true);
        layers.picks = Picks { parts: click("parts"), pads: click("pads"), nets: click("nets") };
        layers
    }
}

/// The panel in the dock at the left.
pub fn show(app: &mut App, ui: &mut Ui, board: &Board) {
    let before = app.stage.layers.clone();
    let c = theme::of(ui);
    let mut to = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.label(RichText::new("Shown").font(theme::strong()));
        for (kind, name, _, can_dim) in KINDS {
            let shown = app.stage.layers.of(kind);
            let (icon, says) = match shown {
                Shown::Full => (Icon::Eye, "shown"),
                Shown::Dim => (Icon::HalfEye, "dimmed"),
                Shown::Off => (Icon::NoEye, "hidden"),
            };
            let response = row(ui, &format!("{name}, {says}"), false, |ui| {
                let (field, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                icons::draw(
                    ui.painter(),
                    egui::Rect::from_center_size(field.center(), egui::Vec2::splat(theme::ICON)),
                    icon,
                    if shown == Shown::Off { c.dim } else { c.ink },
                );
                ui.label(RichText::new(name).color(if shown == Shown::Off { c.dim } else { c.ink }));
                if shown == Shown::Dim {
                    let text = dim(ui, "dimmed");
                    ui.label(text);
                }
            });
            if response.clicked() {
                app.stage.layers.shown[kind as usize] = match shown {
                    Shown::Full if can_dim => Shown::Dim,
                    Shown::Full | Shown::Dim => Shown::Off,
                    Shown::Off => Shown::Full,
                };
            }
        }
        ui.add_space(12.0);
        ui.label(RichText::new("A click chooses").font(theme::strong()));
        ui.add_space(3.0);
        let picks = &mut app.stage.layers.picks;
        for (on, name) in [(&mut picks.parts, "Parts"), (&mut picks.pads, "Pads"), (&mut picks.nets, "Tracks and copper areas")] {
            ui.checkbox(on, name);
        }
        ui.add_space(12.0);
        ui.label(RichText::new("Nets with a colour").font(theme::strong()));
        if app.stage.layers.colours.is_empty() {
            let text = dim(ui, "None yet. Click a net, and give it one at the right.");
            ui.add(egui::Label::new(text).wrap());
        }
        let mut gone = None;
        for (net, colour) in &mut app.stage.layers.colours {
            ui.horizontal(|ui| {
                ui.color_edit_button_srgba(colour);
                if link(ui, plain(net)).clicked() {
                    to = Some(Thing::Net(net.clone()));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icons::button(ui, Icon::Close, &format!("No colour for {}", plain(net)), "", false).clicked() {
                        gone = Some(net.clone());
                    }
                });
            });
        }
        if let Some(gone) = gone {
            app.stage.layers.colours.remove(&gone);
        }
        app.stage.layers.colours.retain(|net, _| board.net(net).is_some());
        if app.stage.layers != Layers::default() {
            ui.add_space(12.0);
            if link(ui, "All as usual").clicked() {
                app.stage.layers = Layers::default();
            }
        }
    });
    if app.stage.layers != before {
        let layers = app.stage.layers.write();
        app.keep("layers", layers);
    }
    if to.is_some() {
        app.choose(to);
    }
}

/// The colour of a net, in the panel about it.
pub fn net_colour(app: &mut App, ui: &mut Ui, net: &str) {
    let own = app.stage.layers.colours.get(net).copied();
    let mut colour = own.unwrap_or(theme::of(ui).accent);
    let response = ui.color_edit_button_srgba(&mut colour).on_hover_text("A colour of its own for this net");
    let mut changed = response.changed();
    if changed {
        app.stage.layers.colours.insert(net.to_owned(), Color32::from_rgb(colour.r(), colour.g(), colour.b()));
    }
    if own.is_some() && link(ui, "No colour").clicked() {
        app.stage.layers.colours.remove(net);
        changed = true;
    }
    if changed {
        let layers = app.stage.layers.write();
        app.keep("layers", layers);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_different_is_kept_and_comes_back() {
        assert_eq!(Layers::default().write(), json!({}));
        let mut layers = Layers::default();
        layers.shown[Kind::Silk as usize] = Shown::Off;
        layers.shown[Kind::Other as usize] = Shown::Dim;
        layers.colours.insert("/SCL".into(), Color32::from_rgb(1, 2, 255));
        layers.picks.pads = false;
        let table = layers.write();
        assert_eq!(
            (&table["silk"], &table["other"], &table["nets"]["/SCL"]),
            (&json!("hidden"), &json!("dimmed"), &json!("#0102ff"))
        );
        assert_eq!(Layers::read(&table), layers);
        // what makes no sense is as usual
        assert_eq!(Layers::read(&json!({ "marks": "dimmed", "silk": 3, "nets": { "A": "red" } })), Layers::default());
        for (index, (kind, ..)) in KINDS.iter().enumerate() {
            assert_eq!(*kind as usize, index);
        }
    }
}
