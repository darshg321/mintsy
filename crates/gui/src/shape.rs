//! Outlines and lines of the drawing as triangles that only have to be moved and scaled for every picture.
//!
//! Edges are smooth without any help from the graphics card: along every edge there is a strip, one pixel wide at any scale,
//! in which the colour fades. So every corner is there twice, and each knows the way out of its shape.
use std::collections::HashSet;

pub type Point = [f32; 2];

/// How far a circle made of straight pieces may be from a true one, in millimetres.
const ROUND: f32 = 0.004;
/// Corners sharper than this are cut off instead of getting a long tip.
const LONGEST_TIP: f32 = 2.0;

/// Corners of an area, one after the other. The last is joined to the first.
pub type Loop = Vec<Point>;

// ---- reading ----------------------------------------------------------------------------------------------------------
/// Reads a path as `kicad::draw` writes them: in the language of SVG, with straight lines and round arcs. Every piece is a list
/// of points; whether it is an area or a line depends on what it is used for. What cannot be read ends the path there.
pub fn pieces(path: &str) -> Vec<Loop> {
    let mut words = Words { text: path.as_bytes(), at: 0 };
    let mut found: Vec<Loop> = Vec::new();
    let mut open: Loop = Vec::new();
    let mut at = [0.0, 0.0];
    let mut command = b' ';
    while let Some(next) = words.next_command(command) {
        command = next;
        let mut take = || words.number();
        let to = match command {
            b'M' | b'm' => {
                let (Some(x), Some(y)) = (take(), take()) else { break };
                if !open.is_empty() {
                    found.push(std::mem::take(&mut open));
                }
                at = if command == b'M' { [x, y] } else { [at[0] + x, at[1] + y] };
                open.push(at);
                continue;
            }
            b'z' | b'Z' => {
                at = open.first().copied().unwrap_or(at);
                // an arc may have led back to the start: a corner that is there twice has no way out
                while open.len() > 1 && open.last().is_some_and(|last| length(last[0] - at[0], last[1] - at[1]) < 1e-4) {
                    open.pop();
                }
                if !open.is_empty() {
                    found.push(std::mem::take(&mut open));
                }
                continue;
            }
            b'h' => take().map(|x| [at[0] + x, at[1]]),
            b'v' => take().map(|y| [at[0], at[1] + y]),
            b'H' => take().map(|x| [x, at[1]]),
            b'V' => take().map(|y| [at[0], y]),
            b'l' => take().zip(take()).map(|(x, y)| [at[0] + x, at[1] + y]),
            b'L' => take().zip(take()).map(|(x, y)| [x, y]),
            b'a' => {
                let given: Vec<f32> = std::iter::from_fn(&mut take).take(7).collect();
                let [radius, _, _, _, _, x, y] = given[..] else { break };
                let to = [at[0] + x, at[1] + y];
                bend(&mut open, at, to, radius);
                Some(to)
            }
            _ => None,
        };
        let Some(to) = to else { break };
        if open.is_empty() {
            open.push(at);
        }
        open.push(to);
        at = to;
    }
    if !open.is_empty() {
        found.push(open);
    }
    found
}

struct Words<'a> {
    text: &'a [u8],
    at: usize,
}
impl Words<'_> {
    /// The next letter, or `before` again when more numbers follow. Several points after an M are lines.
    fn next_command(&mut self, before: u8) -> Option<u8> {
        self.skip();
        let next = *self.text.get(self.at)?;
        if next.is_ascii_alphabetic() {
            self.at += 1;
            return Some(next);
        }
        match before {
            b'M' => Some(b'L'),
            b'm' => Some(b'l'),
            b' ' | b'z' | b'Z' => None,
            _ => Some(before),
        }
    }
    fn skip(&mut self) {
        while self.text.get(self.at).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
            self.at += 1;
        }
    }
    /// ".5-1.25" are two numbers.
    fn number(&mut self) -> Option<f32> {
        self.skip();
        let start = self.at;
        let mut dots = 0;
        while let Some(c) = self.text.get(self.at) {
            dots += usize::from(*c == b'.');
            let goes_on = c.is_ascii_digit() || (*c == b'.' && dots < 2) || (*c == b'-' && self.at == start);
            if !goes_on {
                break;
            }
            self.at += 1;
        }
        std::str::from_utf8(&self.text[start..self.at]).ok()?.parse().ok()
    }
}

