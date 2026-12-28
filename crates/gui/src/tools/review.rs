//! What the review says about the layout: what matters on this board, what is fine, and which common advice does not count here.
//! While it is open, the places it speaks of are marked on the board.
use crate::app::App;
use crate::glance::{count, plain};
use crate::icons::{self, Icon};
use crate::link::{Asked, Link};
use crate::live::Board;
use crate::shape::Point;
use crate::stage::{Note, Thing};
use crate::theme;
use crate::widgets::{dim, link, mono, net_link, part_link};
use eframe::egui;
use egui::{Align, Button, CollapsingHeader, ComboBox, Label, Layout, Rect, RichText, ScrollArea, Sense, Ui, vec2};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Serious,
    Worth,
    Minor,
    /// Often advised, but it does not matter on this board.
    NotHere,
    Fine,
}
impl Verdict {
    fn read(word: &Value) -> Self {
        match word.as_str() {
            Some("serious") => Self::Serious,
            Some("worth") => Self::Worth,
            Some("not_here") => Self::NotHere,
            Some("fine") => Self::Fine,
            _ => Self::Minor,
        }
    }
    const fn is_advice(self) -> bool {
        matches!(self, Self::Serious | Self::Worth | Self::Minor)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    /// On the picture of the board. A remark about the board as a whole has none.
    at: Option<Point>,
    /// The side, for what is only on one.
    back: Option<bool>,
    parts: Vec<String>,
    nets: Vec<String>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Remark {
    pub verdict: Verdict,
    area: String,
    title: String,
    reason: String,
    /// What it is, and how much.
    found: Option<(String, String)>,
    counts: Option<(String, String)>,
    improve: String,
    sure: &'static str,
    source: String,
    places: Vec<Place>,
    /// Of all places, also those that are not listed.
    count: usize,
}

#[derive(Debug, Default)]
struct Reads {
    decision: String,
    remarks: Vec<Remark>,
    assumed: Vec<String>,
    not_judged: Vec<String>,
    open: Vec<Open>,
    /// Amperes that somebody has stated, by part or net.
    stated: Vec<(String, f64)>,
}

/// A part whose current nobody knows.
#[derive(Debug, Clone, PartialEq)]
struct Open {
    part: String,
    net: String,
    /// "carries 2.1 A"
    carries: String,
}
impl Open {
    fn read(own: &Value) -> Self {
        let carries = own["carries"]
            .as_f64()
            .map(|amps| format!("copper for {} A", if amps < 10.0 { format!("{amps:.1}") } else { format!("{amps:.0}") }));
        Self { part: text(&own["part"]), net: text(&own["net"]), carries: carries.unwrap_or_default() }
    }
}

#[derive(Debug, Default)]
pub struct Review {
    /// The board that it is about, as it was built.
    of: Option<(String, u64)>,
    asked: Option<Asked>,
    makers_asked: Option<Asked>,
    /// What `maker` takes, and what people say.
    makers: Vec<(String, String)>,
    maker: String,
    reads: Option<Reads>,
    trouble: Option<String>,
    report: Option<Asked>,
    /// The remark that is open.
    here: Option<usize>,
    /// What somebody is typing for a part, in amperes.
    typed: BTreeMap<String, String>,
}

fn texts(list: &Value) -> Vec<String> {
    list.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}
fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}
/// "narrowest track" and "0.1 mm"
fn number(number: &Value) -> Option<(String, String)> {
    let value = number["value"].as_f64()?;
    // three digits that count, and no zeros at the end
    let digits = (2 - value.abs().max(1e-9).log10().floor() as i32).clamp(0, 6) as usize;
    let shown = format!("{value:.digits$}");
    let shown = if shown.contains('.') { shown.trim_end_matches('0').trim_end_matches('.') } else { &shown };
    let unit = number["unit"].as_str().unwrap_or_default();
    Some((text(&number["what"]), format!("{shown} {unit}").trim_end().to_owned()))
}
fn area_name(word: &str) -> String {
    let name = match word {
        "supplies" => "Supplies and decoupling",
        "heat" => "Currents and heat",
        "signals" => "Fast signals and pairs",
        "radiation" => "Radiation and return paths",
        "radio" => "Radio and antennas",
        "analog" => "Analog and references",
        "voltage" => "Voltages and distances",
        "mechanics" => "Connectors and mechanics",
        "test" => "Test and repair",
        "making" => "Making the board",
        other => {
            let mut letters = other.chars();
            return letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect());
        }
    };
    name.to_owned()
}

