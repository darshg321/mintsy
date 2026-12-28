//! What a hand can move on the board, drawn where it is, and what is plugged in, which stands around the board.
use crate::glance::{hand_name, short_name};
use crate::hands::{Finger, Hands};
use crate::icons::{self, Icon};
use crate::live::{Board, Grip};
use crate::paint::Place;
use crate::plan::{Sign, Stand};
use crate::stage::{Done, Scene, Thing};
use crate::theme::{self, Colours};
use eframe::egui;
use egui::epaint::CubicBezierShape;
use egui::{Color32, ColorImage, CornerRadius, Key, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, Role, pos2, vec2};
use serde_json::Value;
use std::collections::BTreeMap;

/// Points around the middle of a button that a finger may miss it by.
const FINGER: f32 = 14.0;

// ---- buttons, switches, knobs ---------------------------------------------------------------------------------------------
pub fn draw_controls(ui: &mut Ui, place: &Place, scene: &Scene, hands: &mut Hands, back: bool, done: &mut Vec<Done>) {
    let picture = &scene.board.picture;
    let find = |name: &str| picture.find(name).map(|part| &picture.parts[part]);
    let middles: Vec<Pos2> = scene.board.controls.iter().filter_map(|control| find(&control.part)).map(|part| place.to_screen(part.middle())).collect();
    for control in &scene.board.controls {
        let Some(part) = find(&control.part).filter(|part| part.back == back) else { continue };
        let own = place.rect(part.bounds);
        let nearest = middles.iter().map(|other| other.distance(own.center())).filter(|gap| *gap > 0.5).fold(f32::MAX, f32::min);
        // easier to hit than what is drawn, but never into the next one
        let reach = |size: f32| Vec2::splat(2.0 * size.max(FINGER.min(nearest / 2.0)));
        let small = own.width().min(own.height());
        match &control.is {
            Grip::Button => button(ui, &control.part, own.center(), small * 0.3, reach(small * 0.4), scene, hands, done),
            Grip::Switch(positions) => switch(ui, &control.part, own, reach(small * 0.5).max(own.size() * 0.7), positions, scene, hands, done),
            Grip::Knob => knob(ui, &control.part, own.center(), small * 0.36, reach(small * 0.45), scene, hands, done),
        }
    }
}

fn is_chosen(scene: &Scene, part: &str) -> bool {
    matches!(scene.chosen, Some(Thing::Part { name, .. }) if name == part)
}
/// The rim of a control: bright under the mouse, at the keyboard and when its part is chosen.
fn rim(c: &Colours, response: &Response, chosen: bool) -> Stroke {
    if response.has_focus() || chosen {
        Stroke::new(2.0, c.pick)
    } else {
        Stroke::new(1.5, if response.hovered() { Color32::WHITE } else { c.pad })
    }
}

