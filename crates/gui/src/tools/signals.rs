//! The recorder: takes nets for a moment and draws their levels with decoded bytes, or their voltages.
use super::trace::{Row, Trace};
use crate::app::App;
use crate::glance::plain;
use crate::icons::{self, Icon};
use crate::link::Asked;
use crate::live::{Board, Now};
use crate::stage::Thing;
use crate::theme;
use crate::widgets::{cut_label, dim, link};
use eframe::egui;
use egui::{Align, Button, ComboBox, Event, Key, Layout, Popup, RichText, ScrollArea, Sense, TextEdit, Ui, pos2, vec2};
use serde_json::{Value, json};

const LENGTHS: [(f64, &str); 7] =
    [(0.0001, "100 µs"), (0.001, "1 ms"), (0.005, "5 ms"), (0.02, "20 ms"), (0.1, "100 ms"), (1.0, "1 s"), (5.0, "5 s")];
/// Seconds that edges are recorded for: a fast bus has millions of them.
const LONGEST: f64 = 0.1;
const SAMPLES: usize = 2000;
/// Height of a net, and of the times above them.
pub const ROW: f32 = 38.0;
pub const AXIS: f32 = 26.0;
/// Words in the names of nets that belong to a bus.
const BUS: [&str; 8] = ["SCL", "SDA", "SCK", "CLK", "MOSI", "MISO", "SDI", "SDO"];
/// Nets that a part starts with.
const FIRST: usize = 8;

#[derive(Default)]
pub struct Signals {
    /// The board that the nets are of.
    board: String,
    pub nets: Vec<String>,
    is_volts: bool,
    /// The shape of an edge is shown instead of a recording.
    pub shows_edge: bool,
    pub edge: super::edge::Edge,
    length: usize,
    add: String,
    asked: Option<(Asked, bool)>,
    goes_on: bool,
    trace: Option<Trace>,
    /// What is in sight, in nanoseconds.
    view: (f64, f64),
    says: Option<String>,
    /// Those that the project keeps, asked for when somebody opens their list.
    earlier: Vec<Earlier>,
    listing: Option<Asked>,
}
/// A recording that the project keeps.
#[derive(Debug, Clone, PartialEq)]
struct Earlier {
    name: String,
    is_volts: bool,
    /// "2026-12-28 01:15:40", and which nets.
    says: String,
    about: String,
}

impl Signals {
    /// One that is kept is looked at like a new one.
    fn open(&mut self, link: &crate::link::Link, earlier: &Earlier) {
        self.goes_on = false;
        self.is_volts = earlier.is_volts;
        self.trace = None;
        self.asked = Some((link.ask("recording", json!({ "name": earlier.name })), earlier.is_volts));
    }
    fn read_list(&mut self) {
        let Some(answer) = self.listing.as_ref().and_then(Asked::take) else { return };
        self.listing = None;
        let Ok(answer) = answer else { return };
        let line = |line: &Value| {
            let is_volts = match line["kind"].as_str()? {
                "volts" => true,
                "levels" => false,
                _ => return None,
            };
            let nets: Vec<&str> = line["nets"].as_array().into_iter().flatten().filter_map(Value::as_str).map(plain).collect();
            let when = line["when"].as_str().unwrap_or_default().replace('T', " ");
            let about = nets.join(", ");
            let more = if nets.len() > 4 { " ..." } else { "" };
            let says = format!("{when}   {}{more}", nets[..nets.len().min(4)].join(", "));
            Some(Earlier { name: line["name"].as_str()?.to_owned(), is_volts, says, about })
        };
        self.earlier = answer["recordings"].as_array().into_iter().flatten().filter_map(line).collect();
    }