impl Remark {
    /// `origin`: where the picture of the board begins, in the coordinates of its file.
    fn read(remark: &Value, [left, top]: [f64; 2]) -> Self {
        let place = |place: &Value| {
            let (x, y, layer) = (place["x"].as_f64(), place["y"].as_f64(), place["layer"].as_str().unwrap_or_default());
            let is_nowhere = layer.is_empty() && x == Some(0.0) && y == Some(0.0);
            Place {
                at: x.zip(y).filter(|_| !is_nowhere).map(|(x, y)| [(x - left) as f32, (y - top) as f32]),
                back: match layer {
                    "B" => Some(true),
                    "F" => Some(false),
                    layer if layer.starts_with("B.") => Some(true),
                    layer if layer.starts_with("F.") => Some(false),
                    _ => None,
                },
                parts: texts(&place["parts"]),
                nets: texts(&place["nets"]),
            }
        };
        let places: Vec<Place> = remark["places"].as_array().into_iter().flatten().map(place).collect();
        Self {
            verdict: Verdict::read(&remark["verdict"]),
            area: area_name(remark["area"].as_str().unwrap_or_default()),
            title: text(&remark["title"]),
            reason: text(&remark["reason"]),
            found: number(&remark["found"]),
            counts: number(&remark["counts"]),
            improve: text(&remark["improve"]),
            sure: match remark["sure"].as_str() {
                Some("certain") => "",
                Some("likely") => "Likely",
                _ => "A rough number",
            },
            source: text(&remark["source"]),
            count: remark["count"].as_u64().map_or(places.len(), |count| count as usize),
            places,
        }
    }
}

impl Review {
    /// `kept`: who makes the boards of this project, if somebody has chosen that.
    fn catch_up(&mut self, app_link: &Link, board: &Board, kept: &Value) {
        let key = (board.name.clone(), board.generation);
        if self.of.as_ref() != Some(&key) {
            *self = Self { of: Some(key), maker: text(kept), ..Self::default() };
            self.makers_asked = Some(app_link.ask("makers", json!({})));
            self.ask(app_link);
        }
        if let Some(answer) = self.makers_asked.as_ref().and_then(Asked::take) {
            self.makers_asked = None;
            if let Ok(answer) = answer {
                let makers = answer["makers"].as_array().into_iter().flatten();
                let usable = makers.filter(|maker| maker["title"].is_string());
                self.makers = usable.map(|maker| (text(&maker["name"]), text(&maker["title"]))).collect();
                if self.maker.is_empty() {
                    self.maker = text(&answer["usual"]);
                }
            }
        }
        if let Some(answer) = self.asked.as_ref().and_then(Asked::take) {
            self.asked = None;
            (self.reads, self.trouble) = match answer {
                Ok(answer) => {
                    let remarks = answer["remarks"].as_array().into_iter().flatten();
                    let remarks = remarks.map(|remark| Remark::read(remark, board.picture.origin)).collect();
                    let (assumed, not_judged) = (texts(&answer["assumed"]), texts(&answer["not_judged"]));
                    let open = answer["open"].as_array().into_iter().flatten();
                    // what a regulator passes on is known as soon as the others are
                    let open = open.filter(|own| own["passes_on"] != true).map(Open::read).collect();
                    let stated = answer["stated"].as_object().into_iter().flatten();
                    let stated = stated.filter_map(|(name, amps)| Some((name.clone(), amps.as_f64()?))).collect();
                    (Some(Reads { decision: text(&answer["decision"]), remarks, assumed, not_judged, open, stated }), None)
                }
                Err(error) => (None, Some(error)),
            };
        }
    }
    fn ask(&mut self, link: &Link) {
        self.ask_with(link, None);
    }
    /// `amps`: a current that somebody has stated just now, like "U2:/5V=4", or "U2:/5V=" to forget it.
    fn ask_with(&mut self, link: &Link, amps: Option<String>) {
        self.here = None;
        let mut given = json!({ "full": true });
        // a board that is not saved has no project to keep them
        let stated = self.reads.iter().flat_map(|reads| &reads.stated).map(|(name, amps)| format!("{name}={amps}"));
        let amps: Vec<String> = stated.chain(amps).collect();
        if !amps.is_empty() {
            given["amps"] = json!(amps);
        }
        if !self.maker.is_empty() {
            given["maker"] = json!(self.maker);
        }
        self.asked = Some(link.ask("review", given));
    }
    /// The same review as one page.
    fn for_report(&self, file: &std::path::Path) -> Value {
        let stated = self.reads.iter().flat_map(|reads| &reads.stated).map(|(name, amps)| format!("{name}={amps}"));
        json!({ "report": file, "maker": self.maker, "amps": stated.collect::<Vec<_>>() })
    }
    /// What is marked on the board: every place that costs something, and those of the remark that is open.
    pub fn notes(&self) -> Vec<Note> {
        let remarks = self.reads.iter().flat_map(|reads| reads.remarks.iter().enumerate());
        let mut notes: Vec<Note> = Vec::new();
        for (index, remark) in remarks {
            let is_here = self.here == Some(index);
            if !is_here && !matches!(remark.verdict, Verdict::Serious | Verdict::Worth) {
                continue;
            }
            let places = remark.places.iter().filter_map(|place| Some((place.at?, place.back)));
            notes.extend(places.map(|(at, back)| Note {
                at,
                back,
                is_here,
                is_serious: remark.verdict == Verdict::Serious,
                says: remark.title.clone(),
                remark: index,
            }));
        }
        // the open one is on top of the others
        notes.sort_by_key(|note| note.is_here);
        notes
    }
    pub fn open(&mut self, remark: usize) {
        self.here = Some(remark);
    }
}

