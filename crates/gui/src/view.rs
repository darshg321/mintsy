//! Looking around in a drawing: where it is in the window, and how wheel, touchpad, drag and keys move it. The board and the
//! sheets of the schematic both use it.
use crate::paint::Place;
use crate::shape::Point;
use eframe::egui;
use egui::{CursorIcon, Event, MouseWheelUnit, PointerButton, Pos2, Rect, Response, Ui, Vec2, vec2};

/// Points per millimetre at most: a pad of 0.2 mm fills the hand.
const CLOSEST: f32 = 250.0;

/// How somebody likes to move, from the settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ways {
    /// The wheel zooms, and moves with Ctrl. Otherwise the other way round.
    pub wheel_zooms: bool,
    pub speed: f32,
}
impl Default for Ways {
    fn default() -> Self {
        Self { wheel_zooms: true, speed: 1.0 }
    }
}

#[derive(Debug, Default)]
pub struct View {
    pub place: Option<Place>,
    /// All of it is in sight, and stays so when the window changes.
    pub home: bool,
    pub area: Option<Rect>,
    /// Where it was, and in which room, before a dock took some of that.
    before: Option<(Place, Rect)>,
    /// The last turn was that of a wheel and not of two fingers on a touchpad, which always move.
    is_wheel: bool,
}

impl View {
    /// Shows all of it, at a place that somebody has worked out.
    pub fn go_home(&mut self, place: Place) {
        self.place = Some(place);
        self.home = true;
    }
    /// The room is another one now, because a dock opened or closed or the window changed. Returns whether all of the drawing has to be fitted in again, which
    /// is so for whoever saw all of it. For anybody else nothing moves when the room gets smaller, because the next click may follow; when it
    /// gets larger again, what was in the middle is there again.
    pub fn is_given(&mut self, area: Rect, size: Vec2) -> bool {
        let old = self.area.replace(area);
        let (Some(place), Some(old)) = (self.place, old) else { return true };
        let whole = Rect::from_min_size(egui::pos2(place.x, place.y), size * place.scale);
        if self.home || old.contains_rect(whole) {
            self.before = None;
            return true;
        }
        if area.area() < old.area() {
            self.before.get_or_insert((place, old));
            return false;
        }
        match self.before {
            // nobody has moved it meanwhile
            Some((before, room)) if before == place => {
                if area.area() >= room.area() {
                    self.before = None;
                }
            }
            _ => {
                self.before = None;
                let by = area.center() - old.center();
                self.place = Some(Place { x: place.x + by.x, y: place.y + by.y, ..place });
            }
        }
        false
    }
    /// The point in the middle and the scale, unless all of it is in sight.
    pub fn spot(&self) -> Option<(Point, f32)> {
        let (place, area) = (self.place?, self.area?);
        (!self.home).then(|| (place.to_board(area.center()), place.scale))
    }
    /// Brings a point to the middle, at a scale.
    pub fn look_at(&mut self, point: Point, scale: f32, size: Vec2) {
        let (Some(place), Some(area)) = (&mut self.place, self.area) else { return };
        if scale.is_finite() && scale > 0.0 {
            place.scale = scale.min(CLOSEST);
        }
        let by = area.center() - place.to_screen(point);
        self.go(by, size);
    }
    /// `size`: width and height of the drawing. Its middle stays in the window.
    fn keep_in_sight(&mut self, size: Vec2) {
        let (Some(place), Some(area)) = (&mut self.place, self.area) else { return };
        let (whole, middle) = (size * place.scale, area.center());
        place.x = place.x.clamp(middle.x - whole.x, middle.x);
        place.y = place.y.clamp(middle.y - whole.y, middle.y);
    }
    /// Moves the view by points.
    pub fn go(&mut self, by: Vec2, size: Vec2) {
        if let Some(place) = &mut self.place {
            (place.x, place.y) = (place.x + by.x, place.y + by.y);
            self.home = false;
        }
        self.keep_in_sight(size);
    }
    /// Around a point of the window, or its middle.
    pub fn zoom(&mut self, factor: f32, around: Option<Pos2>, size: Vec2) {
        let (Some(place), Some(area)) = (&mut self.place, self.area) else { return };
        let around = around.unwrap_or_else(|| area.center());
        let smallest = 0.4 * (area.width() / size.x.max(1.0)).min(area.height() / size.y.max(1.0));
        let scale = (place.scale * factor).clamp(smallest.min(CLOSEST), CLOSEST);
        let share = scale / place.scale;
        (place.x, place.y) = (around.x - (around.x - place.x) * share, around.y - (around.y - place.y) * share);
        place.scale = scale;
        self.home = false;
        self.keep_in_sight(size);
    }
    /// Brings a part of the drawing into sight, no farther than needed.
    pub fn reveal(&mut self, bounds: [f32; 4], size: Vec2) {
        let (Some(place), Some(area)) = (self.place, self.area) else { return };
        let (own, room) = (place.rect(bounds), area.shrink(24.0));
        let step = |low: f32, high: f32, from: f32, to: f32| match () {
            () if low < from => from - low,
            () if high > to => (to - high).max(from - low),
            () => 0.0,
        };
        let by = vec2(
            step(own.left(), own.right(), room.left(), room.right()),
            step(own.top(), own.bottom(), room.top(), room.bottom()),
        );
        if by != Vec2::ZERO {
            let home = self.home;
            self.go(by, size);
            self.home = home;
        }
    }

