//! The board as a whole, and special work it needs.
use super::{Check, Sample, capital, holes};
use crate::maker::{Cost, Of, Process, Special, Standing};
use crate::{Area, Place, Remark, Verdict};
use kicad::layout::ViaKind;

pub fn look(check: &mut Check) {
    let board = check.board;
    let case = check.case(0);
    let one = |value: f64| vec![Sample { value, place: Place::default(), case }];
    check.judge(Of::Layers, one(board.layers() as f64));
    outline(check);
    small_gaps(check);
    if let Some([short, long]) = board.sides() {
        check.judge(Of::BoardSideShort, one(short));
        check.judge(Of::BoardSideLong, one(long));
    }
    check.judge(Of::Thickness, one(board.thickness()));
    check.judge(Of::ThicknessForLayers, one(board.thickness()));
    for of in [Of::CopperOuter, Of::CopperInner] {
        let layers = (0..board.layers()).filter(|layer| board.is_outer(*layer) == (of == Of::CopperOuter));
        let sample = |layer| Sample {
            value: board.ounces(layer),
            place: Place { layer: board.layer_name(layer), ..Place::default() },
            case: check.case(layer),
        };
        let weights = layers.map(sample).collect();
        check.judge(of, weights);
    }
    special(check);
}

fn outline(check: &mut Check) {
    let layout = &check.board.layout;
    if layout.outline.is_empty() && layout.loose_edges.is_empty() {
        let why = "Without a line on the layer Edge.Cuts no maker knows its shape.";
        let remark = Remark::new("no-outline", Area::Making, Verdict::Serious, "The board has no outline", why);
        check.out.push(remark.improve("Draw the edge of the board on Edge.Cuts."));
    } else if !layout.loose_edges.is_empty() {
        let verdict = if layout.outline.is_empty() { Verdict::Serious } else { Verdict::Worth };
        let ends = layout.loose_edges.iter().filter_map(|line| line.first());
        let places = ends.map(|end| Place { layer: "Edge.Cuts".into(), ..Place::at(*end) }).collect();
        let why = "The maker mills along closed lines; what a loose line means is a guess.";
        let remark = Remark::new("open-outline", Area::Making, verdict, "Lines on the edge layer do not close", why);
        check.out.push(remark.improve("Close the outline, or move the line to another layer.").places(places));
    }
}

/// Ends that miss each other by a hair.
fn small_gaps(check: &mut Check) {
    if check.board.layout.nearly_closed > 0 {
        let title = "The edge of the board has gaps of up to 0.25 mm";
        let why = "KiCad calls such an outline malformed. Makers usually close it, some ask first.";
        let remark = Remark::new("outline-gaps", Area::Making, Verdict::Minor, title, why);
        check.out.push(remark.improve("Let the lines end on each other: KiCad's tool Heal Shapes does it."));
    }
}

fn special(check: &mut Check) {
    let board = check.board;
    let place = |via: &kicad::layout::Via| Place {
        nets: board.net(via.net).into_iter().collect(),
        layer: format!("{} to {}", board.layer_name(via.from), board.layer_name(via.to)),
        ..Place::at(via.at)
    };
    let blind: Vec<Place> = board.vias().iter().filter(|via| via.kind != ViaKind::Through).map(place).collect();
    if !blind.is_empty() {
        let title = format!("{} vias do not go through the whole board", blind.len());
        work(check, Special::BlindVias, "blind-vias", &title, blind);
    }
    let half = holes::half(board).into_iter();
    let half: Vec<Place> = half.map(|(pad, hole)| Place { parts: vec![board.pad_name(pad)], ..Place::at(hole.at) }).collect();
    if !half.is_empty() {
        let title = format!("{} plated holes are cut by the edge", half.len());
        work(check, Special::Castellated, "half-holes", &title, half);
    }
    if board.layout.plated_edge {
        work(check, Special::PlatedEdge, "plated-edge", "The edge of the board is to be plated", Vec::new());
    }
    if board.layout.impedance_controlled == Some(true) {
        work(check, Special::Impedance, "impedance-order", "The stackup asks for controlled impedance", Vec::new());
    }
}

/// One remark about special work: what it costs at this maker.
pub(super) fn work(check: &mut Check, of: Special, rule: &'static str, title: &str, places: Vec<Place>) {
    let maker = &check.maker.name;
    let Some(process) = check.maker.process(of, &check.case(0)) else {
        let why = format!("The pages of {maker} read for this review do not say whether they do it; ask before ordering.");
        check.out.push(Remark::new(rule, Area::Making, Verdict::Worth, title, why).places(places));
        return;
    };
    let (verdict, standing, mut why) = match (process.cost, too_small(check, process)) {
        (Cost::No, _) => (Verdict::Serious, Standing::Refused, format!("{maker} does not offer this for such a board.")),
        (_, Some(why)) => (Verdict::Serious, Standing::Refused, why),
        (Cost::Extra, _) => (Verdict::Minor, Standing::Extra, format!("{maker} does it as special work, at extra cost.")),
        (Cost::None, _) => (Verdict::Fine, Standing::Fine, format!("{maker} does it without extra cost.")),
    };
    if !process.note.is_empty() {
        why = format!("{why} {}", process.note);
    }
    let source = format!("{}: \"{}\"", check.maker.source(&process.page), process.quote);
    let mut remark = Remark::new(rule, Area::Making, verdict, capital(title), why).source(source).places(places);
    remark.standing = Some(standing);
    check.out.push(remark);
}

fn too_small(check: &Check, process: &Process) -> Option<String> {
    let maker = &check.maker.name;
    let [short, _] = check.board.sides()?;
    if let Some(least) = process.least_side.filter(|least| short < *least) {
        return Some(format!(
            "{maker} does this only on boards of at least {least} mm on each side; this one has {short:.1} mm."
        ));
    }
    let thickness = check.board.thickness();
    let least = process.least_thickness.filter(|least| thickness < *least)?;
    Some(format!("{maker} does this only on boards of at least {least} mm thickness; this one has {thickness} mm."))
}
