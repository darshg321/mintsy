//! Which way a diode is drawn: the triangle points to the bar, and the bar is the cathode. Many symbols say it in no other way.
use crate::geometry::Point;
use crate::sexpr::Node;

/// Lines that come as near as this touch each other, in millimetres. Symbols from other programs are rounded to mils.
const NEAR: f64 = 0.06;
/// A shorter side belongs to an arrow head, like those of the light of an LED.
const SHORTEST: f64 = 0.5;

type Line = [Point; 2];

fn minus(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}

fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.y * b.y
}

fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - a.y * b.x
}

fn is_parallel(a: Point, b: Point) -> bool {
    cross(a, b).abs() < 0.03 * a.x.hypot(a.y) * b.x.hypot(b.y)
}

/// The straight lines of a drawing. `items` are what a symbol has besides its pins.
fn lines<'a>(items: impl Iterator<Item = Node<'a>>) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut add = |points: &[Point]| lines.extend(points.windows(2).map(|ends| [ends[0], ends[1]]));
    let point = |node: Node| Some(Point::new(node.number(0)?, node.number(1)?));
    for item in items {
        match item.name() {
            "polyline" => {
                let mut points: Vec<Point> =
                    item.child("pts").into_iter().flat_map(|all| all.children("xy")).filter_map(point).collect();
                let fill = item.child("fill").and_then(|fill| fill.text("type")).unwrap_or("none");
                if fill != "none" {
                    points.extend(points.first().copied());
                }
                add(&points);
            }
            "rectangle" => {
                let corner = |name| item.child(name).and_then(point);
                if let (Some(a), Some(b)) = (corner("start"), corner("end")) {
                    add(&[a, Point::new(b.x, a.y), b, Point::new(a.x, b.y), a]);
                }
            }
            _ => {}
        }
    }
    lines.retain(|[a, b]| a.distance(*b) > NEAR);
    joined(lines)
}

/// Pieces of the same line that touch are one line: some programs draw a bar from its middle to both sides.
fn joined(mut lines: Vec<Line>) -> Vec<Line> {
    let mut at = 0;
    while at < lines.len() {
        let [a, b] = lines[at];
        let along = minus(b, a);
        let length = along.x.hypot(along.y);
        let on = |p: Point| (cross(along, minus(p, a)) / length).abs() < NEAR;
        let place = |p: Point| dot(along, minus(p, a)) / length;
        let touches = |[c, d]: &Line| {
            let (low, high) = (place(*c).min(place(*d)), place(*c).max(place(*d)));
            on(*c) && on(*d) && low < length + NEAR && high > -NEAR
        };
        let Some(other) = (at + 1..lines.len()).find(|other| touches(&lines[*other])) else {
            at += 1;
            continue;
        };
        let [c, d] = lines.swap_remove(other);
        let mut ends = [a, b, c, d];
        ends.sort_by(|p, q| place(*p).total_cmp(&place(*q)));
        lines[at] = [ends[0], ends[3]];
        // it may touch now what it did not touch before
        at = 0;
    }
    lines
}

/// From the middle of the base to the tip of every triangle that has a bar at its tip.
fn arrows(lines: &[Line]) -> Vec<Line> {
    let mut arrows = Vec::new();
    for (index, one) in lines.iter().enumerate() {
        for two in &lines[index + 1..] {
            let ends = |line: &Line| [*line, [line[1], line[0]]];
            let meet = ends(one).into_iter().flat_map(|a| ends(two).map(|b| (a, b))).find(|(a, b)| a[0].distance(b[0]) < NEAR);
            let Some(([tip, left], [_, right])) = meet else { continue };
            let (one, two, base) = (tip.distance(left), tip.distance(right), minus(right, left));
            if one.min(two) < SHORTEST || (one - two).abs() > 0.05 * one || is_parallel(minus(left, tip), minus(right, tip)) {
                continue;
            }
            let middle = left.middle(right);
            let (axis, half) = (minus(tip, middle), base.x.hypot(base.y) / 2.0);
            let height = axis.x.hypot(axis.y);
            // how far along the axis and how far beside it, in heights and halves of the base
            let place =
                |p: Point| (dot(minus(p, middle), axis) / height / height, dot(minus(p, middle), base) / half / half / 2.0);
            let has = |at: f64, least: f64, slack: f64| {
                lines.iter().map(|[a, b]| (place(*a), place(*b))).any(|(a, b)| {
                    let is_level = (a.0 - b.0).abs() < 0.05 && (a.0 - at).abs() < slack;
                    is_level && a.1.min(b.1) < -least && a.1.max(b.1) > least
                })
            };
            if has(0.0, 0.95, 0.05) && has(1.0, 0.4, 0.25) {
                arrows.push([middle, tip]);
            }
        }
    }
    arrows
}

/// Which of two pins is the anode and which the cathode, 0 and 1, or `None` if the drawing does not tell. `pins` is where they are
/// connected.
pub fn points(items: &[Node], pins: [Point; 2]) -> Option<[usize; 2]> {
    let arrows = arrows(&lines(items.iter().copied()));
    let mut ways = arrows.iter().map(|[middle, tip]| {
        let axis = minus(*tip, *middle);
        let along = pins.map(|pin| dot(minus(pin, *middle), axis) / dot(axis, axis));
        if along[0] < 0.5 && along[1] > 0.5 {
            Some([0, 1])
        } else if along[1] < 0.5 && along[0] > 0.5 {
            Some([1, 0])
        } else {
            None
        }
    });
    let first = ways.next()??;
    // two that point against each other are a clamp for both directions
    ways.all(|way| way == Some(first)).then_some(first)
}
