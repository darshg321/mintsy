//! Copper shapes in millimetres. Everything is a set of straight edges with a pen radius, filled or not.

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// `KiCad` angles are counter-clockwise on a screen whose y axis points down.
    pub fn rotated(self, degrees: f64) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self::new(self.x * cos + self.y * sin, self.y * cos - self.x * sin)
    }

    pub fn offset(self, by: Self) -> Self {
        Self::new(self.x + by.x, self.y + by.y)
    }

    fn distance(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min: Point,
    pub max: Point,
}

impl Bounds {
    /// Smallest box around both.
    pub fn joined(self, other: Self) -> Self {
        Self {
            min: Point::new(self.min.x.min(other.min.x), self.min.y.min(other.min.y)),
            max: Point::new(self.max.x.max(other.max.x), self.max.y.max(other.max.y)),
        }
    }

    fn of(points: &[Point], margin: f64) -> Self {
        let mut min = Point::new(f64::INFINITY, f64::INFINITY);
        let mut max = Point::new(f64::NEG_INFINITY, f64::NEG_INFINITY);
        for p in points {
            min = Point::new(min.x.min(p.x), min.y.min(p.y));
            max = Point::new(max.x.max(p.x), max.y.max(p.y));
        }
        Self { min: Point::new(min.x - margin, min.y - margin), max: Point::new(max.x + margin, max.y + margin) }
    }

    pub fn overlaps(&self, other: &Self, gap: f64) -> bool {
        self.min.x <= other.max.x + gap
            && other.min.x <= self.max.x + gap
            && self.min.y <= other.max.y + gap
            && other.min.y <= self.max.y + gap
    }
}

/// Edges sorted into horizontal strips, so a pad on a big ground pour looks at a few edges, not all of them.
#[derive(Debug, Clone)]
struct Strips {
    top: f64,
    height: f64,
    edges: Vec<Vec<u32>>,
}

#[derive(Debug, Clone)]
pub struct Shape {
    points: Vec<Point>,
    filled: bool,
    radius: f64,
    pub bounds: Bounds,
    strips: Option<Strips>,
}

/// Polygons with more edges than this get strips.
const MANY_EDGES: usize = 48;

impl Shape {
    /// A round pen of this radius drawn along the points. One point is a disc.
    pub fn stroke(points: Vec<Point>, radius: f64) -> Self {
        Self::new(points, false, radius)
    }

    /// A filled outline, grown by `radius` with rounded corners. Holes are slits, as `KiCad` writes them.
    pub fn polygon(points: Vec<Point>, radius: f64) -> Self {
        Self::new(points, true, radius)
    }

    fn new(points: Vec<Point>, filled: bool, radius: f64) -> Self {
        let bounds = Bounds::of(&points, radius);
        let mut shape = Self { points, filled, radius, bounds, strips: None };
        if shape.edge_count() > MANY_EDGES {
            shape.strips = Some(shape.sort_into_strips());
        }
        shape
    }

    /// Corners, whether the inside is filled, and the pen radius.
    pub fn outline(&self) -> (&[Point], bool, f64) {
        (&self.points, self.filled, self.radius)
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    fn edge_count(&self) -> usize {
        if self.filled || self.points.len() < 2 { self.points.len() } else { self.points.len() - 1 }
    }

    fn edge(&self, index: usize) -> (Point, Point) {
        (self.points[index], self.points[(index + 1) % self.points.len()])
    }

    fn sort_into_strips(&self) -> Strips {
        let bounds = Bounds::of(&self.points, 0.0);
        let count = (self.edge_count() / 8).clamp(1, 4096);
        let height = ((bounds.max.y - bounds.min.y) / count as f64).max(1e-9);
        let mut strips = Strips { top: bounds.min.y, height, edges: vec![Vec::new(); count] };
        for index in 0..self.edge_count() {
            let (a, b) = self.edge(index);
            for strip in strips.range(a.y.min(b.y), a.y.max(b.y)) {
                strips.edges[strip].push(index as u32);
            }
        }
        strips
    }

    /// Calls `visit` for the edges that may come near the band `low..=high` of y, until it returns true.
    fn any_edge(&self, low: f64, high: f64, mut visit: impl FnMut(Point, Point) -> bool) -> bool {
        let mut test = |index: usize| {
            let (a, b) = self.edge(index);
            a.y.min(b.y) <= high && a.y.max(b.y) >= low && visit(a, b)
        };
        match &self.strips {
            None => (0..self.edge_count()).any(test),
            Some(strips) => strips.range(low, high).any(|strip| strips.edges[strip].iter().any(|i| test(*i as usize))),
        }
    }

    fn contains(&self, p: Point) -> bool {
        if !self.filled {
            return false;
        }
        let mut inside = false;
        let mut cross = |(a, b): (Point, Point)| {
            if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
                inside = !inside;
            }
        };
        match &self.strips {
            None => (0..self.edge_count()).for_each(|index| cross(self.edge(index))),
            Some(strips) => {
                // an edge crossing the height of p is listed in p's strip
                if p.y >= strips.top {
                    let strip = ((p.y - strips.top) / strips.height) as usize;
                    let edges = strips.edges.get(strip.min(strips.edges.len() - 1)).map_or(&[][..], Vec::as_slice);
                    for index in edges {
                        cross(self.edge(*index as usize));
                    }
                }
            }
        }
        inside
    }

