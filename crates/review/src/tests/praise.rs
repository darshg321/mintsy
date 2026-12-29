//! A good word has to go away when the very fault that it denies is put into a good board. Each area has a test here, or beside the rule: a
//! narrow trace (heat), lines of a pair that differ (signals), a clock over a slit (radiation), gaps at mains voltage (voltage).
use super::physics::{board, down, ground, judge, line, part, see, verdict};
use super::{Verdict, of};
use crate::circuit::Known;
use crate::{Board, Decision, Fault, Review, Run, Sag, Seen};
use board::needs::{Asked, Need, Without};
use serde_json::{Map, json};

fn known(model: &str, params: serde_json::Value) -> Known {
    Known { model: model.into(), params: params.as_object().cloned().unwrap_or_default(), ..Known::default() }
}

fn good(verdict: Option<Verdict>) -> bool {
    matches!(verdict, Some(Verdict::Fine | Verdict::NotHere))
}

/// Not fitted, as the board file says it.
fn left_out(part: &str) -> String {
    part.replace("(attr smd)", "(attr smd dnp)")
}

/// U1 makes 5 V and needs 10 µF close to its output; U2 takes some milliamperes; capacitors in microfarads with their distance from U1.
fn regulated(capacitors: &[(f64, f64)]) -> Board {
    let mut items = ground()
        + &part("U1", "Package:Q", (10.0, 10.0), &["+5V", "GND", "A"])
        + &part("U2", "Package:Q", (30.0, 10.0), &["+5V", "GND", "B"])
        + &line("+5V", (10.0, 10.0), (75.0, 10.0), 1.0)
        + &down(10.0, 11.0)
        + &down(30.0, 11.0);
    for (index, (_, mm)) in capacitors.iter().enumerate() {
        let x = 10.0 + mm;
        items += &(part(&format!("C{index}"), "C:C_1206_3216Metric", (x, 10.0), &["+5V", "GND"]) + &down(x, 11.0));
    }
    let mut board = board(&items);
    let there: Vec<(String, f64)> = capacitors.iter().enumerate().map(|(at, (uf, _))| (format!("C{at}"), uf * 1e-6)).collect();
    for (name, farads) in &there {
        board.circuit.known.insert(name.clone(), known("Capacitor", json!({ "farads": farads })));
    }
    board.circuit.known.insert("U1".into(), known("Ldo", json!({ "capacitors": [] })));
    board.circuit.known.insert("U2".into(), known("Chip", json!({ "supply_amps": 0.005 })));
    let need = Need { at: "OUT".into(), uf: 10.0, close: Some(1), without: Without::Oscillates, ..Need::default() };
    let (part, value, net) = ("U1".into(), String::new(), "+5V".into());
    board.asked = vec![Asked { part, value, pads: vec!["1".into()], net, to: None, need, there, unclear: Vec::new() }];
    board
}

fn running() -> Run {
    let amps = [("U1".to_owned(), vec![("1".to_owned(), -0.005)])].into();
    Run { seconds: 1.0, has_supply: true, amps, ..Run::default() }
}

const ABOUT_SUPPLIES: [&str; 5] = ["needed-capacitors", "supply-dip", "spare-capacitors", "capacitor-distance", "ferrite-beads"];

