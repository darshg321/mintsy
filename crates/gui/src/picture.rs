//! The drawing of a board, made ready once: triangles for every sheet of it, and shapes to find what is under the mouse.
use crate::shape::{Loop, NOWHERE, Patch, Point, around, distance, is_inside, is_within, joined, pieces};
use kicad::{Drawing, NetCopper, PartDrawing, Side};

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
    Hole,
}

/// One side of the board, from the bottom up. The bodies of parts come between the two sheets.
#[derive(Debug, Default)]
pub struct Sheets {
    pub copper: Vec<(Ink, Patch)>,
    pub pads: Vec<(Ink, Patch)>,
    lines: Vec<Line>,
    areas: Vec<Area>,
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
    pub pads: Vec<Pad>,
}
#[derive(Debug)]
pub struct Pad {
    pub number: String,
    pub at: Point,
    pub front: bool,
    pub back: bool,
    outline: Vec<Loop>,
    bounds: [f32; 4],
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
    /// The board with everything that stands out over its edge.
    pub extent: [f32; 4],
    /// As written in the board file.
    pub nets: Vec<String>,
    pub outline: Vec<Patch>,
    pub front: Sheets,
    pub back: Sheets,
    pub parts: Vec<Part>,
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

impl Picture {
    pub fn new(drawing: &Drawing) -> Self {
        let mut picture = Self {
            width: drawing.width as f32,
            height: drawing.height as f32,
            outline: outline(&pieces(&drawing.outline)),
            parts: drawing.parts.iter().map(part).collect(),
            ..Self::default()
        };
        let bounds = picture.parts.iter().map(|part| part.bounds).fold([0.0, 0.0, picture.width, picture.height], joined);
        let holes = Patch::areas(&pieces(&drawing.holes));
        picture.front = picture.sheets(&drawing.front, false, &holes);
        picture.back = picture.sheets(&drawing.back, true, &holes);
        // connectors stand out over the edge in the silkscreen; notes far away from the board do not count
        let (wide, tall) = (0.35 * picture.width, 0.35 * picture.height);
        let near = [-wide, -tall, picture.width + wide, picture.height + tall];
        let silk = [&picture.front, &picture.back].into_iter().flat_map(|side| &side.pads).filter(|(ink, _)| *ink == Ink::Silk);
        let silk = silk.flat_map(|(_, patch)| patch.corners.iter().map(|corner| corner.at)).filter(|at| is_within(near, *at, 0.0));
        picture.extent = joined(bounds, around(silk));
        picture
    }

    pub const fn side(&self, back: bool) -> &Sheets {
        if back { &self.back } else { &self.front }
    }
    pub fn find(&self, name: &str) -> Option<usize> {
        self.parts.iter().position(|part| part.name == name)
    }

    fn sheets(&mut self, side: &Side, back: bool, holes: &Patch) -> Sheets {
        let mut sheets = Sheets::default();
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
        let areas = pieces(&side.silk_areas);
        if !areas.is_empty() {
            sheets.pads.push((Ink::Silk, Patch::areas(&areas)));
        }
        sheets.pads.extend(side.silk.iter().map(|(width, lines)| (Ink::Silk, Patch::lines(&pieces(lines), *width as f32))));
        sheets.pads.push((Ink::Hole, holes.clone()));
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
            sheets.copper.push((Ink::Track(net), Patch::lines(&lines, *width as f32)));
            let Some(net) = net else { continue };
            sheets.lines.extend(lines.into_iter().map(|points| {
                let b = around(points.iter().copied());
                Line { net, half, bounds: [b[0] - half, b[1] - half, b[2] + half, b[3] + half], points }
            }));
        }
    }

    /// What is drawn topmost there. `slack` is how far a hand may miss a pad or a track, in millimetres.
    pub fn at(&self, point: Point, back: bool, slack: f32) -> Option<Under> {
        let pads = |slack: f32| {
            let parts = self.parts.iter().enumerate();
            let on_side = |pad: &Pad| if back { pad.back } else { pad.front };
            let mut pads = parts.flat_map(|(i, part)| part.pads.iter().enumerate().map(move |(k, pad)| (i, k, pad)));
            pads.find(|(_, _, pad)| on_side(pad) && pad.is_near(point, slack)).map(|(i, k, _)| Under::Pad(i, k))
        };
        if let Some(pad) = pads(0.0) {
            return Some(pad);
        }
        // the smallest part, if one stands on another
        let area = |part: &Part| part.size()[0] * part.size()[1];
        let parts = self.parts.iter().enumerate().filter(|(_, part)| part.back == back);
        let over = parts.filter(|(_, part)| is_within(part.bounds, point, 0.0) && is_inside(&part.body, point));
        if let Some((part, _)) = over.min_by(|(_, a), (_, b)| area(a).total_cmp(&area(b))) {
            return Some(Under::Part(part));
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
        pads: pads.collect(),
    }
}

/// Edges and cut-outs. A loop inside another one is a hole in it, and one inside that a board again.
fn outline(loops: &[Loop]) -> Vec<Patch> {
    let depth = |own: &Loop| loops.iter().filter(|other| !std::ptr::eq(*other, own) && own.first().is_some_and(|p| is_inside(other, *p))).count();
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
    use kicad::PadDrawing;

    fn drawing() -> Drawing {
        let copper = |net: &str, zones: &str, tracks: &[(f64, &str)]| NetCopper {
            net: Some(net.into()),
            zones: zones.into(),
            tracks: tracks.iter().map(|(width, d)| (*width, (*d).to_owned())).collect(),
        };
        let pad = |number: &str, x: f64, d: &str| PadDrawing { number: number.into(), x, y: 5.0, d: d.into(), front: true, ..PadDrawing::default() };
        Drawing {
            width: 20.0,
            height: 10.0,
            outline: "M0 0h20v10h-20zM15 4h2v2h-2z".into(),
            front: Side { copper: vec![copper("A", "", &[(0.2, "M1 1h10")]), copper("GND", "M0 0h20v3h-20z", &[])], ..Side::default() },
            parts: vec![PartDrawing {
                reference: "R1".into(),
                body: "M4 4h4v2h-4z".into(),
                bounds: [4.0, 4.0, 8.0, 6.0],
                pads: vec![pad("1", 4.5, "M4 4h1v2h-1z"), pad("2", 7.5, "M7 4h1v2h-1z")],
                ..PartDrawing::default()
            }],
            ..Drawing::default()
        }
    }

    #[test]
    fn what_is_drawn_on_top_is_found_first() {
        let picture = Picture::new(&drawing());
        let at = |x, y| picture.at([x, y], false, 0.05);
        assert_eq!((at(4.5, 5.0), at(6.0, 5.0)), (Some(Under::Pad(0, 0)), Some(Under::Part(0))));
        let net = |name: &str| picture.nets.iter().position(|net| net == name).map(Under::Net);
        assert_eq!((at(2.0, 1.12), at(2.0, 2.0), at(2.0, 8.0)), (net("A"), net("GND"), None));
        // from the other side none of it can be touched
        assert_eq!(picture.at([4.5, 5.0], true, 0.05), None);
    }

    #[test]
    fn a_cut_out_is_a_hole_in_the_board() {
        let picture = Picture::new(&drawing());
        let [board] = &picture.outline[..] else { panic!("one board, not {}", picture.outline.len()) };
        assert_eq!(board.corners.len(), 2 * 8);
    }
}
