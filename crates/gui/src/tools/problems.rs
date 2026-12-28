//! What is wrong with the board, worst first, and what the library does not know about it.
use crate::app::App;
use crate::glance::count;
use crate::icons::{self, Icon};
use crate::live::{Board, Lack, Now, Problem, Weight};
use crate::stage::Thing;
use crate::theme;
use crate::widgets::{dim, net_link, part_link};
use eframe::egui;
use egui::{Rect, Sense, Ui, vec2};

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    let mut to = None;
    let serious: Vec<&Problem> = now.serious().collect();
    if serious.is_empty() {
        let text = dim(ui, "Nothing wrong so far.");
        ui.label(text);
    }
    for problem in &serious {
        to = one(ui, board, now, problem, None, app.problem.as_ref().is_some_and(|last| problem.is_still(last))).or(to);
    }
    let notes: Vec<&Problem> =
        now.problems.iter().filter(|problem| problem.weight == Weight::Note && problem.cause.is_none()).collect();
    if !notes.is_empty() {
        egui::CollapsingHeader::new(count(notes.len(), "small note")).id_salt("notes").show(ui, |ui| {
            for problem in notes {
                to = one(ui, board, now, problem, None, false).or(to.take());
            }
        });
    }
    ui.add_space(4.0);
    let text =
        dim(ui, if board.simulated.is_empty() { String::new() } else { format!("{} parts are simulated.", board.simulated) });
    ui.label(text);
    let parts = |lacks: &[Lack]| lacks.iter().map(|lack| lack.parts.len()).sum::<usize>();
    for (lacks, title, open) in [
        (&board.missing, format!("{} not in the library yet", count(parts(&board.missing), "part")), true),
        (&board.roughly, format!("{} only roughly", count(parts(&board.roughly), "part")), false),
    ] {
        if !lacks.is_empty() {
            egui::CollapsingHeader::new(title)
                .id_salt(open)
                .default_open(open)
                .show(ui, |ui| to = lacking(ui, lacks).or(to.take()));
        }
    }
    if let Some(to) = to {
        app.choose(Some(to));
    }
}

fn lacking(ui: &mut Ui, lacks: &[Lack]) -> Option<Thing> {
    let mut to = None;
    for lack in lacks {
        ui.horizontal_wrapped(|ui| {
            for part in &lack.parts {
                to = part_link(ui, part).or(to.take());
            }
            let why = if lack.why.is_empty() { String::new() } else { format!(". {}", lack.why) };
            let text = dim(ui, format!("{}{why}", lack.value));
            ui.label(text);
        });
    }
    to
}

/// A problem with what was measured, and links to the parts and nets it names. `own` is the one that is looked at already.
pub fn one(ui: &mut Ui, board: &Board, now: &Now, problem: &Problem, own: Option<&str>, is_here: bool) -> Option<Thing> {
    let c = theme::of(ui);
    let mut to = None;
    let start = ui.cursor().min;
    let back = ui.painter().add(egui::Shape::Noop);
    ui.horizontal_top(|ui| {
        let (field, _) = ui.allocate_exact_size(vec2(18.0, 21.0), Sense::hover());
        let (icon, colour) = match problem.weight {
            Weight::Error => (Icon::Error, c.error),
            Weight::Warning => (Icon::Warning, c.warning),
            Weight::Note => (Icon::Good, c.dim),
        };
        icons::draw(ui.painter(), Rect::from_center_size(field.center(), vec2(17.0, 17.0)), icon, colour);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(egui::Label::new(&problem.message).wrap().selectable(true));
            for (what, shows) in &problem.evidence {
                let text = dim(ui, format!("{what}: {shows}"));
                ui.add(egui::Label::new(text).wrap());
            }
            let parts: Vec<&String> = problem.parts.iter().filter(|part| Some(part.as_str()) != own).collect();
            let nets: Vec<&String> =
                problem.nets.iter().filter(|net| Some(net.as_str()) != own && board.net(net).is_some()).collect();
            if !parts.is_empty() || !nets.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for part in parts {
                        to = part_link(ui, part).or(to.take());
                    }
                    for net in nets {
                        to = net_link(ui, board, Some(net)).or(to.take());
                    }
                });
            }
            let index = now.problems.iter().position(|other| std::ptr::eq(other, problem));
            let after: Vec<&Problem> =
                now.problems.iter().filter(|other| other.cause.is_some() && other.cause == index).collect();
            if own.is_none() && !after.is_empty() {
                egui::CollapsingHeader::new(format!("{} more because of this", after.len())).id_salt(&problem.message).show(
                    ui,
                    |ui| {
                        for problem in after {
                            to = one(ui, board, now, problem, None, false).or(to.take());
                        }
                    },
                );
            }
        });
    });
    if is_here {
        let field = Rect::from_min_max(start, egui::pos2(ui.max_rect().right(), ui.cursor().top())).expand2(vec2(4.0, 1.0));
        ui.painter().set(back, egui::Shape::rect_filled(field, 4.0, c.hover));
    }
    ui.add_space(4.0);
    to
}
