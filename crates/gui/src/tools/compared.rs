//! Whether a problem comes from the layout: the same board run afresh with ideal wires and with its copper.
use crate::app::App;
use crate::icons::{self, Icon};
use crate::link::{Asked, Link};
use crate::live::Board;
use crate::theme;
use crate::widgets::dim;
use eframe::egui;
use egui::{Align, Button, Layout, Rect, RichText, Sense, Ui, vec2};
use serde_json::{Value, json};

/// Board time that each of the two runs.
const MS: u32 = 500;

#[derive(Default)]
pub struct Compared {
    asked: Option<Asked>,
    /// With the build of the board that it is about.
    answer: Option<(u64, Result<Verdict, String>)>,
}
/// What only one of the two finds.
#[derive(Debug, Clone, PartialEq)]
struct Verdict {
    copper: Vec<String>,
    ideal: Vec<String>,
}
impl Verdict {
    fn read(value: &Value) -> Self {
        let says = |key: &str| -> Vec<String> {
            let mut all: Vec<String> = value[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|line| line["says"].as_str().or_else(|| line["finding"].as_str()))
                .map(crate::glance::sentence)
                .collect();
            // a board that stops says so apart from its findings
            let world = if key == "only_with_copper" { "real" } else { "ideal" };
            if value["ended"]["real"] != value["ended"]["ideal"]
                && let Some(end) = value["ended"][world].as_str()
            {
                all.push(end.to_owned());
            }
            all
        };
        Self { copper: says("only_with_copper"), ideal: says("only_with_ideal_wires") }
    }
    /// The answer in one sentence.
    const fn says(&self) -> &'static str {
        match (self.copper.is_empty(), self.ideal.is_empty()) {
            (true, true) => "Both do the same: nothing here comes from the layout.",
            (false, true) => "It comes from the layout. With ideal wires this does not happen:",
            (true, false) => "The copper of the layout does no harm. Only with ideal wires:",
            (false, false) => "They differ. Only with the copper of the layout:",
        }
    }
}

impl Compared {
    pub fn ask(&mut self, link: &Link) {
        if self.asked.is_none() {
            self.answer = None;
            self.asked = Some(link.ask("compare", json!({ "ms": MS })));
        }
    }
}

/// The button, at the right of a line that says how things are.
pub fn button(app: &mut App, ui: &mut Ui, board: &Board) {
    if board.picture.is_sketch {
        return;
    }
    if !board.laid {
        if ui
            .add(Button::new("Use the copper"))
            .on_hover_text("Switches the board on again, with its layout as part of the circuit")
            .clicked()
        {
            app.act(crate::keys::Action::Copper, true);
        }
        let text = dim(ui, "Its wires are ideal.");
        ui.label(text);
        return;
    }
    let busy = app.compared.asked.is_some();
    let button = ui.add_enabled(!busy, Button::new(if busy { "Comparing" } else { "Is it the layout?" }));
    let about = "Runs the board afresh twice, for half a second each: with ideal wires, and with the copper of its layout";
    if button.on_hover_text(about).clicked() {
        app.compared.ask(&app.link);
    }
}

/// The answer, until somebody closes it.
pub fn show(app: &mut App, ui: &mut Ui, board: &Board) {
    let c = theme::of(ui);
    let own = &mut app.compared;
    if let Some(answer) = own.asked.as_ref().and_then(Asked::take) {
        own.asked = None;
        own.answer = Some((board.generation, answer.map(|value| Verdict::read(&value))));
    }
    let Some((_, answer)) = own.answer.as_ref().filter(|(generation, _)| *generation == board.generation) else { return };
    let mut close = false;
    let line = |ui: &mut Ui, icon: Icon, colour, says: &str, font| {
        ui.horizontal_top(|ui| {
            let (field, _) = ui.allocate_exact_size(vec2(18.0, 21.0), Sense::hover());
            icons::draw(ui.painter(), Rect::from_center_size(field.center(), vec2(17.0, 17.0)), icon, colour);
            ui.add(egui::Label::new(RichText::new(says).font(font)).wrap());
        });
    };
    egui::Frame::NONE.fill(c.field).corner_radius(4.0).inner_margin(8).show(ui, |ui| {
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            close = icons::button(ui, Icon::Close, "Close", "", false).clicked();
            ui.with_layout(Layout::top_down(Align::LEFT), |ui| match answer {
                Err(why) => _ = ui.add(egui::Label::new(why).wrap()),
                Ok(verdict) => {
                    let is_layout = !verdict.copper.is_empty();
                    let (icon, colour) = if is_layout { (Icon::Error, c.error) } else { (Icon::Good, c.dim) };
                    line(ui, icon, colour, verdict.says(), theme::strong());
                    let first = if is_layout { &verdict.copper } else { &verdict.ideal };
                    for says in first {
                        line(ui, Icon::Warning, c.warning, says, theme::text());
                    }
                    if is_layout && !verdict.ideal.is_empty() {
                        ui.label(RichText::new("Only with ideal wires:").font(theme::strong()));
                        for says in &verdict.ideal {
                            line(ui, Icon::Warning, c.warning, says, theme::text());
                        }
                    }
                }
            });
        });
    });
    ui.add_space(6.0);
    if close {
        app.compared.answer = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_one_sentence() {
        let wrong = Verdict::read(&json!({
            "same": false, "only_with_copper": [{ "finding": "timing", "says": "U2 sees 24 clocks where 8 were sent" }],
            "only_with_ideal_wires": [], "ended": { "ideal": null, "real": null },
        }));
        assert_eq!(wrong.copper, ["U2 sees 24 clocks where 8 were sent"]);
        assert!(wrong.says().starts_with("It comes from the layout"));
        let same = Verdict::read(&json!({ "same": true, "only_with_copper": [], "only_with_ideal_wires": [] }));
        assert!(same.says().starts_with("Both do the same"));
        let ended = Verdict::read(&json!({ "ended": { "ideal": null, "real": "the processor stopped" } }));
        assert_eq!((ended.copper.len(), ended.ideal.len()), (1, 0));
    }
}
