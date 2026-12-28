//! The drawing of a board, made ready once: triangles for every sheet of it, and shapes to find what is under the mouse.
use crate::cut::Edge;
use crate::layers::Picks;
use crate::shape::{Loop, NOWHERE, Patch, Point, around, distance, is_inside, is_within, joined, pieces};
use kicad::{Drawing, NetCopper, PartDrawing};
use std::collections::{BTreeMap, HashMap};

/// What a patch is, which decides its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Mask,
    /// Copper areas and tracks of a net, by its place in `Picture::nets`.
    Zone(Option<usize>),
    Track(Option<usize>),
    /// By part and pad.
    Pad(usize, usize),
    Silk,
    /// The reference of a part as it is printed.
    Mark(usize),
    Hole,
}

/// One side of the board, from the bottom up. The bodies of parts come between the two sheets.
#[derive(Debug, Default)]
pub struct Sheets {
    pub copper: Vec<(Ink, Patch)>,
    pub pads: Vec<(Ink, Patch)>,
    lines: Vec<Line>,
    areas: Vec<Area>,
    /// As the board file calls them.
    pub mask_colour: Option<String>,
    pub silk_colour: Option<String>,
}
#[derive(Debug)]
struct Line {
    net: usize,
    half: f32,
    points: Loop,
    bounds: [f32; 4],
}
#[derive(Debug)]
struct Area {
    net: usize,
    points: Loop,
    bounds: [f32; 4],
}

#[derive(Debug)]
pub struct Part {
    pub name: String,
    pub value: String,
    pub back: bool,
    /// The corners of its box, which may be turned.
    pub body: Loop,
    /// Left, top, right and bottom of that.
    pub bounds: [f32; 4],
    /// The same with everything that its footprint draws: a display may stand out far over its pins.
    pub reach: [f32; 4],
    /// Height of the letters of its reference where that is printed beside it.
    pub mark: Option<f32>,
    pub pads: Vec<Pad>,
}
#[derive(Debug)]
pub struct Pad {
    pub number: String,
    pub at: Point,
    pub front: bool,
    pub back: bool,
    outline: Vec<Loop>,
    pub bounds: [f32; 4],
}

impl Part {
    pub fn middle(&self) -> Point {
        [f32::midpoint(self.bounds[0], self.bounds[2]), f32::midpoint(self.bounds[1], self.bounds[3])]
    }
    pub fn size(&self) -> Point {
        [self.bounds[2] - self.bounds[0], self.bounds[3] - self.bounds[1]]
    }
}

#[derive(Debug, Default)]
pub struct Picture {
    pub width: f32,
    pub height: f32,
    /// Its top left corner in the coordinates of `KiCad`.
    pub origin: [f64; 2],
    /// The board with everything that stands out over its edge.
    pub extent: [f32; 4],
    /// As written in the board file.
    pub nets: Vec<String>,
    pub outline: Vec<Patch>,
    pub front: Sheets,
    pub back: Sheets,
    pub parts: Vec<Part>,
    /// Their places in that list. Of two with the same name it is the first.
    pub(crate) names: HashMap<String, usize>,
    /// Made from a schematic: there is no board file.
    pub is_sketch: bool,
}

/// What is under a point of the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Under {
    Pad(usize, usize),
    Part(usize),
    /// Copper of a net, by its place in `Picture::nets`.
    Net(usize),
}

/// What lies near each other together, so that what is out of sight need not be drawn.
fn by_place(loops: Vec<Loop>) -> Vec<Vec<Loop>> {
    /// Millimetres.
    const CELL: f32 = 20.0;
    let mut cells: BTreeMap<(i32, i32), Vec<Loop>> = BTreeMap::new();
    for own in loops {
        if let Some([x, y]) = own.first() {
            cells.entry(((x / CELL).floor() as i32, (y / CELL).floor() as i32)).or_default().push(own);
        }
    }
    cells.into_values().collect()
}

