//! The mask and the print.
use super::{Check, Sample, copper};
use crate::maker::Of;
use crate::pieces::{Grid, What};
use crate::{Area, Board, Place, Remark, Verdict};
use kicad::layout::{NetId, Pad, Shape, Sheet, TextKind};

/// Lines of print below this width in millimetres may not show at all.
const PALE: f64 = 0.1;

/// An opening in the mask: the copper it frees, grown by a margin.
struct Opening<'a> {
    shape: Shape,
    margin: f64,
    net: Option<NetId>,
    pad: Option<(usize, &'a Pad)>,
}

pub fn look(check: &mut Check) {
    let sides = [0, 1].map(|side| openings(check, side));
    webs(check, &sides);
    next_to_copper(check, &sides);
    print(check, &sides);
}

fn openings<'a>(check: &Check<'a>, side: usize) -> Vec<Opening<'a>> {
    let board = check.board;
    let layer = board.side_layer(side);
    let pads = board.layout.pads.iter().enumerate().filter(|(_, pad)| pad.mask[side]);
    let mut all: Vec<Opening> = pads
        .flat_map(|(index, pad)| {
            pad.shapes.iter().map(move |shape| Opening {
                shape: shape.clone(),
                margin: pad.mask_margin,
                net: pad.net.or_else(|| below(board, side, pad)),
                pad: Some((index, pad)),
            })
        })
        .collect();
    let vias = board.vias().iter().filter(|via| !via.tented[side] && (via.from == layer || via.to == layer));
    all.extend(vias.map(|via| Opening { shape: via.shape(), margin: board.layout.mask_margin, net: via.net, pad: None }));
    all
}

/// The net of the copper that an opening without copper of its own is made for: footprints with odd pads draw their openings apart.
fn below(board: &Board, side: usize, opening: &Pad) -> Option<NetId> {
    let layer = board.side_layer(side);
    let pads = board.layout.pads_of(opening.part).iter().filter(|pad| pad.is_on(layer) && pad.net.is_some());
    let mut meets = pads.filter(|pad| pad.shapes.iter().any(|copper| opening.shapes.iter().any(|own| own.touches(copper, 0.0))));
    meets.next()?.net
}

fn webs(check: &mut Check, sides: &[Vec<Opening>; 2]) {
    let mut samples = Vec::new();
    for (side, openings) in sides.iter().enumerate() {
        let layer = check.board.side_layer(side);
        let case = check.case(layer);
        let Some(reach) = check.reach(Of::MaskWeb, &case) else { continue };
        let grid = Grid::new(openings.iter().map(|opening| opening.shape.bounds).collect());
        let widest = openings.iter().map(|opening| opening.margin).fold(0.0, f64::max);
        for (index, one) in openings.iter().enumerate() {
            let far = reach + one.margin.max(0.0) + widest;
            for other in grid.near(&one.shape.bounds, far).into_iter().filter(|other| *other > index) {
                let other = &openings[other];
                // solder that joins one net harms nobody
                if one.net == other.net && one.net.is_some() || is_unused(one) && is_unused(other) {
                    continue;
                }
                if [one, other].iter().any(|own| own.pad.is_some_and(|(_, pad)| check.board.layout.part_of(pad).may_bridge_mask))
                {
                    continue;
                }
                let Some((gap, at)) = one.shape.gap(&other.shape, far).filter(|(gap, _)| *gap > 0.0) else { continue };
                let web = (gap - one.margin - other.margin).max(0.0);
                let names = [one, other].into_iter().filter_map(|own| own.pad.map(|(_, pad)| check.board.pad_name(pad)));
                let nets = [one, other].into_iter().filter_map(|own| check.board.net(own.net));
                let place =
                    Place { layer: check.board.layer_name(layer), parts: names.collect(), nets: nets.collect(), ..Place::at(at) };
                samples.push(Sample::new(web, place, case));
            }
        }
    }
    check.judge(Of::MaskWeb, samples);
}

/// Pads without a net and pads of holes: a bridge between them does nothing.
fn is_unused(opening: &Opening) -> bool {
    opening.net.is_none()
}

