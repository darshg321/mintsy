//! What lies beside and under a trace: where its current returns, and where that is interrupted.
use super::raster::Beside;
use super::{Copper, Graph, Kind};
use kicad::layout::NetId;
use kicad::layout::Point;
use serde::Serialize;

/// Copper areas above or below a trace that can carry its return current.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Plane {
    pub net: NetId,
    pub layer: usize,
    pub distance_mm: f64,
    /// Part of the return current that finds copper under the trace, 0 to 1, for the spread of the current over an endless
    /// plane: 1/(1 + (x/h)²) (Johnson and Graham, High-Speed Digital Design, eq. 5.1).
    pub cover: f64,
}

/// Copper of another net on the same layer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Neighbour {
    pub net: Option<NetId>,
    pub gap_mm: f64,
    pub kind: Beside,
    /// Index into the tracks, if it is one.
    pub track: Option<usize>,
}

/// A track on another layer that runs along with one.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Company {
    pub track: usize,
    /// Along the first one.
    pub from_mm: f64,
    pub to_mm: f64,
    /// From middle to middle, to the left of the first one.
    pub offset_mm: f64,
    /// They were drawn in opposite directions.
    pub turned: bool,
}

/// A part of a track with the same surroundings from end to end.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Stretch {
    /// Along the track, from its start.
    pub from_mm: f64,
    pub to_mm: f64,
    /// Towards the front.
    pub above: Option<Plane>,
    /// Towards the back.
    pub below: Option<Plane>,
    /// Seen from the start of the track.
    pub left: Option<Neighbour>,
    pub right: Option<Neighbour>,
}

impl Stretch {
    pub fn length_mm(&self) -> f64 {
        self.to_mm - self.from_mm
    }

    /// The nearer one of both planes.
    pub fn plane(&self) -> Option<Plane> {
        match (self.above, self.below) {
            (Some(above), Some(below)) => Some(if above.distance_mm < below.distance_mm { above } else { below }),
            (above, below) => above.or(below),
        }
    }
}

/// Steps along a track.
const STEP_MM: f64 = 0.25;
/// A plane that catches less of the return current than this is none.
const LEAST_COVER: f64 = 0.35;
/// How far to the sides copper is looked for: beyond that it hardly changes the line.
const REACH_MM: f64 = 2.0;