#[test]
fn supplies_whose_regulator_lacks_its_capacitor() {
    let see = |capacitors: &[(f64, f64)]| judge(&regulated(capacitors).after(running()));
    let whole = see(&[(10.0, 4.0), (0.1, 20.0)]);
    assert_eq!([0, 1].map(|at| verdict(&whole, ABOUT_SUPPLIES[at])), [Some(Verdict::Fine); 2]);
    for (capacitors, wanted, words) in [
        // what others have beside them, 15 mm away
        (&[(0.1, 15.0), (0.1, 20.0)][..], Verdict::Serious, "only 200 nF"),
        (&[], Verdict::Serious, "there is none"),
        (&[(4.7, 4.0)], Verdict::Worth, "4.7 µF"),
        (&[(10.0, 60.0), (0.1, 4.0)], Verdict::Worth, "60 mm"),
        (&[(10.0, 60.0)], Verdict::Worth, "0 µF there"),
    ] {
        let review = see(capacitors);
        let remark = review.remarks.iter().find(|remark| remark.rule == "needed-capacitors").unwrap();
        assert!(remark.verdict == wanted && remark.reason.contains(words), "{capacitors:?}: {remark:?}");
        let praised = ABOUT_SUPPLIES.into_iter().filter(|rule| good(verdict(&review, rule)));
        assert_eq!(praised.collect::<Vec<_>>(), [""; 0], "{capacitors:?}");
        assert_eq!(review.decision == Decision::DoNotOrder, wanted == Verdict::Serious);
    }
    // a regulator that the library does not know is not praised, and named
    let mut board = regulated(&[(10.0, 4.0)]).after(running());
    board.asked.clear();
    board.circuit.known.insert("U1".into(), Known::default());
    let review = judge(&board);
    assert_eq!(ABOUT_SUPPLIES.map(|rule| verdict(&review, rule)), [None; 5]);
    assert!(review.not_judged.iter().any(|line| line.contains("U1") && line.contains("data sheets")), "{:?}", review.not_judged);
}

#[test]
fn a_supply_that_holds_only_in_the_simulation() {
    let run = |capacitors: &[(f64, f64)]| {
        let sag = Sag { pin: "U2.1".into(), net: "+5V".into(), volts: 0.01 };
        let seen = Seen { sags: vec![sag], ..Seen::default() };
        judge(&regulated(capacitors).after(Run { with_programs: true, seen: Some(seen), ..running() }))
    };
    assert_eq!(verdict(&run(&[(10.0, 4.0)]), "supply-dip"), Some(Verdict::Fine));
    assert_eq!(verdict(&run(&[(0.1, 15.0)]), "supply-dip"), None);
}

#[test]
fn a_board_that_cannot_start() {
    let fault = |says: &str, kind: &'static str, part: &str| Fault {
        says: says.into(),
        kind,
        parts: vec![part.into()],
        ..Fault::default()
    };
    let with = |faults: Vec<Fault>| judge(&regulated(&[(10.0, 4.0)]).after(Run { faults, ..running() }));
    assert!(with(Vec::new()).decision != Decision::DoNotOrder);
    let says = "U2: EN is not connected to anything, so the chip does not start";
    let review = with(vec![fault(says, "level", "U2")]);
    assert_eq!((review.decision, review.headline.matches("EN is not connected").count()), (Decision::DoNotOrder, 1));
    assert!(review.headline.contains(says), "{}", review.headline);
    assert_eq!(review.remarks.iter().filter(|remark| remark.title.contains("EN is not")).count(), 1);
    // what a rule has said already is not said again by the simulation
    let missing = fault("U1 has no capacitor at +5V though its data sheet asks for one", "power", "U1");
    let review = judge(&regulated(&[]).after(Run { faults: vec![missing], ..running() }));
    assert_eq!(review.remarks.iter().filter(|remark| remark.verdict == Verdict::Serious).count(), 1);
    // nothing was plugged in: nobody knows whether it starts
    let review = judge(&regulated(&[(10.0, 4.0)]).after(Run { has_supply: false, ..running() }));
    assert!(review.decision == Decision::Unsure || review.decision == Decision::WithRisks);
    assert!(review.not_judged.iter().any(|line| line.contains("whether the board starts")), "{:?}", review.not_judged);
}

