//! The list that everything is found in: parts, nets and pins with one key, everything that can be done with another. A
//! command that has no place of its own in the window gets a form here, made from the table of commands.
use crate::app::App;
use crate::glance::{plain, volts};
use crate::keys::{Action, DEEDS};
use crate::link::Asked;
use crate::live::{Board, Now, Weight};
use crate::stage::Thing;
use crate::theme;
use crate::widgets::{cut_label, dim, mono, row};
use control::commands::{all, find};
use control::{Command, Kind, text};
use eframe::egui;
use egui::{Align, Button, ComboBox, Frame, Key, Layout, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui, pos2, vec2};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const WIDE: f32 = 700.0;
/// Lines that are in sight at once, and those that are kept at all.
const LINES: f32 = 13.0;
const MOST: usize = 200;

pub enum Palette {
    Things(Search),
    Commands(Search),
    Form(Form),
    Keys(Option<Action>),
}

#[derive(Default)]
pub struct Search {
    text: String,
    at: usize,
    /// For the text that it was found with.
    found: Option<(String, Vec<Hit>)>,
}

#[derive(Debug, Clone)]
struct Hit {
    title: String,
    about: String,
    /// At the right: what it is, or the key for it.
    kind: String,
    to: To,
}
#[derive(Debug, Clone)]
enum To {
    Thing(Thing),
    Do(Action),
    Command(&'static str),
}

/// The fields of a command, and what came of it.
pub struct Form {
    command: &'static Command,
    texts: BTreeMap<&'static str, String>,
    flags: BTreeMap<&'static str, bool>,
    asked: Option<Asked>,
    answer: Option<Result<String, String>>,
    is_new: bool,
}

impl Palette {
    pub fn things() -> Self {
        Self::Things(Search::default())
    }
    pub fn commands() -> Self {
        Self::Commands(Search::default())
    }
    pub const fn keys() -> Self {
        Self::Keys(None)
    }
    /// The form of a command. Falls back to the list if there is none of that name.
    pub fn form(name: &str) -> Self {
        find(name).map_or_else(Self::commands, |command| {
            Self::Form(Form { command, texts: BTreeMap::new(), flags: BTreeMap::new(), asked: None, answer: None, is_new: true })
        })
    }
}

/// Draws what is open, over everything else.
pub fn show(app: &mut App, ui: &mut Ui) {
    let Some(mut palette) = app.palette.take() else { return };
    let c = theme::of(ui);
    let window = ui.content_rect();
    let wide = WIDE.min(window.width() - 40.0);
    let area = egui::Area::new(egui::Id::unique("palette"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(window.center().x - wide / 2.0, window.top() + theme::TITLE_HEIGHT + 24.0))
        .constrain(true);
    let mut stays = true;
    let mut next = None;
    let shown = area.show(ui, |ui| {
        Frame::popup(ui.style()).fill(c.panel).inner_margin(Margin::same(6)).show(ui, |ui| {
            ui.set_width(wide - 12.0);
            ui.set_max_height(window.height() - 140.0);
            match &mut palette {
                Palette::Things(search) => stays = search.show(app, ui, false, &mut next),
                Palette::Commands(search) => stays = search.show(app, ui, true, &mut next),
                Palette::Form(form) => form.show(app, ui),
                Palette::Keys(waiting) => keys(app, ui, waiting),
            }
        });
    });
    let elsewhere = ui.input(|input| {
        input.pointer.any_pressed() && input.pointer.interact_pos().is_some_and(|at| !shown.response.rect.contains(at))
    });
    let has_popup = egui::Popup::is_any_open(ui);
    let is_left = elsewhere && !has_popup;
    if app.palette.is_none() {
        app.palette = next.or_else(|| (stays && !is_left).then_some(palette));
    }
}

impl Search {
    /// Returns whether the list stays open.
    fn show(&mut self, app: &mut App, ui: &mut Ui, commands: bool, next: &mut Option<Palette>) -> bool {
        let hint = if commands { "What to do" } else { "Part, net or pin" };
        let (up, down, enter) = ui.input_mut(|input| {
            let mut pressed = |key| input.consume_key(egui::Modifiers::NONE, key);
            (pressed(Key::ArrowUp), pressed(Key::ArrowDown), pressed(Key::Enter))
        });
        let field = ui.add(
            TextEdit::singleline(&mut self.text)
                .hint_text(hint)
                .desired_width(f32::INFINITY)
                .frame(Frame::NONE)
                .margin(Margin::symmetric(6, 5)),
        );
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
        field.request_focus();
        let line = ui.cursor().top();
        ui.painter().hline(ui.max_rect().x_range().expand(6.0), line, Stroke::new(1.0, theme::of(ui).line));
        ui.add_space(5.0);
        if self.found.as_ref().is_none_or(|(text, _)| *text != self.text) {
            let hits = if commands {
                all_commands(app)
            } else {
                app.board.as_ref().map_or_else(Vec::new, |board| things(board, &app.now))
            };
            self.found = Some((self.text.clone(), best(hits, &self.text)));
            self.at = 0;
        }
        let Some((_, found)) = &self.found else { return true };
        if found.is_empty() {
            let text = dim(ui, "Nothing has that name.");
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label(text)
            });
            return true;
        }
        let count = found.len();
        self.at = match (up, down) {
            (true, _) => (self.at + count - 1) % count,
            (_, true) => (self.at + 1) % count,
            _ => self.at.min(count - 1),
        };
        let mut chosen = enter.then_some(self.at);
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().max_height(LINES * theme::ROW).auto_shrink([false, true]).show(ui, |ui| {
            for (index, hit) in found.iter().enumerate() {
                let response = row(ui, &format!("{} {}", hit.title, hit.about), index == self.at, |ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let kind = dim(ui, &hit.kind);
                        ui.label(kind);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.label(&hit.title);
                            let about = dim(ui, &hit.about);
                            cut_label(ui, about);
                        });
                    });
                });
                if index == self.at && (up || down) {
                    response.scroll_to_me(None);
                }
                if response.clicked() {
                    chosen = Some(index);
                }
            }
        });
        let Some(hit) = chosen.and_then(|chosen| found.get(chosen)) else { return true };
        match hit.to.clone() {
            To::Thing(thing) => app.choose(Some(thing)),
            To::Do(Action::Commands) => *next = Some(Palette::commands()),
            To::Do(action) => {
                app.act(action, true);
                if action == Action::Press {
                    app.act(action, false);
                }
                *next = app.palette.take();
            }
            To::Command(name) => *next = Some(Palette::form(name)),
        }
        false
    }
}

