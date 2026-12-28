//! What is plugged in, and displays, which stand around the board with a line to their connectors.
use crate::glance::{plug_name, volts};
use crate::grips::is_chosen;
use crate::hands::Hands;
use crate::icons::{self, Icon};
use crate::live::{Board, Weight};
use crate::menus;
use crate::paint::Place;
use crate::plan::{Sign, Stand};
use crate::stage::{Done, Scene, Thing, serious_at, worst_at};
use crate::theme;
use eframe::egui;
use egui::epaint::CubicBezierShape;
use egui::{
    Align2, Color32, ColorImage, CornerRadius, Pos2, Rect, Role, Sense, Shape, Stroke, TextureHandle, TextureOptions, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use std::collections::BTreeMap;

const HEIGHT: f32 = 27.0;
/// Height of a picture that has no place on its part, as a share of the window: the board is worth more.
const PICTURE: f32 = 0.2;
/// A window narrower than this has no room for the names of products.
const NARROW: f32 = 1000.0;
/// Letters of a product's name.
const LONGEST: usize = 24;

#[derive(Debug, Clone, PartialEq)]
struct Label {
    /// Reference of the plug or screen.
    name: String,
    /// In full, for screen readers and tooltips.
    is: String,
    /// What kind of thing it is, what there is to say about it now, and which product.
    kind: String,
    value: String,
    product: String,
    is_plug: bool,
    has_picture: bool,
    /// The part it goes into, by its place in the picture.
    connector: Option<usize>,
    /// Left, top, right and bottom of that.
    bounds: Option<[f32; 4]>,
    size: Vec2,
}

#[derive(Default)]
pub struct Signs {
    labels: Vec<Label>,
    changed: bool,
    pictures: BTreeMap<String, (u64, TextureHandle, Empty)>,
    /// The one under the mouse in the last picture, whose line is bright.
    pointed: Option<String>,
}

impl Signs {
    /// Brings the list of signs in line with the board. `room`: for board and signs together.
    pub fn update(&mut self, ui: &Ui, scene: &Scene, room: Vec2, is_shown: bool) {
        let board = scene.board;
        self.load_pictures(ui, scene);
        let connector = |at: &[String]| at.iter().find_map(|part| board.picture.find(part));
        let mut labels: Vec<Label> = Vec::new();
        // hidden ones leave their room to the board
        for plug in board.plugs.iter().filter(|_| is_shown) {
            let (kind, product) = plug_name(plug);
            let is_in = scene.now.is_in(&plug.name);
            let feeds = kind == "Battery" || kind == "Power supply";
            let value = if feeds && is_in { feed(scene, &plug.name).unwrap_or_default() } else { String::new() };
            let product = if room.x < NARROW || !scene.taste.products || product.chars().count() > LONGEST {
                String::new()
            } else {
                product
            };
            labels.push(Label {
                name: plug.name.clone(),
                is: plug.is.clone(),
                kind,
                value,
                product,
                is_plug: true,
                ..Self::blank(connector(&plug.at), board)
            });
        }
        for name in
            scene.now.screens.keys().filter(|name| is_shown && board.plug(name).is_none() && own_place(scene, name).is_none())
        {
            let value = board.part(name).map_or_default(|part| part.value.clone());
            let at = board.picture.find(name);
            labels.push(Label {
                name: name.clone(),
                is: format!("Picture from {name} {value}"),
                kind: format!("Picture from {name}"),
                ..Self::blank(at, board)
            });
        }
        for label in &mut labels {
            label.has_picture = scene.now.screens.contains_key(&label.name);
            let long = |text: &str, font| {
                if text.is_empty() {
                    0.0
                } else {
                    ui.painter().layout_no_wrap(text.to_owned(), font, Color32::WHITE).size().x + 7.0
                }
            };
            let words =
                long(&label.kind, theme::text()) + long(&label.value, theme::mono()) + long(&label.product, theme::text());
            // in steps, or everything would move with every digit
            let wide = ((words + if label.is_plug { 36.0 } else { 12.0 }) / 6.0).ceil() * 6.0;
            let high = (PICTURE * room.y).clamp(60.0, 220.0).round();
            label.size = if label.has_picture { vec2(wide.max(high * 4.0 / 3.0), HEIGHT + high) } else { vec2(wide, HEIGHT) };
        }
        let same = labels.len() == self.labels.len()
            && labels.iter().zip(&self.labels).all(|(a, b)| (a.size, a.bounds) == (b.size, b.bounds));
        self.changed |= !same;
        self.labels = labels;
    }
    fn blank(connector: Option<usize>, board: &Board) -> Label {
        let bounds = connector.map(|part| board.picture.parts[part].bounds);
        let none = String::new;
        Label {
            name: none(),
            is: none(),
            kind: none(),
            value: none(),
            product: none(),
            is_plug: false,
            has_picture: false,
            connector,
            bounds,
            size: Vec2::ZERO,
        }
    }
    fn load_pictures(&mut self, ui: &Ui, scene: &Scene) {
        for (name, screen) in &scene.now.screens {
            let is_new = self.pictures.get(name).is_none_or(|(version, ..)| *version != screen.version);
            if !is_new || screen.width == 0 {
                continue;
            }
            let pixels = screen.rgb.as_chunks::<3>().0;
            let empty = match pixels.first() {
                _ if screen.rgb.iter().all(|part| *part < 8) => Empty::Off,
                Some(first) if pixels.iter().all(|pixel| pixel == first) => {
                    Empty::OneColour(first.iter().map(|part| u32::from(*part)).sum::<u32>() > 380)
                }
                _ => Empty::No,
            };
            let image = ColorImage::from_rgb([screen.width as usize, screen.height as usize], &screen.rgb);
            let sharp = if screen.width < 400 { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
            if let Some((version, texture, old)) = self.pictures.get_mut(name) {
                texture.set(image, sharp);
                (*version, *old) = (screen.version, empty);
            } else {
                let texture = ui.ctx().load_texture(format!("screen {name}"), image, sharp);
                self.pictures.insert(name.clone(), (screen.version, texture, empty));
            }
        }
        self.pictures.retain(|name, _| scene.now.screens.contains_key(name));
    }
    /// Whether there are other signs than before, once.
    pub fn changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
    pub fn places(&self) -> impl Iterator<Item = Sign> {
        self.labels.iter().map(|label| {
            let [left, top, right, bottom] = label.bounds.unwrap_or([0.0, 1e6, 0.0, 1e6]);
            Sign { x: f32::midpoint(left, right), y: f32::midpoint(top, bottom), w: label.size.x, h: label.size.y }
        })
    }
    pub fn has_picture(&self, name: &str) -> bool {
        self.pictures.contains_key(name)
    }

    // ---- lines ------------------------------------------------------------------------------------------------------------
    /// From the connector straight to the nearest edge of the board, and from there to the sign.
    fn way(place: &Place, label: &Label, stand: &Stand) -> Option<[Pos2; 3]> {
        let own = place.rect(label.bounds?);
        let [right, down] = stand.edge.out();
        let out = vec2(right, down);
        let from = own.center() + vec2(right * own.width() / 2.0, down * own.height() / 2.0);
        let edge = pos2(place.x + stand.x * place.scale, place.y + stand.y * place.scale);
        let exit = if stand.edge.is_flat() { pos2(from.x, edge.y) } else { pos2(edge.x, from.y) };
        let half = vec2(right * label.size.x, down * label.size.y) / 2.0;
        // a connector that reaches farther than the board has its line begin at its own edge
        let exit = if (exit - from).dot(out) < 0.0 { from } else { exit };
        Some([from, exit, edge + stand.out * out - half])
    }
    fn is_bright(&self, scene: &Scene, label: &Label, pointed: Option<usize>) -> bool {
        let connector = label.connector.map(|part| scene.board.picture.parts[part].name.as_str());
        let chosen = is_chosen(scene, &label.name) || connector.is_some_and(|name| is_chosen(scene, name));
        chosen || self.pointed.as_ref() == Some(&label.name) || pointed.is_some() && pointed == label.connector
    }
    /// The part of the lines that runs over the board. It lies under the parts and is hardly seen.
    pub fn lines_below(&self, painter: &egui::Painter, place: &Place, stands: &[Stand], scene: &Scene) {
        for (label, stand) in self.labels.iter().zip(stands).filter(|(label, _)| !label.is_plug || scene.now.is_in(&label.name)) {
            if let Some([from, exit, _]) = Self::way(place, label, stand) {
                painter.line_segment([from, exit], Stroke::new(2.0, theme::mix(scene.coat.zone, scene.coat.silk, 0.45)));
            }
        }
    }
    /// The rest of them, and all of the one that is pointed at. `pointed`: the part under the mouse.
    fn line(&self, ui: &Ui, place: &Place, label: &Label, stand: &Stand, scene: &Scene, pointed: Option<usize>) {
        let Some([from, exit, to]) = Self::way(place, label, stand) else { return };
        let c = theme::of(ui);
        let is_bright = self.is_bright(scene, label, pointed);
        let pen = Stroke::new(2.0, if is_bright { c.accent } else { theme::mix(c.ground, c.dim, 0.75) });
        if is_bright {
            ui.painter().line_segment([from, exit], Stroke::new(2.0, scene.coat.pick));
            ui.painter().circle_filled(from, 3.5, scene.coat.pick);
        }
        let [right, down] = stand.edge.out();
        let bend = vec2(right, down) * (0.5 * (to - exit).dot(vec2(right, down))).max(0.0);
        let curve = CubicBezierShape::from_points_stroke([exit, exit + bend, to - bend, to], false, Color32::TRANSPARENT, pen);
        ui.painter().add(Shape::CubicBezier(curve));
    }

    // ---- signs ------------------------------------------------------------------------------------------------------------
    #[expect(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        place: &Place,
        stands: &[Stand],
        scene: &Scene,
        hands: &mut Hands,
        pointed: Option<usize>,
        done: &mut Vec<Done>,
    ) {
        self.on_the_board(ui, place, scene);
        let mut under = None;
        for (label, stand) in self.labels.iter().zip(stands) {
            let [right, down] = stand.edge.out();
            // the stand is on the board as it is seen, so it is never mirrored
            let edge = pos2(place.x + stand.x * place.scale, place.y + stand.y * place.scale);
            let field = Rect::from_center_size(edge + stand.out * vec2(right, down), label.size);
            let is_in = !label.is_plug || scene.now.is_in(&label.name);
            if is_in {
                self.line(ui, place, label, stand, scene, pointed);
            }
            if ui.clip_rect().intersects(field) && self.sign(ui, field, label, is_in, scene, hands, done) {
                under = Some(label.name.clone());
            }
        }
        if under != self.pointed {
            self.pointed = under;
            ui.request_repaint();
        }
    }

    /// Returns whether the mouse is on it.
    #[expect(clippy::too_many_arguments)]
    fn sign(
        &self,
        ui: &mut Ui,
        field: Rect,
        label: &Label,
        is_in: bool,
        scene: &Scene,
        hands: &mut Hands,
        done: &mut Vec<Done>,
    ) -> bool {
        let c = theme::of(ui);
        let row = Rect::from_min_max(pos2(field.left(), field.bottom() - HEIGHT), field.right_bottom());
        let socket = Rect::from_min_size(row.min, vec2(if label.is_plug { 32.0 } else { 0.0 }, HEIGHT));
        let rest = Rect::from_min_max(pos2(socket.right(), field.top()), field.right_bottom());
        let open = ui.interact(rest, ui.scope_id().with(("sign", &label.name)), Sense::click());
        open.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("About {}", label.is)));
        let fill = if is_chosen(scene, &label.name) {
            c.chosen
        } else if open.hovered() {
            c.hover
        } else {
            c.panel
        };
        ui.painter().rect_filled(field, 5.0, fill);
        if label.has_picture {
            let frame = Rect::from_min_max(field.min, pos2(field.right(), row.top()));
            ui.painter().rect_filled(frame, CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, SCREEN);
            self.show(ui, &label.name, frame.shrink(2.0));
        }
        let ink = match worst_at(scene.now, &label.name) {
            Some(Weight::Error) => c.error,
            Some(_) => c.warning,
            None if is_in => c.ink,
            None => c.dim,
        };
        let mut x = socket.right() + if label.is_plug { 0.0 } else { 7.0 };
        for (text, font, ink) in
            [(&label.kind, theme::text(), ink), (&label.value, theme::mono(), ink), (&label.product, theme::text(), c.dim)]
        {
            if !text.is_empty() {
                x = ui.painter().text(pos2(x, row.center().y), Align2::LEFT_CENTER, text, font, ink).right() + 7.0;
            }
        }
        icons::focus_ring(ui, &open);
        if open.clicked() {
            done.push(Done::Chose(Some(Thing::part(&label.name))));
        }
        let thing = Thing::part(&label.name);
        open.context_menu(|ui| done.extend(menus::thing(ui, scene.board, scene.now, hands, scene.keys, Some(&thing))));
        let mut is_under = open.hovered();
        open.on_hover_ui(|ui| {
            icons::hint(ui, &label.is, "");
            for problem in serious_at(scene.now, &label.name) {
                ui.label(&problem.message);
            }
        });
        if label.is_plug {
            let pull = ui.interact(socket, ui.scope_id().with(("socket", &label.name)), Sense::click());
            let says = if is_in { format!("Pull out {}", label.is) } else { format!("Plug in {}", label.is) };
            pull.widget_info(|| WidgetInfo::selected(Role::Button, true, is_in, &says));
            icons::paint_button(
                ui,
                socket.shrink2(vec2(2.0, 1.0)),
                &pull,
                if is_in { Icon::Plug } else { Icon::Unplugged },
                is_in,
            );
            if pull.clicked() {
                hands.plug(scene.link, &label.name, !is_in);
            }
            is_under |= pull.hovered();
            pull.on_hover_ui(|ui| icons::hint(ui, &says, ""));
        }
        is_under
    }

    // ---- displays ---------------------------------------------------------------------------------------------------------
    /// Displays that have a place of their own in the drawing are shown there.
    fn on_the_board(&self, ui: &Ui, place: &Place, scene: &Scene) {
        for name in scene.now.screens.keys() {
            let Some(own) = own_place(scene, name) else { continue };
            let part = scene.board.picture.find(name).map(|part| &scene.board.picture.parts[part]);
            if part.is_none_or(|part| part.back != place.back) {
                continue;
            }
            let own = place.rect(own);
            ui.painter().rect_filled(own, 2.0, SCREEN);
            self.show(ui, name, own.shrink(1.0));
            if let Some(connector) =
                part.map(|part| place.rect(part.bounds)).filter(|pins| own.width() > 40.0 && !own.contains_rect(*pins))
            {
                // it hides its reference, so it says what it is
                let at = own.left_top() + vec2(6.0, 4.0);
                if !connector.contains(at) && !self.shows_nothing(name) {
                    ui.painter().text(at, Align2::LEFT_TOP, name, theme::small(), scene.coat.silk);
                }
            }
        }
    }
    fn shows_nothing(&self, name: &str) -> bool {
        self.pictures.get(name).is_none_or(|(_, _, empty)| *empty == Empty::Off)
    }
    /// The picture of a display as large as fits into `room`, in its own proportions. One that shows nothing says so.
    pub fn show(&self, ui: &Ui, name: &str, room: Rect) {
        let texture = self.pictures.get(name).filter(|_| !self.shows_nothing(name));
        let Some((_, texture, empty)) = texture else {
            let text = if room.width() > 130.0 { "Display, off" } else { "Off" };
            ui.painter().with_clip_rect(room.intersect(ui.clip_rect())).text(
                room.center(),
                Align2::CENTER_CENTER,
                text,
                theme::small(),
                QUIET,
            );
            return;
        };
        let size = texture.resolution_vec2();
        let scale = (room.width() / size.x).min(room.height() / size.y);
        let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        ui.painter().image(texture.id(), Rect::from_center_size(room.center(), size * scale), whole, Color32::WHITE);
        if let Empty::OneColour(is_light) = empty {
            let ink = if *is_light { Color32::BLACK } else { Color32::WHITE };
            let painter = ui.painter().with_clip_rect(room.intersect(ui.clip_rect()));
            let text = if room.width() > 190.0 { "Nothing in the picture" } else { "No picture" };
            painter.text(room.center(), Align2::CENTER_CENTER, text, theme::small(), ink);
        }
    }
}

