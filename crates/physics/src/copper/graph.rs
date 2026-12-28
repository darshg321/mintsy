//! A net as pieces of track and via between points where something branches, ends or is connected.
use super::Copper;
use kicad::layout::NetId;
use kicad::layout::{Point, Shape};
use serde::Serialize;

/// Where pieces meet.
#[derive(Debug, Clone, Copy)]
pub struct Joint {
    pub at: Point,
    pub layer: usize,
    /// A pad has one joint on all of its layers.
    pub pad: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Kind {
    Track(usize),
    /// Barrel of a via between two neighbouring layers.
    Via(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct Piece {
    pub a: usize,
    pub b: usize,
    pub kind: Kind,
    /// Part of the track between the joints; for a via the height of the barrel.
    pub from_mm: f64,
    pub to_mm: f64,
}

impl Piece {
    pub fn length_mm(&self) -> f64 {
        self.to_mm - self.from_mm
    }
}

#[derive(Debug, Clone, Default)]
pub struct Graph {
    pub joints: Vec<Joint>,
    pub pieces: Vec<Piece>,
    /// Where a filled area is joined. Only if areas are left out of the joints.
    pub touching: Vec<Touch>,
    /// Joint of each pad of the net.
    pads: Vec<(usize, usize)>,
}

#[derive(Debug, Clone)]
pub struct Touch {
    pub joint: usize,
    pub area: usize,
    /// What lies on the area.
    pub shape: Shape,
}

/// Copper that takes in the tracks that reach it.
struct Anchor<'a> {
    shapes: Vec<&'a Shape>,
    layers: std::ops::RangeInclusive<usize>,
    /// Joint on the first of the layers, and how much it grows with the layer.
    joint: usize,
    step: usize,
    pad: bool,
}

/// Steps in which tracks are followed through pads and vias.
const STEP_MM: f64 = 0.05;
/// `KiCad` counts copper as connected that is this close.
const TOUCH_MM: f64 = 0.001;

impl Graph {
    /// With `meshed` the filled areas are left to a mesh: the graph then has only what lies outside of them, and says which
    /// joints touch which area. Without it an area is one joint, which is right for signals.
    pub fn new(copper: &Copper, net: NetId, meshed: bool) -> Self {
        Builder::new(copper, net, meshed).build()
    }

    /// Joint of a pad.
    pub fn joint_of(&self, pad: usize) -> Option<usize> {
        self.pads.iter().find(|(known, _)| *known == pad).map(|(_, joint)| *joint)
    }
}

struct Builder<'a> {
    copper: &'a Copper<'a>,
    net: NetId,
    meshed: bool,
    joints: Vec<Joint>,
    /// Joints that are the same point.
    same: Vec<usize>,
    vias: Vec<Shape>,
    touching: Vec<Touch>,
}

/// Where a track passes a joint.
#[derive(Debug, Clone, Copy)]
struct Pass {
    from: f64,
    to: f64,
    /// Joints at both ends of the passage; they differ only in a meshed area.
    joints: (usize, usize),
}

impl<'a> Builder<'a> {
    fn new(copper: &'a Copper, net: NetId, meshed: bool) -> Self {
        let vias = copper.nets[net].vias.iter().map(|via| copper.layout.vias[*via].shape()).collect();
        Self { copper, net, meshed, joints: Vec::new(), same: Vec::new(), vias, touching: Vec::new() }
    }

    fn joint(&mut self, at: Point, layer: usize, pad: Option<usize>) -> usize {
        self.joints.push(Joint { at, layer, pad });
        self.same.push(self.same.len());
        self.same.len() - 1
    }

    fn root(&self, mut joint: usize) -> usize {
        while self.same[joint] != joint {
            joint = self.same[joint];
        }
        joint
    }

    fn unite(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        // pads come first and stay
        self.same[a.max(b)] = a.min(b);
    }