fn all_commands(app: &App) -> Vec<Hit> {
    let (board, now) = (app.board.as_ref(), &app.now);
    let always = [Action::Load, Action::Theme, Action::Keys, Action::Larger, Action::Smaller, Action::UsualSize];
    let fits = |action: Action| match (action, board) {
        (Action::Commands | Action::Close, _) => false,
        (Action::Open(tool), Some(board)) => tool.is_offered(board, now),
        _ => board.is_some() || always.contains(&action),
    };
    let deeds = DEEDS.iter().filter(|deed| fits(deed.action));
    let deeds = deeds.map(|deed| Hit {
        title: deed.name.into(),
        about: deed.about.into(),
        kind: app.keys.words(deed.action),
        to: To::Do(deed.action),
    });
    let commands = all().iter().map(|command| Hit {
        title: command.name.into(),
        about: command.about.into(),
        kind: "command".into(),
        to: To::Command(command.name),
    });
    deeds.chain(commands).collect()
}

fn things(board: &Board, now: &Now) -> Vec<Hit> {
    let hit = |title: &str, about: String, kind: &str, thing: Thing| Hit {
        title: title.into(),
        about,
        kind: kind.into(),
        to: To::Thing(thing),
    };
    let parts = board.spec.parts.iter().map(|part| {
        hit(&part.reference, part.value.clone(), if part.external { "plug" } else { "part" }, Thing::part(&part.reference))
    });
    let lacking = board.missing.iter().flat_map(|lack| {
        lack.parts
            .iter()
            .filter(|part| board.part(part).is_none())
            .map(|part| hit(part, lack.value.clone(), "not simulated", Thing::part(part)))
    });
    let nets = board
        .spec
        .nets
        .iter()
        .enumerate()
        .map(|(index, net)| hit(plain(net), volts(now.volts(index)), "net", Thing::Net(net.clone())));
    let problems = now.problems.iter().filter(|problem| problem.weight > Weight::Note).filter_map(|problem| {
        let thing =
            problem.parts.first().map(|part| Thing::part(part)).or_else(|| problem.nets.first().cloned().map(Thing::Net))?;
        Some(hit(&problem.message, String::new(), "problem", thing))
    });
    let settings = board.settings.iter().flat_map(|(part, settings)| {
        settings.iter().map(|setting| hit(&setting.name, part.clone(), "setting", Thing::part(part)))
    });
    let pins = board.spec.parts.iter().flat_map(|part| {
        part.pins.iter().filter_map(|pin| {
            let net = plain(pin.net.as_ref()?);
            let about = if pin.name == pin.number { net.to_owned() } else { format!("{} {net}", pin.name) };
            let thing = Thing::Part { name: part.reference.clone(), pad: Some(pin.number.clone()) };
            Some(hit(&format!("{}.{}", part.reference, pin.number), about, "pin", thing))
        })
    });
    parts.chain(lacking).chain(nets).chain(problems).chain(settings).chain(pins).collect()
}