impl Copper<'_> {
    /// Division of a track by what surrounds it.
    pub fn around(&self, track: usize) -> Vec<Stretch> {
        let track = &self.layout.tracks[track];
        let points = track.points();
        let mut stretches: Vec<Stretch> = Vec::new();
        let mut walked = 0.0;
        for pair in points.windows(2) {
            let length = pair[0].distance(pair[1]);
            if length <= 0.0 {
                continue;
            }
            let along = Point::new((pair[1].x - pair[0].x) / length, (pair[1].y - pair[0].y) / length);
            let steps = (length / STEP_MM).ceil().max(1.0);
            for step in 0..steps as usize {
                let middle = (step as f64 + 0.5) / steps * length;
                let at = Point::new(pair[0].x + along.x * middle, pair[0].y + along.y * middle);
                let found = self.at(at, along, track.width, track.layer, track.net);
                let (from_mm, to_mm) = (walked + step as f64 / steps * length, walked + (step + 1) as f64 / steps * length);
                match stretches.last_mut() {
                    Some(last) if alike(last, &found) => last.to_mm = to_mm,
                    _ => stretches.push(Stretch { from_mm, to_mm, ..found }),
                }
            }
            walked += length;
        }
        stretches
    }

    /// Tracks of other nets on layers behind this one that run along with a track, where no area lies between them.
    pub fn along_with(&self, track: usize) -> Vec<Company> {
        const STEP: f64 = 0.5;
        /// Tracks that meet at more than about 20 degrees only cross.
        const PARALLEL: f64 = 0.94;
        let own = &self.layout.tracks[track];
        let length = own.length();
        let steps = (length / STEP).ceil().max(1.0) as usize;
        let layers = self.raster.layers.len();
        let mut found: Vec<Company> = Vec::new();
        for step in 0..steps {
            let (from_mm, to_mm) = (length * step as f64 / steps as f64, length * (step + 1) as f64 / steps as f64);
            let middle = f64::midpoint(from_mm, to_mm);
            let at = self.along(track, middle);
            let Some(aside) = self.across(track, middle, 1.0, true) else { continue };
            let left = Point::new(aside.x - at.x, aside.y - at.y);
            for layer in own.layer + 1..layers {
                let reach = 2.0 * self.stack.distance_mm(own.layer, layer) + own.width;
                for (other, foot, direction) in self.edges[layer].tracks_near(at, reach) {
                    // `left` turned by a quarter is the direction of this track
                    let ahead = direction.y * left.x - direction.x * left.y;
                    if self.layout.tracks[other].net == own.net || ahead.abs() < PARALLEL {
                        continue;
                    }
                    let offset_mm = (foot.x - at.x) * left.x + (foot.y - at.y) * left.y;
                    let is_same = |last: &&mut Company| {
                        last.track == other && (last.to_mm - from_mm).abs() < 1e-6 && (last.offset_mm - offset_mm).abs() < 0.1
                    };
                    match found.iter_mut().rev().find(is_same) {
                        Some(last) => last.to_mm = to_mm,
                        None => found.push(Company { track: other, from_mm, to_mm, offset_mm, turned: ahead < 0.0 }),
                    }
                }
                if self.raster.net(layer, at).is_some() {
                    break;
                }
            }
        }
        found
    }

    /// The copper beside a place on a track, to its left or right.
    pub fn beside(&self, track: usize, mm: f64, left: bool) -> Option<Neighbour> {
        let own = &self.layout.tracks[track];
        let (at, aside) = (self.along(track, mm), self.across(track, mm, 1.0, left)?);
        let direction = Point::new(aside.x - at.x, aside.y - at.y);
        let seen = self.edges[own.layer].look(at, direction, REACH_MM + own.width / 2.0, own.net)?;
        Some(Neighbour { net: seen.net, gap_mm: (seen.distance - own.width / 2.0).max(0.0), kind: seen.kind, track: seen.track })
    }

    /// Surroundings of a trace at a point where it runs in this direction.
    fn at(&self, at: Point, along: Point, width: f64, layer: usize, net: Option<NetId>) -> Stretch {
        // KiCad's y axis points down, so this is the left hand of somebody who walks along the track
        let left = Point::new(along.y, -along.x);
        let look = |side: Point| {
            let seen = self.edges[layer].look(at, side, REACH_MM + width / 2.0, net);
            seen.map(|seen| Neighbour {
                net: seen.net,
                gap_mm: (seen.distance - width / 2.0).max(0.0),
                kind: seen.kind,
                track: seen.track,
            })
        };
        let layers = self.raster.layers.len();
        let above = (0..layer).rev().find_map(|other| self.plane_at(at, left, width, layer, other));
        let below = (layer + 1..layers).find_map(|other| self.plane_at(at, left, width, layer, other));
        Stretch { from_mm: 0.0, to_mm: 0.0, above, below, left: look(left), right: look(Point::new(-left.x, -left.y)) }
    }

    fn plane_at(&self, at: Point, across: Point, width: f64, layer: usize, other: usize) -> Option<Plane> {
        const SIDE: i32 = 6;
        let distance_mm = self.stack.distance_mm(layer, other);
        // under the trace evenly, beside it falling off with the height; beyond 3 h only a fifth of the current flows
        let reach = width / 2.0 + 3.0 * distance_mm;
        let (mut total, mut nets) = (0.0, [(0_usize, 0.0_f64); 4]);
        for step in -SIDE..=SIDE {
            let aside = f64::from(step) / f64::from(SIDE) * reach;
            let beyond = (aside.abs() - width / 2.0).max(0.0) / distance_mm;
            let weight = 1.0 / (1.0 + beyond * beyond);
            total += weight;
            let point = Point::new(at.x + across.x * aside, at.y + across.y * aside);
            if let Some(net) = self.raster.net(other, point)
                && let Some(slot) = nets.iter_mut().find(|(slot, sum)| *slot == net || *sum == 0.0)
            {
                *slot = (net, slot.1 + weight);
            }
        }
        let (net, sum) = nets.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
        (sum >= LEAST_COVER * total).then_some(Plane { net, layer: other, distance_mm, cover: sum / total })
    }
}

/// Equal enough to be one stretch.
fn alike(one: &Stretch, other: &Stretch) -> bool {
    let plane = |a: Option<Plane>, b: Option<Plane>| match (a, b) {
        (Some(a), Some(b)) => a.net == b.net && a.layer == b.layer && (a.cover - b.cover).abs() < 0.2,
        (None, None) => true,
        _ => false,
    };
    let side = |a: Option<Neighbour>, b: Option<Neighbour>| match (a, b) {
        (Some(a), Some(b)) => a.net == b.net && a.kind == b.kind && (a.gap_mm - b.gap_mm).abs() < 0.02 + 0.1 * a.gap_mm,
        (None, None) => true,
        _ => false,
    };
    plane(one.above, other.above) && plane(one.below, other.below) && side(one.left, other.left) && side(one.right, other.right)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Broken {
    /// The plane has no copper under the trace for this length, and goes on behind it.
    Gap { length_mm: f64, plane: NetId, layer: usize },
    /// From one net to another on its way: the return current needs a way between both.
    OtherNet { from: NetId, to: NetId },
    /// Through a via to a layer with another plane beside it, and how far away the two planes are joined by a via. `None`
    /// if they are not, or are different nets.
    LayerChange { via: usize, from: Plane, to: Plane, joined_mm: Option<f64> },
    /// No plane at all.
    None { length_mm: f64 },
}

/// A place where the current of a trace cannot return beside it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Break {
    #[serde(serialize_with = "point")]
    pub at: Point,
    pub layer: usize,
    /// Index into the tracks, if it is on one.
    pub track: Option<usize>,
    pub what: Broken,
}

fn point<S: serde::Serializer>(at: &Point, out: S) -> Result<S::Ok, S::Error> {
    [at.x, at.y].serialize(out)
}