    fn build(mut self) -> Graph {
        let copper = self.copper;
        let (net, layout) = (&copper.nets[self.net], copper.layout);
        let layers = layout.layers.len();
        let vias = std::mem::take(&mut self.vias);
        let mut anchors: Vec<Anchor> = Vec::new();
        for pad in &net.pads {
            let shape = &layout.pads[*pad];
            let on = |layer: &usize| shape.is_on(*layer);
            let (Some(first), Some(last)) = ((0..layers).find(on), (0..layers).rev().find(on)) else { continue };
            let joint = self.joint(shape.at, first, Some(*pad));
            anchors.push(Anchor { shapes: shape.shapes.iter().collect(), layers: first..=last, joint, step: 0, pad: true });
        }
        let mut pieces = Vec::new();
        for (index, via) in net.vias.iter().enumerate() {
            let at = layout.vias[*via].at;
            let (from, to) = (layout.vias[*via].from, layout.vias[*via].to.min(layers - 1));
            let first = self.joints.len();
            (from..=to).for_each(|layer| _ = self.joint(at, layer, None));
            for layer in from..to {
                let (a, b) = (first + layer - from, first + layer - from + 1);
                pieces.push(Piece { a, b, kind: Kind::Via(*via), from_mm: 0.0, to_mm: copper.barrel_mm(layer, layer + 1) });
            }
            anchors.push(Anchor { shapes: vec![&vias[index]], layers: from..=to, joint: first, step: 1, pad: false });
        }
        if !self.meshed {
            for area in &net.areas {
                let area = &copper.areas[*area];
                let joint = self.joint(area.shape.points()[0], area.layer, None);
                anchors.push(Anchor { shapes: vec![&area.shape], layers: area.layer..=area.layer, joint, step: 0, pad: false });
            }
        }
        self.join_anchors(&anchors);
        let mut passes: Vec<Vec<Pass>> = net.tracks.iter().map(|track| self.passes(*track, &anchors)).collect();
        self.join_tracks(&net.tracks, &mut passes);
        for (track, mut passes) in net.tracks.iter().zip(passes) {
            passes.sort_by(|a, b| a.from.total_cmp(&b.from).then(a.to.total_cmp(&b.to)));
            let mut at: Option<Pass> = None;
            for pass in passes {
                if let Some(before) = at {
                    if pass.from > before.to + 1e-9 {
                        let (a, b) = (before.joints.1, pass.joints.0);
                        pieces.push(Piece { a, b, kind: Kind::Track(*track), from_mm: before.to, to_mm: pass.from });
                    } else {
                        // both take in the same bit of the track
                        self.unite(before.joints.1, pass.joints.0);
                    }
                    if pass.to < before.to {
                        continue;
                    }
                }
                at = Some(pass);
            }
        }
        self.finish(pieces)
    }

    /// Pads, vias and areas that lie on each other.
    fn join_anchors(&mut self, anchors: &[Anchor]) {
        for (index, a) in anchors.iter().enumerate() {
            for b in &anchors[index + 1..] {
                let (first, last) = (*a.layers.start().max(b.layers.start()), *a.layers.end().min(b.layers.end()));
                if first > last {
                    continue;
                }
                let touch = a.shapes.iter().any(|one| b.shapes.iter().any(|other| one.touches(other, TOUCH_MM)));
                if touch {
                    for layer in first..=last {
                        self.unite(a.joint + a.step * (layer - a.layers.start()), b.joint + b.step * (layer - b.layers.start()));
                    }
                }
            }
        }
        if self.meshed {
            let copper = self.copper;
            for area in &copper.nets[self.net].areas {
                let shape = &copper.areas[*area];
                for anchor in anchors.iter().filter(|anchor| anchor.layers.contains(&shape.layer)) {
                    let joint = anchor.joint + anchor.step * (shape.layer - anchor.layers.start());
                    let touching = anchor.shapes.iter().filter(|one| one.touches(&shape.shape, TOUCH_MM));
                    self.touching.extend(touching.map(|one| Touch { joint, area: *area, shape: (*one).clone() }));
                }
            }
        }
    }

