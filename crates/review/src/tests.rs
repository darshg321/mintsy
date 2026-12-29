use crate::maker::{Case, Of, Range, Standing};
use crate::{Area, Board, Decision, Maker, Review, Verdict, Wish, review};
use kicad::layout::Layout;
use std::path::{Path, PathBuf};

mod areas;
mod limits;
mod physics;
mod praise;

fn makers() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../library/makers")
}

fn maker(name: &str) -> Maker {
    crate::maker::find(name, &[makers()]).unwrap()
}

/// A board of two layers, 40 by 30 mm, with this on it.
fn board(items: &str) -> Board {
    let text = format!(
        r#"(kicad_pcb (version 20241229) (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)
        (5 "F.SilkS" user) (7 "B.SilkS" user) (1 "F.Mask" user) (3 "B.Mask" user) (25 "Edge.Cuts" user) (31 "F.CrtYd" user))
        (net 0 "") (net 1 "GND") (net 2 "A") (net 3 "B")
        (gr_rect (start 0 0) (end 40 30) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts")) {items})"#
    );
    Board::new("test", Layout::parse(&text).unwrap())
}

fn judged(items: &str, by: &str) -> Review {
    review(&board(items), &maker(by), &Wish::default())
}

/// Verdict of a rule, the number it found and how many places.
fn of(review: &Review, rule: &str) -> Option<(Verdict, Option<Standing>, f64, usize)> {
    let remark = review.remarks.iter().find(|remark| remark.rule == rule)?;
    Some((remark.verdict, remark.standing, remark.found.as_ref().map_or(f64::NAN, |own| own.value), remark.count))
}

fn track(x: f64, width: f64, net: u32) -> String {
    format!(r#"(segment (start {x} 5) (end {x} 20) (width {width}) (layer "F.Cu") (net {net}))"#)
}

fn via(x: f64, y: f64, size: f64, drill: f64, net: u32) -> String {
    format!(r#"(via (at {x} {y}) (size {size}) (drill {drill}) (layers "F.Cu" "B.Cu") (net {net}))"#)
}

#[test]
fn the_files_of_the_makers_are_right() {
    let known = crate::maker::known(&[makers()]);
    let names: Vec<&str> = known.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["jlcpcb", "pcbway"]);
    for name in names {
        let maker = maker(name);
        assert!(maker.limits.iter().all(|limit| !limit.quote.is_empty()));
        for layers in [2, 4, 6, 8] {
            let case = |is_inner, copper| Case { layers, copper, is_inner, thickness: 1.6, drill: 0.3 };
            for of in [Of::Track, Of::Gap, Of::Drill, Of::RingVia, Of::RingPad, Of::MaskWeb, Of::SilkLine, Of::Edge, Of::HolesPad]
            {
                assert!(maker.limit(of, &case(false, 1.0)).is_some(), "{name}: {of:?} on {layers} layers");
            }
            for (is_inner, copper) in [(true, 0.5), (true, 1.0), (false, 2.0)] {
                assert!(maker.limit(Of::Gap, &case(is_inner, copper)).is_some(), "{name}: gap on {layers} layers, {copper} oz");
            }
            if layers > 2 {
                assert!(maker.stackups.iter().any(|own| own.layers == layers) || name == "jlcpcb" && layers == 8);
            }
        }
    }
}

#[test]
fn mistakes_in_a_file_are_explained() {
    let file = |limit: &str| format!("name = \"X\"\n[[page]]\nid = \"a\"\ntitle = \"\"\nurl = \"\"\nread = \"\"\n{limit}");
    let error = |limit: &str| format!("{:#}", Maker::parse(&file(limit)).unwrap_err());
    assert!(error("[[limit]]\nof = \"track\"\nleast = 0.1\npage = \"b\"\nquote = \"\"").contains("id 'b'"));
    assert!(error("[[limit]]\nof = \"track\"\npage = \"a\"\nquote = \"\"").contains("no number"));
    assert!(error("[[limit]]\nof = \"track\"\nleast = 0.2\nnormal = 0.1\npage = \"a\"\nquote = \"\"").contains("wrong order"));
    assert!(error("[[limit]]\nof = \"trak\"\nleast = 0.2\npage = \"a\"\nquote = \"\"").contains("trak"));
    assert!(
        error("[[limit]]\nof = \"track\"\nwhen = { layers = \"many\" }\nleast = 0.2\npage = \"a\"\nquote = \"\"")
            .contains("many")
    );
}

#[test]
fn ranges() {
    let holds = |range: &str, value: f64| Range::parse(range).unwrap().holds(value);
    assert!(holds("2", 2.0) && !holds("2", 3.0) && holds("1-2", 1.0) && !holds("1-2", 2.5));
    assert!(holds(">=4", 4.0) && !holds(">4", 4.0) && holds("<0.3", 0.25) && !holds("<0.3", 0.3) && holds("<=0.3", 0.3));
    assert!(Range::parse("a few").is_none());
}

/// A real board of the tests of the crate `kicad`, one track of which is missing.
#[test]
fn a_net_in_pieces_cannot_be_ordered() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kicad/tests/files/kicad9/board.kicad_pcb");
    let loaded = kicad::load_with(&file, kicad::Source::Schematic, &kicad::Changes::default()).unwrap();
    let mut whole = Board::with("board", Layout::load(&file).unwrap(), &loaded);
    assert_eq!(whole.in_pieces.len(), loaded.copper.opens);
    whole.in_pieces.clear();
    assert_eq!(of(&review(&whole, &maker("jlcpcb"), &Wish::default()), "not-connected"), None);
    whole
        .in_pieces
        .push(("/A".into(), "/A is one net in the schematic, but the copper leaves it in 2 pieces: U1.1 | U2.1".into()));
    let review = review(&whole, &maker("jlcpcb"), &Wish::default());
    let own = review.remarks.iter().find(|remark| remark.rule == "not-connected").unwrap();
    assert!(own.verdict <= Verdict::Worth && own.reason.contains("in 2 pieces"));
}

