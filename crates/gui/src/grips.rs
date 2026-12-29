//! What a hand can move on the board, drawn where it is: buttons, switches and knobs.
use crate::glance::hand_name;
use crate::hands::{Finger, Hands};
use crate::icons;
use crate::live::Grip;
use crate::menus;
use crate::paint::Place;
use crate::stage::{Done, Scene, Thing};
use crate::theme::{self, Coat};
use eframe::egui;
use egui::{Color32, Key, Pos2, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, vec2};
use serde_json::Value;

/// Points around the middle of a button that a finger may miss it by.
const FINGER: f32 = 16.0;

pub fn draw(ui: &mut Ui, place: &Place, scene: &Scene, hands: &mut Hands, back: bool, done: &mut Vec<Done>) {
    let picture = &scene.board.picture;
    let find = |name: &str| picture.find(name).map(|part| &picture.parts[part]);
    let on_side = scene.board.controls.iter().filter_map(|control| find(&control.part)).filter(|part| part.back == back);
    let all: Vec<Rect> = on_side.map(|part| place.rect(part.bounds)).collect();
    for control in &scene.board.controls {
        let Some(part) = find(&control.part).filter(|part| part.back == back) else { continue };
        let own = place.rect(part.bounds);
        let others: Vec<Rect> = all.iter().filter(|other| **other != own).copied().collect();
        let nearest =
            others.iter().map(|other| other.center().distance(own.center())).filter(|gap| *gap > 0.5).fold(f32::MAX, f32::min);
        // easier to hit than what is drawn, but never into the next one
        let reach = |size: f32| Vec2::splat(2.0 * size.max(FINGER.min(nearest / 2.0)));
        let small = own.width().min(own.height());
        match &control.is {
            Grip::Button => button(ui, &control.part, own.center(), small * 0.3, reach(small * 0.4), &others, scene, hands, done),
            Grip::Switch(positions) => {
                switch(ui, &control.part, own, reach(small * 0.5).max(own.size() * 0.7), positions, scene, hands, done);
            }
            Grip::Knob | Grip::Dial => {
                let clicks = control.is == Grip::Dial;
                knob(ui, &control.part, own.center(), small * 0.36, reach(small * 0.45), clicks, scene, hands, done);
            }
        }
    }
}

pub fn is_chosen(scene: &Scene, part: &str) -> bool {
    matches!(scene.chosen, Some(Thing::Part { name, .. }) if name == part)
}
/// The rim of a control: bright under the mouse, at the keyboard and when its part is chosen.
fn rim(coat: &Coat, response: &Response, chosen: bool) -> Stroke {
    if response.has_focus() || chosen {
        Stroke::new(2.0, coat.pick)
    } else {
        Stroke::new(1.5, if response.hovered() { Color32::WHITE } else { coat.pad })
    }
}

#[expect(clippy::too_many_arguments)]
fn button(
    ui: &mut Ui,
    part: &str,
    at: Pos2,
    size: f32,
    reach: Vec2,
    others: &[Rect],
    scene: &Scene,
    hands: &mut Hands,
    done: &mut Vec<Done>,
) {
    let (c, coat) = (theme::of(ui), scene.coat);
    let name = hand_name(scene.board, part);
    let response = ui.interact(Rect::from_center_size(at, reach), ui.scope_id().with(("hand", part)), Sense::click_and_drag());
    let (shift, focus_down, begins) = ui.input(|input| {
        let down = input.focused && (input.key_down(Key::Space) || input.key_down(Key::Enter));
        (input.modifiers.shift, down, input.pointer.any_pressed())
    });
    let on_it = response.is_pointer_button_down_on();
    // pressed and let go since the last picture
    if response.clicked() && !on_it && !focus_down && hands.is_new(part) {
        hands.tap(scene.link, scene.now, part, Finger::Pointer, shift);
    }
    if on_it && begins && shift {
        hands.hold_by_click(scene.link, scene.now, part);
    } else {
        hands.finger(scene.link, scene.now, part, Finger::Pointer, on_it && !ui.input(|input| input.pointer.secondary_down()));
    }
    hands.finger(scene.link, scene.now, part, Finger::Focus, response.has_focus() && focus_down);
    let held = hands.is_held(scene.now, part);
    let pressed = held || hands.is_pressed(part);
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, pressed, format!("Button {name}")));
    let painter = ui.painter();
    let rim = if pressed { Stroke::new(2.0, coat.pick) } else { rim(coat, &response, is_chosen(scene, part)) };
    painter.circle(at, size * 1.35, theme::mix(coat.body, Color32::WHITE, 0.08), rim);
    painter.circle_filled(
        at,
        if pressed { size * 0.75 } else { size },
        if pressed {
            coat.pick
        } else if response.hovered() {
            Color32::WHITE
        } else {
            coat.pad
        },
    );
    // while one hangs there, it says so where it is
    let keep = held && !hands.is_pressed(part);
    if response.hovered()
        || response.has_focus()
        || hands.is_kept(scene.now, part)
        || ui.ctx().read_response(ui.scope_id().with(("keep", part))).is_some_and(|chip| chip.hovered())
    {
        let text = if keep { "Let go" } else { "Hold" };
        let galley = ui.painter().layout_no_wrap(text.to_owned(), theme::small(), if keep { c.panel } else { c.ink });
        let (field, bridge) =
            beside(at, (reach.y / 2.0).max(size * 1.35), galley.size() + vec2(12.0, 4.0), others, ui.clip_rect());
        let chip = ui.interact(bridge, ui.scope_id().with(("keep", part)), Sense::click());
        chip.widget_info(|| WidgetInfo::selected(Role::Button, true, keep, format!("Keep {name} down")));
        let fill = if keep {
            c.accent
        } else if chip.hovered() {
            c.hover
        } else {
            c.panel
        };
        ui.painter().rect(field, 4.0, fill, Stroke::new(1.0, if keep { c.accent } else { c.line }), StrokeKind::Inside);
        ui.painter().galley(field.center() - galley.size() / 2.0, galley, c.ink);
        icons::focus_ring(ui, &chip);
        if chip.clicked() {
            hands.hold(scene.link, scene.now, part);
        }
        chip.on_hover_ui(|ui| {
            icons::hint(ui, if keep { "Let it go" } else { "Keep it down while you press another one" }, "Shift+click");
        });
    }
    menu(&response, scene, hands, part, done);
    if response.double_clicked() {
        done.push(Done::Chose(Some(Thing::part(part))));
    }
    if !pressed {
        response.on_hover_ui(|ui| icons::hint(ui, &name, "Double-click to open"));
    }
}

