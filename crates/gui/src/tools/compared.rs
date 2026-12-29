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

/// Between two looks at how far the two boards are, seconds.
const LOOK: f64 = 0.5;

#[derive(Default)]
pub struct Compared {
    asked: Option<Asked>,
    /// The question how far they are, when it was asked, and the last answer: board time of both, and where they end.
    looks: Option<Asked>,
    looked: f64,
    far: Option<(f64, f64)>,
    /// With the build of the board that it is about.
    answer: Option<(u64, Result<Verdict, String>)>,
}
/// What only one of the two finds.
#[derive(Debug, Clone, PartialEq)]
struct Verdict {
    copper: Vec<String>,
    ideal: Vec<String>,
    /// Problems of this board that both had, and those that neither had by the end.
    both: usize,
    unseen: Vec<String>,
    seconds: f64,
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
        let lines = |key: &str| value[key].as_array().into_iter().flatten().filter_map(|line| line["says"].as_str());
        Self {
            copper: says("only_with_copper"),
            ideal: says("only_with_ideal_wires"),
            both: value["asked_about"].as_array().map_or(0, Vec::len),
            unseen: lines("did_not_appear").map(crate::glance::sentence).collect(),
            seconds: value["ran_seconds"].as_f64().unwrap_or(0.0),
        }
    }
    /// The answer in one sentence. It says nothing about what did not happen in that time.
    fn says(&self) -> String {
        let time = seconds(self.seconds);
        match (self.copper.is_empty(), self.ideal.is_empty()) {
            (true, true) if self.both > 0 => {
                let (what, come) = if self.both == 1 {
                    ("The problem is".into(), "it does")
                } else {
                    (format!("{} problems are", self.both), "they do")
                };
                format!("{what} there with ideal wires too: {come} not come from the layout.")
            }
            (true, true) if self.unseen.is_empty() => format!("Both do the same for {time}."),
            (true, true) => format!("Nothing can be said: what is wrong here did not happen in {time}."),
            (false, true) => "It comes from the layout. With ideal wires this does not happen:".into(),
            (true, false) => "Only with ideal wires, and not with the copper of the layout:".into(),
            (false, false) => "They differ. Only with the copper of the layout:".into(),
        }
    }
    fn is_answer(&self) -> bool {
        !self.copper.is_empty() || !self.ideal.is_empty() || self.both > 0 || self.unseen.is_empty()
    }
}
fn seconds(time: f64) -> String {
    if time < 90.0 { format!("{time:.1} s") } else { format!("{:.1} minutes", time / 60.0) }
}

impl Compared {
    pub fn ask(&mut self, link: &Link) {
        if self.asked.is_none() {
            (self.answer, self.far) = (None, None);
            self.asked = Some(link.ask("compare", json!({})));
        }
    }
    /// How far the two boards are, asked now and then.
    fn look(&mut self, link: &Link, now: f64) {
        if let Some(Ok(value)) = self.looks.as_ref().and_then(Asked::take) {
            self.far = value["seconds"].as_f64().zip(value["of_at_most"].as_f64());
        }
        if now > self.looked + LOOK {
            (self.looked, self.looks) = (now, Some(link.ask("compare", json!({ "do": "progress" }))));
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
    if app.compared.asked.is_some() {
        app.compared.look(&app.link, ui.input(|input| input.time));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        if ui.add(Button::new("Stop")).on_hover_text("What is known by then is shown").clicked() {
            app.link.ask("compare", json!({ "do": "stop" }));
        }
        let far =
            app.compared.far.map_or_else(|| "Comparing".to_owned(), |(now, end)| format!("Comparing, {now:.0} of {end:.0} s"));
        let text = dim(ui, far);
        ui.label(text);
        return;
    }
    let about = "Runs the board afresh twice, with ideal wires and with the copper of its layout, until these problems have come again. Presses and plugs come at the same times as here";
    if ui.add(Button::new("Is it the layout?")).on_hover_text(about).clicked() {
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
                    let (icon, colour) = match () {
                        () if is_layout => (Icon::Error, c.error),
                        () if verdict.is_answer() => (Icon::Good, c.dim),
                        () => (Icon::Warning, c.warning),
                    };
                    line(ui, icon, colour, &verdict.says(), theme::strong());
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
                    if !verdict.unseen.is_empty() {
                        let title = format!("Did not happen in {}, so nothing is known about:", seconds(verdict.seconds));
                        ui.label(RichText::new(title).font(theme::strong()));
                        for says in &verdict.unseen {
                            line(ui, Icon::Warning, c.dim, says, theme::text());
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
        let late = json!({ "finding": "program U1", "says": "it crashed", "since": 369.0 });
        let read = |seen: &Value, unseen: &Value| {
            Verdict::read(&json!({
                "same": true, "only_with_copper": [], "only_with_ideal_wires": [], "ran_seconds": 20.0, "asked_about": seen, "did_not_appear": unseen,
            }))
        };
        assert_eq!(read(&json!([]), &json!([])).says(), "Both do the same for 20.0 s.");
        assert!(read(&json!([late]), &json!([])).says().ends_with("it does not come from the layout."));
        // no all-clear for what was not reached
        let unknown = read(&json!([]), &json!([late]));
        assert!(unknown.says().starts_with("Nothing can be said") && !unknown.is_answer() && unknown.unseen == ["It crashed"]);
        let ended = Verdict::read(&json!({ "ended": { "ideal": null, "real": "the processor stopped" } }));
        assert_eq!((ended.copper.len(), ended.ideal.len()), (1, 0));
    }
}