    /// Where a track runs over pads, vias and areas, with a joint for each of its free ends.
    fn passes(&mut self, track: usize, anchors: &[Anchor]) -> Vec<Pass> {
        let copper = self.copper;
        let track = &copper.layout.tracks[track];
        let (shape, points, length) = (track.shape(), track.points(), track.length());
        let mut passes = Vec::new();
        for anchor in anchors.iter().filter(|anchor| anchor.layers.contains(&track.layer)) {
            let joint = anchor.joint + anchor.step * (track.layer - anchor.layers.start());
            let mut found = false;
            for other in &anchor.shapes {
                for (from, to) in inside(&points, other) {
                    found = true;
                    passes.push(Pass { from, to, joints: (joint, joint) });
                }
            }
            // the edge of the track touches, its middle does not
            if !found && let Some(near) = anchor.shapes.iter().find(|other| other.touches(&shape, TOUCH_MM)) {
                let middle = if anchor.pad || near.points().len() == 1 { self.joints[anchor.joint].at } else { near.points()[0] };
                let at = project(&points, middle).0;
                passes.push(Pass { from: at, to: at, joints: (joint, joint) });
            }
        }
        if self.meshed {
            for area in &copper.nets[self.net].areas {
                let shape = &copper.areas[*area];
                if shape.layer != track.layer || !shape.shape.bounds.overlaps(&track.shape().bounds, 0.0) {
                    continue;
                }
                for (from, to) in inside(&points, &shape.shape) {
                    let ends = [from, to].map(|mm| self.joint(along(&points, mm), track.layer, None));
                    self.touching.extend(ends.map(|joint| {
                        let shape = Shape::stroke(vec![self.joints[joint].at], track.width / 2.0);
                        Touch { joint, area: *area, shape }
                    }));
                    passes.push(Pass { from, to, joints: (ends[0], ends[1]) });
                }
            }
        }
        for end in [0.0, length] {
            if !passes.iter().any(|pass| pass.from <= end + 1e-6 && pass.to >= end - 1e-6) {
                let joint = self.joint(along(&points, end), track.layer, None);
                passes.push(Pass { from: end, to: end, joints: (joint, joint) });
            }
        }
        passes
    }

    /// Tracks that end on another track, or cross it.
    fn join_tracks(&mut self, tracks: &[usize], passes: &mut [Vec<Pass>]) {
        let layout = self.copper.layout;
        let shapes: Vec<Shape> = tracks.iter().map(|track| layout.tracks[*track].shape()).collect();
        for one in 0..tracks.len() {
            for other in one + 1..tracks.len() {
                let (a, b) = (&layout.tracks[tracks[one]], &layout.tracks[tracks[other]]);
                if a.layer != b.layer || !shapes[one].touches(&shapes[other], TOUCH_MM) {
                    continue;
                }
                let (first, second) = (a.points(), b.points());
                let mut candidates = Vec::new();
                for (at, end) in [(0.0, a.start), (a.length(), a.end)] {
                    let (along, distance) = project(&second, end);
                    candidates.push((distance, at, along));
                }
                for (at, end) in [(0.0, b.start), (b.length(), b.end)] {
                    let (along, distance) = project(&first, end);
                    candidates.push((distance, along, at));
                }
                candidates.sort_by(|x, y| x.0.total_cmp(&y.0));
                let reach = f64::midpoint(a.width, b.width) + TOUCH_MM;
                let place = match candidates[0] {
                    (distance, at, along) if distance <= reach => (at, along),
                    // crossing in the middle of both
                    _ => match crossing(&first, &second) {
                        Some(place) => place,
                        None => continue,
                    },
                };
                self.meet(passes, (one, place.0), (other, place.1), a.layer, along(&first, place.0));
            }
        }
    }

    fn meet(&mut self, passes: &mut [Vec<Pass>], one: (usize, f64), other: (usize, f64), layer: usize, at: Point) {
        let find = |passes: &[Pass], mm: f64| passes.iter().find(|pass| pass.from <= mm + 1e-6 && pass.to >= mm - 1e-6).copied();
        let joint =
            |pass: Pass, mm: f64| if (mm - pass.from).abs() < (mm - pass.to).abs() { pass.joints.0 } else { pass.joints.1 };
        let found = [(one, find(&passes[one.0], one.1)), (other, find(&passes[other.0], other.1))];
        let known = found.iter().find_map(|((_, mm), pass)| pass.map(|pass| joint(pass, *mm)));
        let shared = known.unwrap_or_else(|| self.joint(at, layer, None));
        for ((track, mm), pass) in found {
            match pass {
                // inside a meshed area the mesh joins them
                Some(pass) if pass.joints.0 != pass.joints.1 => {}
                Some(pass) => self.unite(pass.joints.0, shared),
                None => passes[track].push(Pass { from: mm, to: mm, joints: (shared, shared) }),
            }
        }
    }