/// Lines that go on from each other as one: every piece of a track is a line of its own in the file, and each has two ends to draw.
/// Where three meet, all of them end.
fn chained(lines: &[Loop]) -> Vec<Loop> {
    let key = |p: &Point| (p[0].to_bits(), p[1].to_bits());
    let mut meets: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (index, line) in lines.iter().enumerate().filter(|(_, line)| line.len() > 1) {
        line.first().into_iter().chain(line.last()).for_each(|end| meets.entry(key(end)).or_default().push(index));
    }
    let mut is_done = vec![false; lines.len()];
    let mut chains = Vec::new();
    for start in 0..lines.len() {
        if std::mem::replace(&mut is_done[start], true) {
            continue;
        }
        let mut chain = lines[start].clone();
        // on from its end, then turned around and on from its start
        for _ in 0..2 {
            while let Some([a, b]) = chain.last().and_then(|end| meets.get(&key(end))).map(Vec::as_slice)
                && let Some(next) = [*a, *b].into_iter().find(|next| !is_done[*next])
            {
                is_done[next] = true;
                let own = &lines[next];
                if own.first().map(key) == chain.last().map(key) {
                    chain.extend(&own[1..]);
                } else {
                    chain.extend(own.iter().rev().skip(1));
                }
            }
            chain.reverse();
        }
        chains.push(chain);
    }
    chains
}

impl Picture {
    pub fn new(drawing: &Drawing) -> Self {
        let mut picture = Self {
            width: drawing.width as f32,
            height: drawing.height as f32,
            origin: drawing.origin,
            outline: outline(&pieces(&drawing.outline)),
            parts: drawing.parts.iter().map(part).collect(),
            ..Self::default()
        };
        for (index, part) in picture.parts.iter().enumerate() {
            picture.names.entry(part.name.clone()).or_insert(index);
        }
        let edge = Edge::new(pieces(&drawing.outline));
        let holes = by_place(pieces(&drawing.holes)).iter().map(|holes| Patch::areas(holes)).collect::<Vec<_>>();
        picture.front = picture.sheets(drawing, false, &holes, &edge);
        picture.back = picture.sheets(drawing, true, &holes, &edge);
        // connectors stand out over the edge; a part that somebody has put far away from the board does not count
        let far = 0.5 * picture.width.max(picture.height);
        let near = [-far, -far, picture.width + far, picture.height + far];
        let reach = picture
            .parts
            .iter()
            .map(|part| part.reach)
            .filter(|[a, b, c, d]| is_within(near, [*a, *b], 0.0) && is_within(near, [*c, *d], 0.0));
        picture.extent = reach.fold([0.0, 0.0, picture.width, picture.height], joined);
        picture
    }

    pub const fn side(&self, back: bool) -> &Sheets {
        if back { &self.back } else { &self.front }
    }
    pub fn find(&self, name: &str) -> Option<usize> {
        self.names.get(name).copied()
    }

    fn sheets(&mut self, drawing: &Drawing, back: bool, holes: &[Patch], edge: &Edge) -> Sheets {
        let side = if back { &drawing.back } else { &drawing.front };
        let mut sheets =
            Sheets { mask_colour: side.mask_colour.clone(), silk_colour: side.silk_colour.clone(), ..Sheets::default() };
        for copper in &side.copper {
            self.copper(&mut sheets, copper);
        }
        // areas first, or tracks would be covered by those of the next net
        sheets.copper.sort_by_key(|(ink, _)| matches!(ink, Ink::Track(_)));
        for (index, part) in self.parts.iter().enumerate() {
            for (number, pad) in part.pads.iter().enumerate().filter(|(_, pad)| if back { pad.back } else { pad.front }) {
                sheets.pads.push((Ink::Pad(index, number), Patch::areas(&pad.outline)));
            }
        }
        let areas = edge.areas(pieces(&side.silk_areas));
        if !areas.is_empty() {
            sheets.pads.push((Ink::Silk, Patch::areas(&areas)));
        }
        let silk = side
            .silk
            .iter()
            .flat_map(|(width, lines)| by_place(edge.lines(pieces(lines))).into_iter().map(|lines| (*width, lines)));
        sheets.pads.extend(silk.map(|(width, lines)| (Ink::Silk, Patch::lines(&lines, width as f32))));
        for (index, part) in drawing.parts.iter().enumerate() {
            let marks = part.marks.iter().filter(|mark| mark.back == back);
            sheets
                .pads
                .extend(marks.map(|mark| (Ink::Mark(index), Patch::lines(&edge.lines(pieces(&mark.d)), mark.width as f32))));
        }
        sheets.pads.extend(holes.iter().map(|holes| (Ink::Hole, holes.clone())));
        sheets
    }

