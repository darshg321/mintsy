//! The schematic, as `KiCad` draws it, live: voltages at its nets, problems at its parts. What is chosen here is chosen on the
//! board as well.
mod drawn;
mod inks;

pub use drawn::{Drawn, Page, Under};
pub use inks::Inks;

use crate::glance::{amps, is_off, is_supply, level, plain, volts};
use crate::hands::Hands;
use crate::icons;
use crate::link::Asked;
use crate::live::{Board, Weight};
use crate::menus;
use crate::paint::{Place, lay_no_fainter};
use crate::shape::Point;
use crate::stage::{Done, Scene, Thing, tell, worst_at};
use crate::theme;
use crate::view::View;
use eframe::egui;
use egui::epaint::{Mesh, TextShape};
use egui::{
    Color32, CursorIcon, FontId, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, TextureHandle, Ui, Vec2, pos2, vec2,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Points by which a hand may miss a wire or a pin.
const SLACK: f32 = 4.0;
/// Letters lower than this many points are left out.
const LEAST: f32 = 1.2;
/// From here on letters can be guessed; below there is a faint bar for every word.
const READABLE: f32 = 4.0;
const BAR_SHARE: f32 = 0.35;
/// Below this height nobody sees that curves are made of fewer pieces.
const SMALL: f32 = 13.0;
/// How much of its colour everything else keeps while a net is chosen: it steps back, but can still be read.
const DIMMED: f32 = 0.6;
/// How much of its colour a line keeps from far away, and a small letter.
const FAINT: f32 = 0.75;
const FAINT_LETTERS: f32 = 0.5;
/// Values are written this large, if there is room for it, and not at all below the second size.
const VALUE: f32 = 17.0;
const SMALLEST_VALUE: f32 = 7.0;
/// Between two measurements of currents.
const EVERY: Duration = Duration::from_secs(1);
/// Less flows everywhere and says nothing.
const LITTLE: f64 = 1e-6;

/// The view of the schematic. Each sheet stays where it was looked at.
#[derive(Default)]
pub struct Sheets {
    open: usize,
    views: Vec<View>,
    /// The board that is shown.
    of: Option<(String, u64)>,
    painted: Painted,
    /// Go to where this is.
    pub reveal: Option<Thing>,
    clicked: Option<(Pos2, Under)>,
    pointed: Option<Under>,
    /// Where the mouse is on the sheet, in millimetres.
    pub pointer: Option<Point>,
    menu: Vec<Thing>,
    /// Of the open sheet, by their place in its list.
    textures: Vec<Option<TextureHandle>>,
    currents: Currents,
}

/// What flows into each part, measured now and then.
#[derive(Default)]
struct Currents {
    asked: Option<Asked>,
    when: Option<Instant>,
    /// The board they are of.
    of: String,
    amps: BTreeMap<String, f64>,
}

impl Currents {
    fn update(&mut self, ui: &Ui, scene: &Scene) {
        if self.of != scene.board.name {
            *self = Self { of: scene.board.name.clone(), ..Self::default() };
        }
        if let Some(answer) = self.asked.as_ref().and_then(Asked::take) {
            self.asked = None;
            let parts = answer.ok().map(|answer| answer["parts"].clone());
            let read = |line: &Value| Some((line["part"].as_str()?.to_owned(), line["amps"].as_f64()?));
            self.amps = parts.iter().filter_map(Value::as_array).flatten().filter_map(read).collect();
        }
        if !scene.now.running {
            return;
        }
        if self.asked.is_none() && self.when.is_none_or(|when| when.elapsed() >= EVERY) {
            self.when = Some(Instant::now());
            self.asked = Some(scene.link.ask("consumption", json!({ "full": true })));
        }
        ui.request_repaint_after(EVERY);
    }
}

/// The triangles on the screen, and what decides how they look.
#[derive(Default)]
struct Painted {
    look: Option<Look>,
    mesh: Arc<Mesh>,
}

#[derive(Debug, Clone, PartialEq)]
struct Look {
    of: (String, u64),
    sheet: usize,
    place: Place,
    sight: Rect,
    pixel: f32,
    inks: Inks,
    /// The net that stays bright, in the list of the drawing.
    net: Option<usize>,
}

impl Painted {
    fn update(&mut self, look: Look, page: &Page) {
        if self.look.as_ref() == Some(&look) {
            return;
        }
        // the memory of the last picture is used again when egui is done with it
        let mesh = Arc::make_mut(&mut self.mesh);
        mesh.clear();
        let Look { place, sight, pixel, inks, net, .. } = &look;
        for layer in &page.layers {
            if layer.letters > 0.0 && layer.letters * place.scale < LEAST {
                continue;
            }
            let usual = inks.of(layer.role, layer.own);
            let is_ground = layer.role.is_ground();
            let is_gone = layer.symbol.is_some_and(|symbol| page.symbols[symbol].not_fitted);
            let colour = match net {
                Some(net) if layer.net == Some(*net) => inks.pick,
                Some(_) if !is_ground => theme::mix(inks.paper, usual, DIMMED),
                _ if is_gone && layer.role != kicad::sheets::Role::NotFitted => theme::mix(inks.paper, usual, 0.45),
                _ => usual,
            };
            let height = layer.letters * place.scale;
            let least = if layer.letters > 0.0 && height < SMALL { FAINT_LETTERS } else { FAINT };
            let small = if height < READABLE { &layer.bars } else { &layer.rough };
            let patch = small.as_ref().filter(|_| height < SMALL).unwrap_or(&layer.patch);
            let colour =
                if layer.letters > 0.0 && height < READABLE { theme::mix(inks.paper, colour, BAR_SHARE) } else { colour };
            lay_no_fainter(mesh, patch, colour, place, *sight, *pixel, least);
        }
        self.look = Some(look);
    }
}

fn size_of(page: &Page) -> Vec2 {
    vec2(page.width, page.height)
}

impl Sheets {
    pub fn show(&mut self, ui: &mut Ui, scene: &Scene, highlight: Option<&str>, hands: &Hands) -> Vec<Done> {
        let c = theme::of(ui);
        let inks = c.sheet;
        let area = ui.available_rect_before_wrap();
        let mut done = Vec::new();
        let response = ui.interact(area, ui.scope_id().with("schematic"), Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Group, true, "The schematic. Arrow keys move it, plus and minus zoom.")
        });
        let painter = ui.painter_at(area);
        let Some(drawn) = scene.board.schematic.clone().filter(|drawn| !drawn.pages.is_empty()) else {
            painter.rect_filled(area, 0.0, c.ground);
            let text = "This project has no schematic, only a board.";
            painter.text(area.center(), egui::Align2::CENTER_CENTER, text, theme::text(), c.dim);
            return done;
        };
        painter.rect_filled(area, 0.0, inks.desk);
        self.follow(scene.board, &drawn);
        self.go_to_reveal(scene.board, &drawn, area);
        let page = &drawn.pages[self.open];
        if self.views[self.open].place.is_none() || self.views[self.open].area != Some(area) {
            self.views[self.open].area = Some(area);
            if self.views[self.open].place.is_none() || self.views[self.open].home {
                self.fit_page(page);
            }
        }
        self.views[self.open].look_around(ui, &response, scene.taste.ways, size_of(page));
        let Some(place) = self.views[self.open].place else { return done };

        painter.rect_filled(place.rect([0.0, 0.0, page.width, page.height]), 0.0, inks.paper);
        let net = match scene.chosen {
            Some(Thing::Net(name)) => Some(name.as_str()),
            _ => None,
        };
        let net = net.or(highlight).and_then(|name| net_of(scene.board, &drawn, name));
        let pixel = 1.0 / ui.pixels_per_point();
        let of = (scene.board.name.clone(), scene.board.generation);
        self.pictures(ui, &painter, page, &place, &inks);
        self.painted.update(Look { of, sheet: self.open, place, sight: area, pixel, inks, net }, page);
        painter.add(Shape::Mesh(self.painted.mesh.clone()));
        edges(&painter, scene, page, &place, &inks, c);
        self.currents.update(ui, scene);
        self.flows(&painter, page, &place, &inks);
        Self::values(&painter, scene, page, &place, &inks, net);
        let pointer = response.hover_pos().map(|at| place.to_board(at));
        if pointer != std::mem::replace(&mut self.pointer, pointer) {
            // the bar below has been drawn already, with where it was before
            ui.request_repaint();
        }
        self.probe(ui, &response, scene, &drawn, hands, &mut done);
        icons::focus_ring(ui, &response);
        done
    }

    fn pictures(&mut self, ui: &Ui, painter: &Painter, page: &Page, place: &Place, inks: &Inks) {
        if self.textures.len() != page.pictures.len() {
            let load = |picture: &drawn::Picture| {
                let image = picture.image.clone()?;
                Some(ui.ctx().load_texture("picture on a sheet", image, egui::TextureOptions::LINEAR))
            };
            self.textures = page.pictures.iter().map(load).collect();
        }
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        for (picture, texture) in page.pictures.iter().zip(&self.textures) {
            let field = place.rect(picture.bounds);
            // made for white paper; on a dark one it is not to shine
            let light = Color32::from_gray(if inks.is_dark() { 200 } else { 255 });
            match texture {
                Some(texture) => painter.image(texture.id(), field, whole, light),
                None => painter.rect_stroke(field, 0.0, Stroke::new(1.0, inks.value), egui::StrokeKind::Inside),
            };
        }
    }

    // ---- sheets ---------------------------------------------------------------------------------------------------------
    pub fn open(&mut self, sheet: usize) {
        self.open = sheet;
        self.textures.clear();
        self.clicked = None;
    }
    pub fn now_open(&self) -> usize {
        self.open
    }
    /// Shows the whole sheet.
    pub fn fit(&mut self) {
        if let Some(view) = self.views.get_mut(self.open) {
            view.home = true;
            view.area = None;
        }
    }
    /// Moves the view by points.
    pub fn go(&mut self, by: Vec2, board: &Board) {
        if let Some((view, page)) = self.views.get_mut(self.open).zip(page_of(board, self.open)) {
            view.go(by, size_of(page));
        }
    }
    pub fn zoom(&mut self, factor: f32, around: Option<Pos2>, board: &Board) {
        if let Some((view, page)) = self.views.get_mut(self.open).zip(page_of(board, self.open)) {
            view.zoom(factor, around, size_of(page));
        }
    }
    /// Where a point of the sheet is in the window.
    pub fn on_screen(&self, point: Point) -> Option<Pos2> {
        Some(self.views.get(self.open)?.place?.to_screen(point))
    }

    fn fit_page(&mut self, page: &Page) {
        let view = &mut self.views[self.open];
        let Some(area) = view.area else { return };
        let room = area.shrink(12.0);
        let scale = (room.width() / page.width).min(room.height() / page.height).max(0.01);
        let corner = room.center() - size_of(page) * scale / 2.0;
        view.go_home(Place { scale, x: corner.x, y: corner.y, back: false, width: page.width });
    }

    /// Another board, or the same one built again.
    fn follow(&mut self, board: &Board, drawn: &Drawn) {
        let is_same = self.of.as_ref().is_some_and(|(name, generation)| *name == board.name && *generation == board.generation);
        if is_same && self.views.len() == drawn.pages.len() {
            return;
        }
        if self.of.as_ref().is_none_or(|(name, _)| *name != board.name) || self.views.len() != drawn.pages.len() {
            self.views = std::iter::repeat_with(View::default).take(drawn.pages.len()).collect();
            self.open = 0;
        }
        self.textures.clear();
        self.open = self.open.min(drawn.pages.len() - 1);
        self.of = Some((board.name.clone(), board.generation));
    }

    /// Opens the sheet that has it, if it is not on this one, and brings it into sight.
    fn go_to_reveal(&mut self, board: &Board, drawn: &Drawn, area: Rect) {
        let Some(thing) = self.reveal.take() else { return };
        let net = if let Thing::Net(name) = &thing { net_of(board, drawn, name) } else { None };
        let sight = self.views[self.open].place.map(|place| {
            let [from, to] = [area.min, area.max].map(|corner| place.to_board(corner));
            [from[0], from[1], to[0], to[1]]
        });
        let bounds = |page: &Page| match &thing {
            Thing::Part { name, pad } => page.bounds_of_part(name, pad.as_deref()),
            Thing::Net(_) => page.piece_of_net(net?, sight.filter(|_| page.path == drawn.pages[self.open].path)),
        };
        let others = (0..drawn.pages.len()).filter(|index| *index != self.open);
        let found = std::iter::once(self.open).chain(others).find_map(|index| Some((index, bounds(&drawn.pages[index])?)));
        let Some((index, bounds)) = found else { return };
        if index != self.open {
            self.open(index);
        }
        let page = &drawn.pages[index];
        // the window may have changed in the same moment, because something opened beside the sheet
        self.views[index].area = Some(area);
        if self.views[index].place.is_none() || self.views[index].home {
            self.fit_page(page);
        }
        self.views[index].reveal(bounds, size_of(page));
    }

    // ---- what changes while the board runs --------------------------------------------------------------------------------
    /// Voltages at the nets, as large as there is room for.
    fn values(painter: &Painter, scene: &Scene, page: &Page, place: &Place, inks: &Inks, chosen: Option<usize>) {
        let (board, now) = (scene.board, scene.now);
        let off = is_off(board, now);
        for spot in &page.spots {
            let Some(net) = board.sheet_nets[spot.net] else { continue };
            let is_ground = is_supply(board, net) && !board.supplies.contains(&net);
            let value = now.volts(net);
            if is_ground && value.is_none_or(|value| value.abs() < 0.001) {
                continue; // it is what all others are measured against
            }
            let colour = match value {
                _ if chosen == Some(spot.net) => inks.pick,
                Some(value) if !off && board.supplies.contains(&net) && value.abs() < 0.5 => inks.wrong,
                _ => inks.value,
            };
            write_value(painter, &volts(value), spot.room, spot.side, spot.upright, place, colour);
        }
    }

    /// Currents beside the parts, where the letters of the sheet can be read as well.
    fn flows(&self, painter: &Painter, page: &Page, place: &Place, inks: &Inks) {
        for symbol in page.symbols.iter().filter(|symbol| symbol.is_part) {
            let Some((room, side)) = symbol.spot else { continue };
            if let Some(flow) = self.currents.amps.get(&symbol.name).filter(|flow| **flow > LITTLE) {
                write_value(painter, &amps(*flow), room, side, false, place, inks.value);
            }
        }
    }

    // ---- hands ----------------------------------------------------------------------------------------------------------
    fn probe(&mut self, ui: &Ui, response: &Response, scene: &Scene, drawn: &Drawn, hands: &Hands, done: &mut Vec<Done>) {
        let Some(place) = self.views[self.open].place else { return };
        let (board, page) = (scene.board, &drawn.pages[self.open]);
        let name_of =
            |net: usize| Thing::Net(board.sheet_nets[net].map_or(&drawn.nets[net][..], |net| board.net_name(net)).to_owned());
        let pointer = response.hover_pos().filter(|_| response.hovered() && !response.dragged());
        let under = pointer.and_then(|at| page.at(place.to_board(at), SLACK / place.scale));
        let part_of = |symbol: usize, pin: Option<usize>| {
            let symbol = &page.symbols[symbol];
            Thing::Part { name: symbol.name.clone(), pad: pin.and_then(|pin| symbol.pins[pin].pads.first().cloned()) }
        };
        let net = match under {
            Some(Under::Pin(symbol, pin)) => page.symbols[symbol].pins[pin].net,
            Some(Under::Net(net)) => Some(net),
            _ => None,
        };
        if response.secondary_clicked() {
            // a pin is a part and a net at once
            let part = match under {
                Some(Under::Pin(symbol, pin)) => Some(part_of(symbol, Some(pin))),
                Some(Under::Symbol(symbol)) => Some(part_of(symbol, None)),
                _ => None,
            };
            self.menu = part.into_iter().chain(net.map(name_of)).collect();
        }
        let is_open = response.context_menu(|ui| {
            let things: Vec<Option<&Thing>> =
                if self.menu.is_empty() { vec![None] } else { self.menu.iter().map(Some).collect() };
            for (index, thing) in things.into_iter().enumerate() {
                if index > 0 {
                    ui.separator();
                }
                done.extend(menus::thing(ui, board, scene.now, hands, scene.keys, thing));
            }
        });
        if is_open.is_some() {
            return;
        }
        if response.double_clicked()
            && let Some(Under::Box(index)) = under
            && let Some(sheet) = page.boxes[index].sheet
        {
            return self.open(sheet);
        }
        if response.clicked() {
            let is_near = |at: Pos2| pointer.is_some_and(|now| now.distance(at) < 2.0);
            let again = self.clicked.is_some_and(|(at, own)| is_near(at) && Some(own) == under);
            self.clicked = pointer.zip(under).filter(|_| !again);
            done.push(Done::Chose(match under {
                // as on the board: a pin stands for its net, and a second click goes on to its part
                Some(Under::Pin(symbol, pin)) if again || net.is_none() => Some(part_of(symbol, Some(pin))),
                Some(Under::Pin(..) | Under::Net(_)) => net.map(name_of),
                Some(Under::Symbol(symbol)) => Some(part_of(symbol, None)),
                Some(Under::Box(_)) | None => None,
            }));
        }
        if under != std::mem::replace(&mut self.pointed, under) {
            ui.request_repaint();
        }
        let (Some(at), Some(under)) = (pointer, under) else { return };
        ui.set_cursor_icon(CursorIcon::PointingHand);
        let c = theme::of(ui);
        let reads = |net: Option<usize>| {
            let Some(net) = net.and_then(|net| board.sheet_nets[net]) else { return String::new() };
            [volts(scene.now.volts(net)), level(board, scene.now, net).to_owned()].join("  ").trim_end().to_owned()
        };
        let title_of = |net: Option<usize>| net.map_or("Not connected".to_owned(), |net| plain(&drawn.nets[net]).to_owned());
        let outline = |bounds: [f32; 4]| {
            let frame = place.rect(bounds).expand(2.0);
            ui.painter_at(response.rect).rect_stroke(frame, 2.0, Stroke::new(1.5, c.sheet.pick), egui::StrokeKind::Outside);
        };
        let (title, value, more) = match under {
            Under::Pin(symbol, pin) => {
                let (symbol, pin) = (&page.symbols[symbol], symbol_pin(page, symbol, pin));
                let more = format!(
                    "{}.{} {}",
                    symbol.name,
                    pin.pads.join(","),
                    if pin.pads.contains(&pin.name) { "" } else { &pin.name }
                );
                (title_of(net), reads(net), more.trim_end().to_owned())
            }
            Under::Net(_) => (title_of(net), reads(net), String::new()),
            Under::Symbol(symbol) => {
                let symbol = &page.symbols[symbol];
                outline(symbol.body);
                let more = if symbol.not_fitted { format!("{}, not fitted", symbol.value) } else { symbol.value.clone() };
                (format!("{}{}", symbol.name, symbol.unit), String::new(), more)
            }
            Under::Box(index) => {
                outline(page.boxes[index].bounds);
                let says =
                    if page.boxes[index].sheet.is_some() { "Double click opens this sheet." } else { "Its file is missing." };
                (page.boxes[index].name.clone(), String::new(), says.to_owned())
            }
        };
        tell(ui, response.rect, at, &title, &value, &more, c);
    }
}