/// Points on an arc of at most half a turn, clockwise as seen on the screen, without its ends.
fn bend(out: &mut Loop, from: Point, to: Point, radius: f32) {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let half = length(dx, dy) / 2.0;
    if half < 1e-6 {
        return;
    }
    let radius = radius.max(half);
    let up = (radius * radius - half * half).max(0.0).sqrt();
    let centre = [from[0] + dx / 2.0 - dy / (2.0 * half) * up, from[1] + dy / 2.0 + dx / (2.0 * half) * up];
    let start = (from[1] - centre[1]).atan2(from[0] - centre[0]);
    let mut turn = (to[1] - centre[1]).atan2(to[0] - centre[0]) - start;
    if turn < 0.0 {
        turn += std::f32::consts::TAU;
    }
    let count = steps(radius, turn);
    out.extend((1..count).map(|i| {
        let angle = start + turn * i as f32 / count as f32;
        [centre[0] + radius * angle.cos(), centre[1] + radius * angle.sin()]
    }));
}
/// Straight pieces for a part of a circle.
fn steps(radius: f32, turn: f32) -> usize {
    let each = 2.0 * (1.0 - (ROUND / radius.max(ROUND)).min(0.5)).acos();
    ((turn / each).ceil() as usize).clamp(2, 64)
}

// ---- triangles --------------------------------------------------------------------------------------------------------
/// A corner of a shape. Even ones are on the inside of the edge, odd ones on the outside.
#[derive(Debug, Clone, Copy)]
pub struct Corner {
    pub at: Point,
    /// Out of the shape; for lines from their middle outwards. Longer than 1 at corners.
    pub out: Point,
}

/// Triangles of one colour. The numbers in `triangles` count from the first of `corners`.
#[derive(Debug, Clone, Default)]
pub struct Patch {
    pub corners: Vec<Corner>,
    pub triangles: Vec<u32>,
    /// Half the width of a line; 0 for an area.
    pub half: f32,
    /// Lines thinner than a pixel: one corner for every point, in their middle, which is three on the screen.
    pub is_hair: bool,
    /// Left, top, right, bottom.
    pub bounds: [f32; 4],
    /// The same with fewer and fewer corners, each good for less than so many pixels per millimetre.
    far: Vec<(f32, Self)>,
}