#[test]
fn a_plain_board_can_be_ordered() {
    let review = judged(&(track(5.0, 0.25, 2) + &track(6.0, 0.25, 3) + &via(10.0, 10.0, 0.6, 0.3, 1)), "jlcpcb");
    assert_eq!(
        review.decision,
        Decision::Ready,
        "{:#?}",
        review.remarks.iter().filter(|r| r.verdict < Verdict::Fine).collect::<Vec<_>>()
    );
    assert_eq!(of(&review, "track-width"), Some((Verdict::Fine, Some(Standing::Fine), 0.25, 0)));
}

#[test]
fn a_stackup_need_not_add_up_exactly() {
    let maker = maker("jlcpcb");
    let limit =
        |of: Of, layers: usize| maker.limit(of, &Case { layers, copper: 1.0, thickness: 1.6, ..Case::default() }).unwrap();
    let standing = |value: f64| limit(Of::Thickness, 10).judge(value).0;
    assert_eq!([standing(1.711), standing(1.45), standing(0.72)], [Standing::Fine; 3], "within a tenth, or 0.1 mm");
    assert_eq!([standing(1.38), standing(0.2), standing(3.0)], [Standing::Order, Standing::Refused, Standing::Refused]);
    assert_eq!(limit(Of::CopperOuter, 2).judge(1.5).0, Standing::Order, "the order says 1 or 2 oz, not the file");
    assert_eq!(limit(Of::CopperOuter, 2).judge(6.0).0, Standing::Refused, "more than any that is offered");
    let mut odd = board("");
    odd.layout.thickness = Some(1.38);
    let whole = review(&odd, &maker, &Wish::default());
    let remark = whole.remarks.iter().find(|remark| remark.rule == "board-thickness").unwrap();
    assert!(!remark.reason.contains("Places"), "{}", remark.reason);
}