    pub fn record(&mut self, app: &crate::link::Link) {
        if self.asked.is_some() {
            return;
        }
        if self.nets.is_empty() {
            self.says = Some("Choose a part or a net first.".into());
            return;
        }
        let seconds = LENGTHS[self.length].0;
        if !self.is_volts && seconds > LONGEST {
            self.says = Some(format!("Levels are recorded for {:.0} ms at most. Voltages can take longer.", LONGEST * 1000.0));
            return;
        }
        self.says = None;
        let nets = &self.nets;
        let asked = if self.is_volts {
            app.ask("scope", json!({ "nets": nets, "seconds": seconds, "samples": SAMPLES, "keep": !self.goes_on, "full": true }))
        } else {
            app.ask("capture", json!({ "nets": nets, "seconds": seconds, "keep": !self.goes_on, "full": true }))
        };
        self.asked = Some((asked, self.is_volts));
    }
    fn take(&mut self, app: &crate::link::Link, board: &Board) {
        self.read_list();
        let Some((asked, is_volts)) = &self.asked else { return };
        let Some(answer) = asked.take() else { return };
        let is_volts = *is_volts;
        self.asked = None;
        match answer {
            Ok(value) => {
                let trace = Trace::read(&value, is_volts);
                // an earlier one can have other nets, which may be called differently by now
                let nets: Vec<String> = trace.rows.iter().map(|row| row.net.clone()).collect();
                if nets.iter().any(|net| !self.nets.contains(net)) && nets.iter().any(|net| board.net(net).is_some()) {
                    self.nets = nets.into_iter().filter(|net| board.net(net).is_some()).collect();
                }
                if !trace.rows.iter().any(Row::moves) {
                    self.says = Some("Nothing moved on these nets while recording.".into());
                }
                let whole = (0.0, trace.length);
                // a recording like the last one is looked at in the same place
                let is_like = self.trace.as_ref().is_some_and(|old| (old.length - trace.length).abs() < 0.02 * trace.length);
                if !is_like {
                    self.view = whole;
                }
                self.trace = Some(trace);
                if self.goes_on {
                    self.record(app);
                }
            }
            Err(error) => {
                self.goes_on = false;
                self.says = Some(error);
            }
        }
    }
    fn look(&mut self, from: f64, to: f64) {
        let Some(length) = self.trace.as_ref().map(|trace| trace.length) else { return };
        let span = (to - from).clamp(20.0, length);
        let from = from.clamp(0.0, length - span);
        self.view = (from, from + span);
    }
}

/// Parts with signals, and those signals. Those with few come first: they are one device on a bus, while a processor has all.
fn chips(board: &Board) -> Vec<(String, Vec<String>)> {
    const PASSIVE: [&str; 14] = [
        "Resistor",
        "Capacitor",
        "Ferrite",
        "Diode",
        "Led",
        "DiodeArray",
        "Crystal",
        "Switch",
        "Connector",
        "TestPoint",
        "UsbConnector",
        "Battery",
        "LiPo",
        "Unmodelled",
    ];
    const ORDER: [&str; 16] =
        ["CS", "CSB", "SS", "SCLK", "SCK", "CLK", "SCL", "SDA", "SDI", "DI", "SDIN", "MOSI", "SDO", "DO", "SDOUT", "MISO"];
    let is_signal = |net: &String| {
        let Some(index) = board.net(net) else { return false };
        board.pins_on(index).len() > 1
            && !crate::glance::is_supply(board, index)
            && !plain(net).starts_with('+')
            && plain(net) != "VBUS"
    };
    let mut found: Vec<(String, Vec<String>)> = Vec::new();
    for part in board.spec.parts.iter().filter(|part| !PASSIVE.contains(&part.model.as_str())) {
        let place = |name: &str| ORDER.iter().position(|own| *own == name).unwrap_or(ORDER.len());
        let mut pins: Vec<_> = part.pins.iter().collect();
        pins.sort_by_key(|pin| place(&pin.name));
        let mut nets: Vec<String> = Vec::new();
        for net in pins.into_iter().filter_map(|pin| pin.net.as_ref()).filter(|net| is_signal(net)) {
            if !nets.contains(net) {
                nets.push(net.clone());
            }
        }
        if !nets.is_empty() {
            nets.truncate(24);
            found.push((format!("{} {}", part.reference, part.value).trim().to_owned(), nets));
        }
    }
    found.sort_by_key(|(_, nets)| nets.len());
    found
}