    fn copper(&mut self, sheets: &mut Sheets, copper: &NetCopper) {
        let net = copper.net.as_ref().map(|name| {
            self.nets.iter().position(|known| known == name).unwrap_or_else(|| {
                self.nets.push(name.clone());
                self.nets.len() - 1
            })
        });
        let zones = pieces(&copper.zones);
        // each by itself: what is out of sight need not be drawn
        sheets.copper.extend(zones.iter().map(|zone| (Ink::Zone(net), Patch::areas(std::slice::from_ref(zone)))));
        if let Some(net) = net {
            sheets.areas.extend(zones.into_iter().map(|points| Area { net, bounds: around(points.iter().copied()), points }));
        }
        for (width, lines) in &copper.tracks {
            let half = *width as f32 / 2.0;
            let lines = pieces(lines);
            for near in by_place(chained(&lines)) {
                sheets.copper.push((Ink::Track(net), Patch::lines(&near, *width as f32)));
            }
            let Some(net) = net else { continue };
            sheets.lines.extend(lines.into_iter().map(|points| {
                let b = around(points.iter().copied());
                Line { net, half, bounds: [b[0] - half, b[1] - half, b[2] + half, b[3] + half], points }
            }));
        }
    }

    /// Every track of a side: its net, by its place in `nets`, and where it is.
    pub fn tracks(&self, back: bool) -> impl Iterator<Item = (usize, [f32; 4])> {
        self.side(back).lines.iter().map(|line| (line.net, line.bounds))
    }

    /// What is drawn topmost there. `slack` is how far a hand may miss a pad or a track, in millimetres.
    pub fn at(&self, point: Point, back: bool, slack: f32, picks: Picks) -> Option<Under> {
        let pads = |slack: f32| {
            let parts = self.parts.iter().enumerate();
            let on_side = |pad: &Pad| if back { pad.back } else { pad.front };
            let mut pads = parts.flat_map(|(i, part)| part.pads.iter().enumerate().map(move |(k, pad)| (i, k, pad)));
            pads.find(|(_, _, pad)| picks.pads && on_side(pad) && pad.is_near(point, slack)).map(|(i, k, _)| Under::Pad(i, k))
        };
        if let Some(pad) = pads(0.0) {
            return Some(pad);
        }
        // the smallest part, if one stands on another
        let area = |part: &Part| part.size()[0] * part.size()[1];
        let parts = self.parts.iter().enumerate().filter(|(_, part)| picks.parts && part.back == back);
        let over = parts.filter(|(_, part)| is_within(part.bounds, point, 0.0) && is_inside(&part.body, point));
        if let Some((part, _)) = over.min_by(|(_, a), (_, b)| area(a).total_cmp(&area(b))) {
            return Some(Under::Part(part));
        }
        if !picks.nets {
            return pads(slack);
        }
        let side = self.side(back);
        let near = side.lines.iter().filter(|line| is_within(line.bounds, point, slack));
        let near = near.map(|line| (distance(&line.points, point) - line.half, line.net)).filter(|(gap, _)| *gap <= slack);
        if let Some((_, net)) = near.min_by(|(a, _), (b, _)| a.total_cmp(b)) {
            return Some(Under::Net(net));
        }
        let areas = side.areas.iter().filter(|area| is_within(area.bounds, point, 0.0));
        areas.filter(|area| is_inside(&area.points, point)).map(|area| Under::Net(area.net)).next().or_else(|| pads(slack))
    }

    /// Triangles and corners in all, to judge what a picture costs.
    pub fn weight(&self) -> (usize, usize) {
        let sheets = [&self.front.copper, &self.front.pads, &self.back.copper, &self.back.pads];
        let patches = || sheets.iter().flat_map(|sheet| sheet.iter().map(|(_, patch)| patch)).chain(&self.outline);
        (patches().map(|patch| patch.triangles.len() / 3).sum(), patches().map(|patch| patch.corners.len()).sum())
    }
}

impl Pad {
    fn is_near(&self, point: Point, slack: f32) -> bool {
        is_within(self.bounds, point, slack) && (slack > 0.0 || self.outline.iter().any(|area| is_inside(area, point)))
    }
}

fn part(part: &PartDrawing) -> Part {
    let pads = part.pads.iter().map(|pad| {
        let outline = pieces(&pad.d);
        let bounds = outline.iter().map(|area| around(area.iter().copied())).fold(NOWHERE, joined);
        Pad { number: pad.number.clone(), at: [pad.x as f32, pad.y as f32], front: pad.front, back: pad.back, outline, bounds }
    });
    Part {
        name: part.reference.clone(),
        value: part.value.clone(),
        back: part.back,
        body: pieces(&part.body).into_iter().next().unwrap_or_default(),
        bounds: part.bounds.map(|value| value as f32),
        reach: part.reach.map(|value| value as f32),
        mark: part.marks.iter().filter(|mark| mark.back == part.back).map(|mark| mark.height as f32).reduce(f32::max),
        pads: pads.collect(),
    }
}

