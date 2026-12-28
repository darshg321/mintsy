//! The board in the middle of the window: moving it, what is under the mouse, and everything that is drawn on it.
use crate::glance::{level, plain, volts};
use crate::grips;
use crate::hands::Hands;
use crate::icons;
use crate::link::Link;
use crate::live::{Board, Lamp, Now, Problem, Weight};
use crate::paint::{LEGIBLE, Look, Painted, Place};
use crate::picture::Under;
use crate::plan::{self, Stand};
use crate::signs::Signs;
use crate::theme::{self, Coat, Colours};
use eframe::egui;
use egui::epaint::Mesh;
use egui::{
    Color32, CursorIcon, Event, MouseWheelUnit, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2,
};

/// Something that can be chosen. By name, because the board may be built again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Thing {
    Part { name: String, pad: Option<String> },
    Net(String),
}
impl Thing {
    pub fn part(name: &str) -> Self {
        Self::Part { name: name.to_owned(), pad: None }
    }
    pub fn name(&self) -> &str {
        match self {
            Self::Part { name, .. } | Self::Net(name) => name,
        }
    }
}

/// Points per millimetre at most: a pad of 0.2 mm fills the hand.
const CLOSEST: f32 = 250.0;
/// Points by which a hand may miss a pad or a track.
const SLACK: f32 = 2.0;
/// Size of the references in the parts.
const LABEL: f32 = 12.5;

#[derive(Default)]
pub struct Stage {
    pub back: bool,
    place: Option<Place>,
    /// The whole board is in sight, and stays so when the window changes.
    pub home: bool,
    area: Option<Rect>,
    /// Where the last click was and what it met. A second one at the same place means the same thing, even if the board has
    /// made room for a dock meanwhile.
    clicked: Option<(Pos2, Under)>,
    /// Bring this part into sight.
    pub reveal: Option<String>,
    stands: Vec<Stand>,
    painted: Painted,
    glow: Mesh,
    board: Option<(String, u64)>,
    /// The wheel of a mouse zooms, two fingers on a touchpad move.
    is_wheel: bool,
    signs: Signs,
    /// The part under the mouse, by its place in the picture.
    pointed: Option<usize>,
}

/// Everything that is needed to draw the board.
pub struct Scene<'a> {
    pub board: &'a Board,
    pub now: &'a Now,
    pub link: &'a Link,
    pub chosen: Option<&'a Thing>,
    /// The colours of the side that is seen.
    pub coat: &'a Coat,
}

/// What somebody did on the board that the rest of the window has to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Chose(Option<Thing>),
}