#[expect(clippy::too_many_arguments)]
fn button(ui: &mut Ui, part: &str, at: Pos2, size: f32, reach: Vec2, scene: &Scene, hands: &mut Hands, done: &mut Vec<Done>) {
    let c = theme::of(ui);
    let name = hand_name(scene.board, part);
    let response = ui.interact(Rect::from_center_size(at, reach), ui.scope_id().with(("hand", part)), Sense::click_and_drag());
    let (shift, focus_down, begins) = ui.input(|input| {
        let down = input.focused && (input.key_down(Key::Space) || input.key_down(Key::Enter));
        (input.modifiers.shift, down, input.pointer.any_pressed())
    });
    let on_it = response.is_pointer_button_down_on();
    if (on_it && begins && shift) || response.secondary_clicked() {
        hands.hold(scene.link, scene.now, part);
    } else if !(on_it && shift) {
        hands.finger(scene.link, scene.now, part, Finger::Pointer, on_it && !ui.input(|input| input.pointer.secondary_down()));
    }
    hands.finger(scene.link, scene.now, part, Finger::Focus, response.has_focus() && focus_down);
    let held = hands.is_held(scene.now, part);
    let pressed = held || hands.is_pressed(part);
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, pressed, format!("Button {name}")));
    let painter = ui.painter();
    let rim = if pressed { Stroke::new(2.0, c.pick) } else { rim(c, &response, is_chosen(scene, part)) };
    painter.circle(at, size * 1.35, theme::mix(c.body, Color32::WHITE, 0.08), rim);
    painter.circle_filled(at, if pressed { size * 0.75 } else { size }, if pressed { c.pick } else if response.hovered() { Color32::WHITE } else { c.pad });
    // while one hangs there, it says so where it is
    let keep = held && !hands.is_pressed(part);
    if response.hovered() || response.has_focus() || hands.is_kept(scene.now, part) || ui.ctx().read_response(ui.scope_id().with(("keep", part))).is_some_and(|chip| chip.hovered()) {
        let text = if keep { "Let go" } else { "Hold" };
        let galley = ui.painter().layout_no_wrap(text.to_owned(), theme::small(), if keep { c.body } else { c.ink });
        let field = Rect::from_center_size(at + vec2(0.0, size * 1.35 + 14.0), galley.size() + vec2(12.0, 4.0));
        // the way to it leads over nothing that would close it
        let bridge = Rect::from_min_max(pos2(field.left(), at.y), field.right_bottom());
        let chip = ui.interact(bridge, ui.scope_id().with(("keep", part)), Sense::click());
        chip.widget_info(|| WidgetInfo::selected(Role::Button, true, keep, format!("Keep {name} down")));
        let fill = if keep { c.pick } else if chip.hovered() { c.hover } else { c.panel };
        ui.painter().rect(field, 4.0, fill, Stroke::new(1.0, if keep { c.pick } else { c.line }), StrokeKind::Inside);
        ui.painter().galley(field.center() - galley.size() / 2.0, galley, c.ink);
        icons::focus_ring(ui, &chip);
        if chip.clicked() {
            hands.hold(scene.link, scene.now, part);
        }
        chip.on_hover_ui(|ui| icons::hint(ui, if keep { "Let it go" } else { "Keep it down while you press another one" }, "Shift+click"));
    }
    if response.double_clicked() {
        done.push(Done::Chose(Some(Thing::part(part))));
    }
    if !pressed {
        response.on_hover_ui(|ui| icons::hint(ui, &name, "Double-click to open"));
    }
}

/// A slot with a knob that stands at one of its positions.
#[expect(clippy::too_many_arguments)]
fn switch(ui: &mut Ui, part: &str, own: Rect, reach: Vec2, positions: &[Value], scene: &Scene, hands: &mut Hands, done: &mut Vec<Done>) {
    let c = theme::of(ui);
    let is_flat = own.width() >= own.height();
    let length = own.width().max(own.height()) * 0.66;
    let thick = (own.width().min(own.height()) * 0.5).min(length * 0.5);
    let along = |share: f32| if is_flat { vec2(share, 0.0) } else { vec2(0.0, share) };
    let field = Rect::from_center_size(own.center(), if is_flat { vec2(length, thick) } else { vec2(thick, length) });
    let response = ui.interact(Rect::from_center_size(own.center(), reach), ui.scope_id().with(("hand", part)), Sense::click());
    let at = hands.place_of(scene.now, part, positions);
    let last = positions.len().saturating_sub(1);
    let word = |index: usize| positions.get(index).map_or_else(String::new, |position| position.as_str().map_or_else(|| position.to_string(), str::to_owned));
    let name = hand_name(scene.board, part);
    response.widget_info(|| {
        let mut info = WidgetInfo::selected(Role::Switch, true, at > 0, format!("Switch {name}, {}", word(at)));
        info.value = Some(at as f64);
        info
    });
    let mut to = None;
    if response.clicked() {
        let pointed = response.interact_pointer_pos().filter(|_| positions.len() > 2);
        to = Some(pointed.map_or((at + 1) % (last + 1), |point| {
            let share = if is_flat { (point.x - field.left()) / length } else { (point.y - field.top()) / length };
            ((share * positions.len() as f32 - 0.5).round().max(0.0) as usize).min(last)
        }));
    }
    if response.has_focus() {
        lock_arrows(ui, &response);
        to = step(ui).map_or(to, |step| Some(at.saturating_add_signed(step as isize).min(last)));
    }
    if let Some(to) = to.filter(|to| *to != at)
        && let Some(position) = positions.get(to)
    {
        hands.switch(scene.link, part, position);
    }
    let painter = ui.painter();
    painter.rect(field, thick * 0.25, theme::mix(c.body, Color32::WHITE, 0.08), rim(c, &response, is_chosen(scene, part)), StrokeKind::Middle);
    let free = length - thick;
    let knob = field.center() + along(free * (at as f32 / last.max(1) as f32 - 0.5));
    painter.rect_filled(Rect::from_center_size(knob, Vec2::splat(thick * 0.78)), thick * 0.16, if at > 0 { c.pick } else { c.pad });
    if response.double_clicked() || response.secondary_clicked() {
        done.push(Done::Chose(Some(Thing::part(part))));
    }
    response.on_hover_ui(|ui| icons::hint(ui, &format!("{name}, {}", word(at)), ""));
}