    /// True if the copper of both shapes comes within `gap`.
    pub fn touches(&self, other: &Self, gap: f64) -> bool {
        if self.is_empty() || other.is_empty() || !self.bounds.overlaps(&other.bounds, gap) {
            return false;
        }
        if self.contains(other.points[0]) || other.contains(self.points[0]) {
            return true;
        }
        let (small, large) = if self.edge_count() <= other.edge_count() { (self, other) } else { (other, self) };
        let reach = self.radius + other.radius + gap;
        (0..small.edge_count()).any(|index| {
            let (a, b) = small.edge(index);
            let near = Bounds::of(&[a, b], reach);
            large.any_edge(near.min.y, near.max.y, |c, d| {
                near.overlaps(&Bounds::of(&[c, d], 0.0), 0.0) && segment_distance(a, b, c, d) <= reach
            })
        })
    }
}

impl Strips {
    fn range(&self, low: f64, high: f64) -> std::ops::RangeInclusive<usize> {
        let last = self.edges.len() - 1;
        let strip = |y: f64| (((y - self.top) / self.height).max(0.0) as usize).min(last);
        strip(low)..=strip(high)
    }
}

fn point_segment_distance(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length = dx * dx + dy * dy;
    let along = if length > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / length).clamp(0.0, 1.0) } else { 0.0 };
    p.distance(Point::new(a.x + along * dx, a.y + along * dy))
}

fn segment_distance(a: Point, b: Point, c: Point, d: Point) -> f64 {
    let side = |o: Point, p: Point, q: Point| (p.x - o.x) * (q.y - o.y) - (p.y - o.y) * (q.x - o.x);
    let crosses = side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0;
    if crosses {
        return 0.0;
    }
    point_segment_distance(a, c, d)
        .min(point_segment_distance(b, c, d))
        .min(point_segment_distance(c, a, b))
        .min(point_segment_distance(d, a, b))
}

/// Points along the arc from `start` through `mid` to `end`, within 0.5 µm of the true curve.
pub fn arc(start: Point, mid: Point, end: Point) -> Vec<Point> {
    let (ax, ay) = (mid.x - start.x, mid.y - start.y);
    let (bx, by) = (end.x - start.x, end.y - start.y);
    let twice_area = 2.0 * (ax * by - ay * bx);
    let closed = start.distance(end) < 1e-9;
    if twice_area.abs() < 1e-12 && !closed {
        return vec![start, mid, end];
    }
    let center = if closed {
        // a full circle: start and end coincide, mid is opposite
        Point::new(f64::midpoint(start.x, mid.x), f64::midpoint(start.y, mid.y))
    } else {
        let (a2, b2) = (ax * ax + ay * ay, bx * bx + by * by);
        Point::new(start.x + (by * a2 - ay * b2) / twice_area, start.y + (ax * b2 - bx * a2) / twice_area)
    };
    let turn = std::f64::consts::TAU;
    let angle = |p: Point| (p.y - center.y).atan2(p.x - center.x);
    let (from, via, to) = (angle(start), angle(mid), angle(end));
    let sweep = if closed {
        turn
    } else {
        let forward = (to - from).rem_euclid(turn);
        if (via - from).rem_euclid(turn) <= forward { forward } else { forward - turn }
    };
    let radius = center.distance(start);
    if radius < 1e-9 {
        return vec![start];
    }
    let step = 2.0 * (1.0 - (0.0005 / radius).min(0.5)).acos();
    let count = (sweep.abs() / step).ceil().clamp(2.0, 2048.0) as u32;
    let at = |i: u32| {
        let angle = from + sweep * f64::from(i) / f64::from(count);
        Point::new(center.x + radius * angle.cos(), center.y + radius * angle.sin())
    };
    (0..=count).map(at).collect()
}