/// The best first. Without a text everything in its own order.
fn best(hits: Vec<Hit>, text: &str) -> Vec<Hit> {
    let wanted = text.trim().to_lowercase();
    if wanted.is_empty() {
        return hits.into_iter().filter(|hit| hit.kind != "pin").take(MOST).collect();
    }
    let mut ranked: Vec<(i32, Hit)> = hits
        .into_iter()
        .filter_map(|hit| {
            // a chip has more pins than anybody wants to see first
            let less = if hit.kind == "pin" { 40 } else { 0 };
            let title = score(&wanted, &hit.title);
            let about =
                || score(&wanted, &hit.about).filter(|_| hit.about.to_lowercase().contains(&wanted)).map(|score| score / 4 - 60);
            Some((title.or_else(about)? - less, hit))
        })
        .collect();
    ranked.sort_by(|(a, x), (b, y)| {
        b.cmp(a).then_with(|| x.title.len().cmp(&y.title.len())).then_with(|| crate::list::by_number(&x.title, &y.title))
    });
    ranked.into_iter().take(MOST).map(|(_, hit)| hit).collect()
}

/// How well the letters of `wanted`, in their order, fit a name: best in one piece and at the start of a word. `None`: they are
/// not all in it.
fn score(wanted: &str, name: &str) -> Option<i32> {
    let lower = name.to_lowercase();
    if lower == wanted {
        return Some(1000);
    }
    let letters: Vec<char> = lower.chars().collect();
    let is_start = |at: usize| {
        at == 0 || !letters[at - 1].is_alphanumeric() || letters[at].is_ascii_digit() != letters[at - 1].is_ascii_digit()
    };
    let mut sum = 0;
    let mut last: Option<usize> = None;
    for letter in wanted.chars().filter(|letter| !letter.is_whitespace()) {
        let from = last.map_or(0, |last| last + 1);
        let mut places = (from..letters.len()).filter(|at| letters[*at] == letter);
        let first = places.clone().next()?;
        // the next letter if it fits, else the start of a word, else wherever it comes first
        let at = if last.is_some() && first == from { first } else { places.find(|at| is_start(*at)).unwrap_or(first) };
        sum += if last.is_some() && at == from {
            14
        } else if is_start(at) {
            10
        } else {
            1
        };
        sum -= i32::try_from((at - from).min(12)).unwrap_or(12) / 2;
        last = Some(at);
    }
    let whole = if lower.starts_with(wanted) {
        60
    } else if lower.contains(wanted) {
        30
    } else {
        0
    };
    // letters strewn over a long sentence are no match
    (whole > 0 || sum >= 5 * wanted.chars().count() as i32).then_some(sum + whole - (letters.len() as i32 / 8).min(12))
}

// ---- a form for a command -------------------------------------------------------------------------------------------------
/// A question that needs nothing more is asked at once; what changes the board waits for a click.
fn is_question(command: &Command) -> bool {
    let asks = ["What", "List", "How", "Everything", "Serial ports", "USB"];
    command.args.iter().all(|arg| !arg.needed) && asks.iter().any(|start| command.about.starts_with(start))
}
/// What was typed, as the kind of value that the argument wants.
fn read(kind: Kind, typed: &str) -> Value {
    match kind {
        Kind::Texts => typed.split([',', '\n']).map(str::trim).filter(|text| !text.is_empty()).collect(),
        Kind::Table if !typed.starts_with('{') => {
            let pairs = typed.split_whitespace().filter_map(|pair| pair.split_once('='));
            let value = |text: &str| if text.contains(',') { text.split(',').collect() } else { Kind::Any.read(text) };
            pairs.map(|(name, text)| (name.to_owned(), value(text))).collect::<Map<_, _>>().into()
        }
        _ => kind.read(typed),
    }
}