    /// Wheel, touchpad, pinch, and dragging with any button.
    pub fn look_around(&mut self, ui: &Ui, response: &Response, ways: Ways, size: Vec2) {
        let drags = [PointerButton::Primary, PointerButton::Middle, PointerButton::Secondary];
        if drags.into_iter().any(|button| response.dragged_by(button)) {
            ui.set_cursor_icon(CursorIcon::Grabbing);
            self.go(response.drag_delta(), size);
        }
        if !response.contains_pointer() {
            return;
        }
        let (scroll, zoom, pointer, other) = ui.input(|input| {
            for event in &input.events {
                if let Event::MouseWheel { unit, .. } = event {
                    self.is_wheel = *unit != MouseWheelUnit::Point;
                }
            }
            (input.smooth_scroll_delta(), input.zoom_delta(), input.pointer.hover_pos(), input.modifiers.command)
        });
        let scroll = if crate::grips::has_wheel(ui) && self.is_wheel { Vec2::ZERO } else { scroll };
        // With Ctrl egui makes a zoom of the wheel. For a wheel that zooms by itself it is a way to the side instead.
        if self.is_wheel && ways.wheel_zooms && !other {
            let factor = (scroll.y * 0.005 * ways.speed).exp();
            if factor != 1.0 {
                self.zoom(factor, pointer, size);
            }
        } else if self.is_wheel && ways.wheel_zooms && zoom != 1.0 {
            self.go(vec2(0.0, zoom.ln() * 200.0), size);
        } else if zoom != 1.0 {
            self.zoom(if self.is_wheel { zoom.powf(ways.speed) } else { zoom }, pointer, size);
        } else if scroll != Vec2::ZERO {
            self.go(scroll, size);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    fn view() -> View {
        let place = Place { scale: 10.0, x: 100.0, y: 100.0, back: false, width: 40.0 };
        View {
            place: Some(place),
            home: true,
            area: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 600.0))),
            before: None,
            is_wheel: true,
        }
    }
    const SIZE: Vec2 = vec2(40.0, 40.0);

    #[test]
    fn zooming_leaves_the_point_under_the_mouse_where_it_is() {
        let mut view = view();
        let at = pos2(220.0, 310.0);
        let before = view.place.unwrap().to_board(at);
        view.zoom(1.7, Some(at), SIZE);
        let after = view.place.unwrap().to_board(at);
        assert!((before[0] - after[0]).abs() < 1e-3 && (before[1] - after[1]).abs() < 1e-3);
        assert!(!view.home && (view.place.unwrap().scale - 17.0).abs() < 1e-3);
        view.zoom(1e9, None, SIZE);
        assert_eq!(view.place.unwrap().scale, CLOSEST);
        view.look_at([10.0, 20.0], 30.0, SIZE);
        let (point, scale) = view.spot().unwrap();
        assert!((point[0] - 10.0).abs() < 1e-3 && (point[1] - 20.0).abs() < 1e-3 && scale == 30.0, "{point:?} {scale}");
        view.zoom(1e-9, None, SIZE);
        assert!((view.place.unwrap().scale - 6.0).abs() < 1e-3, "it never gets lost");
    }

    #[test]
    fn a_dock_that_goes_gives_the_middle_back() {
        let room = |wide: f32| Rect::from_min_size(pos2(0.0, 0.0), vec2(wide, 600.0));
        let place = |view: &View| view.place.unwrap();
        // whoever sees all of it goes on doing so, also after a turn of the wheel
        let mut view = view();
        view.zoom(0.9, None, SIZE);
        assert!(!view.home && view.is_given(room(300.0), SIZE));
        // closer than that nothing moves while a dock is open
        view.look_at([20.0, 20.0], 40.0, SIZE);
        assert!(!view.is_given(room(200.0), SIZE));
        let first = place(&view);
        assert!(!view.is_given(room(300.0), SIZE));
        assert_eq!(place(&view), first, "it is as it was");
        // somebody looked for another place meanwhile, which stays in the middle
        assert!(!view.is_given(room(200.0), SIZE));
        view.look_at([10.0, 20.0], 40.0, SIZE);
        assert!(!view.is_given(room(600.0), SIZE));
        let middle = place(&view).to_board(room(600.0).center());
        assert!((middle[0] - 10.0).abs() < 1e-3 && (middle[1] - 20.0).abs() < 1e-3, "{middle:?}");
    }

    #[test]
    fn what_is_looked_for_comes_into_sight_and_no_farther() {
        let mut view = view();
        view.reveal([10.0, 10.0, 12.0, 12.0], SIZE);
        assert_eq!((view.place.unwrap().x, view.home), (100.0, true), "it was in sight");
        view.go(vec2(-300.0, 0.0), SIZE);
        view.reveal([1.0, 10.0, 3.0, 12.0], SIZE);
        assert_eq!(view.place.unwrap().rect([1.0, 10.0, 3.0, 12.0]).left(), 24.0);
        // the drawing never leaves the window
        view.go(vec2(9999.0, -9999.0), SIZE);
        assert_eq!((view.place.unwrap().x, view.place.unwrap().y), (300.0, -100.0));
    }
}
