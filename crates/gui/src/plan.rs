//! Where things go in the picture of a board. Lengths in millimetres unless said otherwise.
use board::{BoardSpec, PartSpec};
use kicad::{Drawing, PadDrawing, PartDrawing};

/// A board that is only a schematic so far: its parts side by side, as boxes with their pins.
pub fn sketch(spec: &BoardSpec) -> Drawing {
    const PIN: f64 = 1.0;
    const GAP: f64 = 1.2;
    struct Block<'a> {
        part: &'a PartSpec,
        w: f64,
        h: f64,
        /// Pins on the left side.
        left: usize,
    }
    let mut blocks: Vec<Block> = spec
        .parts
        .iter()
        .filter(|part| !part.external && !part.pins.is_empty())
        .map(|part| {
            let left = part.pins.len().div_ceil(2);
            let two = part.pins.len() <= 2;
            let (w, h) = if two { (2.4, 1.4) } else { ((left as f64 * 0.5).clamp(4.0, 12.0), left as f64 * PIN + 0.6) };
            Block { part, w, h, left }
        })
        .collect();
    blocks.sort_by(|a, b| b.h.total_cmp(&a.h));
    let area: f64 = blocks.iter().map(|b| (b.w + GAP) * (b.h + GAP)).sum();
    let wide = blocks.iter().map(|b| b.w + 2.0 * GAP).fold((area * 1.7).sqrt().max(12.0), f64::max);
    let (mut x, mut y, mut row, mut right) = (GAP, GAP, 0.0_f64, 4.0_f64);
    let mut parts = Vec::new();
    for Block { part, w, h, left } in blocks {
        if x + w + GAP > wide {
            (x, y, row) = (GAP, y + row + GAP, 0.0);
        }
        let pads = part.pins.iter().enumerate().map(|(i, pin)| {
            let on_left = i < left;
            let px = if on_left { x } else { x + w - 0.7 };
            let place = if on_left { i } else { part.pins.len() - 1 - i };
            let py = if part.pins.len() <= 2 { y + h / 2.0 } else { y + 0.8 + place as f64 * PIN };
            let d = format!("M{px} {}h.7v.6h-.7z", py - 0.3);
            PadDrawing { number: pin.number.clone(), x: px + 0.35, y: py, d, front: true, ..PadDrawing::default() }
        });
        parts.push(PartDrawing {
            reference: part.reference.clone(),
            value: part.value.clone(),
            x: x + w / 2.0,
            y: y + h / 2.0,
            body: format!("M{x} {y}h{w}v{h}h{}z", -w),
            bounds: [x, y, x + w, y + h],
            reach: [x, y, x + w, y + h],
            pads: pads.collect(),
            ..PartDrawing::default()
        });
        x += w + GAP;
        row = row.max(h);
        right = right.max(x);
    }
    let height = y + row + GAP;
    Drawing { width: right, height, outline: format!("M0 0h{right}v{height}h{}z", -right), parts, ..Drawing::default() }
}

/// Something that stands beside the board, near the connector it belongs to.
#[derive(Debug, Clone, Copy)]
pub struct Sign {
    /// The connector on the board.
    pub x: f32,
    pub y: f32,
    /// Size on the screen, in points.
    pub w: f32,
    pub h: f32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}
impl Edge {
    const ALL: [Self; 4] = [Self::Top, Self::Bottom, Self::Left, Self::Right];
    pub const fn is_flat(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
    /// The way out of the board, to the right and down.
    pub const fn out(self) -> [f32; 2] {
        match self {
            Self::Top => [0.0, -1.0],
            Self::Bottom => [0.0, 1.0],
            Self::Left => [-1.0, 0.0],
            Self::Right => [1.0, 0.0],
        }
    }
}

/// Where a sign stands: at a point of the board's edge, `out` points away from it with its middle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stand {
    pub x: f32,
    pub y: f32,
    pub edge: Edge,
    pub out: f32,
}
/// The scale at which board and signs fill the window: points per millimetre, and where the board's corner is in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub scale: f32,
    pub x: f32,
    pub y: f32,
    pub stands: Vec<Stand>,
}

/// Points between the board and its signs, and between two of them.
const AWAY: f32 = 22.0;
const GAP: f32 = 9.0;
/// Points between everything and the edge of the window.
const MARGIN: f32 = 16.0;

