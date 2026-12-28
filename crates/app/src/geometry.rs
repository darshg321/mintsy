//! Turns the board layout into SVG paths for the page: millimetres from the top left corner of the board.
use kicad::{Copper, Layout, Pad as LayoutPad};
use serde::Serialize;
use std::fmt::Write as _;

#[derive(Debug, Default, Serialize)]
pub struct Geometry {
    pub width: f64,
    pub height: f64,
    pub outline: String,
    pub footprints: Vec<Footprint>,
}

#[derive(Debug, Serialize)]
pub struct Footprint {
    #[serde(rename = "ref")]
    pub reference: String,
    pub value: String,
    pub back: bool,
    /// Centre of the body.
    pub x: f64,
    pub y: f64,
    /// Box around the pads, turned with the part.
    pub body: String,
    /// Longest and shortest side of the body, for sizing labels.
    pub size: (f64, f64),
    pub pads: Vec<Pad>,
}

#[derive(Debug, Serialize)]
pub struct Pad {
    pub number: String,
    pub x: f64,
    pub y: f64,
    pub d: String,
    pub drill: f64,
    pub front: bool,
    pub back: bool,
}

/// One piece of copper to highlight.
#[derive(Debug, Serialize)]
pub struct Piece {
    pub d: String,
    /// Line width; 0 for shapes that are only filled.
    pub width: f64,
    pub filled: bool,
    pub front: bool,
    pub back: bool,
}

type Point = (f64, f64);

/// Turns part coordinates into board coordinates. `KiCad`'s y axis points down and its angles run
/// counter-clockwise on screen.
#[derive(Clone, Copy)]
struct Place {
    x: f64,
    y: f64,
    sin: f64,
    cos: f64,
}

impl Place {
    fn new(x: f64, y: f64, degrees: f64) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self { x, y, sin, cos }
    }
    fn map(self, (x, y): Point) -> Point {
        (self.x + x * self.cos + y * self.sin, self.y - x * self.sin + y * self.cos)
    }
    fn unmap(self, (x, y): Point) -> Point {
        let (x, y) = (x - self.x, y - self.y);
        (x * self.cos - y * self.sin, x * self.sin + y * self.cos)
    }
}

/// Tracks, vias and zones as paths in the same coordinates as `Geometry`.
pub fn pieces<'a>(layout: &Layout, copper: impl Iterator<Item = &'a Copper>) -> Vec<Piece> {
    let Some([left, top, ..]) = layout.extent() else { return Vec::new() };
    let draw = |copper: &Copper| {
        let points = copper.points.iter().map(|p| (p[0] - left, p[1] - top));
        let on = |name: &str| copper.layers.iter().any(|l| l == name);
        let (d, width, filled) = match copper.points[..] {
            // A via is a single point.
            [[x, y]] => {
                let r = copper.width / 2.0;
                (rounded(Place::new(x - left, y - top, 0.0), r, r, r), 0.0, true)
            }
            _ => (path(points, copper.filled), copper.width, copper.filled),
        };
        Piece { d, width: round(width), filled, front: on("F.Cu"), back: on("B.Cu") }
    };
    copper.map(draw).collect()
}

/// Space drawn between the pads and the outline of a part.
const BODY_MARGIN: f64 = 0.12;

impl Geometry {
    pub fn new(layout: &Layout) -> Self {
        let Some([left, top, right, bottom]) = layout.extent() else { return Self::default() };
        let origin = (left, top);
        // Mounting holes and logos have no pads and nothing to say.
        let with_pads = layout.footprints.iter().filter(|f| layout.pads_of(&f.reference).next().is_some());
        let footprints = with_pads.map(|footprint| {
            let place = Place::new(footprint.x - left, footprint.y - top, footprint.degrees);
            let pads: Vec<&LayoutPad> = layout.pads_of(&footprint.reference).collect();
            let corners = pads.iter().flat_map(|pad| outer_points(pad, origin)).map(|p| place.unmap(p));
            let bounds = corners
                .map(|(x, y)| [x, y, x, y])
                .reduce(|s, p| [s[0].min(p[0]), s[1].min(p[1]), s[2].max(p[2]), s[3].max(p[3])]);
            let bounds = bounds.unwrap_or([-0.5, -0.5, 0.5, 0.5]);
            let low = (bounds[0] - BODY_MARGIN, bounds[1] - BODY_MARGIN);
            let high = (bounds[2] + BODY_MARGIN, bounds[3] + BODY_MARGIN);
            let (wide, tall) = (high.0 - low.0, high.1 - low.1);
            let (x, y) = place.map((f64::midpoint(low.0, high.0), f64::midpoint(low.1, high.1)));
            Footprint {
                reference: footprint.reference.clone(),
                value: footprint.value.clone(),
                back: footprint.back,
                x: round(x),
                y: round(y),
                body: polygon([low, (high.0, low.1), high, (low.0, high.1)].map(|p| place.map(p))),
                size: (round(wide.max(tall)), round(wide.min(tall))),
                pads: pads.into_iter().map(|pad| draw_pad(pad, origin)).collect(),
            }
        });
        Self {
            width: round(right - left),
            height: round(bottom - top),
            outline: outline(&layout.outline, origin),
            footprints: footprints.collect(),
        }
    }
}