/// Copper of another net that an opening nearly or really lays bare.
fn next_to_copper(check: &mut Check, sides: &[Vec<Opening>; 2]) {
    let (mut samples, mut bared) = (Vec::new(), Vec::new());
    let pieces = &check.board.pieces;
    for (side, openings) in sides.iter().enumerate() {
        let layer = check.board.side_layer(side);
        let case = check.case(layer);
        let Some(reach) = check.reach(Of::MaskTrack, &case) else { continue };
        for opening in openings {
            let far = reach + opening.margin.max(0.0);
            // drawn apart from the copper it belongs to: then nobody else says what lies in it
            let is_apart = opening.net.is_some() && opening.pad.is_some_and(|(_, pad)| !pad.is_on(layer));
            let near = pieces.near(layer, &opening.shape.bounds, far).map(|index| &pieces.all[index]);
            // pads have openings of their own, their webs are measured above
            for piece in near.filter(|piece| matches!(piece.what, What::Track(_) | What::Via(_) | What::Zone(_))) {
                if piece.net == opening.net {
                    continue;
                }
                let Some((gap, at)) = opening.shape.gap(&piece.shape, far).filter(|(gap, _)| *gap > 0.0 || is_apart) else {
                    continue;
                };
                let mut place = copper::between(check, piece, piece, at);
                place.nets = [opening.net, piece.net].into_iter().filter_map(|net| check.board.net(net)).collect();
                place.parts = opening.pad.iter().map(|(_, pad)| check.board.pad_name(pad)).collect();
                if gap - opening.margin < -0.005 {
                    bared.push(place);
                } else {
                    samples.push(Sample::new((gap - opening.margin).max(0.0), place, case));
                }
            }
        }
    }
    if !bared.is_empty() {
        let title = format!("Openings in the mask that lay copper of another net bare: {}", bared.len());
        let why = "Solder can run from the pad onto it; what is bare beside a soldered pad is a short waiting to happen.";
        let remark = Remark::new("mask-bares-copper", Area::Making, Verdict::Worth, title, why);
        check.out.push(remark.improve("Make the openings smaller, or move the copper away.").places(bared));
    }
    check.judge(Of::MaskTrack, samples);
}

fn print(check: &mut Check, sides: &[Vec<Opening>; 2]) {
    let board = check.board;
    let (mut lines, mut heights, mut near) = (Vec::new(), Vec::new(), Vec::new());
    let name = |part: Option<usize>| part.map(|part| board.part_name(&board.layout.parts[part])).into_iter().collect::<Vec<_>>();
    for (side, openings) in sides.iter().enumerate() {
        let on = Sheet::Silk(side);
        let layer = format!("{}.SilkS", board.side_name(side));
        let case = check.case(board.side_layer(side));
        let place = |at, part| Place { layer: layer.clone(), parts: name(part), ..Place::at(at) };
        for text in board.layout.texts.iter().filter(|text| text.on == on && !text.text.trim().is_empty()) {
            heights.push(Sample::new(text.height, place(text.at, text.part), case));
            if !text.is_outline_font {
                lines.push(Sample::new(text.thickness, place(text.at, text.part), case));
            }
        }
        // the makers' limit is about letters; thin lines of an outline are printed, only paler
        let drawn = board.drawn_on(on).filter(|(_, drawn)| !drawn.shape.is_filled() && drawn.width > 0.0 && drawn.width < PALE);
        lines.extend(drawn.map(|(_, drawn)| Sample::new(drawn.width, place(drawn.shape.points()[0], drawn.part), case)));
        let Some(reach) = check.reach(Of::SilkPad, &case) else { continue };
        // only what is soldered: print over a covered via is normal
        let soldered: Vec<&Opening> = openings.iter().filter(|opening| opening.pad.is_some()).collect();
        let grid = Grid::new(soldered.iter().map(|opening| opening.shape.bounds).collect());
        let texts = board.layout.texts.iter().filter(|text| text.on == on && !text.is_outline_font);
        // Letters as a whole: their strokes are one thing to move. Lines around a part lose a piece and nothing with it.
        let texts = texts.filter(|text| text.what != TextKind::Value);
        let texts = texts.map(|text| (text.part, text.strokes.iter().collect::<Vec<_>>()));
        for (part, strokes) in texts {
            let mut nearest: Option<(f64, Place)> = None;
            for stroke in strokes {
                for opening in grid.near(&stroke.bounds, reach + 0.2) {
                    let opening = soldered[opening];
                    let Some((gap, at)) = stroke.gap(&opening.shape, reach + opening.margin.max(0.0)) else { continue };
                    let gap = (gap - opening.margin).max(0.0);
                    if nearest.as_ref().is_none_or(|(least, _)| gap < *least) {
                        let mut own = place(at, part);
                        own.parts.extend(opening.pad.map(|(_, pad)| board.pad_name(pad)));
                        nearest = Some((gap, own));
                    }
                }
            }
            if let Some((value, place)) = nearest {
                near.push(Sample::new(value, place, case));
            }
        }
    }
    check.judge(Of::SilkLine, lines);
    check.judge(Of::SilkHeight, heights);
    check.judge(Of::SilkPad, near);
}