/// Puts signs along an edge near the places they belong to, without covering each other: `(wanted middle, size)`, in points.
/// Returns the middle and the row of each; rows count away from the board.
fn settle(items: &[(f32, f32)], length: f32) -> Vec<(f32, usize)> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|a, b| items[*a].0.total_cmp(&items[*b].0));
    let mut rows: Vec<(f32, Vec<usize>)> = Vec::new();
    for item in order {
        let size = items[item].1 + GAP;
        match rows.iter_mut().find(|(used, _)| used + size <= length) {
            Some((used, row)) => {
                *used += size;
                row.push(item);
            }
            None => rows.push((size, vec![item])),
        }
    }
    let mut placed = vec![(0.0, 0); items.len()];
    for (number, (_, row)) in rows.iter().enumerate() {
        let mut from = 0.0_f32;
        let mut starts: Vec<f32> = row
            .iter()
            .map(|item| {
                let (want, size) = items[*item];
                let start = from.max(want - size / 2.0);
                from = start + size + GAP;
                start
            })
            .collect();
        let mut to = length;
        for (item, start) in row.iter().zip(&mut starts).rev() {
            let size = items[*item].1;
            *start = start.min(to - size).max(0.0);
            to = *start - GAP;
            placed[*item] = (*start + size / 2.0, number);
        }
    }
    placed
}

/// `extent`: left, top, right and bottom of the board with everything that stands out over its edge.
pub fn arrange(extent: [f32; 4], signs: &[Sign], width: f32, height: f32) -> Plan {
    /// The board may get so much smaller for every sign to be at the edge that it belongs to.
    const WORTH: f32 = 0.75;
    let usual = arrange_at(extent, signs, width, height, &Edge::ALL);
    // in a narrow window they stand above and below, in a low one beside the board
    let others = [&[Edge::Top, Edge::Bottom], &[Edge::Left, Edge::Right]];
    let others = others.map(|edges| arrange_at(extent, signs, width, height, edges));
    let best = others.into_iter().max_by(|a, b| a.scale.total_cmp(&b.scale));
    best.filter(|best| usual.scale < WORTH * best.scale).unwrap_or(usual)
}
/// With signs only along these edges.
fn arrange_at(extent: [f32; 4], signs: &[Sign], width: f32, height: f32, edges: &[Edge]) -> Plan {
    let [left, top, right, bottom] = extent;
    let (wide, tall) = ((right - left).max(0.1), (bottom - top).max(0.1));
    let edge = |sign: &Sign| {
        let far = [sign.y - top, bottom - sign.y, sign.x - left, right - sign.x];
        let nearest = edges.iter().min_by(|a, b| far[**a as usize].total_cmp(&far[**b as usize]));
        nearest.copied().unwrap_or(Edge::Bottom)
    };
    let mut groups: [Vec<usize>; 4] = Default::default();
    for (i, sign) in signs.iter().enumerate() {
        groups[edge(sign) as usize].push(i);
    }
    // of each row, in points
    let mut depth: [Vec<f32>; 4] = Default::default();
    let until = |depth: &[f32], row: usize| depth[..row].iter().map(|d| d + GAP).sum::<f32>();
    let room = |depth: &[f32]| if depth.is_empty() { MARGIN } else { AWAY + until(depth, depth.len()) + MARGIN - GAP };
    // How deep the signs stand decides the scale, and the scale where they stand along the edge, which hardly changes how deep.
    let lay = |edge: Edge, depth: &[Vec<f32>; 4], scale: f32, x: f32, y: f32| {
        let (start, length) = if edge.is_flat() {
            (MARGIN, width - 2.0 * MARGIN)
        } else {
            let above = room(&depth[Edge::Top as usize]);
            (above, height - above - room(&depth[Edge::Bottom as usize]))
        };
        let items: Vec<(f32, f32)> = groups[edge as usize]
            .iter()
            .map(|i| {
                if edge.is_flat() {
                    (x + signs[*i].x * scale - start, signs[*i].w)
                } else {
                    (y + signs[*i].y * scale - start, signs[*i].h)
                }
            })
            .collect();
        settle(&items, length).into_iter().map(|(middle, row)| (middle + start, row)).collect::<Vec<_>>()
    };
    for edge in Edge::ALL {
        for ((_, row), i) in lay(edge, &depth, 1.0, 0.0, 0.0).into_iter().zip(&groups[edge as usize]) {
            let own = &mut depth[edge as usize];
            own.resize(own.len().max(row + 1), 0.0);
            own[row] = own[row].max(if edge.is_flat() { signs[*i].h } else { signs[*i].w });
        }
    }
    let [above, below, before, after] = Edge::ALL.map(|edge| room(&depth[edge as usize]));
    let free = ((width - before - after).max(60.0), (height - above - below).max(60.0));
    let scale = (free.0 / wide).min(free.1 / tall);
    let x = before + (free.0 - wide * scale) / 2.0 - left * scale;
    let y = above + (free.1 - tall * scale) / 2.0 - top * scale;
    let mut stands = vec![Stand { x: 0.0, y: 0.0, edge: Edge::Bottom, out: 0.0 }; signs.len()];
    for edge in Edge::ALL {
        for ((middle, row), i) in lay(edge, &depth, scale, x, y).into_iter().zip(&groups[edge as usize]) {
            let size = if edge.is_flat() { signs[*i].h } else { signs[*i].w };
            let out = AWAY + until(&depth[edge as usize], row) + size / 2.0;
            let along = if edge.is_flat() { (middle - x) / scale } else { (middle - y) / scale };
            let (x, y) = match edge {
                Edge::Top => (along, top),
                Edge::Bottom => (along, bottom),
                Edge::Left => (left, along),
                Edge::Right => (right, along),
            };
            stands[*i] = Stand { x, y, edge, out };
        }
    }
    Plan { scale, x, y, stands }
}