fn menu(response: &Response, scene: &Scene, hands: &Hands, part: &str, done: &mut Vec<Done>) {
    let thing = Thing::part(part);
    response.context_menu(|ui| done.extend(menus::thing(ui, scene.board, scene.now, hands, scene.keys, Some(&thing))));
}

/// Where the word beside a button stands, and the way to it from the button, which has no gap. Below if there is nothing, and
/// where it covers no other control: BOOT is held to press RESET, and they are often neighbours.
fn beside(at: Pos2, edge: f32, size: Vec2, others: &[Rect], sight: Rect) -> (Rect, Rect) {
    let spot = |way: Vec2| {
        let field = Rect::from_center_size(at + way * (edge + 4.0) + way * size / 2.0, size);
        let start = Rect::from_center_size(at + way * edge, if way.x == 0.0 { vec2(size.x, 0.0) } else { vec2(0.0, size.y) });
        (field, field.union(start))
    };
    let area = |rect: Rect| rect.width().max(0.0) * rect.height().max(0.0);
    let covered = |bridge: Rect| {
        let hidden = area(bridge) - area(bridge.intersect(sight));
        hidden + others.iter().map(|other| area(other.intersect(bridge))).sum::<f32>()
    };
    let ways = [vec2(0.0, 1.0), vec2(0.0, -1.0), vec2(1.0, 0.0), vec2(-1.0, 0.0)];
    let best = ways.into_iter().map(spot).min_by(|a, b| covered(a.1).total_cmp(&covered(b.1)));
    best.unwrap_or_else(|| spot(ways[0]))
}

/// A slot with a knob that stands at one of its positions.
#[expect(clippy::too_many_arguments)]
fn switch(
    ui: &mut Ui,
    part: &str,
    own: Rect,
    reach: Vec2,
    positions: &[Value],
    scene: &Scene,
    hands: &mut Hands,
    done: &mut Vec<Done>,
) {
    let coat = scene.coat;
    let is_flat = own.width() >= own.height();
    let length = own.width().max(own.height()) * 0.66;
    let thick = (own.width().min(own.height()) * 0.5).min(length * 0.5);
    let along = |share: f32| if is_flat { vec2(share, 0.0) } else { vec2(0.0, share) };
    let field = Rect::from_center_size(own.center(), if is_flat { vec2(length, thick) } else { vec2(thick, length) });
    let response = ui.interact(Rect::from_center_size(own.center(), reach), ui.scope_id().with(("hand", part)), Sense::click());
    let at = hands.place_of(scene.now, part, positions);
    let last = positions.len().saturating_sub(1);
    let word = |index: usize| {
        positions
            .get(index)
            .map_or_else(String::new, |position| position.as_str().map_or_else(|| position.to_string(), str::to_owned))
    };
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
    painter.rect(
        field,
        thick * 0.25,
        theme::mix(coat.body, Color32::WHITE, 0.08),
        rim(coat, &response, is_chosen(scene, part)),
        StrokeKind::Middle,
    );
    let free = length - thick;
    let knob = field.center() + along(free * (at as f32 / last.max(1) as f32 - 0.5));
    painter.rect_filled(
        Rect::from_center_size(knob, Vec2::splat(thick * 0.78)),
        thick * 0.16,
        if at > 0 { coat.pick } else { coat.pad },
    );
    menu(&response, scene, hands, part, done);
    if response.double_clicked() {
        done.push(Done::Chose(Some(Thing::part(part))));
    }
    response.on_hover_ui(|ui| icons::hint(ui, &format!("{name}, {}", word(at)), ""));
}