/// Where somebody wants to go.
enum Way {
    Toggle(usize),
    To(Point, Option<bool>),
    Thing(Thing),
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board) {
    let kept = app.kept("maker").clone();
    app.review.catch_up(&app.link, board, &kept);
    let c = theme::of(ui);
    head(app, ui);
    if let Some(trouble) = &app.review.trouble {
        ui.add(Label::new(RichText::new(trouble).color(c.error)).wrap().selectable(true));
        return;
    }
    let Some(reads) = &app.review.reads else {
        let text = dim(ui, "Reading the board. A dense one takes some seconds.");
        ui.label(text);
        return;
    };
    let here = app.review.here;
    let mut way = None;
    let mut states = None;
    let mut typed = std::mem::take(&mut app.review.typed);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let of = |wanted: fn(Verdict) -> bool| {
            reads.remarks.iter().enumerate().filter(move |(_, remark)| wanted(remark.verdict)).collect::<Vec<_>>()
        };
        let (advice, not_here, fine) =
            (of(Verdict::is_advice), of(|verdict| verdict == Verdict::NotHere), of(|verdict| verdict == Verdict::Fine));
        // if nothing but these stands between the board and a verdict, they come first
        let has_currents = !(reads.open.is_empty() && reads.stated.is_empty());
        let is_first = reads.decision == "unsure";
        let mut ask_currents = |ui: &mut Ui, way: &mut Option<Way>| {
            CollapsingHeader::new("Currents that nobody knows").default_open(is_first).show(ui, |ui| {
                states = currents(ui, reads, &mut typed, way);
            });
        };
        if is_first && has_currents {
            ask_currents(ui, &mut way);
        }
        if advice.is_empty() {
            let text = dim(ui, "Nothing on this board needs a change.");
            ui.label(text);
        }
        for (index, remark) in advice {
            way = one(ui, board, index, remark, here == Some(index)).or(way.take());
        }
        for (title, list, open) in [
            (format!("Often advised, does not matter here: {}", not_here.len()), not_here, true),
            (format!("Fine: {}", fine.len()), fine, false),
        ] {
            if !list.is_empty() {
                CollapsingHeader::new(title).id_salt(open).default_open(open).show(ui, |ui| {
                    for (index, remark) in list {
                        way = one(ui, board, index, remark, here == Some(index)).or(way.take());
                    }
                });
            }
        }
        if !is_first && has_currents {
            ask_currents(ui, &mut way);
        }
        for (title, list) in [("What was assumed", &reads.assumed), ("What is not judged", &reads.not_judged)] {
            if !list.is_empty() {
                CollapsingHeader::new(title).show(ui, |ui| {
                    for line in list {
                        let text = dim(ui, line);
                        ui.add(Label::new(text).wrap());
                    }
                });
            }
        }
    });
    app.review.typed = typed;
    if let Some(amps) = states {
        app.review.ask_with(&app.link, Some(amps));
    }
    match way {
        None => {}
        Some(Way::Toggle(index)) => app.review.here = (here != Some(index)).then_some(index),
        Some(Way::To(at, back)) => app.stage.go_to(at, back, board),
        Some(Way::Thing(thing)) => app.choose(Some(thing)),
    }
}