/// Edges and cut-outs. A loop inside another one is a hole in it, and one inside that a board again.
fn outline(loops: &[Loop]) -> Vec<Patch> {
    let depth = |own: &Loop| {
        loops.iter().filter(|other| !std::ptr::eq(*other, own) && own.first().is_some_and(|p| is_inside(other, *p))).count()
    };
    let depths: Vec<usize> = loops.iter().map(depth).collect();
    let boards = loops.iter().zip(&depths).filter(|(_, depth)| *depth % 2 == 0);
    let holes = |board: &Loop, deep: usize| {
        let inner = loops.iter().zip(&depths).filter(move |(_, depth)| **depth == deep + 1);
        inner.map(|(hole, _)| hole).filter(|hole| hole.first().is_some_and(|p| is_inside(board, *p))).collect::<Vec<_>>()
    };
    boards.map(|(board, depth)| Patch::with_holes(&[vec![board], holes(board, *depth)].concat())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kicad::{PadDrawing, Side};

    fn drawing() -> Drawing {
        let copper = |net: &str, zones: &str, tracks: &[(f64, &str)]| NetCopper {
            net: Some(net.into()),
            zones: zones.into(),
            tracks: tracks.iter().map(|(width, d)| (*width, (*d).to_owned())).collect(),
        };
        let pad = |number: &str, x: f64, d: &str| PadDrawing {
            number: number.into(),
            x,
            y: 5.0,
            d: d.into(),
            front: true,
            ..PadDrawing::default()
        };
        Drawing {
            width: 20.0,
            height: 10.0,
            outline: "M0 0h20v10h-20zM15 4h2v2h-2z".into(),
            front: Side {
                copper: vec![copper("A", "", &[(0.2, "M1 1h10")]), copper("GND", "M0 0h20v3h-20z", &[])],
                ..Side::default()
            },
            parts: vec![PartDrawing {
                reference: "R1".into(),
                body: "M4 4h4v2h-4z".into(),
                bounds: [4.0, 4.0, 8.0, 6.0],
                reach: [4.0, 4.0, 24.0, 6.0],
                pads: vec![pad("1", 4.5, "M4 4h1v2h-1z"), pad("2", 7.5, "M7 4h1v2h-1z")],
                ..PartDrawing::default()
            }],
            ..Drawing::default()
        }
    }

    #[test]
    fn what_is_drawn_on_top_is_found_first() {
        let picture = Picture::new(&drawing());
        let at = |x, y| picture.at([x, y], false, 0.05, Picks::default());
        assert_eq!((at(4.5, 5.0), at(6.0, 5.0)), (Some(Under::Pad(0, 0)), Some(Under::Part(0))));
        let net = |name: &str| picture.nets.iter().position(|net| net == name).map(Under::Net);
        assert_eq!((at(2.0, 1.12), at(2.0, 2.0), at(2.0, 8.0)), (net("A"), net("GND"), None));
        let only = |picks| picture.at([4.5, 5.0], false, 0.05, picks);
        assert_eq!(only(Picks { pads: false, ..Picks::default() }), Some(Under::Part(0)));
        assert_eq!(only(Picks { pads: false, parts: false, nets: true }), None, "no copper there but the pad");
        // from the other side none of it can be touched
        assert_eq!(picture.at([4.5, 5.0], true, 0.05, Picks::default()), None);
    }

    #[test]
    fn pieces_of_a_track_are_drawn_as_one_line_up_to_where_three_meet() {
        let [start, bend, fork, up, down, dot]: [Point; 6] =
            [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [2.0, 2.0], [0.0, 2.0], [9.0, 9.0]];
        // the second one is written the other way round
        let found = chained(&[vec![bend, fork], vec![bend, start], vec![fork, up], vec![fork, down], vec![dot, dot]]);
        assert_eq!(found, [vec![start, bend, fork], vec![fork, up], vec![fork, down], vec![dot, dot]]);
        // a ring ends somewhere
        assert_eq!(chained(&[vec![start, bend], vec![bend, up], vec![up, start]]), [vec![start, bend, up, start]]);
    }

    #[test]
    fn a_cut_out_is_a_hole_in_the_board() {
        let picture = Picture::new(&drawing());
        let [board] = &picture.outline[..] else { panic!("one board, not {}", picture.outline.len()) };
        assert_eq!(board.corners.len(), 2 * 8);
        // a part that stands out over the edge is part of the picture
        assert_eq!(picture.extent, [0.0, 0.0, 24.0, 10.0]);
    }
}