#[test]
fn widths_and_gaps_that_cannot_be_made() {
    // 0.07 mm wide, and 0.065 mm of air to the next one
    let items = track(5.0, 0.07, 2) + &track(5.2, 0.2, 3) + &track(9.0, 0.2, 1);
    let review = judged(&items, "jlcpcb");
    assert_eq!(of(&review, "track-width"), Some((Verdict::Serious, Some(Standing::Refused), 0.07, 1)));
    let (verdict, _, gap, count) = of(&review, "copper-gap").unwrap();
    assert!(verdict == Verdict::Serious && (gap - 0.065).abs() < 1e-6 && count == 1, "{gap} {count}");
    assert_eq!(review.decision, Decision::DoNotOrder);
    let little = judged(&track(5.0, 0.09, 2), "jlcpcb");
    assert_eq!(of(&little, "track-width").unwrap().1, Some(Standing::Risky), "a tenth below what is stated");
    assert_eq!(little.decision, Decision::WithRisks);
    // the same net may be as near as it likes
    assert_eq!(of(&judged(&(track(5.0, 0.2, 2) + &track(5.21, 0.2, 2)), "jlcpcb"), "copper-gap"), None);
}

#[test]
fn what_costs_extra_differs_between_makers() {
    let items = track(5.0, 0.12, 2) + &via(10.0, 10.0, 0.4, 0.2, 1);
    let jlc = judged(&items, "jlcpcb");
    let pcbway = judged(&items, "pcbway");
    assert_eq!(of(&jlc, "track-width").unwrap().1, Some(Standing::Fine));
    assert_eq!(of(&pcbway, "track-width").unwrap().1, Some(Standing::Extra), "below 5 mil");
    assert_eq!(of(&jlc, "via-size").unwrap().1, Some(Standing::Extra), "0.2 mm holes in vias below 0.45 mm");
    assert_eq!(jlc.decision, Decision::Ready, "money alone is no risk");
}

#[test]
fn holes_beside_each_other_and_beside_copper() {
    let near = judged(&(via(10.0, 10.0, 0.5, 0.3, 1) + &via(10.45, 10.0, 0.5, 0.3, 1)), "jlcpcb");
    let (verdict, _, wall, _) = of(&near, "via-hole-gap").unwrap();
    assert!(verdict == Verdict::Minor && (wall - 0.15).abs() < 1e-6, "a wall that breaks joins GND with GND");
    let nets = judged(&(via(10.0, 10.0, 0.4, 0.3, 1) + &via(10.45, 10.0, 0.4, 0.3, 2)), "jlcpcb");
    assert_eq!(of(&nets, "via-hole-gap").unwrap().1, Some(Standing::Asks));
    // the ring is 0.1 mm, the track 0.05 mm from it
    let track = r#"(segment (start 10.45 5) (end 10.45 20) (width 0.2) (layer "B.Cu") (net 2))"#;
    let beside = judged(&(via(10.0, 10.0, 0.5, 0.3, 1) + track), "jlcpcb");
    let (_, _, gap, _) = of(&beside, "via-hole-copper").unwrap();
    assert!((gap - 0.2).abs() < 1e-6, "0.45 less half a track and half a hole");
}

#[test]
fn rings_of_pads_with_moved_holes() {
    let pad = |drill: &str| {
        format!(
            r#"(footprint "L:J" (layer "F.Cu") (at 20 15 30) (property "Reference" "J1" (at 0 0 0) (layer "F.Fab")) (attr through_hole)
            (pad "1" thru_hole rect (at 0 0 30) (size 1.6 2) (drill {drill}) (layers "*.Cu" "*.Mask") (net 1 "GND")))"#
        )
    };
    let ring = |drill: &str| of(&judged(&pad(drill), "jlcpcb"), "pad-ring").unwrap().2;
    assert!((ring("1") - 0.3).abs() < 0.001, "the narrower side counts, turned or not");
    assert!((ring("1 (offset 0.2 0)") - 0.1).abs() < 0.005);
    assert!((ring("oval 0.8 1.5") - 0.25).abs() < 0.005, "a slot reaches further along");
    let verdict = |drill: &str| of(&judged(&pad(drill), "jlcpcb"), "pad-ring").unwrap().0;
    assert_eq!([verdict("1 (offset 0.2 0)"), verdict("1 (offset 0.28 0)")], [Verdict::Worth, Verdict::Serious]);
}

