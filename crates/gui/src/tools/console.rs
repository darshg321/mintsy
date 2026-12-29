//! The serial ports of the board: what it prints, and a line to answer.
use crate::app::App;
use crate::live::Now;
use crate::theme;
use crate::widgets::{dim, mono};
use control::Terminal;
use eframe::egui;
use egui::{Align, Button, ComboBox, Key, Label, Layout, RichText, ScrollArea, TextEdit, Ui, vec2};
use serde_json::json;
use std::collections::VecDeque;

const SPEEDS: [u32; 9] = [9600, 57_600, 115_200, 230_400, 460_800, 921_600, 1_000_000, 2_000_000, 3_000_000];
const USUAL: u32 = 115_200;
/// What can end a line that is sent: as `serial write` calls it, and as it is shown.
const ENDS: [(&str, &str); 3] = [("lf", "LF"), ("cr", "CR"), ("crlf", "CR LF")];
/// Points for the button that changes it.
const END_WIDE: f32 = 58.0;

/// Lines that are kept.
const KEPT: usize = 5000;
/// A line without an end is broken here.
const LONGEST: usize = 1000;

/// What a port has printed, as lines.
#[derive(Debug, Default)]
pub struct Printed {
    name: String,
    seen: u64,
    lines: VecDeque<String>,
    /// Bytes of a character or an order for the terminal that has not come to its end.
    rest: Vec<u8>,
    is_open: bool,
}

#[derive(Debug, Default)]
pub struct Console {
    printed: Vec<Printed>,
    chosen: Option<usize>,
    names: Vec<String>,
    text: String,
    /// Lines that were sent, the last one at the end, and which of them is shown.
    sent: Vec<String>,
    at: Option<usize>,
}

impl Printed {
    fn add(&mut self, port: &Terminal) {
        if port.received < self.seen || port.name != self.name {
            *self = Self { name: port.name.clone(), ..Self::default() }; // the board was switched on again
        }
        let fresh = port.after(self.seen);
        self.seen = port.received;
        self.rest.extend_from_slice(fresh);
        self.read();
    }
    fn read(&mut self) {
        let bytes = std::mem::take(&mut self.rest);
        let mut at = 0;
        while at < bytes.len() {
            match bytes[at] {
                b'\n' => {
                    // an empty line is a line as well
                    if !self.is_open {
                        self.lines.push_back(String::new());
                    }
                    self.is_open = false;
                    at += 1;
                }
                b'\r' => at += 1,
                0x1b => match order(&bytes[at..]) {
                    Some(length) => at += length,
                    None => break, // the end of it is still to come
                },
                _ => {
                    let end =
                        bytes[at..].iter().position(|b| matches!(b, b'\n' | b'\r' | 0x1b)).map_or(bytes.len(), |end| at + end);
                    let (text, used) = decode(&bytes[at..end], end == bytes.len());
                    if !self.is_open || self.lines.back().is_none_or(|line| line.len() > LONGEST) {
                        self.lines.push_back(String::new());
                    }
                    self.is_open = true;
                    if let Some(line) = self.lines.back_mut() {
                        line.push_str(&text);
                    }
                    let is_whole = at + used == end;
                    at += used;
                    if !is_whole {
                        break; // half a character
                    }
                }
            }
        }
        self.rest = bytes[at.min(bytes.len())..].to_vec();
        while self.lines.len() > KEPT {
            self.lines.pop_front();
        }
    }
}
/// The length of an order for a terminal, like a colour, which is left out. `None`: it goes on.
fn order(bytes: &[u8]) -> Option<usize> {
    match bytes.get(1) {
        None => None,
        Some(b'[') => {
            bytes[2..].iter().position(|b| (0x40..=0x7e).contains(b)).map(|end| end + 3).or((bytes.len() > 40).then_some(1))
        }
        Some(_) => Some(2),
    }
}
/// Text of the bytes and how many of them it took. What no font shows is a dot; a character that is cut in two waits.
fn decode(bytes: &[u8], is_end: bool) -> (String, usize) {
    let mut text = String::new();
    let mut at = 0;
    while at < bytes.len() {
        match std::str::from_utf8(&bytes[at..]) {
            Ok(good) => {
                text.push_str(good);
                at = bytes.len();
            }
            Err(error) => {
                let good = at + error.valid_up_to();
                text.push_str(std::str::from_utf8(&bytes[at..good]).unwrap_or_default());
                match error.error_len() {
                    Some(bad) => {
                        text.push('·');
                        at = good + bad;
                    }
                    None if is_end => return (clean(&text), good),
                    None => {
                        text.push('·');
                        at = bytes.len();
                    }
                }
            }
        }
    }
    (clean(&text), at)
}
fn clean(text: &str) -> String {
    text.replace('\t', "    ").chars().map(|c| if c.is_control() { '·' } else { c }).collect()
}