/// Without the care of `hypot` for numbers that are larger than any board, which takes most of its time.
fn length(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}
pub const NOWHERE: [f32; 4] = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
pub fn around(points: impl IntoIterator<Item = Point>) -> [f32; 4] {
    points.into_iter().fold(NOWHERE, |b, [x, y]| [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)])
}
pub fn joined(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

impl Patch {
    /// Areas, each by itself.
    pub fn areas(loops: &[Loop]) -> Self {
        let make = |loops: &[Loop]| {
            let mut patch = Self { bounds: NOWHERE, ..Self::default() };
            for area in loops {
                patch.area(&[area]);
            }
            patch
        };
        let mut patch = make(loops);
        for nothing in COARSE {
            let seen = loops.iter().filter(|area| !is_smaller(area, nothing));
            let coarse: Vec<Loop> = seen.map(|area| without_small_corners(area, nothing, 5)).collect();
            patch.or_far(UNSEEN / nothing, make(&coarse));
        }
        patch
    }
    /// Another version for less than so many pixels per millimetre, if that saves something.
    fn or_far(&mut self, scale: f32, far: Self) {
        let last = self.far.last().map_or(self.weight(), |(_, last)| last.weight());
        if far.weight() * 4 < last * 3 {
            self.far.push((scale, far));
        }
    }
    /// Bytes on their way to the graphics card.
    fn weight(&self) -> usize {
        self.corners.len() * if self.is_hair { 60 } else { 20 } + self.triangles.len() * 4
    }
    /// The version to draw at so many pixels per millimetre.
    pub fn at(&self, scale: f32) -> &Self {
        self.far.iter().take_while(|(most, _)| scale < *most).last().map_or(self, |(_, far)| far)
    }
    /// One area with holes in it: the first loop is its edge.
    pub fn with_holes(loops: &[&Loop]) -> Self {
        let mut patch = Self { bounds: NOWHERE, ..Self::default() };
        patch.area(loops);
        patch
    }
    /// Lines with round ends and corners.
    pub fn lines(lines: &[Loop], width: f32) -> Self {
        let mut patch = Self { half: width / 2.0, bounds: NOWHERE, ..Self::default() };
        for line in lines {
            patch.line(line);
        }
        // square ends as soon as nobody sees round ones, then fewer corners, and at last no width of its own
        let (square, hair) = (BLUNT / patch.half, HAIR / patch.half);
        let coarse = |nothing: f32| -> Vec<Loop> {
            let coarse = |line: &Loop| {
                if is_smaller(line, nothing) { line[..1].to_vec() } else { without_small_corners(line, nothing, 3) }
            };
            lines.iter().map(coarse).collect()
        };
        let mut steps: Vec<(f32, f32)> = vec![(square, NOTHING), (hair, NOTHING)];
        steps.extend(COARSE.map(|nothing| (square.min(UNSEEN / nothing), nothing)));
        steps.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.total_cmp(&b.1)));
        for (index, (scale, own)) in steps.iter().enumerate() {
            if steps.get(index + 1).is_some_and(|next| next.0 == *scale) {
                continue; // the next one is good from there as well, and has fewer
            }
            // what was good enough from nearer is good enough here
            let nothing = steps[..=index].iter().map(|step| step.1).fold(*own, f32::max);
            patch.or_far(*scale, Self::strokes(&coarse(nothing), width, *scale <= hair));
        }
        patch
    }

    /// Thin lines with square ends and pointed corners: letters, wires. They take a third of the corners of round ones, and nobody
    /// sees the difference.
    pub fn thin_lines(lines: &[Loop], width: f32) -> Self {
        Self::strokes(lines, width, false)
    }
    fn strokes(lines: &[Loop], width: f32, is_hair: bool) -> Self {
        let mut patch = Self { half: width / 2.0, is_hair, bounds: NOWHERE, ..Self::default() };
        for line in lines {
            patch.strips(line);
        }
        patch
    }

    /// How much of the area its triangles cover, and how large it is: they are the same unless something is wrong.
    pub fn covered(loops: &[&Loop]) -> (f32, f32) {
        let patch = Self::with_holes(loops);
        let at = |i: u32| patch.corners[i as usize].at;
        let inner = patch.triangles.as_chunks::<3>().0.iter().filter(|t| t.iter().all(|i| i % 2 == 0));
        let covered = inner.map(|t| doubled_area(&[at(t[0]), at(t[1]), at(t[2])]).abs() / 2.0).sum();
        let size = loops.iter().enumerate().map(|(i, area)| doubled_area(area).abs() / 2.0 * if i == 0 { 1.0 } else { -1.0 });
        (covered, size.sum())
    }

    fn area(&mut self, loops: &[&Loop]) {
        let mut flat: Vec<Point> = Vec::new();
        let mut holes: Vec<u32> = Vec::new();
        let base = self.corners.len() as u32;
        for (index, corners) in loops.iter().enumerate() {
            let mut corners: Vec<Point> = (*corners).clone();
            corners.dedup();
            while corners.len() > 1 && corners.first() == corners.last() {
                corners.pop();
            }
            if corners.len() < 3 {
                continue;
            }
            corners = without_small_corners(&corners, NOTHING, 32);
            // the inside is to the left of every edge, so that the way out is the same for all
            if (doubled_area(&corners) < 0.0) == (index == 0) {
                corners.reverse();
            }
            if index > 0 {
                holes.push(flat.len() as u32);
            }
            self.edge(&corners);
            flat.extend(corners);
        }
        self.bounds = joined(self.bounds, around(flat.iter().copied()));
        let mut found: Vec<u32> = Vec::new();
        earcut::Earcut::new().earcut(flat.iter().copied(), &holes, &mut found);
        self.triangles.extend(found.iter().map(|corner| base + corner * 2));
    }

    /// The corners of a closed edge with the strip along it.
    fn edge(&mut self, corners: &[Point]) {
        let count = corners.len();
        let next = |i: usize| if i + 1 == count { 0 } else { i + 1 };
        // KiCad joins holes to the edge of an area by a cut of no width, there and back. Nothing may fade along it.
        let twice = repeated(corners);
        let ways = (0..count).filter(|_| !twice.is_empty()).map(|i| (key(corners[i]), key(corners[next(i)])));
        let ways: HashSet<(u64, u64)> = ways.collect();
        let is_cut = |i: usize| !ways.is_empty() && ways.contains(&(key(corners[next(i)]), key(corners[i])));
        let outward = |i: usize| {
            let (a, b) = (corners[i], corners[next(i)]);
            let length = length(b[0] - a[0], b[1] - a[1]).max(1e-9);
            [(b[1] - a[1]) / length, (a[0] - b[0]) / length]
        };
        let base = self.corners.len() as u32;
        let mut before = if is_cut(count - 1) { None } else { Some(outward(count - 1)) };
        for (i, at) in corners.iter().enumerate() {
            let after = if is_cut(i) { None } else { Some(outward(i)) };
            let out = match (before, after) {
                (Some(a), Some(b)) => between(a, b),
                (Some(one), None) | (None, Some(one)) => one,
                (None, None) => [0.0, 0.0],
            };
            self.corners.extend([Corner { at: *at, out }; 2]);
            if after.is_some() {
                let (a, b) = (base + 2 * i as u32, base + 2 * next(i) as u32);
                self.triangles.extend([a, a + 1, b, b, a + 1, b + 1]);
            }
            before = after;
        }
    }

    fn line(&mut self, points: &[Point]) {
        let Some(first) = points.first() else { return };
        let bounds = around(points.iter().copied());
        let half = self.half;
        self.bounds = joined(self.bounds, [bounds[0] - half, bounds[1] - half, bounds[2] + half, bounds[3] + half]);
        let is_dot = points.iter().all(|p| p == first);
        if is_dot {
            return self.capsule(*first, *first, true);
        }
        let mut is_first = true;
        for pair in points.windows(2).filter(|pair| pair[0] != pair[1]) {
            // the round end of the last piece fills the corner to this one
            self.capsule(pair[0], pair[1], is_first);
            is_first = false;
        }
    }
    fn strips(&mut self, points: &[Point]) {
        let mut line = points.to_vec();
        line.dedup();
        if let [only] = line[..] {
            return self.dot(only);
        }
        // where a line nearly turns back, as in an N, its edges cannot follow: there it is two lines
        let mut start = 0;
        for index in 1..line.len().saturating_sub(1) {
            let [a, b, c] = [line[index - 1], line[index], line[index + 1]];
            if (b[0] - a[0]) * (c[0] - b[0]) + (b[1] - a[1]) * (c[1] - b[1]) < -1e-6 {
                self.strip(&line[start..=index]);
                start = index;
            }
        }
        self.strip(&line[start..]);
    }
    /// Two edges along a line, joined over its ends.
    fn strip(&mut self, line: &[Point]) {
        if line.len() < 2 {
            return;
        }
        let bounds = around(line.iter().copied());
        let half = self.half;
        self.bounds = joined(self.bounds, [bounds[0] - half, bounds[1] - half, bounds[2] + half, bounds[3] + half]);
        let along = |a: Point, b: Point| {
            let length = length(b[0] - a[0], b[1] - a[1]).max(1e-9);
            [(b[0] - a[0]) / length, (b[1] - a[1]) / length]
        };
        if self.is_hair {
            return self.hair(line, along);
        }
        let base = self.corners.len() as u32;
        let last = line.len() - 1;
        for (index, at) in line.iter().enumerate() {
            let before = (index > 0).then(|| along(line[index - 1], *at));
            let after = (index < last).then(|| along(*at, line[index + 1]));
            let left = |way: Point| [way[1], -way[0]];
            // at an end both corners go on by half the width
            let (out, on) = match (before, after) {
                (Some(before), Some(after)) => (between(left(before), left(after)), [0.0, 0.0]),
                (Some(before), None) => (left(before), before),
                (None, Some(after)) => (left(after), [-after[0], -after[1]]),
                (None, None) => return,
            };
            for side in [1.0, -1.0] {
                self.corners.extend([Corner { at: *at, out: [out[0] * side + on[0], out[1] * side + on[1]] }; 2]);
            }
        }
        // of each point: left inside, left outside, right inside, right outside
        for index in 0..last as u32 {
            let (a, b) = (base + 4 * index, base + 4 * (index + 1));
            self.triangles.extend([a, b, a + 2, a + 2, b, b + 2]);
            self.triangles.extend([a, a + 1, b, b, a + 1, b + 1]);
            self.triangles.extend([a + 2, a + 3, b + 2, b + 2, a + 3, b + 3]);
        }
        for a in [base, base + 4 * last as u32] {
            self.triangles.extend([a, a + 1, a + 2, a + 2, a + 1, a + 3]);
        }
    }
    /// The middle of a line and a way out to the left of it: the other side is the same way back.
    fn hair(&mut self, line: &[Point], along: impl Fn(Point, Point) -> Point) {
        let (base, last) = (3 * self.corners.len() as u32, line.len() - 1);
        for (index, at) in line.iter().enumerate() {
            let before = along(line[index.max(1) - 1], line[index.max(1)]);
            let after = along(line[index.min(last - 1)], line[index.min(last - 1) + 1]);
            let on = self.half * (f32::from(u8::from(index == last)) - f32::from(u8::from(index == 0)));
            self.corners.push(Corner {
                at: [at[0] + after[0] * on, at[1] + after[1] * on],
                out: between([before[1], -before[0]], [after[1], -after[0]]),
            });
        }
        // of each point: the middle, left outside, right outside
        for a in (0..last as u32).map(|index| base + 3 * index) {
            let b = a + 3;
            self.triangles.extend([a, a + 1, b, b, a + 1, b + 1, a, a + 2, b, b, a + 2, b + 2]);
        }
    }
    /// A square as large as the line is wide.
    fn dot(&mut self, at: Point) {
        if self.is_hair {
            let (left, right) = ([at[0] - NOTHING, at[1]], [at[0] + NOTHING, at[1]]);
            return self.strip(&[left, right]);
        }
        let (base, half) = (self.corners.len() as u32, self.half);
        self.bounds = joined(self.bounds, [at[0] - half, at[1] - half, at[0] + half, at[1] + half]);
        for out in [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]] {
            self.corners.extend([Corner { at, out }; 2]);
        }
        self.triangles.extend([0, 2, 4, 0, 4, 6].map(|corner| base + corner));
        for i in 0..4 {
            let (a, b) = (base + 2 * i, base + 2 * ((i + 1) % 4));
            self.triangles.extend([a, a + 1, b, b, a + 1, b + 1]);
        }
    }
    /// A straight line with a round end, and a round start if wanted.
    fn capsule(&mut self, a: Point, b: Point, round_start: bool) {
        let base = self.corners.len() as u32;
        let along = (b[1] - a[1]).atan2(b[0] - a[0]);
        let count = steps(self.half, std::f32::consts::PI).clamp(4, 24);
        for (end, from, count) in [
            (b, along - std::f32::consts::FRAC_PI_2, count),
            (a, along + std::f32::consts::FRAC_PI_2, if round_start { count } else { 1 }),
        ] {
            for i in 0..=count {
                let angle = from + std::f32::consts::PI * i as f32 / count as f32;
                self.corners.extend([Corner { at: end, out: [angle.cos(), angle.sin()] }; 2]);
            }
        }
        let count = (self.corners.len() as u32 - base) / 2;
        self.triangles.extend((1..count - 1).flat_map(|i| [base, base + 2 * i, base + 2 * i + 2]));
        for i in 0..count {
            // a flat start lies inside the piece before it, and has all its corners on one line: nothing fades there
            if !round_start && i == count - 2 {
                continue;
            }
            let (a, b) = (base + 2 * i, base + 2 * ((i + 1) % count));
            self.triangles.extend([a, a + 1, b, b, a + 1, b + 1]);
        }
    }
}