#[test]
fn usb_without_protection_at_a_socket_that_nobody_knows() {
    let lines = &["USB_D+", "USB_D-", "GND"];
    let open = part("J1", "Parts:918-418K2022Y40000", (5.0, 10.0), lines) + &part("U1", "Package:Q", (30.0, 10.0), lines);
    let guard = part("D1", "Package:SOT", (10.0, 10.0), lines);
    let guard = guard.replace("(attr smd)", r#"(property "Value" "USBLC6-2SC6" (at 0 0 0) (layer "F.Fab")) (attr smd)"#);
    assert_eq!(of(&see(&open), "static-discharge").map(|own| (own.0, own.3)), Some((Verdict::Minor, 2)));
    let guarded = see(&(open.clone() + &guard));
    let remark = guarded.remarks.iter().find(|remark| remark.rule == "static-discharge").unwrap();
    assert!(remark.verdict == Verdict::Fine && remark.title.contains("J1"), "{remark:?}");
    assert_eq!(verdict(&see(&(open + &left_out(&guard))), "static-discharge"), Some(Verdict::Minor));
    // between two chips no hand reaches the lines
    let inside = part("U2", "Package:Q", (5.0, 10.0), lines) + &part("U1", "Package:Q", (30.0, 10.0), lines);
    assert_eq!(verdict(&see(&inside), "static-discharge"), None);
}

#[test]
fn a_crystal_without_its_capacitors() {
    let with = |capacitors: &dyn Fn(&str) -> String, chip: Known| {
        let own = part("C1", "C:C_0402_1005Metric", (10.0, 6.0), &["A", "GND"])
            + &part("C2", "C:C_0402_1005Metric", (10.0, 14.0), &["B", "GND"]);
        let items = ground()
            + &part("Y1", "Crystal:X", (10.0, 10.0), &["A", "B"])
            + &part("U1", "Package:Q", (13.0, 10.0), &["A", "B", "GND"])
            + &capacitors(&own);
        let mut board = board(&items);
        for name in ["C1", "C2"] {
            board.circuit.known.insert(name.into(), known("Capacitor", json!({ "farads": 10e-12 })));
        }
        board.circuit.known.insert("Y1".into(), known("Crystal", json!({ "load_pf": 8.0 })));
        board.circuit.known.insert("U1".into(), chip);
        verdict(&judge(&board), "crystal-load")
    };
    assert_eq!(with(&str::to_owned, Known::default()), Some(Verdict::Fine));
    assert_eq!(with(&left_out, Known::default()), Some(Verdict::Minor));
    assert_eq!(with(&|_| String::new(), Known::default()), Some(Verdict::Minor));
    // a chip whose data sheet connects the crystal alone
    assert_eq!(with(&|_| String::new(), known("", json!({ "crystal_alone": true }))), None);
}

#[test]
fn an_antenna_with_copper_around_it() {
    let module = ground().replace("(xy 0.5 0.5) (xy 79.5 0.5)", "(xy 0.5 20) (xy 79.5 20)")
        + &part("U1", "RF:ESP32-WROOM", (40.0, 25.0), &["GND", "A", "B"]);
    let free = r#"(zone (net 0) (net_name "") (layers "F&B.Cu") (keepout (tracks not_allowed) (vias not_allowed) (pads allowed)
        (copperpour not_allowed) (footprints allowed)) (polygon (pts (xy 32 18) (xy 48 18) (xy 48 24) (xy 32 24))))"#;
    let clear = part("U1", "RF:ESP32-WROOM", (40.0, 25.0), &["", "A", "B"]) + free;
    assert_eq!(verdict(&see(&clear), "antenna-clear"), Some(Verdict::Fine));
    assert_eq!(verdict(&see(&(clear + &line("A", (34.0, 20.0), (46.0, 20.0), 0.3))), "antenna-clear"), Some(Verdict::Worth));
    // a footprint that does not say what it wants free
    let review = see(&module);
    assert_eq!(verdict(&review, "antenna-clear"), None);
    assert!(review.not_judged.iter().any(|line| line.contains("antennas") && line.contains("U1")), "{:?}", review.not_judged);
}