/// A cubic curve with the given control points.
pub fn bezier(p: [Point; 4]) -> Vec<Point> {
    let at = |i: u32| {
        let t = f64::from(i) / 32.0;
        let u = 1.0 - t;
        let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        let sum = |axis: fn(Point) -> f64| p.iter().zip(weights).map(|(p, w)| axis(*p) * w).sum();
        Point::new(sum(|p| p.x), sum(|p| p.y))
    };
    (0..=32).map(at).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    fn square(x: f64, y: f64, side: f64) -> Vec<Point> {
        vec![p(x, y), p(x + side, y), p(x + side, y + side), p(x, y + side)]
    }

    #[test]
    fn strokes_touch_by_their_width() {
        let track = Shape::stroke(vec![p(0.0, 0.0), p(10.0, 0.0)], 0.1);
        assert!(track.touches(&Shape::stroke(vec![p(5.0, 0.35)], 0.25), 1e-6));
        assert!(!track.touches(&Shape::stroke(vec![p(5.0, 0.36)], 0.25), 1e-6));
        assert!(track.touches(&Shape::stroke(vec![p(5.0, -1.0), p(5.0, 1.0)], 0.05), 0.0));
    }

    #[test]
    fn polygons_contain_and_round() {
        let area = Shape::polygon(square(0.0, 0.0, 10.0), 0.0);
        assert!(area.touches(&Shape::stroke(vec![p(5.0, 5.0)], 0.1), 0.0));
        assert!(Shape::stroke(vec![p(5.0, 5.0)], 0.1).touches(&area, 0.0));
        assert!(!area.touches(&Shape::stroke(vec![p(10.2, 5.0)], 0.1), 0.0));
        // a rounded corner does not reach where a square one would
        let rounded = Shape::polygon(square(1.0, 1.0, 8.0), 1.0);
        assert!(!rounded.touches(&Shape::stroke(vec![p(0.0, 0.0)], 0.1), 0.0));
        assert!(rounded.touches(&Shape::stroke(vec![p(0.0, 5.0)], 0.1), 0.0));
    }

    /// A ring as `KiCad` stores it: outer boundary, slit to the hole, hole, back along the slit.
    #[test]
    fn holes_are_empty_even_with_many_edges() {
        for steps in [4_u32, 400] {
            let circle = |r: f64, sign: f64| {
                (0..=steps).map(move |i| {
                    let a = sign * std::f64::consts::TAU * f64::from(i) / f64::from(steps);
                    p(r * a.cos(), r * a.sin())
                })
            };
            let ring = Shape::polygon(circle(10.0, 1.0).chain(circle(5.0, -1.0)).collect(), 0.0);
            assert_eq!(ring.strips.is_some(), steps > 40);
            assert!(!ring.touches(&Shape::stroke(vec![p(0.0, 0.0)], 1.0), 0.0), "hole, {steps} steps");
            assert!(ring.touches(&Shape::stroke(vec![p(0.0, 7.6)], 0.1), 0.0), "copper, {steps} steps");
            assert!(ring.touches(&Shape::stroke(vec![p(0.0, 0.0), p(0.0, 6.0)], 0.1), 0.0), "crossing the edge");
            assert!(!ring.touches(&Shape::stroke(vec![p(11.0, 11.0)], 0.1), 0.0), "outside");
        }
    }

    #[test]
    fn arcs_pass_through_their_points() {
        let points = arc(p(1.0, 0.0), p(0.0, 1.0), p(-1.0, 0.0));
        assert!(points.iter().all(|q| (q.distance(p(0.0, 0.0)) - 1.0).abs() < 1e-9));
        assert!(points.iter().all(|q| q.y > -1e-9), "takes the side of the middle point");
        let last = points.last().unwrap();
        assert!(last.distance(p(-1.0, 0.0)) < 1e-9);
        assert_eq!(arc(p(0.0, 0.0), p(1.0, 0.0), p(2.0, 0.0)).len(), 3);
    }

    #[test]
    fn rotation_matches_kicad() {
        // 90 degrees turns +x to -y (up on the screen)
        let q = p(1.0, 0.0).rotated(90.0);
        assert!(q.distance(p(0.0, -1.0)) < 1e-12);
    }
}