/// Brings the nets in line with the board: those of last time, or those of a part that has some.
pub fn prepare(app: &mut App, board: &Board) {
    if app.signals.board == board.spec.name {
        app.signals.nets.retain(|net| board.net(net).is_some());
        return;
    }
    let kept: Vec<String> =
        app.kept("nets").as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let mut nets: Vec<String> = kept.into_iter().filter(|net| board.net(net).is_some()).collect();
    if nets.is_empty() {
        let chips = chips(board);
        // a bus says more than two loose wires
        let is_bus =
            |nets: &[String]| nets.iter().filter(|net| BUS.iter().any(|word| net.to_uppercase().contains(word))).count() > 1;
        nets = chips
            .iter()
            .find(|(_, nets)| is_bus(nets))
            .or_else(|| chips.iter().find(|(_, nets)| nets.len() > 1))
            .or(chips.first())
            .map_or_default(|(_, nets)| nets.iter().take(FIRST).cloned().collect());
    }
    app.signals = Signals { board: board.spec.name.clone(), nets, length: 2, ..Signals::default() };
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    prepare(app, board);
    let before = app.signals.nets.clone();
    app.signals.take(&app.link, board);
    app.signals.shows_edge &= board.laid;
    if app.signals.shows_edge {
        ui.horizontal(|ui| edge_head(app, ui, board));
        super::edge::show(app, ui, board);
        return;
    }
    head(app, ui, board, now);
    let c = theme::of(ui);
    if let Some(says) = &app.signals.says {
        ui.label(RichText::new(says).color(c.dim));
    }
    let mut to = None;
    let mut without = None;
    let widest = app
        .signals
        .nets
        .iter()
        .map(|net| ui.painter().layout_no_wrap(plain(net).to_owned(), theme::text(), c.ink).size().x)
        .fold(80.0, f32::max);
    let names = (widest + 40.0).min(ui.available_width() * 0.35);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let height = AXIS + ROW * app.signals.nets.len() as f32;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.allocate_ui(vec2(names, height), |ui| {
                ui.set_width(names);
                ui.vertical(|ui| {
                    ui.add_space(AXIS);
                    for net in &app.signals.nets {
                        ui.allocate_ui_with_layout(vec2(names, ROW), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_height(ROW);
                            let (field, response) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                            icons::paint_button(ui, field, &response, Icon::Close, false);
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Leave out {}", plain(net)))
                            });
                            if response.clicked() {
                                without = Some(net.clone());
                            }
                            if link(ui, plain(net)).clicked() {
                                to = Some(Thing::Net(net.clone()));
                            }
                        });
                    }
                });
            });
            let wide = ui.available_width();
            canvas(app, ui, vec2(wide, height));
        });
    });
    if let Some(without) = without {
        app.signals.nets.retain(|net| *net != without);
    }
    if app.signals.nets != before {
        let nets = json!(app.signals.nets);
        app.keep("nets", nets);
    }
    if to.is_some() {
        app.choose(to);
    }
}

/// What is shown of the nets.
fn what(signals: &mut Signals, ui: &mut Ui, board: &Board) {
    const EDGE: &str = "Shape of an edge";
    let was = signals.is_volts;
    let now = match (signals.shows_edge, was) {
        (true, _) => EDGE,
        (_, true) => "Voltages",
        _ => "Levels and bytes",
    };
    ComboBox::from_id_salt("what").selected_text(now).width(140.0).show_ui(ui, |ui| {
        for (is_volts, name) in [(false, "Levels and bytes"), (true, "Voltages")] {
            if ui.selectable_label(!signals.shows_edge && was == is_volts, name).clicked() {
                (signals.shows_edge, signals.is_volts) = (false, is_volts);
            }
        }
        if board.laid {
            ui.selectable_value(&mut signals.shows_edge, true, EDGE);
        }
    });
    if was != signals.is_volts {
        signals.trace = None;
    }
}
fn edge_head(app: &mut App, ui: &mut Ui, board: &Board) {
    let signals = &mut app.signals;
    what(signals, ui, board);
    for (falls, name) in [(false, "Rises"), (true, "Falls")] {
        if ui.selectable_label(signals.edge.falls == falls, name).clicked() {
            signals.edge.falls = falls;
        }
    }
    let text = dim(ui, "Click a trace on the board to see its edges here.");
    cut_label(ui, text);
}

