//! The areas that need no maker: each with a board that has the fault and one that has not.
use super::{Verdict, judged, of, track, two_pads, via};
use crate::Review;

fn see(items: &str) -> Review {
    judged(items, "jlcpcb")
}

fn verdict(items: &str, rule: &str) -> Option<Verdict> {
    of(&see(items), rule).map(|(verdict, ..)| verdict)
}

/// A part with two pads of this size, `apart` from middle to middle, on the nets A and GND.
fn chip(reference: &str, footprint: &str, at: (f64, f64), apart: f64, nets: [&str; 2]) -> String {
    let id =
        |net: &str| ["", "GND", "A", "B"].iter().position(|own| *own == net).map_or_else(|| "4".to_owned(), |id| id.to_string());
    let pad = |number: u32, x: f64, net: &str| {
        let id = id(net);
        format!(r#"(pad "{number}" smd rect (at {x} 0) (size 1 1.2) (layers "F.Cu" "F.Mask" "F.Paste") (net {id} "{net}"))"#)
    };
    format!(
        r#"(net 4 "+BATT") (footprint "{footprint}" (layer "F.Cu") (at {} {}) (property "Reference" "{reference}" (at 0 0 0) (layer "F.Fab"))
        (attr smd) {} {})"#,
        at.0,
        at.1,
        pad(1, -apart / 2.0, nets[0]),
        pad(2, apart / 2.0, nets[1])
    )
}

#[test]
fn right_angles_do_not_matter_at_these_edges() {
    let corner = r#"(segment (start 5 5) (end 5 10) (width 0.25) (layer "F.Cu") (net 2))
        (segment (start 5 10) (end 10 10) (width 0.25) (layer "F.Cu") (net 2))"#;
    let (verdict, _, share, count) = of(&see(corner), "right-angles").unwrap();
    // 0.06 pF for each mm of width on 50 ohm, against an edge of 0.5 ns: 0.015 pF * 25 ohm / 0.5 ns = 0.075 %
    assert!(verdict == Verdict::NotHere && count == 1 && (share - 0.075).abs() < 1e-3, "{share}");
    let bent = corner.replace("(end 5 10)", "(end 5 9)").replace("(start 5 10)", "(start 6 10)")
        + r#"(segment (start 5 9) (end 6 10) (width 0.25) (layer "F.Cu") (net 2))"#;
    assert_eq!(of(&see(&bent), "right-angles"), None, "45 degrees");
    // a corner in a pad is no corner of the line
    assert_eq!(of(&see(&(corner.to_owned() + &via(5.0, 10.0, 0.6, 0.3, 2))), "right-angles"), None);
    let sharp = corner.replace("(end 10 10)", "(end 7 5)");
    assert_eq!(of(&see(&sharp), "acid-traps").unwrap().0, Verdict::NotHere);
}

#[test]
fn teardrops_matter_for_thin_rings() {
    assert_eq!(verdict(&via(10.0, 10.0, 0.6, 0.3, 1), "teardrops"), Some(Verdict::NotHere));
    assert_eq!(verdict(&via(10.0, 10.0, 0.45, 0.3, 1), "teardrops"), Some(Verdict::Minor));
}

#[test]
fn large_ceramics_at_the_edge() {
    let at = |x: f64, footprint: &str| verdict(&chip("C1", footprint, (x, 15.0), 2.0, ["+BATT", "GND"]), "capacitor-edge");
    // the left pad ends 1.5 mm left of the middle
    assert_eq!(at(1.8, "C:C_0805_2012Metric"), Some(Verdict::Worth), "0.3 mm from the edge, on a supply");
    assert_eq!(at(3.0, "C:C_0805_2012Metric"), None);
    assert_eq!(at(1.8, "C:C_0402_1005Metric"), None, "small ones are stiff enough");
    let signal = chip("C1", "C:C_1206_3216Metric", (1.8, 15.0), 2.0, ["A", "B"]);
    assert_eq!(verdict(&signal, "capacitor-edge"), Some(Verdict::Minor));
}

#[test]
fn what_a_screw_touches() {
    let hole = r#"(footprint "MountingHole:MountingHole_3.2mm" (layer "F.Cu") (at 20 15) (property "Reference" "H1" (at 0 0 0) (layer "F.Fab"))
        (attr exclude_from_pos_files) (pad "" np_thru_hole circle (at 0 0) (size 3.2 3.2) (drill 3.2) (layers "*.Cu" "*.Mask")))"#;
    let near = |x: f64| {
        hole.to_owned()
            + &chip("R1", "R:R_0603_1608Metric", (x, 15.0), 1.6, ["A", "B"])
            + &chip("R2", "R:R", (30.0, 5.0), 1.6, ["A", "B"])
    };
    // a head of 6.1 mm reaches to 23.05; the pad begins 1.3 mm left of the part
    assert_eq!(verdict(&near(24.0), "screw-head"), Some(Verdict::Worth));
    assert_eq!(verdict(&near(25.0), "screw-head"), None);
}