/// Turns while it is dragged up and down, or with the arrow keys.
#[expect(clippy::too_many_arguments)]
fn knob(ui: &mut Ui, part: &str, at: Pos2, size: f32, reach: Vec2, scene: &Scene, hands: &mut Hands, done: &mut Vec<Done>) {
    let c = theme::of(ui);
    let response = ui.interact(Rect::from_center_size(at, reach), ui.scope_id().with(("hand", part)), Sense::click_and_drag());
    let turned = hands.position(scene.now, part).as_f64().unwrap_or(0.0) as f32;
    let name = hand_name(scene.board, part);
    response.widget_info(|| {
        let mut info = WidgetInfo::slider(true, f64::from(turned), format!("Knob {name}, {:.0} %", turned * 100.0));
        info.value = Some(f64::from(turned));
        info
    });
    let start = ui.scope_id().with(("turn", part));
    let mut to = None;
    if response.drag_started() {
        ui.data_mut(|data| data.insert_temp(start, turned));
    }
    if response.dragged() {
        let from = ui.data(|data| data.get_temp::<f32>(start)).unwrap_or(turned);
        let moved = from - response.drag_delta().y / 150.0;
        ui.data_mut(|data| data.insert_temp(start, moved));
        to = Some(moved);
    }
    if response.has_focus() {
        lock_arrows(ui, &response);
        to = step(ui).map_or(to, |step| Some(turned + 0.05 * step as f32));
    }
    let round = |value: f32| (value.clamp(0.0, 1.0) * 50.0).round() / 50.0;
    if let Some(to) = to.map(round).filter(|to| (to - turned).abs() > 0.005) {
        hands.switch(scene.link, part, &Value::from((f64::from(to) * 100.0).round() / 100.0));
    }
    let painter = ui.painter();
    painter.circle(at, size * 1.2, theme::mix(c.body, Color32::WHITE, 0.08), rim(c, &response, is_chosen(scene, part)));
    painter.circle_filled(at, size, c.pad);
    let angle = (-135.0 + 270.0 * turned).to_radians();
    painter.line_segment([at, at + size * vec2(angle.sin(), -angle.cos())], Stroke::new((size * 0.16).max(1.5), c.body));
    if response.double_clicked() {
        done.push(Done::Chose(Some(Thing::part(part))));
    }
    response.on_hover_ui(|ui| icons::hint(ui, &format!("{name}, {:.0} %", turned * 100.0), "Drag up or down"));
}

fn lock_arrows(ui: &Ui, response: &Response) {
    let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..egui::EventFilter::default() };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
}
/// One step up or down with the arrow keys.
fn step(ui: &Ui) -> Option<i32> {
    ui.input(|input| {
        let pressed = |keys: [Key; 2]| keys.iter().any(|key| input.key_pressed(*key));
        if pressed([Key::ArrowUp, Key::ArrowRight]) {
            Some(1)
        } else {
            pressed([Key::ArrowDown, Key::ArrowLeft]).then_some(-1)
        }
    })
}

// ---- plugs and screens beside the board ---------------------------------------------------------------------------------------
const HEIGHT: f32 = 22.0;
/// Of a picture that has no room on its part.
const PICTURE: Vec2 = vec2(144.0, 108.0);
/// Letters of a name.
const LONGEST: usize = 24;

#[derive(Debug, Clone, PartialEq)]
struct Label {
    /// Reference of the plug or screen.
    name: String,
    is: String,
    text: String,
    is_plug: bool,
    has_picture: bool,
    connector: Option<[f32; 4]>,
    size: Vec2,
}

#[derive(Default)]
pub struct Signs {
    labels: Vec<Label>,
    changed: bool,
    pictures: BTreeMap<String, (u64, TextureHandle)>,
}