impl Console {
    /// The board was built again, and prints from the start. It may have printed more than before by the time that somebody looks.
    pub fn begin_again(&mut self) {
        self.printed.clear();
    }
    pub fn update(&mut self, now: &Now) {
        self.printed.resize_with(now.ports.len(), Printed::default);
        for (printed, port) in self.printed.iter_mut().zip(&now.ports) {
            printed.add(port);
        }
    }
}

pub fn show(app: &mut App, ui: &mut Ui, now: &Now) {
    let names: Vec<String> = now.ports.iter().map(|port| port.name.clone()).collect();
    if names != app.console.names {
        // Opening a port can reset a board, so with several of them somebody has to choose.
        let last = now.ports.iter().position(|port| app.kept("port") == port.name.as_str() && port.baud.is_some());
        let open = now.ports.iter().position(|port| port.baud.is_some());
        app.console.chosen = if names.len() == 1 { Some(0) } else { last.or(open) };
        app.console.names = names;
    }
    let before = app.console.chosen;
    let mut speed = None;
    let only = now
        .ports
        .first()
        .filter(|port| now.ports.len() == 1 && port.own && port.ready && port.path.is_none() && port.baud.is_some());
    // one port that works says enough by what it prints
    let head = |ui: &mut Ui, add: &mut dyn FnMut(&mut Ui)| {
        if only.is_none() {
            ui.horizontal(|ui| add(ui));
        }
    };
    head(ui, &mut |ui| {
        if now.ports.len() > 1 {
            let shown = before.and_then(|port| now.ports.get(port)).map_or("Choose a port", |port| port.name.as_str());
            ComboBox::from_id_salt("port").selected_text(shown).width(180.0).show_ui(ui, |ui| {
                for (index, port) in now.ports.iter().enumerate() {
                    ui.selectable_value(&mut app.console.chosen, Some(index), &port.name);
                }
            });
        }
        let Some(port) = app.console.chosen.and_then(|port| now.ports.get(port)) else {
            let text = dim(ui, "Opening one can reset the board, as with a real one.");
            ui.label(text);
            return;
        };
        // a device that is a serial port itself has no speed
        if !port.own {
            let baud = port.baud.unwrap_or(USUAL);
            ComboBox::from_id_salt("speed").selected_text(format!("{baud} baud")).width(130.0).show_ui(ui, |ui| {
                for other in SPEEDS {
                    if ui.selectable_label(other == baud, format!("{other} baud")).clicked() {
                        speed = Some(other);
                    }
                }
            });
        }
        if port.baud.is_none()
            && port.ready
            && ui.add(Button::new("Open")).on_hover_text("Opening a port resets some boards").clicked()
        {
            speed = Some(USUAL);
        }
        let says = match port {
            _ if port.trouble.is_some() => port.trouble.clone().unwrap_or_default(),
            _ if port.taken => "Another program has this port.".into(),
            _ if !port.ready => "The computer does not see this port.".into(),
            _ => port.path.clone().unwrap_or_default(),
        };
        let says = dim(ui, says);
        ui.label(says);
    });
    let chosen = app.console.chosen;
    if chosen != before {
        if let Some(old) = before {
            app.tell("serial close", json!({ "port": old.to_string() }));
        }
        app.keep("port", json!(chosen.and_then(|port| now.ports.get(port)).map(|port| &port.name)));
        speed = Some(USUAL);
    }
    let Some(index) = chosen.filter(|port| *port < now.ports.len()) else { return };
    let port = &now.ports[index];
    if let Some(speed) = speed {
        app.tell("serial open", json!({ "port": index.to_string(), "baud": speed }));
    }
    let can_type = port.baud.is_some() && !port.taken;
    let room = ui.available_height() - if can_type { 36.0 } else { 0.0 };
    let c = theme::of(ui);
    let printed = app.console.printed.get(index);
    let count = printed.map_or(0, |printed| printed.lines.len());
    // whole lines only, or the first one is cut in half
    let height = ui.fonts_mut(|fonts| fonts.row_height(&theme::mono())) + 2.0;
    let room = (room / height).floor().max(1.0) * height;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let area = ScrollArea::both().id_salt(("printed", index)).max_height(room).auto_shrink(false).stick_to_bottom(true);
        area.show_rows(ui, height, count.max(1), |ui, range| {
            if count == 0 {
                let text = dim(ui, "Nothing printed so far.");
                ui.label(text);
            }
            for line in printed.into_iter().flat_map(|printed| printed.lines.range(range.start.min(count)..range.end.min(count)))
            {
                let text = mono(if line.is_empty() { " " } else { line }).color(c.ink);
                ui.allocate_ui_with_layout(vec2(ui.available_width(), height), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_height(height);
                    ui.add(Label::new(text).selectable(true).extend());
                });
            }
        });
    });
    if !can_type {
        return;
    }
    ui.add_space(2.0);
    let end = app.kept("line_end").as_str().map(str::to_owned);
    ui.horizontal(|ui| {
        ui.label(RichText::new(">").font(theme::mono()).color(c.dim));
        let console = &mut app.console;
        let field = TextEdit::singleline(&mut console.text)
            .hint_text("Type a line for the board")
            .font(theme::mono())
            .desired_width(ui.available_width() - 64.0 - END_WIDE);
        let field = ui.add(field);
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Type a line for the board"));
        if field.has_focus() {
            let (up, down) = ui.input(|input| (input.key_pressed(Key::ArrowUp), input.key_pressed(Key::ArrowDown)));
            let count = console.sent.len();
            if up && count > 0 {
                console.at = Some(console.at.unwrap_or(count).saturating_sub(1));
            } else if down {
                console.at = console.at.map(|at| at + 1).filter(|at| *at < count);
            }
            if up || down {
                console.text = console.at.map_or_default(|at| console.sent[at].clone());
            }
        }
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let sends = ui.add(Button::new("Send")).clicked() || entered;
        let end = ENDS.iter().position(|(word, _)| end.as_deref() == Some(*word)).unwrap_or(0);
        let button = ui.add(Button::new(dim(ui, ENDS[end].1)).min_size(vec2(END_WIDE - 8.0, theme::ROW)));
        let next =
            button.on_hover_text("What ends a line. LF suits most programs, CR the prompt of MicroPython and many command lines");
        let next = next.clicked().then(|| ENDS[(end + 1) % ENDS.len()].0);
        if sends {
            let text = std::mem::take(&mut console.text);
            console.at = None;
            if !text.is_empty() && console.sent.last() != Some(&text) {
                console.sent.push(text.clone());
            }
            app.tell("serial write", json!({ "port": index.to_string(), "text": text, "end": ENDS[end].0 }));
            field.request_focus();
        }
        if let Some(next) = next {
            app.keep("line_end", json!(next));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn printed(pieces: &[&[u8]]) -> Vec<String> {
        let mut printed = Printed::default();
        let mut all: Vec<u8> = Vec::new();
        for piece in pieces {
            all.extend_from_slice(piece);
            printed.add(&Terminal { received: all.len() as u64, tail: all.clone().into(), ready: true, ..port() });
        }
        printed.lines.into()
    }
    fn port() -> Terminal {
        Terminal {
            name: String::new(),
            path: None,
            own: false,
            ready: true,
            baud: Some(USUAL),
            taken: false,
            trouble: None,
            received: 0,
            tail: Vec::new().into(),
        }
    }

    #[test]
    fn what_comes_in_pieces_is_one_text() {
        assert_eq!(printed(&[b"hel", b"lo\r\nwor", b"ld"]), ["hello", "world"]);
        // a colour and a letter that are cut in two
        assert_eq!(printed(&[b"\x1b[3", b"2mgreen\x1b[0m \xc3", b"\xa9\n"]), ["green é"]);
        assert_eq!(printed(&[b"a\n\nb\n", b"\nc"]), ["a", "", "b", "", "c"]);
        assert_eq!(printed(&[b"\xff\x00x\n"]), ["··x"]);
    }

    #[test]
    fn a_board_that_starts_again_starts_a_new_text() {
        let mut printed = Printed::default();
        printed.add(&Terminal { received: 4, tail: b"old\n".to_vec().into(), ..port() });
        printed.add(&Terminal { received: 3, tail: b"new".to_vec().into(), ..port() });
        assert_eq!(printed.lines, ["new"]);

        let mut console = Console { printed: vec![printed], ..Console::default() };
        console.begin_again();
        let mut now = Now::default();
        now.ports = vec![Terminal { received: 13, tail: b"first\nsecond\n".to_vec().into(), ..port() }];
        console.update(&now);
        assert_eq!(console.printed[0].lines, ["first", "second"]);
    }
}