#[cfg(test)]
mod tests {
    use super::*;
    use board::PinSpec;

    #[test]
    fn signs_do_not_cover_each_other_or_leave_the_window() {
        let sign = |x: f32, y: f32| Sign { x, y, w: 150.0, h: 24.0 };
        let signs = [sign(10.0, 39.0), sign(12.0, 39.0), sign(14.0, 39.5), sign(39.0, 5.0), sign(39.0, 6.0), sign(1.0, 20.0)];
        for (width, height) in [(1366.0, 700.0), (900.0, 500.0), (500.0, 700.0)] {
            let plan = arrange([0.0, 0.0, 40.0, 40.0], &signs, width, height);
            let boxes: Vec<[f32; 4]> = plan
                .stands
                .iter()
                .zip(&signs)
                .map(|(stand, sign)| {
                    let [right, down] = stand.edge.out();
                    let (x, y) =
                        (plan.x + stand.x * plan.scale + right * stand.out, plan.y + stand.y * plan.scale + down * stand.out);
                    [x - sign.w / 2.0, y - sign.h / 2.0, x + sign.w / 2.0, y + sign.h / 2.0]
                })
                .collect();
            for (i, a) in boxes.iter().enumerate() {
                assert!(a[0] >= 0.0 && a[1] >= 0.0 && a[2] <= width && a[3] <= height, "{width}x{height}: {a:?}");
                for b in &boxes[i + 1..] {
                    assert!(a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1], "{width}x{height}: {a:?} on {b:?}");
                }
            }
            // the board itself is all in sight
            assert!(
                plan.x >= 0.0 && plan.y >= 0.0 && plan.x + 40.0 * plan.scale <= width && plan.y + 40.0 * plan.scale <= height
            );
        }
    }

    #[test]
    fn in_a_narrow_window_the_board_stays_large() {
        let sign = |x: f32, y: f32| Sign { x, y, w: 180.0, h: 27.0 };
        let signs = [sign(0.5, 10.0), sign(0.5, 20.0), sign(39.5, 12.0), sign(39.5, 30.0)];
        let board = [0.0, 0.0, 40.0, 40.0];
        let wide = arrange(board, &signs, 1200.0, 700.0);
        assert!(wide.stands.iter().all(|stand| !stand.edge.is_flat()), "each beside its connector");
        let narrow = arrange(board, &signs, 480.0, 700.0);
        assert!(narrow.stands.iter().all(|stand| stand.edge.is_flat()));
        assert!(narrow.scale * 40.0 > 400.0, "{} points", narrow.scale * 40.0);
    }

    #[test]
    fn a_schematic_becomes_boxes_with_all_their_pins() {
        let pin = |number: usize| PinSpec { number: number.to_string(), name: String::new(), net: None };
        let part = |name: &str, pins: usize| PartSpec {
            reference: name.into(),
            pins: (1..=pins).map(pin).collect(),
            ..PartSpec::default()
        };
        let drawing = sketch(&BoardSpec { parts: vec![part("R1", 2), part("U1", 48), part("U2", 8)], ..BoardSpec::default() });
        assert_eq!(
            drawing.parts.iter().map(|part| (part.reference.as_str(), part.pads.len())).collect::<Vec<_>>(),
            [("U1", 48), ("U2", 8), ("R1", 2)]
        );
        for part in &drawing.parts {
            let [left, top, right, bottom] = part.bounds;
            assert!(left > 0.0 && top > 0.0 && right < drawing.width && bottom < drawing.height, "{part:?}");
        }
    }
}