impl Stage {
    pub fn show(&mut self, ui: &mut Ui, scene: &Scene, hands: &mut Hands) -> Vec<Done> {
        let c = theme::of(ui);
        let area = ui.available_rect_before_wrap();
        let mut done = Vec::new();
        let response = ui.interact(area, ui.scope_id().with("board"), Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Group, true, "The board. Arrow keys move it, plus and minus zoom.")
        });
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, c.ground);
        let key = (scene.board.name.clone(), scene.board.generation);
        if self.board.as_ref() != Some(&key) {
            if self.board.as_ref().is_none_or(|(name, _)| *name != key.0) {
                (self.back, self.home, self.place) = (false, true, None);
            }
            self.board = Some(key.clone());
        }
        self.signs.update(ui, scene, area.size());
        if self.place.is_none() || self.area != Some(area) || self.signs.changed() {
            self.area = Some(area);
            if self.place.is_none() || self.home {
                self.fit(scene.board);
            }
        }
        self.reveal(scene.board);
        self.look_around(ui, &response, scene.board);
        let Some(place) = self.place else { return done };

        let (net, pad) = match scene.chosen {
            Some(Thing::Net(name)) => (scene.board.net(name), None),
            Some(Thing::Part { name, pad: Some(pad) }) => {
                let part = scene.board.picture.find(name);
                let pad = part.and_then(|part| {
                    Some((part, scene.board.picture.parts[part].pads.iter().position(|own| own.number == *pad)?))
                });
                (None, pad)
            }
            _ => (None, None),
        };
        let pixel = 1.0 / ui.pixels_per_point();
        let look = Look { place, sight: area, pixel, dark: ui.visuals().dark_mode, net, pad, board: key };
        self.painted.update(look, scene.board, c, scene.coat);
        painter.add(Shape::Mesh(self.painted.under.clone()));
        self.signs.lines_below(&painter, &place, &self.stands, scene);
        self.bodies(&painter, scene, pixel);
        painter.add(Shape::Mesh(self.painted.over.clone()));
        self.edges(&painter, scene, c);
        self.lamps(&painter, scene);
        self.labels(&painter, scene);
        grips::draw(ui, &place, scene, hands, self.back, &mut done);
        self.signs.draw(ui, &place, &self.stands, scene, hands, self.pointed, &mut done);
        self.marks(ui, scene, c, &mut done);
        self.probe(ui, &response, scene, c, &mut done);
        icons::focus_ring(ui, &response);
        done
    }

    /// Where a point of the board is in the window.
    pub fn on_screen(&self, point: crate::shape::Point) -> Option<Pos2> {
        self.place.map(|place| place.to_screen(point))
    }
    pub fn has_picture(&self, name: &str) -> bool {
        self.signs.has_picture(name)
    }
    pub fn show_picture(&self, ui: &Ui, name: &str, room: Rect) {
        self.signs.show(ui, name, room);
    }

    // ---- looking around -------------------------------------------------------------------------------------------------
    /// Shows the whole board, with what stands around it.
    pub fn fit(&mut self, board: &Board) {
        let Some(area) = self.area else { return };
        let [left, top, right, bottom] = board.picture.extent;
        let width = board.picture.width;
        let seen = |x: f32| if self.back { width - x } else { x };
        let extent = [seen(left).min(seen(right)), top, seen(left).max(seen(right)), bottom];
        // in a low window the board is worth more than the signs around it
        let signs: Vec<plan::Sign> = self.signs.places().map(|sign| plan::Sign { x: seen(sign.x), ..sign }).collect();
        let plan = plan::arrange(extent, &signs, area.width(), area.height());
        self.stands = plan.stands;
        self.place = Some(Place { scale: plan.scale, x: area.left() + plan.x, y: area.top() + plan.y, back: self.back, width });
        self.home = true;
    }
    pub fn turn(&mut self, board: &Board) {
        self.back = !self.back;
        self.fit(board);
    }
    fn keep_in_sight(&mut self, board: &Board) {
        let (Some(place), Some(area)) = (&mut self.place, self.area) else { return };
        let (wide, tall) = (board.picture.width * place.scale, board.picture.height * place.scale);
        let middle = area.center();
        place.x = place.x.clamp(middle.x - wide, middle.x);
        place.y = place.y.clamp(middle.y - tall, middle.y);
    }
    /// Moves the view by points.
    pub fn go(&mut self, by: Vec2, board: &Board) {
        if let Some(place) = &mut self.place {
            (place.x, place.y) = (place.x + by.x, place.y + by.y);
            self.home = false;
        }
        self.keep_in_sight(board);
    }
    pub fn zoom(&mut self, factor: f32, around: Option<Pos2>, board: &Board) {
        let (Some(place), Some(area)) = (&mut self.place, self.area) else { return };
        let around = around.unwrap_or_else(|| area.center());
        let [left, top, right, bottom] = board.picture.extent;
        let smallest = 0.4 * (area.width() / (right - left)).min(area.height() / (bottom - top));
        let scale = (place.scale * factor).clamp(smallest.min(CLOSEST), CLOSEST);
        let share = scale / place.scale;
        (place.x, place.y) = (around.x - (around.x - place.x) * share, around.y - (around.y - place.y) * share);
        place.scale = scale;
        self.home = false;
        self.keep_in_sight(board);
    }
    /// Turns the board over if the part is on the other side, and moves it no farther than needed.
    fn reveal(&mut self, board: &Board) {
        let Some(name) = self.reveal.take() else { return };
        let Some(part) = board.picture.find(&name).map(|part| &board.picture.parts[part]) else { return };
        if part.back != self.back {
            self.turn(board);
        }
        let (Some(place), Some(area)) = (self.place, self.area) else { return };
        let (own, room) = (place.rect(part.bounds), area.shrink(24.0));
        let step = |low: f32, high: f32, from: f32, to: f32| {
            if low < from {
                from - low
            } else if high > to {
                (to - high).max(from - low)
            } else {
                0.0
            }
        };
        let by = vec2(
            step(own.left(), own.right(), room.left(), room.right()),
            step(own.top(), own.bottom(), room.top(), room.bottom()),
        );
        if by != Vec2::ZERO {
            let home = self.home;
            self.go(by, board);
            self.home = home;
        }
    }
    fn look_around(&mut self, ui: &Ui, response: &Response, board: &Board) {
        if response.dragged() {
            ui.set_cursor_icon(CursorIcon::Grabbing);
            self.go(response.drag_delta(), board);
        }
        if !response.contains_pointer() {
            return;
        }
        let (scroll, zoom, pointer) = ui.input(|input| {
            for event in &input.events {
                if let Event::MouseWheel { unit, .. } = event {
                    self.is_wheel = *unit != MouseWheelUnit::Point;
                }
            }
            (input.smooth_scroll_delta(), input.zoom_delta(), input.pointer.hover_pos())
        });
        let factor = if self.is_wheel { (scroll.y * 0.005).exp() } else { 1.0 };
        if zoom != 1.0 || factor != 1.0 {
            self.zoom(zoom * factor, pointer, board);
        } else if !self.is_wheel && scroll != Vec2::ZERO {
            self.go(scroll, board);
        }
    }

    // ---- drawing --------------------------------------------------------------------------------------------------------
    fn bodies(&self, painter: &Painter, scene: &Scene, pixel: f32) {
        let (Some(place), coat) = (self.place, scene.coat) else { return };
        let sight = painter.clip_rect();
        let is_off = crate::glance::is_off(scene.board, scene.now);
        for part in scene.board.picture.parts.iter().filter(|part| part.back == self.back) {
            if !place.rect(part.bounds).intersects(sight) {
                continue;
            }
            let points: Vec<Pos2> = part.body.iter().map(|corner| place.to_screen(*corner)).collect();
            let is_missing = scene.board.missing.iter().any(|lack| lack.parts.contains(&part.name));
            let is_there = scene.board.part(&part.name).is_some();
            let dead = is_off || scene.now.is_dead(&part.name);
            let fill = if is_missing || !is_there {
                0.0
            } else if dead {
                0.3
            } else {
                0.72
            };
            let edge = Stroke::new(pixel.max(0.75), if is_there { coat.edge } else { coat.edge.gamma_multiply(0.5) });
            painter.add(Shape::convex_polygon(
                points.clone(),
                coat.body.gamma_multiply(fill),
                if is_missing { Stroke::NONE } else { edge },
            ));
            if is_missing {
                // broken lines: nothing stands there as far as the simulation goes
                let closed: Vec<Pos2> = points.iter().chain(points.first()).copied().collect();
                painter.extend(Shape::dashed_line(&closed, Stroke::new(1.5, coat.silk), 5.0, 3.0));
            }
        }
    }
    /// Lines around parts with a problem and the chosen one, over everything that belongs to them.
    fn edges(&self, painter: &Painter, scene: &Scene, c: &Colours) {
        let Some(place) = self.place else { return };
        for part in scene.board.picture.parts.iter().filter(|part| part.back == self.back) {
            let is_chosen = matches!(scene.chosen, Some(Thing::Part { name, .. }) if *name == part.name);
            let edge = match worst_at(scene.now, &part.name) {
                _ if is_chosen => Stroke::new(2.0, scene.coat.pick),
                Some(weight) => Stroke::new(1.5, if weight == Weight::Error { c.error } else { c.warning }),
                None => continue,
            };
            painter.add(Shape::closed_line(part.body.iter().map(|corner| place.to_screen(*corner)).collect(), edge));
        }
    }

    /// References in the parts, where there is room for them and they are not printed beside it already.
    fn labels(&self, painter: &Painter, scene: &Scene) {
        let (Some(place), coat) = (self.place, scene.coat) else { return };
        for part in scene.board.picture.parts.iter().filter(|part| part.back == self.back) {
            let own = place.rect(part.bounds);
            // a rough look first: laying out text takes longer
            if own.width() < 24.0
                || own.height() < 16.0
                || !own.intersects(painter.clip_rect())
                || scene.board.control(&part.name).is_some()
                || part.pads.is_empty()
            {
                continue;
            }
            if part.mark.is_some_and(|height| height * place.scale >= LEGIBLE) {
                continue;
            }
            let text = painter.layout_no_wrap(part.name.clone(), egui::FontId::monospace(LABEL), coat.pad);
            let plate = Rect::from_center_size(own.center(), text.size() + vec2(8.0, 2.0));
            if !own.shrink(1.0).contains_rect(plate) {
                continue;
            }
            let mut ink = theme::mix(coat.silk, Color32::WHITE, 0.45);
            let mut pads =
                part.pads.iter().filter(|pad| if self.back { pad.back } else { pad.front }).map(|pad| place.rect(pad.bounds));
            if let Some(pad) = pads.find(|pad| pad.intersects(plate)) {
                if pad.contains_rect(plate) {
                    ink = coat.body; // written on the metal
                } else if own.width() > 3.0 * plate.width() && own.height() > 2.0 * plate.height() {
                    painter.rect_filled(plate, 3.0, coat.body);
                } else {
                    continue;
                }
            }
            painter.galley_with_override_text_color(plate.center() - text.size() / 2.0, text, ink);
        }
    }

    /// LEDs shine: light is added to what is there, and the eye sees a tenth of it as a third of the brightness.
    fn lamps(&mut self, painter: &Painter, scene: &Scene) {
        let Some(place) = self.place else { return };
        self.glow.clear();
        for (name, lamps) in &scene.now.lamps {
            let Some(part) = scene.board.picture.find(name).map(|part| &scene.board.picture.parts[part]) else { continue };
            let (light, colour) = shine(lamps);
            if light <= 0.0 || part.back != self.back {
                continue;
            }
            let own = place.rect(part.bounds);
            let at = own.center();
            let radius = (own.width().min(own.height()) * 0.5).max(4.0);
            let seen = light.sqrt();
            disc(&mut self.glow, at, radius * 4.5, additive(colour, 0.5 * seen));
            disc(&mut self.glow, at, radius * 1.6, additive(colour, 0.9 * seen));
            disc(&mut self.glow, at, radius * 0.9, additive([255.0, 255.0, 255.0], 0.5 * seen));
        }
        if !self.glow.is_empty() {
            painter.add(Shape::mesh(self.glow.clone()));
        }
    }

    /// A mark at every part with a problem, which says what it is.
    fn marks(&self, ui: &mut Ui, scene: &Scene, c: &Colours, done: &mut Vec<Done>) {
        let Some(place) = self.place else { return };
        for part in scene.board.picture.parts.iter().filter(|part| part.back == self.back) {
            let Some(worst) = worst_at(scene.now, &part.name) else { continue };
            let own = place.rect(part.bounds);
            let at = own.right_top();
            if !ui.clip_rect().contains(at) {
                continue;
            }
            icons::mark(ui.painter(), at, worst == Weight::Error, c);
            let id = ui.scope_id().with(("problem", &part.name));
            let response = ui.interact(Rect::from_center_size(at, vec2(22.0, 22.0)), id, Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Problem at {}", part.name)));
            icons::focus_ring(ui, &response);
            if response.clicked() {
                done.push(Done::Chose(Some(Thing::part(&part.name))));
            }
            response.on_hover_ui(|ui| {
                for problem in serious_at(scene.now, &part.name) {
                    ui.label(&problem.message);
                }
            });
        }
    }

    /// The net or part under the mouse, with its voltage, as a probe would show it.
    fn probe(&mut self, ui: &Ui, response: &Response, scene: &Scene, c: &Colours, done: &mut Vec<Done>) {
        let Some(place) = self.place else { return };
        let (board, picture) = (scene.board, &scene.board.picture);
        let pointer = response.hover_pos().filter(|_| response.hovered() && !response.dragged());
        let under = pointer.and_then(|at| picture.at(place.to_board(at), self.back, SLACK / place.scale));
        let net = match under {
            Some(Under::Pad(part, pad)) => board.net_of_pad(part, pad),
            Some(Under::Net(net)) => board.net_of_copper(net),
            _ => None,
        };
        if response.clicked() {
            let again = self.clicked.filter(|(at, _)| pointer.is_some_and(|now| now.distance(*at) < 2.0)).map(|(_, under)| under);
            let (under, net) = match again {
                Some(Under::Pad(part, pad)) => (again, board.net_of_pad(part, pad)),
                _ => (under, net),
            };
            self.clicked = pointer.zip(under);
            let chosen = scene.chosen;
            let is_chosen = |net: usize| matches!(chosen, Some(Thing::Net(name)) if name == board.net_name(net));
            done.push(Done::Chose(match under {
                // a pad stands for its net, and a second click goes on to its part
                Some(Under::Pad(part, pad)) if net.is_none_or(is_chosen) => {
                    let part = &picture.parts[part];
                    Some(Thing::Part { name: part.name.clone(), pad: Some(part.pads[pad].number.clone()) })
                }
                Some(Under::Pad(..) | Under::Net(_)) => net.map(|net| Thing::Net(board.net_name(net).to_owned())),
                Some(Under::Part(part)) => Some(Thing::part(&picture.parts[part].name)),
                None => None,
            }));
        }
        let over = match under {
            Some(Under::Pad(part, _) | Under::Part(part)) => Some(part),
            _ => None,
        };
        if over != std::mem::replace(&mut self.pointed, over) {
            ui.request_repaint();
        }
        let (Some(at), Some(under)) = (pointer, under) else { return };
        ui.set_cursor_icon(CursorIcon::PointingHand);
        if let Under::Part(part) = under {
            let points = picture.parts[part].body.iter().map(|corner| place.to_screen(*corner)).collect();
            ui.painter_at(response.rect).add(Shape::closed_line(points, Stroke::new(1.5, scene.coat.pick)));
        }
        let place_of = |part: usize, pad: usize| {
            let (part, pad) = (&picture.parts[part], &picture.parts[part].pads[pad]);
            let pin = board.part(&part.name).and_then(|spec| spec.pins.iter().find(|pin| pin.number == pad.number));
            let role = pin.map(|pin| pin.name.as_str()).filter(|name| *name != pad.number);
            format!("{}.{} {}", part.name, pad.number, role.unwrap_or_default()).trim_end().to_owned()
        };
        let reads =
            |net: usize| [volts(scene.now.volts(net)), level(board, scene.now, net).to_owned()].join("  ").trim_end().to_owned();
        let (title, value, more) = match under {
            Under::Part(part) => (picture.parts[part].name.clone(), String::new(), picture.parts[part].value.clone()),
            Under::Pad(part, pad) => match net {
                Some(net) => (plain(board.net_name(net)).to_owned(), reads(net), place_of(part, pad)),
                None => ("Not connected".to_owned(), String::new(), place_of(part, pad)),
            },
            Under::Net(_) => match net {
                Some(net) => (plain(board.net_name(net)).to_owned(), reads(net), String::new()),
                None => return,
            },
        };
        tell(ui, response.rect, at, &title, &value, &more, c);
    }
}

