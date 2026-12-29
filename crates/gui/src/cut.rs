//! Print ends where the board ends: what a footprint draws beyond the edge, like the outline of a socket that stands out, is not on a real board.
use crate::shape::{Loop, Point, around, doubled_area, is_inside};

pub struct Edge {
    /// Of the board and its cut-outs.
    loops: Vec<Loop>,
    /// Its sides, each with its left, top, right and bottom.
    sides: Vec<([f32; 4], (Point, Point))>,
    /// The same area without the cut-outs, in pieces without corners that go inwards.
    pieces: Vec<Loop>,
}

fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}
fn side(a: Point, b: Point, p: Point) -> f32 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}
fn along(a: Point, b: Point, share: f32) -> Point {
    [a[0] + (b[0] - a[0]) * share, a[1] + (b[1] - a[1]) * share]
}
fn sides(area: &[Point]) -> impl Iterator<Item = (Point, Point)> {
    area.iter().zip(area.iter().cycle().skip(1)).map(|(a, b)| (*a, *b))
}

impl Edge {
    pub fn new(loops: Vec<Loop>) -> Self {
        let mut pieces = Vec::new();
        for (index, area) in loops.iter().enumerate().filter(|(_, area)| area.len() > 2) {
            let is_cut_out = loops.iter().enumerate().any(|(other, around)| other != index && is_inside(around, area[0]));
            if is_cut_out {
                continue;
            }
            // all turn the same way round
            let area: Loop = if doubled_area(area) < 0.0 { area.iter().rev().copied().collect() } else { area.clone() };
            let next = |at: usize| area[at % area.len()];
            if (0..area.len()).all(|at| side(next(at), next(at + 1), next(at + 2)) >= 0.0) {
                pieces.push(area);
                continue;
            }
            let mut found: Vec<usize> = Vec::new();
            earcut::Earcut::new().earcut(area.iter().copied(), &[], &mut found);
            for [a, b, c] in found.as_chunks::<3>().0 {
                let mut piece = vec![area[*a], area[*b], area[*c]];
                if doubled_area(&piece) < 0.0 {
                    piece.reverse();
                }
                pieces.push(piece);
            }
        }
        let sides = loops.iter().flat_map(|area| sides(area)).map(|(a, b)| (around([a, b]), (a, b))).collect();
        Self { loops, sides, pieces }
    }
    fn has(&self, point: Point) -> bool {
        self.loops.iter().filter(|area| is_inside(area, point)).count() % 2 == 1
    }
    /// The sides of the edge near something.
    fn near(&self, bounds: [f32; 4]) -> Vec<(Point, Point)> {
        self.sides.iter().filter(|(own, _)| overlaps(*own, bounds)).map(|(_, side)| *side).collect()
    }

    pub fn lines(&self, lines: Vec<Loop>) -> Vec<Loop> {
        if self.pieces.is_empty() {
            return lines;
        }
        lines.into_iter().flat_map(|line| self.line(line)).collect()
    }
    fn line(&self, line: Loop) -> Vec<Loop> {
        let near = self.near(around(line.iter().copied()));
        if near.is_empty() || line.len() < 2 {
            return if line.first().is_some_and(|start| self.has(*start)) { vec![line] } else { Vec::new() };
        }
        let mut kept: Vec<Loop> = Vec::new();
        let mut goes_on = false;
        for (from, to) in line.iter().zip(&line[1..]).map(|(a, b)| (*a, *b)) {
            let crosses = |&(a, b): &(Point, Point)| {
                let (first, last) = (side(a, b, from), side(a, b, to));
                let (start, end) = (side(from, to, a), side(from, to, b));
                ((first < 0.0) != (last < 0.0) && (start < 0.0) != (end < 0.0)).then_some(first / (first - last))
            };
            let mut shares: Vec<f32> = near.iter().filter_map(crosses).chain([0.0, 1.0]).collect();
            shares.sort_by(f32::total_cmp);
            for part in shares.windows(2).filter(|part| part[1] > part[0]) {
                if !self.has(along(from, to, f32::midpoint(part[0], part[1]))) {
                    goes_on = false;
                    continue;
                }
                match kept.last_mut().filter(|_| goes_on) {
                    Some(last) => last.push(along(from, to, part[1])),
                    None => kept.push(vec![along(from, to, part[0]), along(from, to, part[1])]),
                }
                goes_on = true;
            }
        }
        kept
    }

