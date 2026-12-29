//! The way of a signal from pad to pad: its pieces with impedance and delay, and the difference between the two ways of a pair.
use crate::copper::{Beside, Kind, Stretch};
use crate::line::Lines;
use crate::matter::MM;
use crate::method::Method;
use crate::value::{Unit, Value};
use crate::wiring::barrel;
use kicad::layout::{NetId, Point};
use serde::Serialize;

/// A stretch of a track with the same surroundings, or a barrel of a via.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Part {
    pub kind: Kind,
    /// Along the track, or along the barrel.
    pub from_mm: f64,
    pub to_mm: f64,
    pub z0: Value,
    /// Through this part.
    pub delay: Value,
    /// Surroundings; `None` for a via.
    pub around: Option<Stretch>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Way {
    pub net: NetId,
    /// From the first pad to the last one. Tracks may be passed against their direction.
    pub parts: Vec<Part>,
    pub length_mm: f64,
    pub vias: usize,
    pub delay: Value,
}

/// Two ways that belong together.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Skew {
    /// How much later the first one arrives; negative if it is earlier.
    pub delay: Value,
    pub length_mm: f64,
    /// Length on which the first one runs beside the other, and the gaps there.
    pub coupled_mm: f64,
    pub least_gap_mm: f64,
    pub most_gap_mm: f64,
}