/// The net of the drawing that is this one of the board. A fault can have joined two of them: then the first is taken.
fn net_of(board: &Board, drawn: &Drawn, name: &str) -> Option<usize> {
    let same = drawn.nets.iter().position(|own| own == name);
    same.or_else(|| board.sheet_nets.iter().position(|own| own.is_some() && *own == board.net(name)))
}

fn symbol_pin(page: &Page, symbol: usize, pin: usize) -> &drawn::Pin {
    &page.symbols[symbol].pins[pin]
}

fn page_of(board: &Board, sheet: usize) -> Option<&Page> {
    board.schematic.as_ref()?.pages.get(sheet)
}

/// Lines around symbols with a problem, without a model, and the chosen one: the same as on the board.
fn edges(painter: &Painter, scene: &Scene, page: &Page, place: &Place, inks: &Inks, c: &theme::Colours) {
    for symbol in page.symbols.iter().filter(|symbol| symbol.is_part) {
        let frame = place.rect(symbol.body).expand(2.0);
        if !frame.intersects(painter.clip_rect()) {
            continue;
        }
        let is_chosen = matches!(scene.chosen, Some(Thing::Part { name, .. }) if *name == symbol.name);
        let is_missing = scene.board.missing.iter().any(|lack| lack.parts.contains(&symbol.name));
        let edge = match worst_at(scene.now, &symbol.name) {
            _ if is_chosen => Stroke::new(2.0, inks.pick),
            Some(weight) => Stroke::new(1.5, if weight == Weight::Error { c.error } else { c.warning }),
            None if is_missing => {
                // broken lines: nothing stands there as far as the simulation goes
                let corners = [frame.left_top(), frame.right_top(), frame.right_bottom(), frame.left_bottom(), frame.left_top()];
                painter.extend(Shape::dashed_line(&corners, Stroke::new(1.5, inks.value), 5.0, 3.0));
                continue;
            }
            None => continue,
        };
        painter.rect_stroke(frame, 2.0, edge, egui::StrokeKind::Outside);
        if is_chosen && let Some(Thing::Part { pad: Some(pad), .. }) = scene.chosen {
            for pin in symbol.pins.iter().filter(|pin| pin.pads.contains(pad)) {
                painter.line_segment(pin.ends.map(|end| place.to_screen(end)), Stroke::new(3.0, inks.pick));
            }
        }
    }
}

