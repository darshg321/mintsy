//! What is wrong with the board, worst first, and what the library does not know about it.
use crate::app::App;
use crate::glance::count;
use crate::icons::{self, Icon};
use crate::live::{Board, Lack, Now, Problem, Weight};
use crate::stage::Thing;
use crate::theme;
use crate::widgets::{dim, link, net_link, part_link};
use eframe::egui;
use egui::{Rect, Sense, Ui, vec2};
use serde_json::Value;

/// What somebody did with a problem.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Go(Thing),
    /// Do not count it for this board any more, or count it again.
    Ignore(Value, bool),
    Copy(String),
}
impl App {
    pub fn answer(&mut self, reply: Option<Reply>) {
        match reply {
            None => {}
            Some(Reply::Go(thing)) => self.choose(Some(thing)),
            Some(Reply::Copy(text)) => self.ctx.copy_text(text),
            Some(Reply::Ignore(problem, yes)) => {
                let mut list = self.kept("ignored").as_array().cloned().unwrap_or_default();
                let same = |entry: &Value| ["kind", "parts", "nets"].iter().all(|key| entry[*key] == problem[*key]);
                list.retain(|entry| !same(entry));
                if yes {
                    list.push(problem);
                }
                self.keep("ignored", list.clone().into());
                self.link.ignore(list);
            }
        }
    }
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    let mut to = None;
    let mut reply = None;
    let serious: Vec<&Problem> = now.serious().collect();
    if serious.is_empty() {
        let text = dim(ui, "Nothing wrong so far.");
        ui.label(text);
    }
    for problem in &serious {
        reply = one(ui, board, now, problem, None, app.problem.as_ref().is_some_and(|last| problem.is_still(last))).or(reply);
    }
    let notes: Vec<&Problem> =
        now.problems.iter().filter(|problem| problem.weight == Weight::Note && problem.cause.is_none()).collect();
    if !notes.is_empty() {
        egui::CollapsingHeader::new(count(notes.len(), "small note")).id_salt("notes").show(ui, |ui| {
            for problem in notes {
                reply = one(ui, board, now, problem, None, false).or(reply.take());
            }
        });
    }
    let ignored: Vec<&Problem> = now.problems.iter().filter(|problem| problem.ignored).collect();
    if !ignored.is_empty() {
        egui::CollapsingHeader::new(format!("{} ignored for this project", ignored.len())).id_salt("ignored").show(ui, |ui| {
            for problem in ignored {
                reply = one(ui, board, now, problem, None, false).or(reply.take());
                if link(ui, "Count it again").clicked() {
                    reply = Some(Reply::Ignore(problem.write(), false));
                }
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
    app.answer(reply.or(to.map(Reply::Go)));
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
pub fn one(ui: &mut Ui, board: &Board, now: &Now, problem: &Problem, own: Option<&str>, is_here: bool) -> Option<Reply> {
    let c = theme::of(ui);
    let mut to = None;
    let mut reply = None;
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
            let text = egui::RichText::new(&problem.message).color(if problem.ignored { c.dim } else { c.ink });
            let message = ui.add(egui::Label::new(text).wrap().sense(Sense::click()));
            if message.clicked()
                && let Some(thing) = place_of(problem)
            {
                to = Some(thing);
            }
            message.context_menu(|ui| {
                if ui.button(if problem.ignored { "Count it again" } else { "Ignore it for this project" }).clicked() {
                    reply = Some(Reply::Ignore(problem.write(), !problem.ignored));
                }
                if ui.button("Copy it").clicked() {
                    reply = Some(Reply::Copy(problem.message.clone()));
                }
            });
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
                            reply = one(ui, board, now, problem, None, false).or(reply.take());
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
    reply.or(to.map(Reply::Go))
}
/// The part or net that it is about.
pub fn place_of(problem: &Problem) -> Option<Thing> {
    let part = problem.parts.first().map(|part| Thing::part(part));
    part.or_else(|| problem.nets.first().cloned().map(Thing::Net))
}