fn shift(point: Point, origin: Point) -> Point {
    (point.0 - origin.0, point.1 - origin.1)
}

/// Corners of a pad on the board.
fn outer_points(pad: &LayoutPad, origin: Point) -> [Point; 4] {
    if pad.shape == "custom" {
        let [a, b, c, d] = pad.bounds;
        return [(a, b), (c, b), (c, d), (a, d)].map(|p| shift(p, origin));
    }
    let place = Place::new(pad.x - origin.0, pad.y - origin.1, pad.degrees);
    let (w, h) = (pad.width / 2.0, pad.height / 2.0);
    [(-w, -h), (w, -h), (w, h), (-w, h)].map(|p| place.map(p))
}

fn draw_pad(pad: &LayoutPad, origin: Point) -> Pad {
    let (x, y) = shift((pad.x, pad.y), origin);
    let short = pad.width.min(pad.height);
    let radius = match pad.shape.as_str() {
        "circle" | "oval" => short / 2.0,
        "roundrect" => short / 4.0, // KiCad's default corner
        _ => 0.0,
    };
    let d = if radius > 0.0 {
        rounded(Place::new(x, y, pad.degrees), pad.width / 2.0, pad.height / 2.0, radius)
    } else {
        polygon(outer_points(pad, origin))
    };
    let on = |copper: &str| pad.layers.iter().any(|l| l == copper || l == "*.Cu");
    let (front, back) = (on("F.Cu"), on("B.Cu"));
    Pad { number: pad.number.clone(), x: round(x), y: round(y), d, drill: pad.drill, front, back }
}

/// Joins the loose pieces of the board edge into closed loops, so that the board can be filled.
fn outline(pieces: &[Vec<[f64; 2]>], origin: Point) -> String {
    let near = |a: Point, b: Point| (a.0 - b.0).hypot(a.1 - b.1) < 0.02;
    let mut open: Vec<Vec<Point>> = pieces.iter().map(|p| p.iter().map(|q| shift((q[0], q[1]), origin)).collect()).collect();
    let mut d = String::new();
    while let Some(mut path) = open.pop() {
        while let (Some(&start), Some(&tip)) = (path.first(), path.last()) {
            if path.len() > 2 && near(start, tip) {
                break;
            }
            let next = open.iter().position(|p| [p.first(), p.last()].into_iter().flatten().any(|q| near(*q, tip)));
            let Some(next) = next else { break };
            let mut piece = open.swap_remove(next);
            if piece.last().is_some_and(|q| near(*q, tip)) {
                piece.reverse();
            }
            path.extend(piece.into_iter().skip(1));
        }
        d += &polygon(path);
    }
    d
}

fn polygon(points: impl IntoIterator<Item = Point>) -> String {
    path(points, true)
}

fn path(points: impl IntoIterator<Item = Point>, closed: bool) -> String {
    let mut d = String::new();
    for (index, (x, y)) in points.into_iter().enumerate() {
        let _ = write!(d, "{}{} {}", if index == 0 { 'M' } else { 'L' }, round(x), round(y));
    }
    if closed && !d.is_empty() {
        d.push('Z');
    }
    d
}

