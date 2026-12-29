//! The areas that ask the physics of the copper: each with a board that has the fault and one that has not.
use super::{Verdict, maker, of};
use crate::circuit::Known;
use crate::numbers::{Numbers, Shared};
use crate::{Board, Review, Run, Wish, review};
use kicad::layout::Layout;
use serde_json::json;

/// Two layers, 80 by 40 mm, 1.6 mm thick, with this on it. Nets by number: GND, A, B, SCK, then others.
const NETS: [&str; 12] = ["", "GND", "A", "B", "SCK", "+5V", "USB_D+", "USB_D-", "HDMI_CK_P", "HDMI_CK_N", "ADC_IN", "+HV"];

pub(super) fn board(items: &str) -> Board {
    let nets = NETS.iter().enumerate().map(|(id, name)| format!("(net {id} \"{name}\")")).collect::<Vec<_>>().join(" ");
    let text = format!(
        r#"(kicad_pcb (version 20241229) (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (25 "Edge.Cuts" user))
        {nets} (gr_rect (start 0 0) (end 80 40) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts")) {items})"#
    );
    Board::new("test", Layout::parse(&text).unwrap())
}

pub(super) fn judge(board: &Board) -> Review {
    review(board, &maker("jlcpcb"), &Wish::default())
}

pub(super) fn see(items: &str) -> Review {
    judge(&board(items))
}

pub(super) fn verdict(review: &Review, rule: &str) -> Option<Verdict> {
    of(review, rule).map(|(verdict, ..)| verdict)
}

fn id(net: &str) -> usize {
    NETS.iter().position(|own| *own == net).unwrap()
}

pub(super) fn line(net: &str, from: (f64, f64), to: (f64, f64), width: f64) -> String {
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

pub(super) fn ground() -> String {
    area("GND", &[(0.5, 0.5), (79.5, 0.5), (79.5, 39.5), (0.5, 39.5)])
}

/// A part with one pad for each net, 1 mm below each other.
pub(super) fn part(reference: &str, footprint: &str, at: (f64, f64), nets: &[&str]) -> String {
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
pub(super) fn down(x: f64, y: f64) -> String {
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

/// The socket of the Bitaxe: D+ and D- lie B6, A7, A6, B7 below each other, so that A6 is as near to B7 as to A7.
#[test]
fn a_pair_of_a_socket_is_that_of_one_way_round() {
    let pads = [("B6", 0.0, 6), ("A7", 0.5, 7), ("A6", 1.0, 6), ("B7", 1.5, 7)].map(|(name, y, net)| {
        format!(
            r#"(pad "{name}" smd rect (at 0 {y}) (size 1.1 0.3) (layers "F.Cu") (net {net} "{}") (pintype "passive"))"#,
            NETS[net]
        )
    });
    let socket = format!(
        r#"(footprint "Connector_USB:USB_C" (layer "F.Cu") (at 5 10) (property "Reference" "J1" (at 0 0 0) (layer "F.Fab")) (attr smd) {})"#,
        pads.concat()
    );
    // D+ joins behind the socket, D- in front of it: A6 to A7 has 3 mm more on one side, B6 to B7 has none
    let lines = line("USB_D+", (5.0, 11.0), (40.0, 11.0), 0.2)
        + &line("USB_D+", (5.0, 10.0), (6.0, 10.0), 0.2)
        + &line("USB_D+", (6.0, 10.0), (6.0, 11.0), 0.2)
        + &line("USB_D-", (5.0, 11.5), (40.0, 11.5), 0.2)
        + &line("USB_D-", (5.0, 10.5), (3.5, 10.5), 0.2)
        + &line("USB_D-", (3.5, 10.5), (3.5, 11.5), 0.2)
        + &line("USB_D-", (3.5, 11.5), (5.0, 11.5), 0.2)
        + &line("USB_D-", (40.0, 11.5), (40.0, 12.0), 0.2);
    let chip = part("U1", "Package:Q", (40.0, 11.0), &["USB_D+", "USB_D-"]);
    let review = see(&(ground() + &socket + &lines + &chip));
    let own = review.remarks.iter().find(|remark| remark.rule == "pair-length").unwrap();
    assert!(
        own.title.contains("differ by 4."),
        "A6 has the straight way, A7 goes 4 mm around and through B7, and 0.5 more at the chip: {}",
        own.title
    );
    assert!(own.reason.contains("the other way round they differ by 0."), "B6 has 0.5 mm more than B7: {}", own.reason);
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
    assert_eq!(verdict(&crossing("SCK", &slit), "return-gap"), Some(Verdict::Minor), "an estimate stops nobody");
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

/// A chip at the end of 55 mm of trace, with a plug that feeds it.
fn unknown() -> String {
    ground()
        + &part("J1", "Connector:X", (5.0, 10.0), &["+5V", "GND"])
        + &part("U1", "Package:Q", (60.0, 10.0), &["+5V", "GND", "A"])
        + &line("+5V", (5.0, 10.0), (60.0, 10.0), 0.3)
        + &down(5.0, 11.0)
        + &down(60.0, 11.0)
}

fn taking(amps: f64) -> Known {
    Known { params: json!({ "supply_amps": amps }).as_object().unwrap().clone(), ..Known::default() }
}

fn stating(items: &str, name: &str, amps: f64) -> Review {
    judge(&board(items).stating([(name.to_owned(), amps)].into()).unwrap())
}

#[test]
fn nothing_good_is_said_about_a_current_that_nobody_knows() {
    let review = see(&unknown());
    let good = ["copper-heat", "supply-drop", "supply-dip", "spare-capacitors", "capacitor-distance"];
    assert_eq!(good.map(|rule| verdict(&review, rule)), [None; 5]);
    let said = review.not_judged.join("\n");
    assert!(said.contains("U1") && said.contains("--amps") && said.contains("cool"), "{said}");
    // 55 mm of 0.3 by 0.035 mm have 0.09 ohm, and 2 % of 5 V are 0.1 V
    let carries = review.open[0].carries.unwrap();
    assert!((carries - 1.1).abs() < 0.1 && review.open[0].until.contains("voltage"), "{carries}");
    // stated, by part or by net, it is judged
    for name in ["U1", "U1:+5V", "+5V"] {
        let little = stating(&unknown(), name, 0.5);
        assert_eq!(
            (verdict(&little, "copper-heat"), verdict(&little, "supply-drop")),
            (Some(Verdict::Fine), Some(Verdict::Fine))
        );
        assert!(little.open.is_empty() && !little.not_judged.join("").contains("U1"));
        assert_eq!(verdict(&stating(&unknown(), name, 6.0), "copper-heat"), Some(Verdict::Serious));
    }
    assert!(board("").stating([("U99".to_owned(), 1.0)].into()).unwrap_err().contains("U99"));
}

#[test]
fn a_pin_that_looks_at_a_supply_takes_nothing_from_it() {
    // U2 is fed by +5V, which its schematic says; with another pin it measures VDD, which J2 feeds
    let chip = part("U2", "Package:Q", (30.0, 9.0), &["+5V", "A", "GND"]).replace("(net 2 \"A\")", "(net 20 \"VDD\")");
    let plug = part("J2", "Connector:X", (30.0, 25.0), &["A", "GND"]).replace("(net 2 \"A\")", "(net 20 \"VDD\")");
    let items = r#"(net 20 "VDD")"#.to_owned() + &unknown() + &chip + &plug;
    let open = judge(&board(&items)).open;
    let nets: Vec<&str> = open.iter().filter(|own| own.part == "U2").map(|own| own.net.as_str()).collect();
    assert_eq!(nets, ["+5V"]);
}

/// A stated current goes where the part has the most copper for it: the core of a chip has one large pad, its other supplies many pins.
#[test]
fn a_stated_current_goes_to_the_largest_pads() {
    let chip = part("U2", "Package:Q", (30.0, 9.0), &["+5V", "+5V", "SCK", "GND"])
        .replace("(net 4 \"SCK\")", "(net 20 \"+1V2\")")
        .replace(r#"(at 0 2) (size 0.6 0.5)"#, r#"(at 0 3) (size 4 1)"#)
        .replacen("bidirectional", "power_in", 1);
    let plug = part("J2", "Connector:X", (50.0, 25.0), &["A", "GND"]).replace("(net 2 \"A\")", "(net 20 \"+1V2\")");
    let line = line("A", (30.0, 12.0), (50.0, 25.0), 0.2).replace("(net 2)", "(net 20)");
    let items = r#"(net 20 "+1V2")"#.to_owned() + &unknown() + &chip + &plug + &line;
    let warm = |name: &str| {
        let review = stating(&items, name, 5.0);
        let own = review.remarks.into_iter().find(|remark| remark.rule == "copper-heat").unwrap();
        (own.verdict, own.places[0].nets[0].clone())
    };
    assert_eq!(warm("U2"), (Verdict::Serious, "+1V2".to_owned()));
    assert_eq!(warm("U2:+1V2"), (Verdict::Serious, "+1V2".to_owned()));
}

#[test]
fn a_current_goes_on_through_a_converter() {
    // 5 V into U1, its coil L1 to 3.3 V, and U2 behind it; `NETS` has no second supply
    let nets = r#"(net 20 "+3V3") (net 21 "SW")"#;
    let on = |text: String, from: &str, to: &str| text.replace(from, to);
    let coil = on(part("L1", "Inductor_SMD:L_1210", (40.0, 20.0), &["A", "B"]), "(net 2 \"A\")", "(net 21 \"SW\")");
    let coil = on(coil, "(net 3 \"B\")", "(net 20 \"+3V3\")");
    let chip = on(part("U1", "Package:Q", (30.0, 10.0), &["+5V", "GND", "A"]), "(net 2 \"A\")", "(net 21 \"SW\")");
    let load = on(part("U2", "Package:Q", (60.0, 21.0), &["+5V", "GND"]), "(net 5 \"+5V\")", "(net 20 \"+3V3\")");
    let copper = line("+5V", (5.0, 10.0), (30.0, 10.0), 0.5)
        + &line("A", (30.0, 12.0), (40.0, 20.0), 0.5).replace("(net 2)", "(net 21)")
        + &line("B", (40.0, 21.0), (60.0, 21.0), 0.5).replace("(net 3)", "(net 20)")
        + &down(5.0, 11.0)
        + &down(30.0, 11.0)
        + &down(60.0, 22.0);
    let items =
        nets.to_owned() + &ground() + &part("J1", "Connector:X", (5.0, 10.0), &["+5V", "GND"]) + &chip + &coil + &load + &copper;
    let with = |known: &[(&str, f64)]| {
        let mut own = board(&items);
        own.circuit.known.extend(known.iter().map(|(name, amps)| ((*name).to_owned(), taking(*amps))));
        own
    };
    let open = |own: &Board| judge(own).open.into_iter().map(|own| format!("{} {}", own.part, own.net)).collect::<Vec<_>>();
    let mut unknown = open(&with(&[("U1", 0.001)]));
    unknown.sort();
    assert_eq!(unknown, ["U1 +5V", "U2 +3V3"], "what U2 takes comes through U1");
    let said = judge(&with(&[("U1", 0.001)])).not_judged.join("\n");
    assert!(said.contains("take: U2") && !said.contains("U1,"), "only the one that takes it is named: {said}");
    let known = with(&[("U1", 0.001), ("U2", 2.0)]);
    assert_eq!(open(&known), [""; 0]);
    // 2 A at 3.3 V are 1.55 A at 5 V: 25 mm of 0.5 mm take 0.0246 ohm times that
    let (_, _, share, _) = of(&judge(&known), "supply-drop").unwrap();
    assert!((share - 1.2).abs() < 0.25, "{share} %");
}

/// A converter with its input capacitor at this distance. Without the ground area the loop would be as wide as the board.
#[test]
fn the_input_capacitor_of_a_converter() {
    let nets = r#"(net 21 "SW")"#;
    let with = |distance: f64, amps: Option<f64>| {
        let coil = part("L1", "Inductor_SMD:L_1210", (40.0, 20.0), &["A", "B"]).replace("(net 2 \"A\")", "(net 21 \"SW\")");
        let chip = part("U1", "Package:Q", (30.0, 10.0), &["+5V", "GND", "A"]).replace("(net 2 \"A\")", "(net 21 \"SW\")");
        let items = nets.to_owned()
            + &ground()
            + &part("J1", "Connector:X", (5.0, 10.0), &["+5V", "GND"])
            + &part("C1", "C:C_0805_2012Metric", (30.0 - distance, 10.0), &["+5V", "GND"])
            + &chip
            + &coil
            + &line("+5V", (5.0, 10.0), (30.0, 10.0), 0.3)
            + &line("A", (30.0, 12.0), (40.0, 20.0), 0.5).replace("(net 2)", "(net 21)")
            + &down(5.0, 11.0)
            + &down(30.0 - distance, 11.0)
            + &down(30.0, 11.0);
        let mut own = board(&items);
        let known = json!({ "farads": 1e-5 }).as_object().unwrap().clone();
        own.circuit.known.insert("C1".into(), Known { model: "Capacitor".into(), params: known, ..Known::default() });
        if let Some(amps) = amps {
            let params = json!({ "amps_max": amps }).as_object().unwrap().clone();
            own.circuit.known.insert("U1".into(), Known { params, ..Known::default() });
        }
        judge(&own)
    };
    let loops = |distance: f64, amps: f64| verdict(&with(distance, Some(amps)), "converter-loop");
    assert_eq!((loops(2.0, 1.0), loops(20.0, 1.0)), (Some(Verdict::Fine), Some(Verdict::Worth)));
    let open = with(20.0, None);
    assert_eq!(verdict(&open, "converter-loop"), None);
    assert!(open.not_judged.iter().any(|line| line.contains("how much U1 switches is not known")), "{:?}", open.not_judged);
}

/// Two supplies that feed each other through a switch: the current is counted once, however long the way round is.
#[test]
fn supplies_that_feed_each_other() {
    let second = |text: String| text.replace("(net 2 \"A\")", "(net 20 \"VBAT\")");
    let switch =
        |name: &str, x: f64| second(part(name, "Package:SOT-23", (x, 20.0), &["+5V", "A"])).replace("bidirectional", "power_out");
    let items = r#"(net 20 "VBAT")"#.to_owned() + &unknown() + &switch("Q1", 20.0) + &switch("Q2", 40.0);
    let mut own = board(&items);
    own.circuit.known.insert("U1".into(), taking(0.5));
    let review = judge(&own);
    assert!(review.counted.iter().all(|own| own.amps < 0.51), "{:?}", review.counted);
    // a bead between them: from either side the current is what the chip takes, whichever is asked about first
    let bead = second(part("FB1", "Inductor_SMD:L", (30.0, 20.0), &["+5V", "A"])).replace("power_in", "passive");
    let mut own = board(&(r#"(net 20 "VBAT")"#.to_owned() + &unknown() + &bead));
    own.circuit.known.insert("U1".into(), taking(0.5));
    let copper = physics::Copper::new(&own.layout);
    let lines = physics::line::Lines::new(&copper);
    let net = |name: &str| own.layout.nets.iter().position(|net| net == name).unwrap();
    for order in [["+5V", "VBAT"], ["VBAT", "+5V"]] {
        let shared = Shared::default();
        let numbers = Numbers::new(&own, &lines, &copper, &shared);
        assert_eq!(order.map(|name| numbers.demand(net(name)).amps()), [0.5; 2], "{order:?}");
    }
}

/// The gate of a switch in a supply leads to ground, and so do all chips: that does not make one of them its converter.
#[test]
fn a_switch_is_no_converter() {
    let second = |text: String| text.replace("(net 2 \"A\")", "(net 20 \"+3V7\")");
    let switch = second(part("Q1", "Package:SOT-23", (20.0, 20.0), &["GND", "B", "A"]));
    let drain = r#"(pinfunction "A") (pintype "bidirectional")"#;
    assert!(switch.contains(drain));
    let switch = switch.replace(drain, r#"(pinfunction "A") (pintype "power_out")"#);
    let taker = second(part("U2", "Package:Q", (30.0, 25.0), &["A", "GND", "B"]));
    let items = r#"(net 20 "+3V7")"#.to_owned() + &unknown() + &switch + &taker;
    let mut own = board(&items);
    own.circuit.known.insert("U1".into(), taking(0.1));
    own.circuit.known.insert("U2".into(), taking(0.7));
    let review = judge(&own);
    let of = |net: &str| review.counted.iter().find(|own| own.net == net).map(|own| (own.amps * 1e3).round());
    assert_eq!(of("+5V"), Some(100.0), "{:?}", review.counted);
}

/// The coil of a converter stands where its chip is said to take the current: that is one current, not two.
#[test]
fn a_measured_current_is_not_counted_twice() {
    // J2 has been measured to take 1 A, U1 is said to take 1.5 A at full work: the rest of 0.5 A comes on top
    let items = unknown() + &part("J2", "Connector:X", (58.0, 10.0), &["+5V"]);
    let heat = |measured: f64| {
        let mut own = board(&items);
        own.circuit.known.insert("U1".into(), taking(1.5));
        let mut run = Run { seconds: 1.0, with_programs: true, ..Run::default() };
        run.amps.insert("J1".into(), vec![("1".into(), -measured)]);
        run.amps.insert("J2".into(), vec![("1".into(), measured)]);
        of(&judge(&own.after(run)), "copper-heat").unwrap().2
    };
    assert!((heat(1.0) - heat(0.0)).abs() < 0.1 * heat(0.0), "{} and {}", heat(1.0), heat(0.0));
}

#[test]
fn a_supply_without_any_capacitor_is_a_fault_whatever_flows() {
    let none = see(&unknown());
    assert_eq!(verdict(&none, "capacitor-none"), Some(Verdict::Worth));
    let one = see(&(unknown() + &part("C1", "C:C_0402_1005Metric", (55.0, 10.0), &["+5V", "GND"])));
    assert_eq!((verdict(&one, "capacitor-none"), verdict(&one, "capacitor-missing")), (None, None));
    let far = see(&(unknown() + &part("C1", "C:C_0402_1005Metric", (10.0, 10.0), &["+5V", "GND"])));
    assert_eq!(verdict(&far, "capacitor-missing"), Some(Verdict::Minor), "50 mm away");
}

#[test]
fn a_supply_dips_without_a_capacitor_near() {
    let share = |review: &Review| of(review, "supply-dip").map(|(verdict, _, share, _)| (verdict, share)).unwrap();
    let ((near, small), (far, large)) = (share(&fed(2.0, 1e-6)), share(&fed(50.0, 1e-6)));
    // the worse verdict comes first
    assert!(near > far && small < large, "{near:?} {small} %, {far:?} {large} %");
    assert!(large > 5.0 && far <= Verdict::Minor, "{large} %: 50 mm of thin trace have about 30 nH");
    let mut none = board(&unknown());
    none.circuit.known.insert("U1".into(), taking(0.4));
    assert!(share(&judge(&none)).1 > 0.0, "a supply without capacitors is judged as well");
    let (_, tiny) = share(&fed(2.0, 1e-9));
    assert!(tiny > small, "a nanofarad holds nothing for long: {tiny} against {small}");
}

#[test]
fn a_bus_without_pull_ups() {
    let bus = |rest: &str| {
        let on = |text: String| text.replace("\"A\"", "\"/I2C_SDA\"").replace("\"SCK\"", "\"SCL\"");
        let items = ground()
            + &part("U1", "Package:Q", (10.0, 10.0), &["A", "SCK", "GND", "+5V"])
            + &part("U2", "Package:Q", (60.0, 10.0), &["A", "SCK", "GND", "+5V"])
            + &line("A", (10.0, 10.0), (60.0, 10.0), 0.2)
            + &line("SCK", (10.0, 11.0), (60.0, 11.0), 0.2)
            + rest;
        let nets = NETS.iter().enumerate().map(|(id, name)| format!("(net {id} \"{name}\")")).collect::<Vec<_>>().join(" ");
        let text = format!(
            r#"(kicad_pcb (version 20241229) (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (25 "Edge.Cuts" user))
            {nets} (gr_rect (start 0 0) (end 80 40) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts")) {items})"#
        );
        judge(&Board::new("test", Layout::parse(&on(text)).unwrap()))
    };
    let review = bus("");
    let own = review.remarks.iter().find(|remark| remark.rule == crate::PULL_UPS).unwrap();
    assert_eq!((own.verdict, own.count), (Verdict::Worth, 2));
    assert_eq!(own.title, "The I2C bus I2C_SDA, SCL has no pull-up resistors on the board");
    // 50 mm have about 3 pF and two pins 20 pF: 0.85 times 45 kiloohms times that
    assert!((700.0..1300.0).contains(&own.found.as_ref().unwrap().value), "{:?}", own.found);
    let resistor = |name: &str, net: &str, y: f64| part(name, "R:R_0402", (30.0, y), &[net, "+5V"]);
    let one = bus(&resistor("R1", "A", 10.0));
    assert_eq!(one.remarks.iter().find(|remark| remark.rule == crate::PULL_UPS).unwrap().count, 1, "SCL has none");
    let both = bus(&(resistor("R1", "A", 10.0) + &resistor("R2", "SCK", 20.0)));
    assert_eq!(verdict(&both, crate::PULL_UPS), None);
    let plug = bus(&part("J1", "Connector:X", (70.0, 10.0), &["A", "SCK", "GND", "+5V"]));
    assert_eq!(verdict(&plug, crate::PULL_UPS), Some(Verdict::Minor), "a module may bring its own");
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
        let seen = crate::Seen { disturbed: vec![own], sags: vec![sag], field: Some(field), moved: ["A".to_owned()].into() };
        judge(&board(&items).after(Run { seconds: 1.0, with_programs: true, seen: Some(seen), ..Run::default() }))
    };
    let quiet = seen(0.3, false, 0.05, 20.0);
    let all = |review: &Review| ["crosstalk", "supply-dip", "radiated"].map(|rule| verdict(review, rule).unwrap());
    assert_eq!(all(&quiet), [Verdict::NotHere, Verdict::Fine, Verdict::Fine]);
    let loud = seen(1.8, true, 0.6, 50.0);
    assert_eq!(all(&loud), [Verdict::Serious, Verdict::Worth, Verdict::Worth]);
    let crosstalk = loud.remarks.iter().find(|remark| remark.rule == "crosstalk").unwrap();
    assert_eq!((crosstalk.basis, crosstalk.places[0].parts[0].as_str()), (crate::Basis::Run, "U1.1"));
    for level in [36.0, 44.0] {
        assert_eq!(verdict(&seen(0.3, false, 0.05, level), "radiated"), Some(Verdict::Minor), "within what is not known");
    }
}