#[test]
fn a_voltage_that_nobody_knows() {
    let title = |net: &str| {
        let review = see(&part("U1", "Package:Q", (10.0, 10.0), &["+5V", "GND", net]));
        let remark = review.remarks.into_iter().find(|remark| remark.rule == "voltage-gap").unwrap();
        (remark.title, review.not_judged.join("\n").contains("+HV"))
    };
    assert_eq!(title("A"), ("The voltages are too low to need distance".to_owned(), false));
    assert_eq!(title("+HV"), ("The voltages that are known are too low to need distance".to_owned(), true));
}

#[test]
fn a_bead_with_nothing_behind_it() {
    let with = |behind: &str| {
        let items = ground()
            + &part("FB1", "L:L_0603", (10.0, 10.0), &["+5V", "A"])
            + &part("C1", "C:C_0805_2012Metric", (5.0, 10.0), &["+5V", "GND"])
            + behind;
        let mut board = board(&items);
        let farads: Map<_, _> = json!({ "farads": 22e-6 }).as_object().cloned().unwrap();
        for name in ["C1", "C2"] {
            board
                .circuit
                .known
                .insert(name.into(), Known { model: "Capacitor".into(), params: farads.clone(), ..Known::default() });
        }
        verdict(&judge(&board), "ferrite-beads")
    };
    let own = part("C2", "C:C_0805_2012Metric", (15.0, 10.0), &["A", "GND"]);
    assert_eq!([with(&own), with(&left_out(&own)), with("")], [Some(Verdict::Fine), None, None]);
}

#[test]
fn an_analog_line_beside_a_fast_one() {
    let beside = |distance: f64| -> Review {
        let ends = |net: &str, name: &str, y: f64| {
            part(&format!("U{name}1"), "Package:Q", (10.0, y), &[net, "", ""])
                + &part(&format!("U{name}2"), "Package:Q", (70.0, y), &[net, "", ""])
        };
        see(&(ground()
            + &ends("SCK", "1", 20.0)
            + &ends("ADC_IN", "2", 20.0 + distance)
            + &line("SCK", (10.0, 20.0), (70.0, 20.0), 0.2)
            + &line("ADC_IN", (10.0, 20.0 + distance), (70.0, 20.0 + distance), 0.2)))
    };
    assert_eq!(verdict(&beside(0.35), "analog-coupling"), Some(Verdict::Minor));
    assert!(matches!(verdict(&beside(8.0), "analog-coupling"), None | Some(Verdict::Fine)));
}

#[test]
fn a_supply_that_no_tip_reaches() {
    let wide = |size: &str| {
        let own = |name: &str, x: f64| part(name, "Package:Q", (x, 10.0), &["+5V", "GND", "A"]).replace("(size 0.6 0.5)", size);
        let review = see(&(own("U1", 10.0) + &own("U2", 20.0) + &own("U3", 30.0)));
        (verdict(&review, "test-points"), verdict(&review, "supply-probe"))
    };
    assert_eq!(wide("(size 1 0.9)"), (Some(Verdict::NotHere), None));
    assert_eq!(wide("(size 0.6 0.3)"), (None, Some(Verdict::Minor)));
}

#[test]
fn pins_too_fine_for_the_first_service() {
    let pins = |apart: f64| {
        let mut own = part("U1", "Package:Q", (10.0, 10.0), &["A", "B", "GND", "SCK"]);
        own = own.replace("(size 0.6 0.5)", &format!("(size 0.6 {})", apart / 2.0));
        for row in 1..4 {
            own = own.replace(&format!("(at 0 {row})"), &format!("(at 0 {})", f64::from(row) * apart));
        }
        verdict(&see(&own), "assembly-service")
    };
    assert_eq!(pins(0.5), Some(Verdict::Fine));
    assert!(!good(pins(0.2)), "{:?}", pins(0.2));
}