impl Form {
    fn show(&mut self, app: &mut App, ui: &mut Ui) {
        if let Some(answer) = self.asked.as_ref().and_then(Asked::take) {
            self.asked = None;
            self.answer = Some(answer.map(|mut value| {
                // a picture is shown as one, and nobody reads a sound
                for key in ["png_base64", "wav_base64"] {
                    value.as_object_mut().map(|fields| fields.remove(key));
                }
                text::render(&value)
            }));
        }
        let c = theme::of(ui);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.label(RichText::new(self.command.name).font(theme::strong()));
            let about = dim(ui, self.command.about);
            cut_label(ui, about).on_hover_text(self.command.about);
        });
        ui.add_space(4.0);
        let mut goes = std::mem::take(&mut self.is_new) && is_question(self.command);
        let is_first = !goes && self.texts.is_empty();
        Frame::NONE.inner_margin(Margin::symmetric(4, 0)).show(ui, |ui| {
            for (index, arg) in self.command.args.iter().enumerate() {
                if arg.kind == Kind::Flag {
                    ui.checkbox(self.flags.entry(arg.name).or_default(), arg.name.replace('_', " ")).on_hover_text(arg.about);
                    continue;
                }
                ui.horizontal(|ui| {
                    let name = RichText::new(arg.name.replace('_', " ")).color(if arg.needed { c.ink } else { c.dim });
                    let (field, _) = ui.allocate_exact_size(vec2(100.0, theme::ROW), egui::Sense::hover());
                    ui.put(field, egui::Label::new(name).halign(Align::Min)).on_hover_text(arg.about);
                    let typed = self.texts.entry(arg.name).or_default();
                    if let Kind::One(choices) = arg.kind {
                        ComboBox::from_id_salt(arg.name)
                            .selected_text(if typed.is_empty() { "Choose" } else { typed.as_str() })
                            .show_ui(ui, |ui| {
                                for choice in choices {
                                    ui.selectable_value(typed, (*choice).to_owned(), *choice);
                                }
                            });
                        return;
                    }
                    let hint = match arg.kind {
                        Kind::Table => format!("NAME=VALUE NAME=VALUE. {}", arg.about),
                        Kind::Texts => format!("several with commas. {}", arg.about),
                        _ => arg.about.to_owned(),
                    };
                    let field = ui.add(TextEdit::singleline(typed).hint_text(hint).desired_width(f32::INFINITY));
                    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, arg.name));
                    if is_first && index == 0 {
                        field.request_focus();
                    }
                    if field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                        goes = true;
                    }
                    suggest(app, &field, arg.name, typed);
                });
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let busy = self.asked.is_some();
            let button = Button::new(if busy { "Working" } else { "Do it" }).fill(c.chosen);
            goes |= ui.add_enabled(!busy, button).clicked();
        });
        if goes && self.asked.is_none() {
            let texts = self.command.args.iter().filter_map(|arg| {
                let typed = self.texts.get(arg.name)?.trim();
                (!typed.is_empty()).then(|| (arg.name.to_owned(), read(arg.kind, typed)))
            });
            let flags = self.flags.iter().filter(|(_, on)| **on).map(|(name, _)| ((*name).to_owned(), Value::Bool(true)));
            let given: Map<String, Value> = texts.chain(flags).collect();
            self.answer = None;
            self.asked = Some(app.link.ask(self.command.name, given.into()));
        }
        let Some(answer) = &self.answer else { return };
        crate::widgets::rule(ui);
        let (text, colour) = match answer {
            Ok(text) if text.trim().is_empty() => ("Done.", c.dim),
            Ok(text) => (text.trim_end(), c.ink),
            Err(error) => (error.as_str(), c.error),
        };
        ScrollArea::both().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.add(egui::Label::new(mono(text).color(colour)).selectable(true).extend());
        });
        if self.command.name == "screen" && answer.is_ok() {
            let part = self.texts.get("part").filter(|part| !part.is_empty()).or_else(|| app.now.screens.keys().next());
            if let Some(part) = part {
                let (field, _) = ui.allocate_exact_size(vec2(ui.available_width(), 300.0), egui::Sense::hover());
                app.stage.show_picture(ui, part, field);
            }
        }
    }
}

/// Names of parts and nets that go on as it was typed.
fn suggest(app: &App, field: &egui::Response, arg: &str, typed: &mut String) {
    let Some(board) = &app.board else { return };
    let last = typed.rsplit(',').next().unwrap_or_default().trim().to_lowercase();
    let parts = || board.spec.parts.iter().map(|part| part.reference.as_str());
    let nets = || board.spec.nets.iter().map(String::as_str);
    let names: Vec<&str> = match arg {
        "part" | "processor" | "about" => parts().collect(),
        "net" | "nets" | "at" | "against" => nets().chain(parts()).collect(),
        _ => return,
    };
    let fits = |name: &&&str| plain(name).to_lowercase().starts_with(&last) && plain(name).to_lowercase() != last;
    let found: Vec<&&str> = names.iter().filter(fits).take(7).collect();
    let is_open = (field.has_focus() || field.lost_focus()) && !last.is_empty() && !found.is_empty();
    egui::Popup::from_response(field).open(is_open).gap(2.0).show(|ui| {
        ui.set_min_width(180.0);
        for name in found {
            if ui.add(Button::new(plain(name))).clicked() {
                let kept = typed.rfind(',').map_or(0, |comma| comma + 1);
                typed.truncate(kept);
                typed.push_str(if kept > 0 { " " } else { "" });
                typed.push_str(name);
                field.request_focus();
            }
        }
    });
}