/// A hand that turns a knob. Who takes it at its rim goes around it, as with a real one; from its middle it is up and down. Whoever
/// goes far away from it means up and down as well.
#[derive(Debug, Clone, Copy)]
struct Turn {
    /// How the knob stood.
    from: f32,
    start: Pos2,
    last: Pos2,
    /// Degrees gone around so far.
    around: Option<f32>,
}
impl Turn {
    fn new(from: f32, start: Pos2, middle: Pos2, size: f32) -> Self {
        // around a small one nobody can go
        let is_rim = size >= 12.0 && start.distance(middle) > 0.55 * size;
        Self { from, start, last: start, around: is_rim.then_some(0.0) }
    }
    /// How the knob stands with the hand here. `point`: what a point of the way up is worth, `degrees`: what a turn is.
    fn to(&mut self, at: Pos2, middle: Pos2, size: f32, (point, degrees): (f32, f32)) -> f32 {
        if at.distance(middle) > 3.0 * size + 24.0 {
            self.around = None;
        }
        let Some(around) = &mut self.around else { return self.from + (self.start.y - at.y) * point };
        let step = (at - middle).angle() - (self.last - middle).angle();
        *around += (step + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU).to_degrees() - 180.0;
        self.last = at;
        self.from + *around / degrees
    }
}

/// Whether the wheel belonged to a knob in the last picture, once: then it does not move the board.
pub fn has_wheel(ui: &Ui) -> bool {
    ui.data_mut(|data| data.remove_temp::<bool>(egui::Id::unique("wheel on a knob"))).is_some()
}

/// Turns while it is dragged around or up and down, with the wheel and the arrow keys: from one end to the other, or without ends by
/// `clicks`.
#[expect(clippy::too_many_arguments)]
fn knob(
    ui: &mut Ui,
    part: &str,
    at: Pos2,
    size: f32,
    reach: Vec2,
    clicks: bool,
    scene: &Scene,
    hands: &mut Hands,
    done: &mut Vec<Done>,
) {
    // what a point of the way and a key are worth, and what a turn is
    let (drag, key, degrees) = if clicks { (1.0 / 12.0, 1.0, 15.0) } else { (1.0 / 150.0, 0.05, 270.0) };
    let coat = scene.coat;
    let response = ui.interact(Rect::from_center_size(at, reach), ui.scope_id().with(("hand", part)), Sense::click_and_drag());
    let turned = hands.position(scene.now, part).as_f64().unwrap_or(0.0) as f32;
    let stands = if clicks { format!("{turned:.0} clicks") } else { format!("{:.0} %", turned * 100.0) };
    let name = hand_name(scene.board, part);
    response.widget_info(|| {
        let mut info = WidgetInfo::slider(true, f64::from(turned), format!("Knob {name}, {stands}"));
        info.value = Some(f64::from(turned));
        info
    });
    let start = ui.scope_id().with(("turn", part));
    let mut to = None;
    if let Some(pointer) = response.interact_pointer_pos().filter(|_| response.dragged()) {
        let known = ui.data(|data| data.get_temp::<Turn>(start)).filter(|_| !response.drag_started());
        let origin = || ui.input(|input| input.pointer.press_origin()).unwrap_or(pointer);
        let mut turn = known.unwrap_or_else(|| Turn::new(turned, origin(), at, size));
        to = Some(turn.to(pointer, at, size, (drag, degrees)));
        ui.data_mut(|data| data.insert_temp(start, turn));
    }
    if response.hovered() {
        let rest = ui.scope_id().with(("wheel", part));
        let moved = notches(ui) + ui.data(|data| data.get_temp::<f32>(rest)).unwrap_or(0.0);
        // some wheels turn in small parts of a step
        let steps = if clicks { moved.trunc() } else { moved };
        let goes = steps != 0.0 && (key * steps).abs() >= 0.02;
        ui.data_mut(|data| {
            data.insert_temp(egui::Id::unique("wheel on a knob"), true);
            data.insert_temp(rest, if goes { moved - steps } else { moved });
        });
        to = if goes { Some(turned + key * steps) } else { to };
    }
    if response.has_focus() {
        lock_arrows(ui, &response);
        to = step(ui).map_or(to, |step| Some(turned + key * step as f32));
    }
    let round = |value: f32| if clicks { value.round() } else { (value.clamp(0.0, 1.0) * 50.0).round() / 50.0 };
    if let Some(to) = to.map(round).filter(|to| (to - turned).abs() > 0.005) {
        hands.switch(scene.link, part, &Value::from((f64::from(to) * 100.0).round() / 100.0));
    }
    let painter = ui.painter();
    painter.circle(at, size * 1.2, theme::mix(coat.body, Color32::WHITE, 0.08), rim(coat, &response, is_chosen(scene, part)));
    painter.circle_filled(at, size, coat.pad);
    let angle = (if clicks { 0.0 } else { -135.0 } + degrees * turned).to_radians();
    painter.line_segment([at, at + size * vec2(angle.sin(), -angle.cos())], Stroke::new((size * 0.16).max(1.5), coat.body));
    menu(&response, scene, hands, part, done);
    if response.double_clicked() {
        done.push(Done::Chose(Some(Thing::part(part))));
    }
    response.on_hover_ui(|ui| icons::hint(ui, &format!("{name}, {stands}"), "Drag or wheel"));
}