/// Two pads on two nets with this gap between their copper and this margin of the mask.
fn two_pads(gap: f64, margin: f64) -> String {
    let at = 0.5 + gap;
    format!(
        r#"(footprint "L:U" (layer "F.Cu") (at 20 15) (property "Reference" "U1" (at 0 -2 0) (layer "F.SilkS")
        (effects (font (size 1 1) (thickness 0.15)))) (attr smd) (solder_mask_margin {margin})
        (pad "1" smd rect (at 0 0) (size 0.5 1) (layers "F.Cu" "F.Mask" "F.Paste") (net 2 "A"))
        (pad "2" smd rect (at {at} 0) (size 0.5 1) (layers "F.Cu" "F.Mask" "F.Paste") (net 3 "B")))"#
    )
}

#[test]
fn mask_between_pads() {
    let web = |gap, margin| of(&judged(&two_pads(gap, margin), "jlcpcb"), "mask-web");
    assert_eq!(web(0.3, 0.0), None, "wide enough not to be measured");
    let (verdict, standing, width, _) = web(0.2, 0.07).unwrap();
    assert!(verdict == Verdict::Minor && standing == Some(Standing::Poor) && (width - 0.06).abs() < 1e-6);
}

#[test]
fn copper_at_the_edge_but_not_half_holes() {
    let near = |x: f64, net: u32| {
        let track = format!(r#"(segment (start {x} 5) (end {x} 20) (width 0.3) (layer "F.Cu") (net {net}))"#);
        of(&judged(&track, "jlcpcb"), "copper-edge").map(|(verdict, _, gap, _)| (verdict, (gap * 1e3).round()))
    };
    assert_eq!(near(0.3, 2), Some((Verdict::Minor, 150.0)), "more than half of it stays wherever the mill goes");
    assert_eq!(near(0.2, 2), Some((Verdict::Worth, 50.0)), "half of the track stays when 0.15 mm are cut from its side");
    assert_eq!(near(0.16, 2), Some((Verdict::Serious, 10.0)));
    assert_eq!(near(0.2, 1), None, "ground at the edge joins nothing");
    let half = r#"(footprint "L:M" (layer "F.Cu") (at 0 15) (attr through_hole)
        (pad "1" thru_hole circle (at 0 0) (size 1 1) (drill 0.6) (layers "*.Cu" "*.Mask") (net 1 "GND")))"#;
    let review = judged(half, "jlcpcb");
    assert_eq!(of(&review, "copper-edge"), None);
    let (verdict, standing, ..) = of(&review, "half-holes").unwrap();
    assert_eq!((verdict, standing), (Verdict::Minor, Some(Standing::Extra)));
}

#[test]
fn a_via_in_a_small_pad_drinks_its_solder() {
    let pads = two_pads(0.3, 0.0);
    let inside = judged(&(pads.clone() + &via(20.0, 15.0, 0.5, 0.3, 2)), "jlcpcb");
    let (verdict, _, share, count) = of(&inside, "via-in-pad").unwrap();
    // 0.0707 mm2 of hole through 1.6 mm, against 0.5 mm2 of paste 0.12 mm high, half of it metal
    assert!(verdict == Verdict::Worth && count == 1 && (share - 3.77).abs() < 0.05, "{share}");
    assert_eq!(of(&judged(&(pads.clone() + &via(20.0, 16.5, 0.5, 0.3, 2)), "jlcpcb"), "via-in-pad"), None);
    let filled = r#"(via (at 20 15) (size 0.5) (drill 0.3) (layers "F.Cu" "B.Cu") (filling yes) (capping yes) (net 2))"#;
    assert_eq!(of(&judged(&(pads + filled), "jlcpcb"), "via-in-pad"), None);
}