impl Lines<'_> {
    /// The shortest way through the copper of a net. Areas count as one point.
    pub fn way(&self, net: NetId, from: usize, to: usize) -> Option<Way> {
        let graph = self.graph(net);
        let (start, goal) = (graph.joint_of(from)?, graph.joint_of(to)?);
        // Dijkstra on a few dozen joints
        let mut best: Vec<(f64, Option<usize>)> = vec![(f64::INFINITY, None); graph.joints.len()];
        let mut done = vec![false; graph.joints.len()];
        best[start].0 = 0.0;
        while let Some(at) =
            (0..best.len()).filter(|at| !done[*at] && best[*at].0.is_finite()).min_by(|a, b| best[*a].0.total_cmp(&best[*b].0))
        {
            done[at] = true;
            if at == goal {
                break;
            }
            for (index, piece) in graph.pieces.iter().enumerate().filter(|(_, piece)| piece.a == at || piece.b == at) {
                let other = if piece.a == at { piece.b } else { piece.a };
                let far = best[at].0 + piece.length_mm();
                if far < best[other].0 {
                    best[other] = (far, Some(index));
                }
            }
        }
        if !done[goal] {
            return None;
        }
        let (mut parts, mut at) = (Vec::new(), goal);
        // pads and vias are points of the graph, but the current crosses their copper
        let (mut crossed_mm, mut last) = (0.0, None::<Point>);
        while let Some(index) = best[at].1 {
            let piece = &graph.pieces[index];
            let [near, far] =
                self.ends(piece.kind, if piece.b == at { [piece.to_mm, piece.from_mm] } else { [piece.from_mm, piece.to_mm] });
            crossed_mm += last.map_or(0.0, |last| last.distance(near));
            last = Some(far);
            match piece.kind {
                Kind::Via(via) => {
                    let wire = barrel(self.copper, via, piece.length_mm(), 0, 1);
                    let value = |number: f64, unit: Unit| Value::new(number, unit, Method::ViaLine);
                    let (z0, delay) = (value(wire.z0, Unit::Ohm), value(wire.delay, Unit::Second));
                    parts.push(Part { kind: piece.kind, from_mm: 0.0, to_mm: piece.to_mm, z0, delay, around: None });
                }
                Kind::Track(track) => {
                    let mut found: Vec<Part> = Vec::new();
                    for stretch in self.around(track).iter().copied() {
                        let (from_mm, to_mm) = (stretch.from_mm.max(piece.from_mm), stretch.to_mm.min(piece.to_mm));
                        if to_mm <= from_mm {
                            continue;
                        }
                        if let Some(line) = self.of(track, &stretch) {
                            let delay = line.delay.times((to_mm - from_mm) * MM, Unit::Second);
                            found.push(Part { kind: piece.kind, from_mm, to_mm, z0: line.z0, delay, around: Some(stretch) });
                        }
                    }
                    // the way is followed from its end here
                    if piece.b == at {
                        found.reverse();
                    }
                    parts.extend(found);
                }
            }
            at = if piece.a == at { piece.b } else { piece.a };
        }
        parts.reverse();
        // the permittivity is the same unknown everywhere: these errors do not average out
        let sum = |pick: fn(&Value) -> f64| parts.iter().map(|part| pick(&part.delay)).sum::<f64>();
        let delay = Value::between(sum(|v| v.value), sum(|v| v.low), sum(|v| v.high), Unit::Second, Method::FieldSolver);
        let along_mm = best[goal].0;
        let delay = if along_mm > 0.0 { delay.times(1.0 + crossed_mm / along_mm, Unit::Second) } else { delay };
        let vias = parts.iter().filter(|part| matches!(part.kind, Kind::Via(_))).count();
        Some(Way { net, length_mm: along_mm + crossed_mm, vias, delay, parts })
    }

    /// Where a stretch of a track begins and ends on the board. A via is in one place.
    fn ends(&self, kind: Kind, along_mm: [f64; 2]) -> [Point; 2] {
        let layout = self.copper.layout;
        match kind {
            Kind::Via(via) => [layout.vias[via].at; 2],
            Kind::Track(track) => {
                let points = layout.tracks[track].points();
                along_mm.map(|mm| {
                    let mut left = mm;
                    for ends in points.windows(2) {
                        let length = ends[0].distance(ends[1]);
                        if left <= length && length > 0.0 {
                            let share = left / length;
                            return Point::new(
                                ends[0].x + (ends[1].x - ends[0].x) * share,
                                ends[0].y + (ends[1].y - ends[0].y) * share,
                            );
                        }
                        left -= length;
                    }
                    points.last().copied().unwrap_or_default()
                })
            }
        }
    }

    pub fn skew(&self, one: &Way, other: &Way) -> Skew {
        let (mut coupled_mm, mut least_gap_mm, mut most_gap_mm) = (0.0, f64::INFINITY, 0.0_f64);
        for part in &one.parts {
            let sides = part.around.iter().flat_map(|around| [around.left, around.right]).flatten();
            let near = sides.filter(|side| side.net == Some(other.net) && side.kind != Beside::Area).map(|side| side.gap_mm);
            if let Some(gap) = near.min_by(f64::total_cmp) {
                coupled_mm += part.to_mm - part.from_mm;
                least_gap_mm = least_gap_mm.min(gap);
                most_gap_mm = most_gap_mm.max(gap);
            }
        }
        // both lie in the same board: what is unknown of it hits both alike, so only the difference is uncertain
        let difference = one.delay.value - other.delay.value;
        let doubt = 0.1 * difference.abs() + 0.01 * one.delay.value.min(other.delay.value);
        let delay = Value::between(difference, difference - doubt, difference + doubt, Unit::Second, Method::FieldSolver);
        Skew { delay, length_mm: one.length_mm - other.length_mm, coupled_mm, least_gap_mm, most_gap_mm }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::copper::Copper;
    use kicad::layout::Layout;

    /// Through a pad between two tracks the current goes as far as the pad is long.
    #[test]
    fn a_pad_on_the_way_counts() {
        let pad = |name: &str, x: f64, wide: f64| {
            format!(
                r#"(footprint "P" (layer "F.Cu") (at {x} 0) (property "Reference" "{name}")
                    (pad "1" smd rect (at 0 0) (size {wide} 0.4) (layers "F.Cu") (net 1 "P")))"#
            )
        };
        let line = |a: f64, b: f64| format!(r#"(segment (start {a} 0) (end {b} 0) (width 0.2) (layer "F.Cu") (net 1))"#);
        let with = |between: &str| {
            let text = format!(
                r#"(kicad_pcb (version 20241229) (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") (net 1 "P")
                {}{}{}{}{between})"#,
                pad("A", 0.0, 0.2),
                pad("B", 20.0, 0.2),
                line(0.0, 10.0),
                line(10.0, 20.0)
            );
            let layout = Layout::parse(&text).unwrap();
            let copper = Copper::new(&layout);
            let way = Lines::new(&copper).way(0, 0, 1).or_else(|| Lines::new(&copper).way(1, 0, 1)).unwrap();
            (way.length_mm, way.delay.value)
        };
        let (bare, through) = (with(""), with(&pad("C", 10.0, 2.0)));
        assert!((bare.0 - 19.8).abs() < 0.11 && (through.0 - bare.0).abs() < 0.11, "{} and {} mm", bare.0, through.0);
        assert!((through.1 / bare.1 - 1.0).abs() < 0.03);
    }

    #[test]
    fn a_pair_with_a_detour() {
        let head = r#"(kicad_pcb (version 20241229) (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") (net 1 "P") (net 2 "N") (net 3 "G")"#;
        let pad = |name: &str, x: f64, y: f64, net: &str| {
            format!(
                r#"(footprint "P" (layer "F.Cu") (at {x} {y}) (property "Reference" "{name}")
                    (pad "1" smd circle (at 0 0) (size 0.2 0.2) (layers "F.Cu") (net {net})))"#
            )
        };
        let line = |a: (f64, f64), b: (f64, f64), net: u8| {
            format!(r#"(segment (start {} {}) (end {} {}) (width 0.2) (layer "F.Cu") (net {net}))"#, a.0, a.1, b.0, b.1)
        };
        let points = "(xy -5 -5) (xy 60 -5) (xy 60 10) (xy -5 10)";
        let zone = format!(
            r#"(zone (net 3) (net_name "G") (layer "B.Cu") (polygon (pts {points})) (filled_polygon (layer "B.Cu") (pts {points})))"#
        );
        let (p, n) = ("1 \"P\"", "2 \"N\"");
        let pads = [pad("P1", 0.0, 0.0, p), pad("P2", 50.0, 0.0, p), pad("N1", 0.0, 0.4, n), pad("N2", 50.0, 0.4, n)].concat();
        let straight = line((0.0, 0.0), (50.0, 0.0), 1);
        // 40 mm beside the other, then 3 mm aside, along, and back
        let corners = [(0.0, 0.4), (40.0, 0.4), (40.0, 3.4), (50.0, 3.4), (50.0, 0.4)];
        let bent: Vec<String> = corners.windows(2).map(|pair| line(pair[0], pair[1], 2)).collect();
        let layout = Layout::parse(&format!("{head}{zone}{pads}{straight}{})", bent.concat())).unwrap();
        let copper = Copper::new(&layout);
        let lines = Lines::new(&copper);
        let pad_of = |name: &str| copper.pad(name, "1").unwrap();
        let way = |net: &str, a: &str, b: &str| lines.way(copper.net(net).unwrap(), pad_of(a), pad_of(b)).unwrap();
        let (p, n) = (way("P", "P1", "P2"), way("N", "N1", "N2"));
        assert!((p.length_mm - 49.8).abs() < 0.02 && (n.length_mm - 55.8).abs() < 0.02, "{} {}", p.length_mm, n.length_mm);
        let skew = lines.skew(&n, &p);
        // 6 mm on the outside of FR-4 are about 33 ps
        assert!((skew.length_mm - 6.0).abs() < 0.02 && (skew.delay.value - 33e-12).abs() < 3e-12, "{skew:?}");
        assert!((skew.coupled_mm - 40.0).abs() < 0.6 && (skew.least_gap_mm - 0.2).abs() < 0.01, "{skew:?}");
    }
}