/// How far the wheel has been turned since the last picture, away from the hand. Two fingers on a touchpad move the board, over a knob too.
fn notches(ui: &Ui) -> f32 {
    ui.input(|input| {
        let turned = |event: &egui::Event| match event {
            egui::Event::MouseWheel { unit, delta, modifiers, .. }
                if !modifiers.command && *unit != egui::MouseWheelUnit::Point =>
            {
                Some(delta.y)
            }
            _ => None,
        };
        input.events.iter().filter_map(turned).sum()
    })
}

fn lock_arrows(ui: &Ui, response: &Response) {
    let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..egui::EventFilter::default() };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
}
/// One step up or down with the arrow keys.
fn step(ui: &Ui) -> Option<i32> {
    ui.input(|input| {
        let pressed = |keys: [Key; 2]| keys.iter().any(|key| input.key_pressed(*key));
        if pressed([Key::ArrowUp, Key::ArrowRight]) { Some(1) } else { pressed([Key::ArrowDown, Key::ArrowLeft]).then_some(-1) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn a_knob_follows_the_hand_around_it_or_up_and_down() {
        const WORTH: (f32, f32) = (1.0 / 150.0, 270.0);
        let (middle, size) = (pos2(100.0, 100.0), 20.0);
        let around = |degrees: f32| middle + 18.0 * Vec2::angled((degrees - 90.0).to_radians());
        // from the top clockwise by a third of a turn, over the lower side where the angle starts anew
        let mut turn = Turn::new(0.2, around(90.0), middle, size);
        let stands = (90..=300).step_by(10).map(|degrees| turn.to(around(degrees as f32), middle, size, WORTH)).last().unwrap();
        assert!((stands - (0.2 + 210.0 / 270.0)).abs() < 1e-3, "{stands}");
        let back = (90..=300).rev().step_by(10).map(|degrees| turn.to(around(degrees as f32), middle, size, WORTH)).last();
        assert!((back.unwrap() - 0.2).abs() < 1e-3);
        // from the middle, and from the rim but far away: up is more
        let mut turn = Turn::new(0.2, middle, middle, size);
        assert!((turn.to(pos2(90.0, 70.0), middle, size, WORTH) - 0.4).abs() < 1e-3);
        let mut turn = Turn::new(0.5, around(90.0), middle, size);
        let down = (100..=250).step_by(5).map(|y| turn.to(pos2(118.0, y as f32), middle, size, WORTH)).last().unwrap();
        assert!((down - (0.5 - 1.0)).abs() < 1e-3, "{down}");
    }

    #[test]
    fn a_button_that_is_held_does_not_cover_its_neighbour() {
        let sight = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0));
        let neighbour = |x: f32, y: f32| Rect::from_center_size(pos2(x, y), vec2(40.0, 24.0));
        let at = pos2(200.0, 200.0);
        for others in [
            vec![],
            vec![neighbour(200.0, 230.0)],
            vec![neighbour(200.0, 230.0), neighbour(200.0, 170.0)],
            vec![neighbour(245.0, 200.0), neighbour(200.0, 230.0)],
        ] {
            let (field, bridge) = beside(at, 14.0, vec2(48.0, 20.0), &others, sight);
            assert!(others.iter().all(|other| !other.shrink(0.5).intersects(bridge)), "{others:?}: {bridge:?}");
            assert!(bridge.contains_rect(field) && !bridge.contains(at));
            assert!((bridge.distance_to_pos(at) - 14.0).abs() < 0.01, "the way starts where the button ends");
        }
        // at the lower edge of the window it goes up
        assert!(beside(pos2(200.0, 390.0), 14.0, vec2(48.0, 20.0), &[], sight).0.bottom() < 390.0);
    }
}