#[test]
fn chips_without_a_mark_for_their_direction() {
    let chip = |print: &str| {
        let pad = |number: u32, x: f64, y: f64, name: &str| {
            format!(
                r#"(pad "{number}" smd rect (at {x} {y}) (size 1 0.5) (layers "F.Cu" "F.Mask" "F.Paste") (pinfunction "{name}"))"#
            )
        };
        let pads =
            [pad(1, -2.0, -0.6, "VCC"), pad(2, -2.0, 0.6, "IN"), pad(3, 2.0, 0.6, "OUT"), pad(4, 2.0, -0.6, "GND")].concat();
        format!(
            r#"(footprint "L:SOIC-4" (layer "F.Cu") (at 20 15) (property "Reference" "U1" (at 0 -9 0) (layer "F.Fab")) (attr smd) {pads} {print})"#
        )
    };
    let line = |y: f64, from: f64| {
        format!(r#"(fp_line (start {from} {y}) (end 1 {y}) (stroke (width 0.15) (type solid)) (layer "F.SilkS"))"#)
    };
    let marked = |print: &str| of(&judged(&chip(print), "jlcpcb"), "no-orientation-mark").is_none();
    assert!(!marked(""), "nothing printed");
    assert!(!marked(&(line(-1.5, -1.0) + &line(1.5, -1.0))), "the same after half a turn");
    assert!(marked(&(line(-1.5, -2.5) + &line(1.5, -1.0))), "one line is longer");
}

#[test]
fn how_a_place_is_written() {
    let place = |parts: &[&str], nets: &[&str], x: f64, layer: &str| {
        let list = |names: &[&str]| names.iter().map(ToString::to_string).collect();
        crate::Place { x, y: x, layer: layer.into(), parts: list(parts), nets: list(nets), value: None }.to_string()
    };
    assert_eq!(place(&["U1.2"], &["SCL", "SDA"], 1.25, "F.Cu"), "U1.2 (SCL, SDA) at 1.2, 1.2 on F.Cu");
    assert_eq!(place(&["R1", "R2"], &["GND"], 3.0, ""), "R1 and R2 at 3.0, 3.0");
    assert_eq!((place(&[], &["GND"], 0.0, "In1.Cu"), place(&[], &[], 0.0, "")), ("GND In1.Cu".into(), String::new()));
}

#[test]
fn a_fault_in_one_area_still_stops_the_order() {
    let wish = Wish { areas: vec![Area::Making] };
    let review = review(&board(&track(5.0, 0.05, 2)), &maker("jlcpcb"), &wish);
    assert_eq!(review.decision, Decision::DoNotOrder);
}

#[test]
fn only_the_areas_that_are_asked_for() {
    let wish = Wish { areas: vec![Area::Assembly] };
    let review = review(&board(&two_pads(0.05, 0.0)), &maker("jlcpcb"), &wish);
    assert!(!review.remarks.is_empty() && review.remarks.iter().all(|remark| remark.area == Area::Assembly));
    // it says what it looked at and gives no verdict on the board
    assert_eq!(review.decision, Decision::Partial);
    assert!(review.headline.starts_with("Only looked at assembly") && !review.headline.contains("order"), "{}", review.headline);
    assert!(review.not_judged.iter().any(|line| line.contains("whether the board can be ordered")));
}

#[test]
fn the_reports_hold_every_remark() {
    let mut own = judged(&(track(5.0, 0.07, 2) + &two_pads(0.2, 0.07)), "jlcpcb");
    own.board = "a <b> & \"c\"".into();
    let (page, text) = (crate::html(&own), crate::markdown(&own));
    assert!(page.contains("a &lt;b&gt; &amp;") && !page.contains("<b> &") && !page.contains("http-equiv"));
    for remark in &own.remarks {
        assert!(text.contains(&remark.title), "{}", remark.title);
        assert_eq!(page.matches("<details").count(), own.remarks.len());
    }
    let short = crate::text(&own, false);
    assert!(short.starts_with("a <b> & \"c\" for JLCPCB\nDo not order it like this: narrowest track: 0.07 mm at A"), "{short}");
}