#[test]
fn sockets_without_protection() {
    let pin = |net: &str, id: u32| {
        format!(r#"(pad "{id}" smd rect (at 0 {id}) (size 1 0.5) (layers "F.Cu" "F.Mask" "F.Paste") (net {id} "{net}"))"#)
    };
    let part = |reference: &str, footprint: &str, value: &str, at: f64| {
        format!(
            r#"(footprint "{footprint}" (layer "F.Cu") (at {at} 10) (property "Reference" "{reference}" (at 0 0 0) (layer "F.Fab"))
            (property "Value" "{value}" (at 0 0 0) (layer "F.Fab")) (attr smd) {} {} {})"#,
            pin("GND", 1),
            pin("A", 2),
            pin("B", 3)
        )
    };
    let open = part("J1", "Connector_USB:USB_C_Receptacle", "USB", 5.0) + &part("U1", "Package:SOIC", "MCU", 20.0);
    let (found, _, _, lines) = of(&see(&open), "static-discharge").unwrap();
    assert_eq!((found, lines), (Verdict::Minor, 2));
    let guarded = open.clone() + &part("D1", "Package:SOT-23-6", "USBLC6-2SC6", 10.0);
    assert_eq!(verdict(&guarded, "static-discharge"), Some(Verdict::Fine));
    // the resistors in series at the USB pins of an RP2040 hold nothing back
    let through = part("J1", "Connector_USB:USB_C_Receptacle", "USB", 5.0)
        + &chip("R1", "R:R_0402", (12.0, 12.0), 1.0, ["A", "B"])
        + &part("U1", "Package:SOIC", "MCU", 20.0).replace("(net 2 \"A\")", "(net 0 \"\")");
    let through = through.replacen("(net 3 \"B\")", "(net 0 \"\")", 1);
    assert_eq!(of(&see(&through), "static-discharge").map(|(verdict, _, _, lines)| (verdict, lines)), Some((Verdict::Minor, 1)));
    let inside = open.replace("Connector_USB:USB_C_Receptacle", "Connector_PinHeader:PinHeader").replace("\"USB\"", "\"\"");
    assert_eq!(verdict(&inside, "static-discharge"), None, "a header is not touched with a cable");
}

#[test]
fn distance_for_voltages() {
    let between = |volts: &str| {
        let net = |text: &str| text.replace("(net 3)", "(net 5)");
        let items = format!(r#"(net 5 "{volts}")"#) + &net(&track(5.0, 0.2, 3)) + &track(5.5, 0.2, 1);
        of(&see(&items), "voltage-gap").map(|(verdict, ..)| verdict)
    };
    // 0.3 mm of air under mask
    assert_eq!(between("+12V"), Some(Verdict::Fine));
    assert_eq!(between("+48V"), Some(Verdict::Fine));
    assert_eq!(between("+120V"), Some(Verdict::Serious), "0.4 mm are asked for");
    // both far from ground, and still one gap
    let items = r#"(net 5 "+60V") (net 6 "-60V")"#.to_owned() + &track(5.0, 0.2, 5) + &track(5.5, 0.2, 6);
    assert_eq!(of(&see(&items), "voltage-gap").map(|(verdict, .., count)| (verdict, count)), Some((Verdict::Serious, 1)));
}

#[test]
fn parts_that_stand_in_each_other() {
    let with_body = |reference: &str, x: f64| {
        let rect = |layer: &str, half: f64| {
            format!(
                r#"(fp_rect (start -{half} -{half}) (end {half} {half}) (stroke (width 0.05) (type solid)) (layer "{layer}"))"#
            )
        };
        let bare = chip(reference, "R:R_1206_3216Metric", (x, 15.0), 2.0, ["A", "B"]);
        format!("{} {} {})", bare.strip_suffix(')').unwrap(), rect("F.CrtYd", 1.75), rect("F.Fab", 1.5))
    };
    let pair = |distance: f64| see(&(with_body("R1", 10.0) + &with_body("R2", 10.0 + distance)));
    let found = |distance: f64, rule: &str| of(&pair(distance), rule).map(|(verdict, ..)| verdict);
    assert_eq!((found(3.5, "parts-overlap"), found(3.5, "bodies-overlap")), (None, None), "side by side");
    assert_eq!((found(3.2, "parts-overlap"), found(3.2, "bodies-overlap")), (Some(Verdict::NotHere), None), "only the air");
    assert_eq!(found(2.5, "bodies-overlap"), Some(Verdict::Worth));
    assert!(verdict(&two_pads(0.3, 0.0), "parts-overlap").is_none());
}