impl Copper<'_> {
    /// Where the return path of a net is interrupted. Planes on both sides count as one when either goes on.
    pub fn breaks(&self, net: NetId) -> Vec<Break> {
        let mut breaks = Vec::new();
        for track in &self.nets[net].tracks {
            self.breaks_on(*track, &mut breaks);
        }
        let graph = Graph::new(self, net, false);
        for piece in graph.pieces.iter().filter(|piece| matches!(piece.kind, Kind::Via(_))) {
            let Kind::Via(via) = piece.kind else { continue };
            let plane = |joint: usize, layer: usize| {
                let track = graph.pieces.iter().find_map(|other| match other.kind {
                    Kind::Track(track) if (other.a == joint || other.b == joint) && self.layout.tracks[track].layer == layer => {
                        Some((track, other))
                    }
                    _ => None,
                });
                let (track, other) = track?;
                let stretches = self.around(track);
                let end = if other.a == joint { other.from_mm } else { other.to_mm };
                let near = stretches.iter().min_by(|a, b| off(a, end).total_cmp(&off(b, end)))?;
                near.plane()
            };
            let (from, to) = (plane(piece.a, graph.joints[piece.a].layer), plane(piece.b, graph.joints[piece.b].layer));
            if let (Some(from), Some(to)) = (from, to)
                && (from.net, from.layer) != (to.net, to.layer)
            {
                let at = self.layout.vias[via].at;
                let joined_mm = if from.net == to.net { self.joined(from, to, at) } else { None };
                breaks.push(Break {
                    at,
                    layer: graph.joints[piece.a].layer,
                    track: None,
                    what: Broken::LayerChange { via, from, to, joined_mm },
                });
            }
        }
        breaks
    }

    /// Distance to the nearest via or plated hole that joins two planes of a net.
    fn joined(&self, from: Plane, to: Plane, at: Point) -> Option<f64> {
        let vias = self.nets[from.net].vias.iter().map(|via| &self.layout.vias[*via]);
        let vias =
            vias.filter(|via| via.from <= from.layer.min(to.layer) && via.to >= from.layer.max(to.layer)).map(|via| via.at);
        let pads = self.nets[from.net].pads.iter().map(|pad| &self.layout.pads[*pad]);
        let pads = pads.filter(|pad| pad.hole.as_ref().is_some_and(|hole| hole.plated)).map(|pad| pad.at);
        vias.chain(pads).map(|p| p.distance(at)).min_by(f64::total_cmp)
    }

    fn breaks_on(&self, track: usize, breaks: &mut Vec<Break>) {
        let stretches = self.around(track);
        let layer = self.layout.tracks[track].layer;
        let mut push = |mm: f64, what: Broken| breaks.push(Break { at: self.along(track, mm), layer, track: Some(track), what });
        let mut before: Option<Plane> = None;
        let mut at = 0;
        while at < stretches.len() {
            let stretch = &stretches[at];
            if let Some(plane) = stretch.plane() {
                if let Some(before) = before.filter(|before| before.net != plane.net) {
                    push(stretch.from_mm, Broken::OtherNet { from: before.net, to: plane.net });
                }
                before = Some(plane);
                at += 1;
                continue;
            }
            let last = (at..stretches.len()).take_while(|next| stretches[*next].plane().is_none()).last().unwrap_or(at);
            let (from, to) = (stretch.from_mm, stretches[last].to_mm);
            let middle = f64::midpoint(from, to);
            match before {
                Some(plane) if last + 1 < stretches.len() => {
                    push(middle, Broken::Gap { length_mm: to - from, plane: plane.net, layer: plane.layer });
                }
                _ => push(middle, Broken::None { length_mm: to - from }),
            }
            at = last + 1;
        }
    }

    /// The point this far along a track.
    pub fn along(&self, track: usize, mm: f64) -> Point {
        let points = self.layout.tracks[track].points();
        let mut left = mm;
        for pair in points.windows(2) {
            let length = pair[0].distance(pair[1]);
            if left <= length && length > 0.0 {
                let part = left / length;
                return Point::new(pair[0].x + (pair[1].x - pair[0].x) * part, pair[0].y + (pair[1].y - pair[0].y) * part);
            }
            left -= length;
        }
        self.layout.tracks[track].end
    }
}

impl Copper<'_> {
    /// The point beside a track, this far from its middle line, on its left or right hand.
    pub fn across(&self, track: usize, mm: f64, aside_mm: f64, left: bool) -> Option<Point> {
        let (before, after) = (self.along(track, (mm - 0.05).max(0.0)), self.along(track, mm + 0.05));
        let length = before.distance(after);
        if length <= 0.0 {
            return None;
        }
        let side = if left { aside_mm } else { -aside_mm } / length;
        let at = self.along(track, mm);
        Some(Point::new(at.x + (after.y - before.y) * side, at.y - (after.x - before.x) * side))
    }
}

/// How far a position is outside a stretch.
fn off(stretch: &Stretch, mm: f64) -> f64 {
    (stretch.from_mm - mm).max(mm - stretch.to_mm).max(0.0)
}