/// In millimetres: what is nothing however near one looks, and what is nothing from farther and farther away.
const NOTHING: f32 = 0.003;
const COARSE: [f32; 4] = [0.03, 0.06, 0.12, 0.24];
/// In pixels: how large that may get, and a radius that nobody sees as round.
const UNSEEN: f32 = 0.3;
const BLUNT: f32 = 1.0;
/// Half the width of a line, below which it is all edge.
const HAIR: f32 = 0.5;

fn key(p: Point) -> u64 {
    u64::from(p[0].to_bits()) << 32 | u64::from(p[1].to_bits())
}
/// The keys of corners that are there more than once, in their order. Most shapes have none.
fn repeated(corners: &[Point]) -> Vec<u64> {
    let mut keys: Vec<u64> = corners.iter().map(|corner| key(*corner)).collect();
    keys.sort_unstable();
    keys.windows(2).filter(|pair| pair[0] == pair[1]).map(|pair| pair[0]).collect()
}
/// Not larger than that in any direction.
fn is_smaller(corners: &[Point], than: f32) -> bool {
    let [left, top, right, bottom] = around(corners.iter().copied());
    right - left < than && bottom - top < than
}

/// Leaves out corners that nobody can see: `KiCad` writes a round edge of a plane with many more than it takes. Areas with fewer than
/// `least` stay as they are.
fn without_small_corners(corners: &[Point], nothing: f32, least: usize) -> Loop {
    /// Corners in a row that may go.
    const MOST: usize = 12;
    if corners.len() < least {
        return corners.to_vec();
    }
    // cuts to holes are found by their corners, which have to stay
    let twice = repeated(corners);
    let mut kept: Loop = vec![corners[0]];
    let mut last = 0;
    for next in 2..corners.len() {
        let here = next - 1;
        let chord = [corners[last], corners[next]];
        let is_seen = |at: usize| distance(&chord, corners[at]) > nothing;
        if twice.binary_search(&key(corners[here])).is_ok() || here - last >= MOST || (last + 1..next).any(is_seen) {
            kept.push(corners[here]);
            last = here;
        }
    }
    kept.push(corners[corners.len() - 1]);
    kept
}

