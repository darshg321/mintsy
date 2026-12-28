//! The areas that ask the physics of the copper: each with a board that has the fault and one that has not.
use super::{Verdict, maker, of};
use crate::circuit::Known;
use crate::{Board, Review, Run, Wish, review};
use kicad::layout::Layout;
use serde_json::json;

/// Two layers, 80 by 40 mm, 1.6 mm thick, with this on it. Nets by number: GND, A, B, SCK, then others.
const NETS: [&str; 10] = ["", "GND", "A", "B", "SCK", "+5V", "USB_D+", "USB_D-", "HDMI_CK_P", "HDMI_CK_N"];

fn board(items: &str) -> Board {
    let nets = NETS.iter().enumerate().map(|(id, name)| format!("(net {id} \"{name}\")")).collect::<Vec<_>>().join(" ");
    let text = format!(
        r#"(kicad_pcb (version 20241229) (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (25 "Edge.Cuts" user))
        {nets} (gr_rect (start 0 0) (end 80 40) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts")) {items})"#
    );
    Board::new("test", Layout::parse(&text).unwrap())
}

fn judge(board: &Board) -> Review {
    review(board, &maker("jlcpcb"), &Wish::default())
}

fn see(items: &str) -> Review {
    judge(&board(items))
}

fn verdict(review: &Review, rule: &str) -> Option<Verdict> {
    of(review, rule).map(|(verdict, ..)| verdict)
}

fn id(net: &str) -> usize {
    NETS.iter().position(|own| *own == net).unwrap()
}

fn line(net: &str, from: (f64, f64), to: (f64, f64), width: f64) -> String {
    let (id, (x, y), (u, v)) = (id(net), from, to);
    format!(r#"(segment (start {x} {y}) (end {u} {v}) (width {width}) (layer "F.Cu") (net {id}))"#)
}

/// An area on the back, by its corners.
fn area(net: &str, corners: &[(f64, f64)]) -> String {
    let points = corners.iter().map(|(x, y)| format!("(xy {x} {y})")).collect::<Vec<_>>().join(" ");
    format!(
        r#"(zone (net {}) (net_name "{net}") (layer "B.Cu") (min_thickness 0.25) (polygon (pts {points})) (filled_polygon (layer "B.Cu") (pts {points})))"#,
        id(net)
    )
}

fn ground() -> String {
    area("GND", &[(0.5, 0.5), (79.5, 0.5), (79.5, 39.5), (0.5, 39.5)])
}

/// A part with one pad for each net, 1 mm below each other.
fn part(reference: &str, footprint: &str, at: (f64, f64), nets: &[&str]) -> String {
    let pads = nets.iter().enumerate().map(|(row, net)| {
        let kind = if net.starts_with('+') { "power_in" } else { "bidirectional" };
        format!(
            r#"(pad "{}" smd rect (at 0 {row}) (size 0.6 0.5) (layers "F.Cu" "F.Mask") (net {} "{net}") (pinfunction "{net}") (pintype "{kind}"))"#,
            row + 1,
            id(net)
        )
    });
    let pads: String = pads.collect();
    format!(
        r#"(footprint "{footprint}" (layer "F.Cu") (at {} {}) (property "Reference" "{reference}" (at 0 0 0) (layer "F.Fab")) (attr smd) {pads})"#,
        at.0, at.1
    )
}

/// The way into the ground on the back.
fn down(x: f64, y: f64) -> String {
    format!(r#"(via (at {x} {y}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#)
}

#[test]
fn a_narrow_trace_gets_warm() {
    let items = part("J1", "Connector:X", (5.0, 10.0), &["+5V"])
        + &part("J2", "Connector:X", (45.0, 10.0), &["+5V"])
        + &line("+5V", (5.0, 10.0), (45.0, 10.0), 0.2);
    let with = |amps: f64| {
        let mut run = Run { seconds: 1.0, with_programs: true, ..Run::default() };
        run.amps.insert("J1".into(), vec![("1".into(), -amps)]);
        run.amps.insert("J2".into(), vec![("1".into(), amps)]);
        judge(&board(&items).after(run))
    };
    let hot = with(3.0);
    assert_eq!(verdict(&hot, "copper-heat"), Some(Verdict::Serious), "{:?}", of(&hot, "copper-heat"));
    let (drop, _, share, _) = of(&hot, "supply-drop").unwrap();
    // 40 mm of 0.2 by 0.035 mm copper have 0.0985 ohm: 0.296 V of 5 V
    assert!(drop == Verdict::Worth && (share - 5.9).abs() < 0.3, "{share}");
    let cool = with(0.1);
    assert_eq!((verdict(&cool, "copper-heat"), verdict(&cool, "supply-drop")), (Some(Verdict::Fine), Some(Verdict::Fine)));
}

#[test]
fn a_pair_only_needs_its_impedance_if_it_is_fast() {
    let pair = |one: &str, other: &str, socket: &str| {
        see(&(ground()
            + &part("J1", socket, (5.0, 10.0), &[one, other])
            + &part("U1", "Package:Q", (55.0, 10.0), &[one, other])
            + &line(one, (5.0, 10.0), (55.0, 10.0), 0.15)
            + &line(other, (5.0, 11.0), (55.0, 11.0), 0.15)))
    };
    let slow = pair("USB_D+", "USB_D-", "Connector_USB:USB_C");
    assert_eq!(verdict(&slow, "pair-impedance"), Some(Verdict::NotHere), "50 mm against edges of 4 ns");
    let fast = pair("HDMI_CK_P", "HDMI_CK_N", "Connector:HDMI");
    assert_eq!(verdict(&fast, "pair-impedance"), Some(Verdict::Worth), "50 mm against edges of 0.15 ns");
    assert_eq!(verdict(&fast, "pair-length"), Some(Verdict::Fine));
}

#[test]
fn lines_of_a_pair_that_differ() {
    // the second line makes a detour of 2 times 6 mm
    let detour = [
        ((5.0, 11.0), (20.0, 11.0)),
        ((20.0, 11.0), (20.0, 17.0)),
        ((20.0, 17.0), (21.0, 17.0)),
        ((21.0, 17.0), (21.0, 11.0)),
        ((21.0, 11.0), (55.0, 11.0)),
    ];
    let pair = |one: &str, other: &str, socket: &str| {
        let bent: String = detour.iter().map(|(from, to)| line(other, *from, *to, 0.15)).collect();
        see(&(ground()
            + &part("J1", socket, (5.0, 10.0), &[one, other])
            + &part("U1", "Package:Q", (55.0, 10.0), &[one, other])
            + &line(one, (5.0, 10.0), (55.0, 10.0), 0.15)
            + &bent))
    };
    assert_eq!(verdict(&pair("USB_D+", "USB_D-", "Connector_USB:USB_C"), "pair-length"), Some(Verdict::NotHere));
    assert_eq!(verdict(&pair("HDMI_CK_P", "HDMI_CK_N", "Connector:HDMI"), "pair-length"), Some(Verdict::Worth));
}

#[test]
fn a_clock_over_a_slit() {
    let at = |y: f64, net: &str, plane: &str| {
        let ends = part("U1", "Package:Q", (10.0, y), &[net]) + &part("U2", "Package:Q", (70.0, y), &[net]);
        see(&(plane.to_owned() + &ends + &line(net, (10.0, y), (70.0, y), 0.2)))
    };
    let crossing = |net: &str, plane: &str| at(10.0, net, plane);
    // 1 mm wide, from the top down to 5 mm before the other edge
    let slit =
        area("GND", &[(0.5, 0.5), (39.5, 0.5), (39.5, 35.0), (40.5, 35.0), (40.5, 0.5), (79.5, 0.5), (79.5, 39.5), (0.5, 39.5)]);
    assert_eq!(verdict(&crossing("SCK", &slit), "return-gap"), Some(Verdict::Worth));
    assert_eq!(verdict(&crossing("A", &slit), "return-gap"), Some(Verdict::NotHere), "single edges");
    assert_eq!(verdict(&at(32.0, "SCK", &slit), "return-gap"), Some(Verdict::NotHere), "3 mm round the end of the slit");
    assert_eq!(verdict(&crossing("SCK", &ground()), "return-gap"), Some(Verdict::Fine));
    assert_eq!(verdict(&crossing("SCK", ""), "no-plane"), Some(Verdict::Minor));
}

#[test]
fn neighbours_that_couple() {
    let beside = |distance: f64| {
        let ends = |net: &str, name: &str, y: f64| {
            part(&format!("U{name}1"), "Package:Q", (10.0, y), &[net, "", ""])
                + &part(&format!("U{name}2"), "Package:Q", (70.0, y), &[net, "", ""])
        };
        see(&(ground()
            + &ends("SCK", "1", 20.0)
            + &ends("B", "2", 20.0 + distance)
            + &line("SCK", (10.0, 20.0), (70.0, 20.0), 0.2)
            + &line("B", (10.0, 20.0 + distance), (70.0, 20.0 + distance), 0.2)))
    };
    let near = of(&beside(0.35), "crosstalk").unwrap();
    assert!(near.0 <= Verdict::Minor && near.2 > 0.4, "0.15 mm apart for 60 mm, 1.5 mm above the ground: {near:?}");
    let far = beside(8.0);
    assert!(matches!(verdict(&far, "crosstalk"), None | Some(Verdict::NotHere)), "{:?}", of(&far, "crosstalk"));
}

/// A chip that takes 0.4 A at 5 V, fed by a plug far away, with a capacitor at this distance.
fn fed(distance: f64, farads: f64) -> Review {
    let x = 60.0 - distance;
    let items = ground()
        + &part("J1", "Connector:X", (5.0, 10.0), &["+5V", "GND"])
        + &part("C1", "C:C_0402_1005Metric", (x, 10.0), &["+5V", "GND"])
        + &part("U1", "Package:Q", (60.0, 10.0), &["+5V", "GND", "A"])
        + &line("+5V", (5.0, 10.0), (60.0, 10.0), 0.3)
        + &down(5.0, 11.0)
        + &down(x, 11.0)
        + &down(60.0, 11.0);
    let mut board = board(&items);
    let farads = json!({ "farads": farads }).as_object().unwrap().clone();
    let amps = json!({ "supply_amps": 0.4 }).as_object().unwrap().clone();
    board.circuit.known.insert("C1".into(), Known { model: "Capacitor".into(), params: farads, ..Known::default() });
    board.circuit.known.insert("U1".into(), Known { params: amps, ..Known::default() });
    judge(&board)
}

#[test]
fn a_supply_dips_without_a_capacitor_near() {
    let share = |review: &Review| of(review, "supply-dip").map(|(verdict, _, share, _)| (verdict, share)).unwrap();
    let ((near, small), (far, large)) = (share(&fed(2.0, 1e-6)), share(&fed(50.0, 1e-6)));
    // the worse verdict comes first
    assert!(near > far && small < large, "{near:?} {small} %, {far:?} {large} %");
    assert!(large > 5.0 && far <= Verdict::Minor, "{large} %: 50 mm of thin trace have about 30 nH");
    let none = see(&(ground()
        + &part("J1", "Connector:X", (5.0, 10.0), &["+5V", "GND"])
        + &part("U1", "Package:Q", (60.0, 10.0), &["+5V", "GND", "A"])
        + &line("+5V", (5.0, 10.0), (60.0, 10.0), 0.3)
        + &down(5.0, 11.0)
        + &down(60.0, 11.0)));
    assert!(share(&none).1 > 0.0, "a supply without capacitors is judged as well");
    let (_, tiny) = share(&fed(2.0, 1e-9));
    assert!(tiny > small, "a nanofarad holds nothing for long: {tiny} against {small}");
}

#[test]
fn grounds_that_are_apart() {
    let halves = area("GND", &[(0.5, 0.5), (39.8, 0.5), (39.8, 39.5), (0.5, 39.5)])
        + &area("GND", &[(40.2, 0.5), (79.5, 0.5), (79.5, 39.5), (40.2, 39.5)])
            .replace("(net 1) (net_name \"GND\")", "(net 10) (net_name \"AGND\")");
    let pads = |net: &str, id: u32, x: f64| -> String {
        let pads = (0..4)
            .map(|row| format!(r#"(pad "{row}" smd rect (at 0 {row}) (size 0.5 0.5) (layers "F.Cu") (net {id} "{net}"))"#))
            .collect::<Vec<_>>()
            .concat();
        format!(
            r#"(footprint "L:X" (layer "F.Cu") (at {x} 5) (property "Reference" "X{id}" (at 0 0 0) (layer "F.Fab")) (attr smd) {pads})"#
        )
    };
    let grounds = r#"(net 10 "AGND")"#.to_owned() + &halves + &pads("GND", 1, 5.0) + &pads("AGND", 10, 75.0);
    let line = |to: f64| {
        part("U1", "Package:Q", (20.0, 20.0), &["A"])
            + &part("U2", "Package:Q", (to, 20.0), &["A"])
            + &line("A", (20.0, 20.0), (30.0, 20.0), 0.2)
            + &line("A", (30.0, 20.0), (to, 20.0), 0.2)
    };
    assert_eq!(verdict(&see(&(grounds.clone() + &line(60.0))), "split-ground"), Some(Verdict::Worth));
    assert_eq!(verdict(&see(&(grounds + &line(36.0))), "split-ground"), Some(Verdict::NotHere));
    assert_eq!(verdict(&see(&ground()), "split-ground"), None);
}

#[test]
fn the_way_to_a_crystal() {
    let away = |distance: f64| {
        let items = ground()
            + &part("Y1", "Crystal:X", (10.0, 10.0), &["A", "B"])
            + &part("U1", "Package:Q", (10.0 + distance, 10.0), &["A", "B"])
            + &line("A", (10.0, 10.0), (10.0 + distance, 10.0), 0.2)
            + &line("B", (10.0, 11.0), (10.0 + distance, 11.0), 0.2);
        verdict(&see(&items), "crystal-way")
    };
    assert_eq!([away(3.0), away(8.0), away(40.0)], [Some(Verdict::Fine), Some(Verdict::NotHere), Some(Verdict::Worth)]);
}

#[test]
fn a_run_beats_the_estimate() {
    let items =
        ground() + &line("SCK", (10.0, 20.0), (70.0, 20.0), 0.2) + &part("U1", "Package:Q", (10.0, 20.0), &["SCK", "+5V", "GND"]);
    let seen = |volts: f64, crossed: bool, dip: f64, level: f64| {
        let own = crate::Disturbed { pin: "U1.1".into(), net: "SCK".into(), by: "A".into(), coupled: true, volts, crossed };
        let sag = crate::Sag { pin: "U1.2".into(), net: "+5V".into(), volts: dip };
        let field = crate::Field { hertz: 48e6, low: level - 6.0, level, high: level + 6.0, limit: 40.0, net: "SCK".into() };
        let seen = crate::Seen { disturbed: vec![own], sags: vec![sag], field: Some(field) };
        judge(&board(&items).after(Run { seconds: 1.0, with_programs: true, seen: Some(seen), ..Run::default() }))
    };
    let quiet = seen(0.3, false, 0.05, 20.0);
    let all = |review: &Review| ["crosstalk", "supply-dip", "radiated"].map(|rule| verdict(review, rule).unwrap());
    assert_eq!(all(&quiet), [Verdict::NotHere, Verdict::Fine, Verdict::Fine]);
    let loud = seen(1.8, true, 0.6, 45.0);
    assert_eq!(all(&loud), [Verdict::Serious, Verdict::Worth, Verdict::Worth]);
    let crosstalk = loud.remarks.iter().find(|remark| remark.rule == "crosstalk").unwrap();
    assert_eq!((crosstalk.basis, crosstalk.places[0].parts[0].as_str()), (crate::Basis::Run, "U1.1"));
    assert_eq!(verdict(&seen(0.3, false, 0.05, 36.0), "radiated"), Some(Verdict::Minor), "within what is not known");
}
