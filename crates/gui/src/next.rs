//! What a board still needs before it can show anything, in one line over it as `KiCad` has it: power, programs, parts of the library.
use crate::app::App;
use crate::glance::count;
use crate::icons::{self, Icon};
use crate::live::{Board, Now};
use crate::theme;
use crate::tools::{Tool, feed};
use crate::widgets::{cut_label, dim, link};
use eframe::egui;
use egui::{Align, Frame, Layout, Margin, Panel, Ui};
use serde_json::json;

/// One thing that is missing, and where it is given.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    says: String,
    does: &'static str,
    tool: Tool,
}

fn steps(board: &Board, now: &Now) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut step = |says: String, does, tool| steps.push(Step { says, does, tool });
    if feed::is_needed(now) {
        step("Nothing feeds this board.".into(), "Give it power", Tool::Power);
    }
    let idle: Vec<&str> =
        board.spec.processors.iter().filter(|name| !board.programs.contains_key(*name)).map(String::as_str).collect();
    match idle[..] {
        [] => {}
        [only] => step(format!("{only} has no program."), "Give it one", Tool::Programs),
        _ => step(format!("{} have no program.", count(idle.len(), "processor")), "Give them one", Tool::Programs),
    }
    match board.lacks.len() {
        0 => {}
        1 => step("1 part is not in the library.".into(), "See it", Tool::Problems),
        lacks => step(format!("{lacks} parts are not in the library."), "See them", Tool::Problems),
    }
    steps
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    if *app.kept("next") == json!(false) {
        return;
    }
    let steps = steps(board, now);
    if steps.is_empty() {
        return;
    }
    let c = theme::of(ui);
    let frame = Frame::NONE.fill(c.panel).inner_margin(Margin::symmetric(12, 0));
    Panel::top("next").exact_size(theme::STATUS_HEIGHT).frame(frame).show(ui, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icons::button(ui, Icon::Close, "Do not say it again for this board", "", false).clicked() {
                app.keep("next", json!(false));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                for (index, step) in steps.into_iter().enumerate() {
                    // in a narrow window what comes later waits until the first is done
                    let wide = |text: &str| ui.painter().layout_no_wrap(text.to_owned(), theme::text(), c.ink).size().x;
                    if index > 0 && wide(&step.says) + wide(step.does) + 24.0 > ui.available_width() {
                        break;
                    }
                    let text = dim(ui, &step.says);
                    cut_label(ui, text);
                    if link(ui, step.does).clicked() {
                        app.open(Some(step.tool));
                        app.shows_lacks = step.tool == Tool::Problems;
                    }
                    ui.add_space(14.0);
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn it_says_what_is_missing_and_nothing_else() {
        let spec = board::BoardSpec { processors: vec!["U1".into(), "U2".into()], ..board::BoardSpec::default() };
        let mut board = Board { spec: Arc::new(spec), ..Board::default() };
        let now = Now::default();
        assert_eq!(steps(&board, &now)[0].says, "2 processors have no program.");
        board.programs.insert("U1".into(), "a.bin".into());
        board.lacks.insert("U7".into());
        let says: Vec<String> = steps(&board, &now).into_iter().map(|step| step.says).collect();
        assert_eq!(says, ["U2 has no program.", "1 part is not in the library."]);
        board.programs.insert("U2".into(), "b.bin".into());
        board.lacks.clear();
        assert_eq!(steps(&board, &now), []);
    }
}
