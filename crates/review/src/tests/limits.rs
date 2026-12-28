//! What a maker does with a board beyond his limits, and where a number beyond a limit does no harm.
use super::{Verdict, board, judged, maker, of, track};
use crate::maker::Standing;
use crate::{Decision, Remark, Review, Wish, review};

fn remark<'a>(review: &'a Review, rule: &str) -> &'a Remark {
    review.remarks.iter().find(|remark| remark.rule == rule).unwrap_or_else(|| panic!("no {rule}"))
}

/// The net tie of the Bitaxe Gamma: `KiCad` was not told, but a drawn rectangle joins its pads, which are 0.06 mm apart.
fn tie(reference: &str, joined: bool) -> String {
    let copper = if joined {
        r#"(fp_rect (start -0.1705 -0.135) (end -0.1005 0.115) (stroke (width 0.0001) (type solid)) (fill yes) (layer "F.Cu"))"#
    } else {
        ""
    };
    format!(
        r#"(footprint "own:NetTie" (layer "F.Cu") (at 20 15) (property "Reference" "{reference}" (at 0 1 0) (layer "F.Fab")) (attr smd) {copper}
        (pad "1" smd rect (at -0.29 -0.01) (size 0.25 0.25) (layers "F.Cu") (net 1 "GND"))
        (pad "2" smd rect (at 0.02 -0.01) (size 0.25 0.25) (layers "F.Cu") (net 2 "A")))"#
    )
}

#[test]
fn a_net_tie_is_no_gap() {
    let gap = |items: &str| of(&judged(items, "jlcpcb"), "copper-gap").map(|(verdict, ..)| verdict);
    let ends = r#"(segment (start 10 14.99) (end 19.71 14.99) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 20.02 14.99) (end 30 14.99) (width 0.25) (layer "F.Cu") (net 2))"#;
    assert_eq!(gap(&(tie("T1", true) + ends)), None, "the footprint joins its nets here on purpose");
    assert_eq!(gap(&tie("T1", false)), Some(Verdict::Serious), "without the copper it is a gap of 0.06 mm");
    assert_eq!(gap(&tie("R1", true)), Some(Verdict::Serious), "a resistor joins nothing");
    let touch = |items: &str| of(&judged(items, "jlcpcb"), "nets-touch").map(|(verdict, ..)| verdict);
    assert_eq!(
        (touch(&tie("T1", true)), touch(&tie("R1", true))),
        (None, Some(Verdict::Serious)),
        "copper across a resistor is a short"
    );
    let through = r#"(segment (start 19.86 10) (end 19.86 20) (width 0.2) (layer "F.Cu") (net 3))"#;
    assert_eq!(touch(&(tie("T1", true) + through)), Some(Verdict::Serious), "a third net through the tie");
    // the same two nets are two again elsewhere, and a third net beside the tie is no part of it
    let elsewhere = track(5.0, 0.2, 1) + &track(5.25, 0.2, 2);
    assert_eq!(gap(&(tie("T1", true) + &elsewhere)), Some(Verdict::Serious));
    let beside = r#"(segment (start 15 15.255) (end 25 15.255) (width 0.2) (layer "F.Cu") (net 3))"#;
    assert_eq!(gap(&(tie("T1", true) + beside)), Some(Verdict::Serious), "0.04 mm to the net B");
}