/// Parts whose current nobody knows, each with a field to state it. Gives what was stated, like "U2=4".
fn currents(ui: &mut Ui, reads: &Reads, typed: &mut BTreeMap<String, String>, way: &mut Option<Way>) -> Option<String> {
    /// Boards with many plugs have dozens.
    const MOST: usize = 12;
    let mut states = None;
    for (name, amps) in &reads.stated {
        ui.horizontal(|ui| {
            ui.label(mono(format!("{name}  {amps} A")));
            if link(ui, "Forget").clicked() {
                states = Some(format!("{name}="));
            }
        });
    }
    for own in reads.open.iter().take(MOST) {
        ui.horizontal(|ui| {
            *way = part_link(ui, &own.part).map(Way::Thing).or(way.take());
            let text = dim(ui, format!("at {}  {}", plain(&own.net), own.carries));
            ui.label(text);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label("A");
                let name = format!("{}:{}", own.part, own.net);
                let field = typed.entry(name.clone()).or_default();
                let edit = ui.add(egui::TextEdit::singleline(field).desired_width(48.0));
                edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("Amperes of {}", own.part)));
                if edit.lost_focus() && field.trim().parse::<f64>().is_ok_and(|amps| amps >= 0.0) {
                    states = Some(format!("{name}={}", field.trim()));
                    field.clear();
                }
            });
        });
    }
    states
}

/// What it comes to, who makes the board, and the report.
fn head(app: &mut App, ui: &mut Ui) {
    let c = theme::of(ui);
    if let Some(answer) = app.review.report.as_ref().and_then(Asked::take) {
        app.review.report = None;
        match answer {
            Ok(answer) => app.link.show_file(&PathBuf::from(answer["file"].as_str().unwrap_or_default())),
            Err(error) => app.say(error),
        }
    }
    let mut to = None;
    ui.horizontal(|ui| {
        let (says, colour) = match app.review.reads.as_ref().map(|reads| reads.decision.as_str()) {
            Some("ready") => ("Ready to order", c.ink),
            Some("with_risks") => ("Can be ordered, with these risks", c.warning),
            Some("unsure") => ("No fault found, but not all could be judged", c.ink),
            Some("partial") => ("Only a part was looked at", c.ink),
            Some("do_not_order") => ("Do not order it like this", c.error),
            _ => ("", c.ink),
        };
        ui.label(RichText::new(says).font(theme::strong()).color(colour));
        // what is shown is still that of the last maker or the board as it was
        if app.review.asked.is_some() && app.review.reads.is_some() {
            let text = dim(ui, "Reading the board again");
            ui.label(text);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let can = app.review.report.is_none() && app.review.reads.is_some();
            if ui.add_enabled(can, Button::new("Report")).on_hover_text("As one page, for the browser").clicked() {
                let file = host::temp_dir().join(format!("{}-review.html", app.board.as_ref().map_or("board", |b| &b.name)));
                app.review.report = Some(app.link.ask("review", app.review.for_report(&file)));
            }
            if app.review.makers.is_empty() {
                return;
            }
            let title =
                |name: &str| app.review.makers.iter().find(|(own, _)| own == name).map_or(name, |(_, title)| title).to_owned();
            let list = ComboBox::from_id_salt("maker").selected_text(title(&app.review.maker)).width(150.0).show_ui(ui, |ui| {
                for (name, title) in &app.review.makers {
                    if ui.selectable_label(*name == app.review.maker, title).clicked() {
                        to = Some(name.clone());
                    }
                }
            });
            list.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Who makes the board"));
            let text = dim(ui, "Made by");
            ui.label(text);
        });
    });
    if let Some(maker) = to {
        app.keep("maker", json!(maker));
        app.review.maker = maker;
        app.review.ask(&app.link);
    }
}