pub fn doubled_area(corners: &[Point]) -> f32 {
    let next = |i: usize| corners[(i + 1) % corners.len()];
    // from the first corner, or large coordinates eat the digits
    let [ox, oy] = corners[0];
    (0..corners.len()).map(|i| (corners[i][0] - ox) * (next(i)[1] - oy) - (next(i)[0] - ox) * (corners[i][1] - oy)).sum()
}
/// Moves both edges of a corner by the same distance.
fn between(a: Point, b: Point) -> Point {
    let sum = [a[0] + b[0], a[1] + b[1]];
    let square = sum[0] * sum[0] + sum[1] * sum[1];
    if square < 1e-3 {
        return a;
    }
    let size = (2.0 / square).min(LONGEST_TIP / square.sqrt());
    [sum[0] * size, sum[1] * size]
}

// ---- what is under the mouse ------------------------------------------------------------------------------------------
pub fn is_within(bounds: [f32; 4], [x, y]: Point, slack: f32) -> bool {
    x >= bounds[0] - slack && x <= bounds[2] + slack && y >= bounds[1] - slack && y <= bounds[3] + slack
}
/// By the number of edges to the right of the point. Cuts to holes count twice and so not at all.
pub fn is_inside(area: &[Point], [x, y]: Point) -> bool {
    let mut inside = false;
    let mut last = area.len().wrapping_sub(1);
    for i in 0..area.len() {
        let (a, b) = (area[i], area[last]);
        if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        last = i;
    }
    inside
}
pub fn distance(line: &[Point], p: Point) -> f32 {
    let to = |a: Point, b: Point| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let square = dx * dx + dy * dy;
        let share = if square > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / square).clamp(0.0, 1.0) } else { 0.0 };
        length(a[0] + share * dx - p[0], a[1] + share * dy - p[1])
    };
    match line {
        [only] => to(*only, *only),
        _ => line.windows(2).map(|pair| to(pair[0], pair[1])).fold(f32::MAX, f32::min),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_far_away_there_are_fewer_corners_in_the_same_place() {
        let round: Loop = (0..60).map(|i| (i as f32 / 60.0 * std::f32::consts::TAU).sin_cos()).map(|(y, x)| [x, y]).collect();
        let area = Patch::areas(&[round]);
        let line = Patch::lines(&[vec![[0.0, 0.0], [4.0, 0.0], [4.0, 3.0]]], 0.2);
        for (patch, near, far) in [(&area, 20.0, 5.0), (&line, 20.0, 5.0)] {
            assert_eq!(patch.at(near).corners.len(), patch.corners.len());
            let coarse = patch.at(far);
            assert!(coarse.corners.len() * 4 < patch.corners.len() * 3, "{} of {}", coarse.corners.len(), patch.corners.len());
            for (a, b) in patch.bounds.iter().zip(coarse.bounds) {
                assert!((a - b).abs() <= COARSE[1], "{:?} {:?}", patch.bounds, coarse.bounds);
            }
        }
        // a pad with four corners is as simple as it gets
        let pad = Patch::areas(&[vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]]);
        assert_eq!(pad.at(1.0).corners.len(), pad.corners.len());
    }

    #[test]
    fn thin_lines_are_as_wide_everywhere() {
        // an N: up, down across, up again
        let letter = vec![[0.0, 0.0], [0.0, -2.0], [1.2, 0.0], [1.2, -2.0]];
        let patch = Patch::thin_lines(&[letter], 0.2);
        assert_eq!(patch.corners.len(), 3 * 8, "three pieces with two ends each");
        let turned = Patch::thin_lines(&[vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]], 0.2);
        assert_eq!(turned.corners.len(), 12, "a right angle is one piece");
        for patch in [&patch, &turned] {
            // both edges of a piece are the width of the line apart, measured across it
            for [one, _, other, _] in patch.corners.as_chunks::<4>().0 {
                assert_eq!(one.at, other.at);
                let apart = (one.out[0] - other.out[0]).hypot(one.out[1] - other.out[1]);
                assert!((1.99..=2.83).contains(&apart), "{apart}");
            }
        }
        assert!(!Patch::thin_lines(&[vec![[1.0, 1.0], [1.0, 1.0]]], 0.2).corners.is_empty(), "a dot");
    }

    #[test]
    fn a_line_thinner_than_a_pixel_has_one_corner_for_each_point() {
        let line = Patch::lines(&[vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]], 0.2);
        let far = line.at(3.0);
        assert!(far.is_hair && far.corners.len() == 3, "{} corners", far.corners.len());
        assert_eq!(far.bounds, line.bounds);
        // half the width farther than its ends, and the way out is across it
        assert_eq!((far.corners[0].at, far.corners[2].at), ([-0.1, 0.0], [10.0, 10.1]));
        assert_eq!((far.corners[0].out[0].abs(), far.corners[0].out[1].abs()), (0.0, 1.0));
        assert!(far.triangles.iter().all(|corner| *corner < 9), "three on the screen for each");
        assert!(!line.at(20.0).is_hair);
    }

    fn size(patch: &Patch) -> f32 {
        // without the strips along the edges, whose triangles have odd corners
        let at = |i: u32| patch.corners[i as usize].at;
        let inner = patch.triangles.chunks(3).filter(|t| t.iter().all(|i| i % 2 == 0));
        inner.map(|t| doubled_area(&[at(t[0]), at(t[1]), at(t[2])]).abs() / 2.0).sum()
    }

    #[test]
    fn a_path_is_read_as_it_is_written() {
        assert_eq!(
            pieces("M1.5-2h3v.5l-1 1.5zM.25.5h0"),
            [vec![[1.5, -2.0], [4.5, -2.0], [4.5, -1.5], [3.5, 0.0]], vec![[0.25, 0.5], [0.25, 0.5]]]
        );
        // two half turns make a circle around 0, 0
        let circle = &pieces("M-1 0a1 1 0 0 1 2 0a1 1 0 0 1-2 0z")[0];
        assert!(circle.iter().all(|p| (p[0].hypot(p[1]) - 1.0).abs() < 1e-4), "{circle:?}");
        assert!(circle.iter().any(|p| p[1] < -0.99) && circle.iter().any(|p| p[1] > 0.99));
        assert!(circle[0] != circle[circle.len() - 1], "no corner is there twice");
        assert!(pieces("what is this").is_empty() && pieces("M1").is_empty());
    }

    #[test]
    fn triangles_cover_exactly_the_area() {
        let square: Loop = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let hole: Loop = vec![[2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [2.0, 4.0]];
        assert_eq!(size(&Patch::areas(std::slice::from_ref(&square))), 100.0);
        assert_eq!(size(&Patch::with_holes(&[&square, &hole])), 96.0);
        // the same hole as KiCad writes it, with a cut to it
        let cut: Loop = [
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 10.0],
            [0.0, 10.0],
            [0.0, 2.0],
            [2.0, 2.0],
            [2.0, 4.0],
            [4.0, 4.0],
            [4.0, 2.0],
            [2.0, 2.0],
            [0.0, 2.0],
        ]
        .to_vec();
        let patch = Patch::areas(std::slice::from_ref(&cut));
        assert_eq!(size(&patch), 96.0);
        // nothing fades along the cut: 11 edges, 2 of them the cut
        assert_eq!(patch.triangles.chunks(3).filter(|t| t.iter().any(|i| i % 2 == 1)).count(), 2 * 9);
        assert!(!is_inside(&cut, [3.0, 3.0]) && is_inside(&cut, [1.0, 1.0]) && is_inside(&cut, [1.0, 2.5]));
    }

    #[test]
    fn no_triangle_of_a_line_is_only_a_line() {
        // a graphics card makes single bright pixels of those
        let patch = Patch::lines(&[vec![[0.0, 0.0], [5.0, 0.0], [8.0, 3.0], [8.0, 9.0]]], 0.4);
        let (scale, half) = (20.0, 0.2 * 20.0);
        let on_screen = |i: u32| {
            let Corner { at, out } = patch.corners[i as usize];
            let away = if i % 2 == 0 { half - 0.5 } else { half + 0.5 };
            [at[0] * scale + out[0] * away, at[1] * scale + out[1] * away]
        };
        for t in patch.triangles.as_chunks::<3>().0 {
            let area = doubled_area(&t.map(on_screen)).abs();
            assert!(area > 0.05, "{t:?} has {area}");
        }
    }

    #[test]
    fn a_round_edge_loses_only_what_cannot_be_seen() {
        let circle: Loop =
            (0..400).map(|i| (i as f32 / 400.0 * std::f32::consts::TAU).sin_cos()).map(|(y, x)| [5.0 * x, 5.0 * y]).collect();
        let mut thin = circle.clone();
        thin = without_small_corners(&thin, NOTHING, 32);
        assert!(thin.len() < 150, "{}", thin.len());
        let closed: Loop = thin.iter().chain(&thin[..1]).copied().collect();
        assert!(circle.iter().all(|p| distance(&closed, *p) < 0.0035));
    }

    #[test]
    fn the_way_out_leads_out() {
        for corners in
            [vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]], vec![[0.0, 0.0], [0.0, 10.0], [10.0, 10.0], [10.0, 0.0]]]
        {
            let patch = Patch::areas(std::slice::from_ref(&corners));
            for corner in &patch.corners {
                let moved = [corner.at[0] + corner.out[0], corner.at[1] + corner.out[1]];
                assert!(!is_inside(&corners, moved), "{corner:?}");
                assert!((corner.out[0].hypot(corner.out[1]) - 2_f32.sqrt()).abs() < 1e-5, "{corner:?}");
            }
        }
        let line = Patch::lines(&[vec![[0.0, 0.0], [5.0, 0.0]]], 1.0);
        assert_eq!(line.bounds, [-0.5, -0.5, 5.5, 0.5]);
        assert!((distance(&[[0.0, 0.0], [5.0, 0.0]], [7.0, 0.0]) - 2.0).abs() < 1e-6);
    }
}