/// A rectangle of half size `w` by `h` with round corners.
fn rounded(place: Place, w: f64, h: f64, r: f64) -> String {
    let sides = [((-w + r, -h), (w - r, -h)), ((w, -h + r), (w, h - r)), ((w - r, h), (-w + r, h)), ((-w, h - r), (-w, -h + r))];
    let mut d = String::new();
    let corner = |d: &mut String, to: Point| {
        let _ = write!(d, "A{r} {r} 0 0 1 {} {}", round(to.0), round(to.1), r = round(r));
    };
    for (index, (from, to)) in sides.into_iter().enumerate() {
        let (from, to) = (place.map(from), place.map(to));
        if index == 0 {
            let _ = write!(d, "M{} {}", round(from.0), round(from.1));
        } else {
            corner(&mut d, from);
        }
        let _ = write!(d, "L{} {}", round(to.0), round(to.1));
    }
    corner(&mut d, place.map(sides[0].0));
    d.push('Z');
    d
}

/// Micrometres are enough, and keep the page small. Adding zero turns -0 into 0.
fn round(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0 + 0.0
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn pad(reference: &str, number: &str, x: f64, y: f64) -> LayoutPad {
        LayoutPad {
            reference: reference.into(),
            number: number.into(),
            shape: "rect".into(),
            x,
            y,
            width: 0.4,
            height: 0.6,
            degrees: 90.0,
            bounds: [x - 0.3, y - 0.2, x + 0.3, y + 0.2],
            drill: 0.0,
            layers: vec!["F.Cu".into()],
            net: None,
        }
    }
    pub fn footprint(reference: &str, x: f64, y: f64, degrees: f64) -> kicad::Footprint {
        kicad::Footprint { reference: reference.into(), value: String::new(), x, y, degrees, back: false }
    }
    pub fn square(size: f64) -> Vec<Vec<[f64; 2]>> {
        let corners = [[10.0, 20.0], [10.0 + size, 20.0], [10.0 + size, 20.0 + size], [10.0, 20.0 + size]];
        // One piece runs backwards, as KiCad draws them in any direction.
        vec![
            vec![corners[0], corners[1]],
            vec![corners[2], corners[1]],
            vec![corners[2], corners[3]],
            vec![corners[3], corners[0]],
        ]
    }

    #[test]
    fn pads_and_bodies_move_to_the_board_corner() {
        let layout = Layout {
            footprints: vec![footprint("R1", 15.0, 25.0, 90.0)],
            pads: vec![pad("R1", "1", 15.0, 26.0), pad("R1", "2", 15.0, 24.0)],
            outline: square(20.0),
        };
        let board = Geometry::new(&layout);
        assert_eq!((board.width, board.height), (20.0, 20.0));
        let r1 = &board.footprints[0];
        assert_eq!((r1.x, r1.y, r1.size), (5.0, 5.0, (2.64, 0.84)));
        assert_eq!((r1.pads[0].x, r1.pads[0].y), (5.0, 6.0));
        assert_eq!(r1.pads[0].d, "M4.7 6.2L4.7 5.8L5.3 5.8L5.3 6.2Z");
        assert!(r1.pads[0].front && !r1.pads[0].back);
        assert_eq!(board.outline.matches('Z').count(), 1, "{}", board.outline);
    }

    #[test]
    fn copper_uses_the_same_corner() {
        let copper = |points: &[[f64; 2]], width, layers: &[&str]| Copper {
            kind: kicad::CopperKind::Track,
            net: Some("/SCL".into()),
            layers: layers.iter().map(ToString::to_string).collect(),
            points: points.to_vec(),
            width,
            filled: false,
        };
        let layout = Layout { outline: square(20.0), ..Layout::default() };
        let routing = [copper(&[[11.0, 21.0], [15.0, 21.0]], 0.2, &["B.Cu"]), copper(&[[15.0, 21.0]], 0.6, &["F.Cu", "B.Cu"])];
        let drawn = pieces(&layout, routing.iter());
        assert_eq!((drawn[0].d.as_str(), drawn[0].width, drawn[0].front, drawn[0].back), ("M1 1L5 1", 0.2, false, true));
        assert!(drawn[1].filled && drawn[1].front && drawn[1].d.starts_with("M5 0.7"), "{}", drawn[1].d);
    }

    #[test]
    fn round_pads_use_arcs() {
        let mut round = pad("TP1", "1", 0.0, 0.0);
        (round.shape, round.width, round.height, round.degrees) = ("circle".into(), 1.0, 1.0, 0.0);
        assert_eq!(draw_pad(&round, (0.0, 0.0)).d.matches('A').count(), 4);
    }
}