/// A small sign beside the mouse. At once, unlike a tooltip.
fn tell(ui: &Ui, area: Rect, at: Pos2, title: &str, value: &str, more: &str, c: &Colours) {
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("probe")));
    let title = painter.layout_no_wrap(title.to_owned(), theme::strong(), c.ink);
    let value = painter.layout_no_wrap(value.to_owned(), theme::mono(), c.ink);
    let more = painter.layout(more.to_owned(), theme::small(), c.dim, 380.0);
    let gap = if value.is_empty() { 0.0 } else { 10.0 };
    let first = title.size().y.max(value.size().y);
    let size = vec2(
        (title.size().x + gap + value.size().x).max(more.size().x),
        first + if more.is_empty() { 0.0 } else { more.size().y },
    );
    let outer = size + vec2(18.0, 12.0);
    let mut from = at + vec2(16.0, 18.0);
    if from.x + outer.x > area.right() {
        from.x = at.x - outer.x - 10.0;
    }
    if from.y + outer.y > area.bottom() {
        from.y = at.y - outer.y - 10.0;
    }
    let field = Rect::from_min_size(from, outer);
    painter.rect(field, 5.0, c.panel, Stroke::new(1.0, c.line), egui::StrokeKind::Inside);
    let inner = from + vec2(9.0, 6.0);
    painter.galley(pos2(inner.x + title.size().x + gap, inner.y + (first - value.size().y) / 2.0), value, c.ink);
    painter.galley(inner, title, c.ink);
    painter.galley(inner + vec2(0.0, first), more, c.dim);
}

