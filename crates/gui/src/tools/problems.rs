//! What is wrong with the board, worst first, and what the library does not know about it.
use super::{Tool, compared, feed};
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
    Open(Tool),
    /// The form of a command, filled in for this part.
    Describe(String),
    /// Do not count it for this board any more, or count it again.
    Ignore(Value, bool),
    Copy(String),
}
impl App {
    pub fn answer(&mut self, reply: Option<Reply>) {
        match reply {
            None => {}
            Some(Reply::Go(thing)) => self.choose(Some(thing)),
            Some(Reply::Open(tool)) => self.open(Some(tool)),
            Some(Reply::Describe(part)) => self.describe(&part),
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
    let mut reply = None;
    let serious: Vec<&Problem> = now.serious().collect();
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            compared::button(app, ui, board);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let says = if serious.is_empty() { "Nothing wrong so far.".into() } else { count(serious.len(), "problem") };
                let text = dim(ui, says);
                ui.label(text);
            });
        });
    });
    compared::show(app, ui, board);
    for problem in &serious {
        reply = one(ui, board, now, problem, None, app.problem.as_ref().is_some_and(|last| problem.is_still(last))).or(reply);
    }
    let is_note = |problem: &&Problem| problem.weight == Weight::Note && problem.until.is_none() && problem.cause.is_none();
    let (limits, notes): (Vec<&Problem>, Vec<&Problem>) = now.problems.iter().filter(is_note).partition(|note| note.is_limit());
    if !limits.is_empty() {
        egui::CollapsingHeader::new(format!("{} of BoardSim", count(limits.len(), "limit"))).id_salt("limits").show(ui, |ui| {
            for problem in limits {
                reply = one(ui, board, now, problem, None, false).or(reply.take());
            }
        });
    }
    if !notes.is_empty() {
        egui::CollapsingHeader::new(count(notes.len(), "small note")).id_salt("notes").show(ui, |ui| {
            for problem in notes {
                reply = one(ui, board, now, problem, None, false).or(reply.take());
            }
        });
    }
    let is_over = |problem: &&Problem| problem.until.is_some() && problem.weight > Weight::Note && !problem.ignored;
    let over: Vec<&Problem> = now.problems.iter().filter(is_over).collect();
    if !over.is_empty() {
        let list = egui::CollapsingHeader::new(format!("{} until something was changed", count(over.len(), "problem")));
        list.id_salt("over").show(ui, |ui| {
            for problem in over {
                let text = dim(ui, format!("Until {:.1} s", problem.until.unwrap_or_default()));
                ui.label(text);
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
            let list = egui::CollapsingHeader::new(title)
                .id_salt(open)
                .default_open(open)
                .show(ui, |ui| reply = lacking(ui, lacks, open).or(reply.take()));
            if open && std::mem::take(&mut app.shows_lacks) {
                list.header_response.scroll_to_me(Some(egui::Align::TOP));
            }
        }
    }
    app.answer(reply);
}

/// `is_missing`: the library has nothing for them, so somebody has to describe them.
fn lacking(ui: &mut Ui, lacks: &[Lack], is_missing: bool) -> Option<Reply> {
    let mut to = None;
    let mut describe = None;
    if is_missing {
        let text = dim(ui, "They do nothing on this board. Everything else runs around them.");
        ui.label(text);
    }
    for lack in lacks {
        ui.horizontal_wrapped(|ui| {
            for part in &lack.parts {
                to = part_link(ui, part).or(to.take());
            }
            let text = dim(ui, lack.says());
            ui.label(text);
            if let Some(first) = lack.parts.first().filter(|_| is_missing)
                && link(ui, "Describe it").on_hover_text("Makes an entry for it in your own library, from its symbol").clicked()
            {
                describe = Some(Reply::Describe(first.clone()));
            }
        });
    }
    describe.or(to.map(Reply::Go))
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
            Weight::Note if problem.is_limit() => (Icon::Limit, c.dim),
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
            for course in &problem.courses {
                let title = format!("Voltage at {}", course.at);
                egui::CollapsingHeader::new(&title).id_salt((&problem.message, &course.at)).default_open(own.is_some()).show(
                    ui,
                    |ui| {
                        crate::plot::course(ui, course.step_ns, &course.volts, &title);
                    },
                );
            }
            if feed::is_unfed(problem) && link(ui, "Give it power").clicked() {
                reply = Some(Reply::Open(Tool::Power));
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