impl Signs {
    /// Brings the list of signs in line with the board.
    pub fn update(&mut self, ui: &Ui, scene: &Scene) {
        let board = scene.board;
        let connector = |at: &[String]| at.iter().find_map(|part| board.picture.find(part)).map(|part| board.picture.parts[part].bounds);
        let beside = |name: &&String| board.picture.find(name).is_none_or(|part| !has_room(board.picture.parts[part].size(), scene.now.screens[*name].width, scene.now.screens[*name].height));
        let plugs = board.plugs.iter().map(|plug| (plug.name.clone(), plug.is.clone(), short_name(&plug.is, LONGEST), true, connector(&plug.at)));
        let screens = scene.now.screens.keys().filter(beside).filter(|name| board.plug(name).is_none());
        let screens = screens.map(|name| (name.clone(), format!("Screen {name}"), name.clone(), false, connector(std::slice::from_ref(name))));
        let labels: Vec<Label> = plugs
            .chain(screens)
            .map(|(name, is, text, is_plug, connector)| {
                let has_picture = scene.now.screens.contains_key(&name);
                let wide = ui.painter().layout_no_wrap(text.clone(), theme::text(), Color32::WHITE).size().x + if is_plug { 34.0 } else { 12.0 };
                let size = if has_picture { vec2(wide.max(PICTURE.x), HEIGHT + PICTURE.y) } else { vec2(wide, HEIGHT) };
                Label { name, is, text, is_plug, has_picture, connector, size }
            })
            .collect();
        self.changed |= labels != self.labels;
        self.labels = labels;
        for (name, screen) in &scene.now.screens {
            let is_new = self.pictures.get(name).is_none_or(|(version, _)| *version != screen.version);
            if !is_new || screen.width == 0 {
                continue;
            }
            let image = ColorImage::from_rgb([screen.width as usize, screen.height as usize], &screen.rgb);
            let sharp = if screen.width < 400 { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
            match self.pictures.get_mut(name) {
                Some((version, texture)) => {
                    texture.set(image, sharp);
                    *version = screen.version;
                }
                None => _ = self.pictures.insert(name.clone(), (screen.version, ui.ctx().load_texture(format!("screen {name}"), image, sharp))),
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
            let [left, top, right, bottom] = label.connector.unwrap_or([0.0, f32::MAX, 0.0, f32::MAX]);
            Sign { x: f32::midpoint(left, right), y: f32::midpoint(top, bottom).min(1e6), w: label.size.x, h: label.size.y }
        })
    }
    pub fn picture(&self, name: &str) -> Option<&TextureHandle> {
        self.pictures.get(name).map(|(_, texture)| texture)
    }

    pub fn draw(&self, ui: &mut Ui, place: &Place, stands: &[Stand], scene: &Scene, hands: &mut Hands, done: &mut Vec<Done>) {
        let c = theme::of(ui);
        self.on_the_board(ui, place, scene);
        for (label, stand) in self.labels.iter().zip(stands) {
            let [right, down] = stand.edge.out();
            // the stand is on the board as it is seen, so it is never mirrored
            let edge = pos2(place.x + stand.x * place.scale, place.y + stand.y * place.scale);
            let field = Rect::from_center_size(edge + stand.out * vec2(right, down), label.size);
            let is_in = !label.is_plug || scene.now.is_in(&label.name);
            if let Some(connector) = label.connector.filter(|_| is_in) {
                let own = place.rect(connector);
                let from = own.center() + vec2(right * own.width() / 2.0, down * own.height() / 2.0);
                let to = field.center() - vec2(right * field.width() / 2.0, down * field.height() / 2.0);
                let bend = 0.5 * ((to - from) * vec2(right, down)).length();
                let way = vec2(right, down) * bend;
                let line = |width: f32, colour: Color32| {
                    Shape::CubicBezier(CubicBezierShape::from_points_stroke([from, from + way, to - way, to], false, Color32::TRANSPARENT, Stroke::new(width, colour)))
                };
                // dark around it on the board, so that it stands out from copper and silkscreen
                let board = place.rect([0.0, 0.0, scene.board.picture.width, scene.board.picture.height]);
                let light = if ui.visuals().dark_mode { theme::mix(c.ground, c.ink, 0.72) } else { theme::mix(c.ground, c.ink, 0.4) };
                ui.painter().with_clip_rect(board.intersect(ui.clip_rect())).add(line(4.5, c.body.gamma_multiply(0.6)));
                ui.painter().add(line(2.0, light));
                ui.painter().circle_filled(from, 3.0, light);
            }
            if ui.clip_rect().intersects(field) {
                self.sign(ui, field, label, is_in, scene, hands, done);
            }
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn sign(&self, ui: &mut Ui, field: Rect, label: &Label, is_in: bool, scene: &Scene, hands: &mut Hands, done: &mut Vec<Done>) {
        let c = theme::of(ui);
        let row = Rect::from_min_max(pos2(field.left(), field.bottom() - HEIGHT), field.right_bottom());
        let socket = Rect::from_min_size(row.min, vec2(if label.is_plug { 26.0 } else { 0.0 }, HEIGHT));
        let rest = Rect::from_min_max(pos2(socket.right(), field.top()), field.right_bottom());
        let open = ui.interact(rest, ui.scope_id().with(("sign", &label.name)), Sense::click());
        open.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("About {}", label.is)));
        let chosen = is_chosen(scene, &label.name);
        let fill = if chosen { c.chosen } else if open.hovered() { c.hover } else { c.panel };
        ui.painter().rect_filled(field, 4.0, fill);
        if label.has_picture {
            let frame = Rect::from_min_max(field.min, pos2(field.right(), row.top()));
            let top = CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 };
            ui.painter().rect_filled(frame, top, Color32::BLACK);
            self.show(ui, &label.name, frame.shrink(2.0));
        }
        let worst = crate::stage::worst_at(scene.now, &label.name);
        let ink = match worst {
            Some(weight) => if weight == crate::live::Weight::Error { c.error } else { c.warning },
            None => if is_in { c.ink } else { c.dim },
        };
        let text = ui.painter().layout_no_wrap(label.text.clone(), theme::text(), ink);
        ui.painter().galley(pos2(socket.right() + if label.is_plug { 0.0 } else { 6.0 }, row.center().y - text.size().y / 2.0), text, ink);
        icons::focus_ring(ui, &open);
        if open.clicked() {
            done.push(Done::Chose(Some(Thing::part(&label.name))));
        }
        open.on_hover_ui(|ui| {
            icons::hint(ui, &label.is, "");
            for problem in crate::stage::serious_at(scene.now, &label.name) {
                ui.label(&problem.message);
            }
        });
        if label.is_plug {
            let pull = ui.interact(socket, ui.scope_id().with(("socket", &label.name)), Sense::click());
            let says = if is_in { format!("Pull out {}", label.is) } else { format!("Plug in {}", label.is) };
            pull.widget_info(|| WidgetInfo::selected(Role::Button, true, is_in, &says));
            icons::paint_button(ui, socket.shrink2(vec2(2.0, 1.0)), &pull, if is_in { Icon::Plug } else { Icon::Unplugged }, is_in);
            if pull.clicked() {
                hands.plug(scene.link, &label.name, !is_in);
            }
            pull.on_hover_ui(|ui| icons::hint(ui, &says, ""));
        }
    }