    pub fn areas(&self, areas: Vec<Loop>) -> Vec<Loop> {
        if self.pieces.is_empty() {
            return areas;
        }
        areas.into_iter().flat_map(|area| self.area(area)).collect()
    }
    fn area(&self, area: Loop) -> Vec<Loop> {
        let bounds = around(area.iter().copied());
        if self.near(bounds).is_empty() {
            return if area.first().is_some_and(|first| self.has(*first)) { vec![area] } else { Vec::new() };
        }
        // Sutherland and Hodgman: off comes what lies beyond one side after the other
        let within = |piece: &Loop| {
            sides(piece).fold(area.clone(), |left, (a, b)| {
                let mut rest = Loop::new();
                for (from, to) in sides(&left) {
                    let (first, last) = (side(a, b, from), side(a, b, to));
                    if (first < 0.0) != (last < 0.0) {
                        rest.push(along(from, to, first / (first - last)));
                    }
                    if last >= 0.0 {
                        rest.push(to);
                    }
                }
                rest
            })
        };
        let there = self.pieces.iter().filter(|piece| overlaps(around(piece.iter().copied()), bounds));
        there.map(within).filter(|rest| rest.len() > 2 && doubled_area(rest).abs() > 1e-6).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board() -> Edge {
        // an L: 20 x 10 without its upper right quarter, and a hole of 2 x 2
        Edge::new(vec![
            vec![[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [20.0, 5.0], [20.0, 10.0], [0.0, 10.0]],
            vec![[2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [2.0, 4.0]],
        ])
    }
    fn size(areas: &[Loop]) -> f32 {
        areas.iter().map(|area| doubled_area(area).abs() / 2.0).sum()
    }
    fn square(x: f32, y: f32, size: f32) -> Loop {
        vec![[x, y], [x + size, y], [x + size, y + size], [x, y + size]]
    }

    #[test]
    fn lines_end_at_the_edge_and_go_on_behind_it() {
        let all = board();
        let one = |line: Loop| all.lines(vec![line]);
        assert_eq!(one(vec![[-5.0, 1.0], [25.0, 1.0]]), [[[0.0, 1.0], [10.0, 1.0]]]);
        assert_eq!(one(vec![[1.0, 3.0], [6.0, 3.0]]), [[[1.0, 3.0], [2.0, 3.0]], [[4.0, 3.0], [6.0, 3.0]]], "not over a cut-out");
        let bent = vec![[6.0, 1.0], [6.0, 6.0], [12.0, 6.0]];
        assert_eq!(one(bent.clone()), [bent], "nothing changes inside");
        assert_eq!(one(vec![[12.0, 1.0], [13.0, 2.0]]), [] as [Loop; 0]);
        let no_edge = Edge::new(Vec::new());
        assert_eq!(no_edge.lines(vec![vec![[9.0, 9.0], [99.0, 9.0]]]).len(), 1, "a board without an edge keeps everything");
    }

    #[test]
    fn areas_lose_what_lies_beyond_the_edge() {
        let all = board();
        for (area, left) in [
            (square(-2.0, -2.0, 4.0), 4.0),
            (square(5.0, 5.0, 2.0), 4.0),
            (square(12.0, 0.0, 3.0), 0.0),
            (square(8.0, 3.0, 4.0), 16.0 - 4.0),
            (square(-50.0, -50.0, 200.0), 150.0),
        ] {
            assert!(
                (size(&all.areas(vec![area.clone()])) - left).abs() < 1e-3,
                "{area:?}: {}",
                size(&all.areas(vec![area.clone()]))
            );
        }
    }
}