/// Four layers with this much copper outside, in millimetres.
fn weighing(outside: f64) -> Review {
    let mut own = board("");
    let sheet = |name: &str, kind: &str, mm: f64| format!(r#"(layer "{name}" (type "{kind}") (thickness {mm}))"#);
    let stackup =
        [sheet("F.Cu", "copper", outside), sheet("dielectric 1", "core", 1.5), sheet("B.Cu", "copper", outside)].concat();
    let text = format!(
        r#"(kicad_pcb (version 20241229) (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (25 "Edge.Cuts" user))
        (setup (stackup {stackup})) (net 0 "") (gr_rect (start 0 0) (end 40 30) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts")))"#
    );
    own.layout = kicad::layout::Layout::parse(&text).unwrap();
    review(&crate::Board::new("test", own.layout), &maker("jlcpcb"), &Wish::default())
}

#[test]
fn the_order_decides_the_copper_not_the_file() {
    let thin = weighing(0.02);
    let own = remark(&thin, "copper-weight-outside");
    assert_eq!((own.verdict, own.standing), (Verdict::Minor, Some(Standing::Order)));
    assert!(own.reason.contains("1, 2, 2.5, 3.5 or 4.5 oz"), "all that are offered: {}", own.reason);
    assert_eq!(thin.decision, Decision::Ready);
    assert_eq!(remark(&weighing(0.035), "copper-weight-outside").verdict, Verdict::Fine);
    let thick = weighing(0.35);
    assert_eq!(remark(&thick, "copper-weight-outside").verdict, Verdict::Serious, "10 oz cannot be ordered there");
}

/// The peg of a USB socket: a bare slot of its footprint.
fn peg(width: f64) -> String {
    format!(
        r#"(footprint "Connector_USB:USB_C" (layer "F.Cu") (at 20 15) (property "Reference" "J1" (at 0 1 0) (layer "F.Fab")) (attr smd)
        (pad "" np_thru_hole oval (at 0 0) (size 1.2 {width}) (drill oval 1.2 {width}) (layers "*.Cu" "*.Mask")))"#
    )
}

#[test]
fn a_peg_of_a_socket_does_not_stop_an_order() {
    let review = judged(&peg(0.58), "jlcpcb");
    let own = remark(&review, "slot-bare");
    assert_eq!((own.verdict, own.standing), (Verdict::Minor, Some(Standing::Passes)));
    assert_eq!(own.counts.as_ref().unwrap().value, 1.0, "the number on the page");
    assert_eq!(review.decision, Decision::Ready);
    assert_eq!(remark(&judged(&peg(0.3), "jlcpcb"), "slot-bare").verdict, Verdict::Worth, "narrower than any bare hole");
    let pcbway = judged(&peg(0.58), "pcbway");
    assert!(remark(&pcbway, "slot-bare").source.contains("contact your sales"), "{}", remark(&pcbway, "slot-bare").source);
}

/// The X2SON of KiCad's library has bare openings over the corners of its pads; a track that leads to the pad below one lies in it.
#[test]
fn an_opening_belongs_to_the_pad_below_it() {
    let chip = |copper: &str| {
        format!(
            r#"(footprint "own:X2SON" (layer "F.Cu") (at 20 15) (property "Reference" "U1" (at 0 1 0) (layer "F.Fab")) (attr smd)
            (pad "" smd rect (at 0 0) (size 0.3 0.3) (layers "F.Mask")) {copper})
            (segment (start 20.2 15) (end 25 15) (width 0.15) (layer "F.Cu") (net 2))"#
        )
    };
    let bared = |items: &str| of(&judged(items, "jlcpcb"), "mask-bares-copper").map(|own| own.0);
    let pad = |net: &str| format!(r#"(pad "1" smd rect (at -0.1 0) (size 0.2 0.3) (layers "F.Cu") {net})"#);
    // the track begins 0.05 mm beside the opening, which grows by the margin of the board
    let margin = |items: String| items.replace("(attr smd)", "(attr smd) (solder_mask_margin 0.1)");
    assert_eq!(bared(&margin(chip(&pad(r#"(net 2 "A")"#)))), None);
    assert_eq!(bared(&margin(chip(&pad(r#"(net 3 "B")"#)))), Some(Verdict::Worth));
}

/// Two resistors in one place, of which one is left out.
#[test]
fn a_part_that_is_left_out_is_in_nobodys_way() {
    let part = |reference: &str, value: &str, x: f64| {
        format!(
            r#"(footprint "R:R_1206" (layer "F.Cu") (at {x} 15) (property "Reference" "{reference}" (at 0 0 0) (layer "F.Fab"))
            (property "Value" "{value}" (at 0 0 0) (layer "F.Fab")) (attr smd)
            (fp_rect (start -1.6 -0.8) (end 1.6 0.8) (stroke (width 0.1) (type solid)) (layer "F.Fab"))
            (fp_rect (start -1.8 -1) (end 1.8 1) (stroke (width 0.05) (type solid)) (layer "F.CrtYd"))
            (pad "1" smd rect (at -1.4 0) (size 1 1.6) (layers "F.Cu" "F.Mask" "F.Paste") (net 2 "A"))
            (pad "2" smd rect (at 1.4 0) (size 1 1.6) (layers "F.Cu" "F.Mask" "F.Paste") (net 3 "B")))"#
        )
    };
    let pair = |value: &str, apart: f64| {
        of(&judged(&(part("R1", "0", 10.0) + &part("R2", value, 10.0 + apart)), "jlcpcb"), "bodies-overlap").map(|own| own.0)
    };
    assert_eq!((pair("0", 1.0), pair("DNI", 1.0)), (Some(Verdict::Worth), None));
    assert_eq!((pair("0", 3.05), pair("0", 3.15)), (Some(Verdict::Minor), None), "0.15 mm, and what the pen draws alone");
}

#[test]
fn a_hair_below_a_limit_is_at_the_limit() {
    // the ring of the pads on many headers: 0.175 mm, where 0.18 are stated
    let pad = |size: f64| {
        format!(
            r#"(footprint "L:J" (layer "F.Cu") (at 20 15) (property "Reference" "J1" (at 0 0 0) (layer "F.Fab")) (attr through_hole)
            (pad "1" thru_hole circle (at 0 0) (size {size} {size}) (drill 0.5) (layers "*.Cu" "*.Mask") (net 1 "GND")))"#
        )
    };
    let ring =
        |size: f64| of(&judged(&pad(size), "jlcpcb"), "pad-ring").map(|(verdict, standing, ..)| (verdict, standing.unwrap()));
    assert_eq!(ring(0.85), Some((Verdict::Minor, Standing::Near)));
    assert_eq!(ring(0.75), Some((Verdict::Worth, Standing::Asks)));
    let width = |mm: f64| of(&judged(&track(5.0, mm, 2), "jlcpcb"), "track-width").unwrap().1.unwrap();
    assert_eq!([width(0.096), width(0.09)], [Standing::Near, Standing::Risky], "copper is held to less than holes");
}

#[test]
fn copper_that_the_maker_takes_back() {
    // a bare hole of 1 mm at (10, 10), and a track of this width whose edge is 0.12 mm from its wall
    let beside = |width: f64| {
        let x = 10.0 + 0.5 + 0.12 + width / 2.0;
        let hole = r#"(footprint "L:H" (layer "F.Cu") (at 10 10) (property "Reference" "H1" (at 0 0 0) (layer "F.Fab"))
            (pad "" np_thru_hole circle (at 0 0) (size 1 1) (drill 1) (layers "*.Cu" "*.Mask")))"#;
        let track = format!(r#"(segment (start {x} 5) (end {x} 15) (width {width}) (layer "F.Cu") (net 2))"#);
        let review = judged(&(hole.to_owned() + &track), "pcbway");
        of(&review, "bare-hole-copper").map(|(verdict, standing, ..)| (verdict, standing.unwrap()))
    };
    assert_eq!(beside(0.4), Some((Verdict::Minor, Standing::Passes)), "0.08 mm of it go");
    assert_eq!(beside(0.12), Some((Verdict::Worth, Standing::Risky)), "0.04 mm would be left");
}