fn head(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    let c = theme::of(ui);
    let key = app.keys.words(crate::keys::Action::Record);
    ui.horizontal_wrapped(|ui| {
        let busy = app.signals.asked.is_some();
        let button = ui.add_enabled(!busy, Button::new(if busy { "Recording" } else { "Record" }).fill(c.chosen));
        let button = button.on_hover_ui(|ui| icons::hint(ui, "Takes these nets for a moment", &key));
        if button.clicked() {
            app.signals.record(&app.link);
        }
        let signals = &mut app.signals;
        if ui
            .selectable_label(signals.goes_on, "Again and again")
            .on_hover_text("Records anew as soon as it is done, like an oscilloscope")
            .clicked()
        {
            signals.goes_on = !signals.goes_on;
            if signals.goes_on {
                signals.record(&app.link);
            }
        }
        what(signals, ui, board);
        ComboBox::from_id_salt("length").selected_text(LENGTHS[signals.length].1).width(80.0).show_ui(ui, |ui| {
            for (index, (_, name)) in LENGTHS.iter().enumerate() {
                ui.selectable_value(&mut signals.length, index, *name);
            }
        });
        ComboBox::from_id_salt("chip").selected_text("Nets of a part").width(140.0).show_ui(ui, |ui| {
            for (name, nets) in chips(board) {
                if ui.selectable_label(false, name).clicked() {
                    signals.nets = nets;
                    signals.trace = None;
                }
            }
        });
        let field = ui.add(TextEdit::singleline(&mut signals.add).hint_text("Add a net").desired_width(150.0));
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Add a net"));
        let wanted = signals.add.trim().to_lowercase();
        let fits = |net: &&String| !wanted.is_empty() && plain(net).to_lowercase().contains(&wanted);
        let mut found: Vec<&String> = board.spec.nets.iter().filter(fits).collect();
        found.sort_by_key(|net| (!plain(net).to_lowercase().starts_with(&wanted), net.len()));
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let mut chosen = found.first().filter(|_| entered).map(|net| (*net).clone());
        Popup::from_response(&field).open((field.has_focus() || field.lost_focus()) && !found.is_empty()).gap(2.0).show(|ui| {
            for net in found.iter().take(8) {
                if ui.add(Button::new(plain(net))).clicked() {
                    chosen = Some((*net).clone());
                }
            }
        });
        if let Some(net) = chosen {
            signals.add.clear();
            if !signals.nets.contains(&net) {
                signals.nets.push(net);
            }
            field.request_focus();
        }
        if board.project.is_some() {
            let list = ComboBox::from_id_salt("earlier").selected_text("Earlier").width(90.0).height(320.0).show_ui(ui, |ui| {
                ui.set_min_width(420.0);
                if signals.earlier.is_empty() {
                    let text = dim(ui, if signals.listing.is_some() { "Looking" } else { "Nothing is kept yet" });
                    ui.label(text);
                }
                let mut chosen = None;
                for earlier in &signals.earlier {
                    if ui.selectable_label(false, &earlier.says).on_hover_text(&earlier.about).clicked() {
                        chosen = Some(earlier.clone());
                    }
                }
                chosen
            });
            list.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Earlier recordings"));
            if list.response.clicked() {
                signals.listing = Some(app.link.ask("recordings", json!({})));
            }
            if let Some(earlier) = list.inner.flatten() {
                signals.open(&app.link, &earlier);
            }
            list.response.on_hover_text("Recordings that the project keeps");
        }
        if signals.trace.as_ref().is_some_and(|trace| signals.view.1 - signals.view.0 < 0.99 * trace.length)
            && ui.add(Button::new("Show all")).clicked()
        {
            signals.look(0.0, f64::MAX);
        }
        if !now.running && signals.asked.is_some() {
            let text = dim(ui, "The board is paused; it runs for this recording.");
            cut_label(ui, text);
        }
    });
}