// ---- the keys ---------------------------------------------------------------------------------------------------------------
/// Every key, to give it another one: click a line, then press the key.
fn keys(app: &mut App, ui: &mut Ui, waiting: &mut Option<Action>) {
    let mut changed = false;
    if let Some(action) = *waiting {
        let pressed = ui.input_mut(|input| {
            let found = input.events.iter().find_map(|event| match event {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some(crate::keys::Press::new(*key, *modifiers)),
                _ => None,
            });
            input.events.clear();
            found
        });
        if let Some(press) = pressed {
            *waiting = None;
            match press.key {
                Key::Escape => {}
                Key::Delete | Key::Backspace => app.keys.set(action, None),
                _ => app.keys.set(action, Some(press)),
            }
            changed = true;
        }
    }
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(RichText::new("Keys").font(theme::strong()));
        let text = dim(ui, "Click a line, then press its new key. Delete takes it away, Escape leaves it.");
        ui.label(text);
    });
    ui.add_space(4.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    ScrollArea::vertical().max_height(18.0 * theme::ROW).auto_shrink([false, true]).show(ui, |ui| {
        for deed in DEEDS {
            let is_waiting = *waiting == Some(deed.action);
            let words = if is_waiting { "Press a key".to_owned() } else { app.keys.all(deed.action) };
            let response = row(ui, &format!("{} {words}", deed.name), is_waiting, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let words = if is_waiting { RichText::new(words).color(theme::of(ui).accent) } else { dim(ui, words) };
                    ui.label(words);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| cut_label(ui, deed.name.into()));
                });
            });
            if response.clicked() {
                *waiting = if is_waiting { None } else { Some(deed.action) };
            }
        }
    });
    ui.add_space(4.0);
    if ui.add(Button::new("The usual keys again")).clicked() {
        app.keys.reset();
        changed = true;
    }
    if changed {
        app.shelf.keep_keys(app.keys.own());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn letters_in_order_find_a_name() {
        let hit = |title: &str| Hit { title: title.into(), about: String::new(), kind: "net".into(), to: To::Command("run") };
        let order = |text: &str, titles: &[&str]| {
            best(titles.iter().map(|title| hit(title)).collect(), text).into_iter().map(|hit| hit.title).collect::<Vec<_>>()
        };
        assert_eq!(order("u1", &["U10", "+U15V", "U1", "GYRO_1"]), ["U1", "U10", "+U15V"]);
        assert_eq!(order("spiclk", &["SPI1_MISO", "SPI1_CLK", "Net-(U4-VDDA)"]), ["SPI1_CLK"]);
        assert_eq!(order("scl", &["DISCHARGE_LINE", "I2C1_SCL", "SCL"]), ["SCL", "I2C1_SCL", "DISCHARGE_LINE"]);
        assert_eq!(order("tbo", &["Turn the board over", "Take all power away and back"]), ["Turn the board over"]);
        assert_eq!(order("xyz", &["U1"]), [] as [std::string::String; 0]);
    }

    #[test]
    fn typed_words_become_what_the_command_wants() {
        assert_eq!(read(Kind::Texts, "SCL, SDA"), json!(["SCL", "SDA"]));
        assert_eq!(read(Kind::Number, "0.5"), json!(0.5));
        assert_eq!(
            read(Kind::Table, "VBUS=J1.A4 GND=J1.A1,J1.A12 volts=5"),
            json!({ "VBUS": "J1.A4", "GND": ["J1.A1", "J1.A12"], "volts": 5 })
        );
        assert_eq!(read(Kind::Table, "{\"a\": 1}"), json!({ "a": 1 }));
    }

    #[test]
    fn only_questions_are_asked_without_a_click() {
        let asks = |name: &str| is_question(find(name).unwrap());
        assert!(asks("board") && asks("findings") && asks("sessions") && asks("usb"));
        assert!(!asks("reset") && !asks("stop") && !asks("usb connect") && !asks("repair") && !asks("net") && !asks("pause"));
    }
}