/// Writes a number into its place, if it can be read there.
fn write_value(painter: &Painter, text: &str, room: [f32; 4], side: i8, upright: bool, place: &Place, colour: Color32) {
    let field = place.rect(room);
    if !field.intersects(painter.clip_rect()) {
        return;
    }
    let (long, high) = if upright { (field.height(), field.width()) } else { (field.width(), field.height()) };
    // all are as large as the smallest place allows, so that they look alike: six letters, each 0.6 times as wide as high
    let usual = kicad::sheets::LONG as f32 * place.scale / (6.0 * 0.61);
    let size = usual.min(high * 1.3).min(VALUE).floor();
    if size < SMALLEST_VALUE {
        return;
    }
    let mut galley = painter.layout_no_wrap(text.to_owned(), FontId::monospace(size), colour);
    if galley.size().x > long {
        let smaller = (size * long / galley.size().x).floor();
        if smaller < SMALLEST_VALUE {
            return;
        }
        galley = painter.layout_no_wrap(text.to_owned(), FontId::monospace(smaller), colour);
    }
    let own = galley.size();
    if upright {
        let at = pos2(field.center().x - own.y / 2.0, field.center().y + own.x / 2.0);
        painter.add(TextShape::new(at, galley, colour).with_angle(-std::f32::consts::FRAC_PI_2));
    } else {
        let x = match side {
            ..0 => field.left(),
            0 => field.center().x - own.x / 2.0,
            1.. => field.right() - own.x,
        };
        painter.galley(pos2(x, field.center().y - own.y / 2.0), galley, colour);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheets() -> (Board, Arc<Drawn>, Sheets) {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../kicad/tests/files/look/look.kicad_sch");
        let drawn = Arc::new(Drawn::new(&kicad::draw_schematic(&file, None).unwrap()));
        let mut board = Board::default();
        board.name = "look".into();
        board.schematic = Some(drawn.clone());
        let mut sheets = Sheets::default();
        sheets.follow(&board, &drawn);
        (board, drawn, sheets)
    }

    #[test]
    fn what_is_chosen_comes_into_sight_and_the_rest_stays_where_it_was() {
        let (board, drawn, mut sheets) = sheets();
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0));
        sheets.views[0].area = Some(area);
        sheets.fit_page(&drawn.pages[0]);
        let middle_of = |part: &str, place: Place| {
            let bounds = drawn.pages[0].bounds_of_part(part, None).unwrap();
            place.rect(bounds).center()
        };
        let there = middle_of("X4", sheets.views[0].place.unwrap());
        sheets.zoom(3.0, Some(there), &board);
        let before = sheets.views[0].place.unwrap();
        // a dock opens in the same moment as something is chosen that is in sight
        let narrower = Rect::from_min_size(pos2(0.0, 0.0), vec2(700.0, 700.0));
        sheets.reveal = Some(Thing::part("X4"));
        let sight = before.rect(drawn.pages[0].bounds_of_part("X4", None).unwrap());
        assert!(narrower.shrink(24.0).contains_rect(sight), "{sight:?}");
        sheets.go_to_reveal(&board, &drawn, narrower);
        assert_eq!(sheets.views[0].place, Some(before));
        // something far away moves the sheet, but does not change how large it is
        sheets.reveal = Some(Thing::part("R8"));
        sheets.go_to_reveal(&board, &drawn, narrower);
        let after = sheets.views[0].place.unwrap();
        assert!((after.scale - before.scale).abs() < 1e-4 && after != before);
        assert!(narrower.contains_rect(after.rect(drawn.pages[0].bounds_of_part("R8", None).unwrap())));
    }

    #[test]
    fn every_sheet_stays_where_it_was_looked_at() {
        let (board, drawn, mut sheets) = sheets();
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0));
        for (index, page) in drawn.pages.iter().enumerate() {
            sheets.open(index);
            sheets.views[index].area = Some(area);
            sheets.fit_page(page);
        }
        sheets.zoom(3.0, None, &board);
        let there = sheets.views[1].place;
        sheets.open(0);
        sheets.zoom(2.0, None, &board);
        sheets.open(1);
        assert_eq!((sheets.now_open(), sheets.views[1].place), (1, there));
    }
}