    /// Leaves one joint of each group and drops pieces that go nowhere.
    fn finish(self, pieces: Vec<Piece>) -> Graph {
        let mut numbers = vec![usize::MAX; self.joints.len()];
        let mut joints = Vec::new();
        for joint in 0..self.joints.len() {
            if self.root(joint) == joint {
                numbers[joint] = joints.len();
                joints.push(self.joints[joint]);
            }
        }
        let number = |joint: usize| numbers[self.root(joint)];
        let pieces = pieces.into_iter().map(|piece| Piece { a: number(piece.a), b: number(piece.b), ..piece });
        let pieces = pieces.filter(|piece| piece.a != piece.b).collect();
        let touching = self.touching.iter().map(|touch| Touch { joint: number(touch.joint), ..touch.clone() }).collect();
        let pads = self.joints.iter().enumerate().filter_map(|(at, joint)| Some((joint.pad?, number(at)))).collect();
        Graph { joints, pieces, touching, pads }
    }
}

/// The point this far along a line.
fn along(points: &[Point], mm: f64) -> Point {
    let mut left = mm;
    for pair in points.windows(2) {
        let length = pair[0].distance(pair[1]);
        if left <= length && length > 0.0 {
            let part = left / length;
            return Point::new(pair[0].x + (pair[1].x - pair[0].x) * part, pair[0].y + (pair[1].y - pair[0].y) * part);
        }
        left -= length;
    }
    points[points.len() - 1]
}

/// The nearest place on a line: how far along it, and the distance.
fn project(points: &[Point], p: Point) -> (f64, f64) {
    let (mut best, mut walked) = ((0.0, f64::INFINITY), 0.0);
    for pair in points.windows(2) {
        let (dx, dy) = (pair[1].x - pair[0].x, pair[1].y - pair[0].y);
        let square = dx * dx + dy * dy;
        let part = if square > 0.0 { (((p.x - pair[0].x) * dx + (p.y - pair[0].y) * dy) / square).clamp(0.0, 1.0) } else { 0.0 };
        let distance = p.distance(Point::new(pair[0].x + dx * part, pair[0].y + dy * part));
        if distance < best.1 {
            best = (walked + part * square.sqrt(), distance);
        }
        walked += square.sqrt();
    }
    best
}

fn crossing(one: &[Point], other: &[Point]) -> Option<(f64, f64)> {
    let mut walked = 0.0;
    for a in one.windows(2) {
        let mut beside = 0.0;
        for b in other.windows(2) {
            let (rx, ry, sx, sy) = (a[1].x - a[0].x, a[1].y - a[0].y, b[1].x - b[0].x, b[1].y - b[0].y);
            let turn = rx * sy - ry * sx;
            if turn.abs() > 1e-12 {
                let (qx, qy) = (b[0].x - a[0].x, b[0].y - a[0].y);
                let (t, u) = ((qx * sy - qy * sx) / turn, (qx * ry - qy * rx) / turn);
                if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
                    return Some((walked + t * rx.hypot(ry), beside + u * sx.hypot(sy)));
                }
            }
            beside += b[0].distance(b[1]);
        }
        walked += a[0].distance(a[1]);
    }
    None
}

/// Parts of a line that lie on a shape.
fn inside(points: &[Point], shape: &Shape) -> Vec<(f64, f64)> {
    let mut found: Vec<(f64, f64)> = Vec::new();
    let mut walked = 0.0;
    for pair in points.windows(2) {
        let length = pair[0].distance(pair[1]);
        let (min, max) = (
            Point::new(pair[0].x.min(pair[1].x), pair[0].y.min(pair[1].y)),
            Point::new(pair[0].x.max(pair[1].x), pair[0].y.max(pair[1].y)),
        );
        if length <= 0.0 || !shape.bounds.overlaps(&kicad::layout::Bounds { min, max }, 0.0) {
            walked += length;
            continue;
        }
        let covers = |mm: f64| shape.covers(along(pair, mm.clamp(0.0, length)));
        let steps = (length / STEP_MM).ceil().max(1.0) as usize;
        // halving finds the border between a point inside and one outside
        let border = |mut within: f64, mut outside: f64| {
            for _ in 0..8 {
                let middle = f64::midpoint(within, outside);
                if covers(middle) { within = middle } else { outside = middle }
            }
            within
        };
        let mut start = covers(0.0).then_some(0.0);
        let mut before = 0.0;
        for step in 1..=steps {
            let mm = step as f64 / steps as f64 * length;
            match (start, covers(mm)) {
                (None, true) => start = Some(border(mm, before)),
                (Some(from), false) => {
                    found.push((walked + from, walked + border(before, mm)));
                    start = None;
                }
                _ => {}
            }
            before = mm;
        }
        if let Some(from) = start {
            found.push((walked + from, walked + length));
        }
        walked += length;
    }
    found.dedup_by(|next, last| {
        let joins = next.0 <= last.1 + 1e-6;
        if joins {
            last.1 = next.1;
        }
        joins
    });
    found
}