/// The recording: the wheel zooms, dragging and two fingers move, and the time under the mouse is written at the top.
fn canvas(app: &mut App, ui: &mut Ui, size: egui::Vec2) {
    let (field, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let signals = &mut app.signals;
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Group, true, "Recorded signals. Arrow keys move, plus and minus zoom.")
    });
    let c = theme::of(ui);
    for index in 0..=signals.nets.len() {
        let y = field.top() + AXIS + ROW * index as f32 - 0.5;
        ui.painter().hline(field.x_range(), y, egui::Stroke::new(1.0, c.line));
    }
    if signals.trace.is_none() {
        if signals.asked.is_none() && !signals.nets.is_empty() {
            let at = pos2(field.left() + 12.0, field.top() + AXIS + ROW / 2.0);
            ui.painter().text(at, egui::Align2::LEFT_CENTER, "Nothing recorded yet.", theme::text(), c.dim);
        }
        return;
    }
    let (from, to) = signals.view;
    let span = to - from;
    let at_time = |x: f32| from + f64::from((x - field.left()) / field.width()) * span;
    if response.dragged() {
        let by = f64::from(-response.drag_delta().x / field.width()) * span;
        signals.look(from + by, to + by);
    }
    if let Some(pointer) = response.hover_pos().filter(|_| response.hovered()) {
        let (scroll, zoom, is_wheel) = ui.input(|input| {
            let line = input
                .events
                .iter()
                .any(|event| matches!(event, Event::MouseWheel { unit, .. } if *unit != egui::MouseWheelUnit::Point));
            (input.smooth_scroll_delta(), input.zoom_delta(), line)
        });
        let id = response.id.with("wheel");
        let is_wheel = ui.data_mut(|data| {
            let last = data.get_temp_mut_or_default::<bool>(id);
            *last = if scroll.y == 0.0 { is_wheel } else { *last || is_wheel };
            *last
        });
        let factor = f64::from(zoom * if is_wheel { (scroll.y * 0.006).exp() } else { 1.0 });
        if (factor - 1.0).abs() > 1e-6 {
            let around = at_time(pointer.x);
            signals.look(around - (around - from) / factor, around + (to - around) / factor);
            ui.input_mut(|input| input.smooth_scroll_delta = egui::Vec2::ZERO);
        } else if scroll.x != 0.0 {
            let by = f64::from(-scroll.x / field.width()) * span;
            signals.look(from + by, to + by);
        }
    }
    if response.has_focus() {
        let filter = egui::EventFilter { horizontal_arrows: true, ..egui::EventFilter::default() };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
        let pressed = |keys: &[Key]| ui.input(|input| keys.iter().any(|key| input.key_pressed(*key)));
        let (left, right, closer, farther) =
            (pressed(&[Key::ArrowLeft]), pressed(&[Key::ArrowRight]), pressed(&[Key::Plus, Key::Equals]), pressed(&[Key::Minus]));
        let middle = f64::midpoint(from, to);
        match () {
            () if left => signals.look(from - span / 5.0, to - span / 5.0),
            () if right => signals.look(from + span / 5.0, to + span / 5.0),
            () if closer => signals.look(middle - span / 3.0, middle + span / 3.0),
            () if farther => signals.look(middle - span * 0.75, middle + span * 0.75),
            () => {}
        }
    }
    let Some(trace) = &signals.trace else { return };
    let cursor = response.hover_pos().map(|at| at.x);
    trace.paint(&ui.painter_at(field), field, &signals.nets, signals.view, cursor, c);
    icons::focus_ring(ui, &response);
}