    /// Pictures of displays that have room for them on the part itself.
    fn on_the_board(&self, ui: &Ui, place: &Place, scene: &Scene) {
        let picture = &scene.board.picture;
        for (name, screen) in &scene.now.screens {
            let Some(part) = picture.find(name).map(|part| &picture.parts[part]).filter(|part| part.back == place.back) else { continue };
            if has_room(part.size(), screen.width, screen.height) {
                let own = place.rect(part.bounds);
                ui.painter().rect_filled(own, 1.0, Color32::BLACK);
                self.show(ui, name, own.shrink(1.0));
            }
        }
    }
    /// As large as fits into `room`, in its own proportions.
    pub fn show(&self, ui: &Ui, name: &str, room: Rect) {
        let Some(texture) = self.picture(name) else { return };
        let size = texture.resolution_vec2();
        let scale = (room.width() / size.x).min(room.height() / size.y);
        let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        ui.painter().image(texture.id(), Rect::from_center_size(room.center(), size * scale), whole, Color32::WHITE);
    }
}

/// Whether a picture on the part itself would be more than a strip.
fn has_room([w, h]: [f32; 2], width: u32, height: u32) -> bool {
    let (width, height) = if width == 0 { (16.0, 10.0) } else { (width as f32, height as f32) };
    let scale = (w / width).min(h / height);
    w.min(h) > 5.0 && width * height * scale * scale > 0.35 * w * h
}

/// The plug that the button in the bar and its key move, with its name there.
pub fn main_plug_name(board: &Board, plug: &crate::live::Plug, several: bool) -> String {
    match plug.model.as_str() {
        "UsbHost" if several => format!("USB {}", plug.name),
        "UsbHost" => "USB".into(),
        _ => short_name(if plug.is.is_empty() { board.spec.name.as_str() } else { &plug.is }, 16),
    }
}