/// Problems of a part, without small notes and without what follows from others.
pub fn serious_at<'a>(now: &'a Now, part: &'a str) -> impl Iterator<Item = &'a Problem> {
    now.serious().filter(move |problem| problem.parts.iter().any(|name| name == part))
}
pub fn worst_at(now: &Now, part: &str) -> Option<Weight> {
    serious_at(now, part).map(|problem| problem.weight).max()
}

/// The light of several LEDs in one package: how bright, 0 to 1, and in which colour.
fn shine(lamps: &[Lamp]) -> (f32, [f32; 3]) {
    let colour = |name: &str| match name {
        "green" => [30.0, 220.0, 70.0],
        "blue" => [50.0, 110.0, 255.0],
        "white" => [255.0, 250.0, 235.0],
        "yellow" => [255.0, 210.0, 40.0],
        "amber" => [255.0, 165.0, 30.0],
        "orange" => [255.0, 130.0, 25.0],
        _ => [255.0, 45.0, 30.0],
    };
    let light = lamps.iter().map(|lamp| lamp.share).fold(0.0, f32::max);
    let sum = lamps.iter().fold([0.0_f32; 3], |sum, lamp| {
        let own = colour(&lamp.colour);
        [0, 1, 2].map(|i| sum[i] + own[i] * lamp.share)
    });
    let top = sum.iter().copied().fold(1e-6, f32::max);
    (light, sum.map(|part| part / top * 255.0))
}
/// Light has no body: it only adds to the colour below.
fn additive(colour: [f32; 3], share: f32) -> Color32 {
    let part = |value: f32| (value * share).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_premultiplied(part(colour[0]), part(colour[1]), part(colour[2]), 0)
}
/// Bright in the middle, nothing at the edge.
fn disc(mesh: &mut Mesh, at: Pos2, radius: f32, colour: Color32) {
    const COUNT: u32 = 28;
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(at, colour);
    for ring in [(0.35, 0.55), (0.65, 0.16), (1.0, 0.0)] {
        for i in 0..COUNT {
            let angle = std::f32::consts::TAU * i as f32 / COUNT as f32;
            mesh.colored_vertex(at + ring.0 * radius * vec2(angle.cos(), angle.sin()), colour.gamma_multiply(ring.1));
        }
    }
    for i in 0..COUNT {
        let next = (i + 1) % COUNT;
        mesh.add_triangle(base, base + 1 + i, base + 1 + next);
        for ring in 0..2 {
            let (a, b) = (base + 1 + ring * COUNT, base + 1 + (ring + 1) * COUNT);
            mesh.add_triangle(a + i, b + i, a + next);
            mesh.add_triangle(a + next, b + i, b + next);
        }
    }
}