/// Whether there is something to see in a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Empty {
    No,
    /// All black: the display is off.
    Off,
    /// The same colour everywhere, and whether it is a light one.
    OneColour(bool),
}

/// Behind a picture, and the words on a display that is off. A dark display is grey, not black.
pub const SCREEN: Color32 = Color32::from_rgb(0x20, 0x24, 0x27);
const QUIET: Color32 = Color32::from_rgb(0x98, 0xa1, 0xa6);

/// What a battery or supply gives right now, from the plug's own pins.
fn feed(scene: &Scene, plug: &str) -> Option<String> {
    let pins = &scene.board.part(plug)?.pins;
    let level = |pin: &board::PinSpec| scene.now.volts(scene.board.net(pin.net.as_ref()?)?);
    let (low, high) =
        pins.iter().filter_map(level).fold((f32::MAX, f32::MIN), |(low, high), volts| (low.min(volts), high.max(volts)));
    (high > low).then(|| volts(Some(((high - low) * 10.0).round() / 10.0)).replace("0 V", " V"))
}

/// The place of a display that the drawing shows: the largest piece of what its footprint draws that has no pads, because a
/// display does not cover its own pins. A chip with pins all around has none, and what it shows stands beside the board.
fn own_place(scene: &Scene, name: &str) -> Option<[f32; 4]> {
    let picture = &scene.board.picture;
    let part = &picture.parts[picture.find(name)?];
    let screen = &scene.now.screens[name];
    let shape = if screen.width == 0 { (16.0, 10.0) } else { (screen.width as f32, screen.height as f32) };
    let pads = part.pads.iter().map(|pad| pad.bounds).fold(crate::shape::NOWHERE, crate::shape::joined);
    free_place(part.reach, pads, [picture.width, picture.height], shape)
}
/// `reach` and `pads` as left, top, right and bottom. Where the part hangs over the edge of the board, it covers nothing there.
fn free_place(reach: [f32; 4], pads: [f32; 4], [wide, tall]: [f32; 2], (width, height): (f32, f32)) -> Option<[f32; 4]> {
    let size = |[a, b, c, d]: [f32; 4]| ((c - a).max(0.0), (d - b).max(0.0));
    // of the picture that fits in
    let shown = |place: [f32; 4]| {
        let (w, h) = size(place);
        let scale = (w / width).min(h / height);
        width * height * scale * scale
    };
    let [left, top, right, bottom] = reach;
    let around = |[a, b, c, d]: [f32; 4]| {
        [
            [left.max(c), top, right, bottom],
            [left, top, right.min(a), bottom],
            [left, top.max(d), right, bottom],
            [left, top, right, bottom.min(b)],
        ]
    };
    let (w, h) = size(reach);
    let best = |pieces: [[f32; 4]; 4]| {
        let piece = pieces.into_iter().max_by(|a, b| shown(*a).total_cmp(&shown(*b)))?;
        let (free_w, free_h) = size(piece);
        (free_w.min(free_h) > 5.0 && free_w * free_h > 0.5 * w * h && shown(piece) > 0.35 * free_w * free_h).then_some(piece)
    };
    best(around([0.0, 0.0, wide, tall])).or_else(|| best(around(pads)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_has_a_place_and_a_chip_has_none() {
        let board = [40.0, 90.0];
        // four pins at the edge of the board, and the display over the edge
        let hanging = free_place([38.0, 70.0, 66.0, 80.0], [38.5, 71.0, 39.5, 79.0], board, (128.0, 64.0));
        assert_eq!(hanging, Some([40.0, 70.0, 66.0, 80.0]));
        // one on the board, with its contacts at one side
        assert_eq!(
            free_place([5.0, 5.0, 35.0, 25.0], [10.0, 23.0, 30.0, 25.0], board, (320.0, 200.0)),
            Some([5.0, 5.0, 35.0, 23.0])
        );
        // a chip that puts text into a video picture
        assert_eq!(free_place([5.0, 5.0, 11.4, 14.7], [5.0, 5.0, 11.4, 14.7], board, (720.0, 480.0)), None);
        // a plug
        assert_eq!(free_place([5.0, 5.0, 14.0, 30.0], [5.0, 8.0, 14.0, 27.0], board, (640.0, 480.0)), None);
    }
}