fn one(ui: &mut Ui, board: &Board, index: usize, remark: &Remark, is_open: bool) -> Option<Way> {
    let c = theme::of(ui);
    let mut way = None;
    let start = ui.cursor().min;
    let back = ui.painter().add(egui::Shape::Noop);
    ui.horizontal_top(|ui| {
        let (field, _) = ui.allocate_exact_size(vec2(18.0, 21.0), Sense::hover());
        let (icon, colour) = match remark.verdict {
            Verdict::Serious => (Icon::Error, c.error),
            Verdict::Worth => (Icon::Warning, c.warning),
            _ => (Icon::Good, c.dim),
        };
        icons::draw(ui.painter(), Rect::from_center_size(field.center(), vec2(17.0, 17.0)), icon, colour);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let title = ui.add(Label::new(&remark.title).wrap().sense(Sense::click()));
            title.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, is_open, &remark.title));
            let text = dim(ui, &remark.reason);
            let reason = ui.add(Label::new(text).wrap().sense(Sense::click()));
            if title.union(reason).clicked() {
                way = Some(Way::Toggle(index));
            }
            if is_open {
                way = more(ui, board, remark).or(way.take());
            }
        });
    });
    if is_open {
        let field = Rect::from_min_max(start, egui::pos2(ui.max_rect().right(), ui.cursor().top())).expand2(vec2(4.0, 1.0));
        ui.painter().set(back, egui::Shape::rect_filled(field, 4.0, c.hover));
    }
    ui.add_space(5.0);
    way
}
/// What would improve it, where it is, and who says so.
fn more(ui: &mut Ui, board: &Board, remark: &Remark) -> Option<Way> {
    let mut way = None;
    // what was found, and the number that decides, one below the other so that they can be compared
    for (what, value) in [&remark.found, &remark.counts].into_iter().flatten() {
        ui.horizontal_wrapped(|ui| {
            ui.label(mono(value));
            let what = dim(ui, what);
            ui.label(what);
        });
    }
    if !remark.improve.is_empty() {
        ui.add(Label::new(&remark.improve).wrap());
    }
    for (index, place) in remark.places.iter().enumerate() {
        ui.horizontal_wrapped(|ui| {
            if let Some(at) = place.at
                && link(ui, &format!("Place {}", index + 1)).clicked()
            {
                way = Some(Way::To(at, place.back));
            }
            for part in &place.parts {
                way = part_link(ui, part).map(Way::Thing).or(way.take());
            }
            for net in &place.nets {
                if board.net(net).is_some() {
                    way = net_link(ui, board, Some(net)).map(Way::Thing).or(way.take());
                } else {
                    ui.label(plain(net));
                }
            }
        });
    }
    let hidden = remark.count.saturating_sub(remark.places.len());
    let rest = if hidden > 0 { format!("{} more. ", count(hidden, "place")) } else { String::new() };
    let about: Vec<&str> =
        [remark.area.as_str(), remark.sure, remark.source.as_str()].into_iter().filter(|text| !text.is_empty()).collect();
    let text = dim(ui, format!("{rest}{}", about.join(". "))).font(theme::small());
    ui.add(Label::new(text).wrap());
    way
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remark_is_read_as_the_review_writes_it() {
        let remark = json!({
            "rule": "track-width", "area": "making", "verdict": "serious", "title": "Tracks are too narrow", "reason": "They break.",
            "found": { "what": "narrowest track", "value": 0.1, "unit": "mm" }, "counts": { "what": "JLCPCB", "value": 0.127, "unit": "mm" },
            "sure": "certain", "basis": "drawing", "source": "jlcpcb.com", "count": 31,
            "places": [{ "x": 110.5, "y": 52.0, "layer": "B.Cu", "nets": ["/A"] }, { "x": 0.0, "y": 0.0 }],
        });
        let remark = Remark::read(&remark, [100.0, 50.0]);
        let pair = |what: &str, value: &str| Some((what.to_owned(), value.to_owned()));
        assert_eq!((&remark.found, &remark.counts), (&pair("narrowest track", "0.1 mm"), &pair("JLCPCB", "0.127 mm")));
        assert_eq!((remark.places[0].at, remark.places[0].back), (Some([10.5, 2.0]), Some(true)));
        assert_eq!((remark.places[1].at, remark.count, remark.verdict), (None, 31, Verdict::Serious));
        assert_eq!(remark.area, "Making the board");
        assert_eq!(number(&json!({ "what": "a", "value": 12345.6, "unit": "Ω" })), pair("a", "12346 Ω"));
        assert_eq!(number(&json!({ "value": 200.0 })), pair("", "200"));
        assert_eq!(number(&json!({ "value": 3.1163 })), pair("", "3.12"));
        assert_eq!(number(&Value::Null), None);
    }
}
