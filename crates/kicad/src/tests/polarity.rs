//! Which end of a diode or light is which, and lights that sit the wrong way round.
use super::*;
use crate::arrow;
use crate::identify::Status;
use crate::sexpr;

/// The LED of an Arduino Nano as somebody has brought it over from EAGLE: no names at the pins, triangle and bar in pieces.
const FROM_EAGLE: &str = r#"(symbol "LED"
  (symbol "LED_1_0"
    (polyline (pts (xy -2.032 -0.762) (xy -3.429 -2.159)))
    (polyline (pts (xy 0 -2.54) (xy -1.27 -2.54)) (fill (type none)))
    (polyline (pts (xy 0 -2.54) (xy -1.27 0)))
    (polyline (pts (xy 0 0) (xy -1.27 0)))
    (polyline (pts (xy 0 0) (xy 0 -2.54)))
    (polyline (pts (xy 1.27 -2.54) (xy 0 -2.54)))
    (polyline (pts (xy 1.27 0) (xy 0 -2.54)))
    (polyline (pts (xy 1.27 0) (xy 0 0)))
    (polyline (pts (xy -3.429 -2.159) (xy -3.048 -1.27) (xy -2.54 -1.778) (xy -3.429 -2.159)) (fill (type outline))))
  (symbol "LED_1_1"
    (pin passive line (at 0 2.54 270) (length 2.54) (name "~") (number "1"))
    (pin passive line (at 0 -5.08 90) (length 2.54) (name "~") (number "2"))))"#;

#[expect(clippy::unnecessary_wraps, reason = "as a drawing says it")]
fn ends(pads: [&str; 2]) -> Option<[String; 2]> {
    Some(pads.map(str::to_owned))
}

fn arrow(text: &str) -> Option<[String; 2]> {
    arrow::of_symbol(sexpr::parse(text).unwrap().root())
}

#[test]
fn the_triangle_points_to_the_cathode() {
    assert_eq!(arrow(FROM_EAGLE), ends(["1", "2"]));
    // the same with the numbers changed over
    let turned = FROM_EAGLE.replace("\"1\"", "\"x\"").replace("\"2\"", "\"1\"").replace("\"x\"", "\"2\"");
    assert_eq!(arrow(&turned), ends(["2", "1"]));
    // without its bar it is an arrow like any other, and so is one whose bar is at the other end
    let no_bar = FROM_EAGLE.replace("(xy 0 -2.54) (xy -1.27 -2.54)", "(xy 0 -9) (xy -1.27 -9)");
    let no_bar = no_bar.replace("(xy 1.27 -2.54) (xy 0 -2.54)", "(xy 1.27 -9) (xy 0 -9)");
    assert_eq!(arrow(&no_bar), None);
    // filled triangles are closed by themselves, and a bar may be a thin box
    let filled = r#"(symbol "D"
      (symbol "D_0_1"
        (polyline (pts (xy 1.27 1.27) (xy 1.27 -1.27) (xy -1.27 0)) (fill (type outline)))
        (rectangle (start -1.27 1.27) (end -1.52 -1.27) (fill (type outline))))
      (symbol "D_1_1"
        (pin passive line (at 3.81 0 180) (length 2.54) (name "") (number "7"))
        (pin passive line (at -3.81 0 0) (length 2.54) (name "") (number "8"))))"#;
    assert_eq!(arrow(filled), ends(["7", "8"]));
    // a clamp for both directions has two that point against each other
    let both = r#"(symbol "TVS"
      (symbol "TVS_0_1"
        (polyline (pts (xy 0 1.27) (xy 0 -1.27)))
        (polyline (pts (xy -2.54 1.27) (xy -2.54 -1.27) (xy 0 0) (xy -2.54 1.27)))
        (polyline (pts (xy 2.54 1.27) (xy 2.54 -1.27) (xy 0 0) (xy 2.54 1.27))))
      (symbol "TVS_1_1"
        (pin passive line (at -3.81 0 0) (length 1.27) (name "~") (number "1"))
        (pin passive line (at 3.81 0 180) (length 1.27) (name "~") (number "2"))))"#;
    assert_eq!(arrow(both), None);
}

fn light(symbol: &str, footprint: &str, pads: [&str; 2], arrow: Option<[String; 2]>) -> Identified {
    let pads = pads.map(|pad| (pad, "", "/X"));
    identified(&Component { arrow, ..part("D1", "Green", symbol, footprint, &pads) })
}

fn roles(found: &Identified) -> Vec<&str> {
    found.part.as_ref().unwrap().pins.iter().map(|pin| pin.name.as_str()).collect()
}

#[test]
fn names_then_pads_then_the_drawing_say_which_end_is_which() {
    let drawn = light("Own:LED", "Own:LED_0805", ["1", "2"], ends(["1", "2"]));
    assert_eq!(roles(&drawn), ["A", "K"]);
    assert!(drawn.findings.is_empty() && drawn.coverage.status == Status::Modelled, "{:?}", drawn.coverage);
    let by_pads = light("Own:LED", "Own:LED_0805", ["A", "C"], ends(["C", "A"]));
    assert_eq!(roles(&by_pads), ["A", "K"], "the letters beat the drawing");
    let named = part("D1", "Green", "Own:LED", "Own:LED_0805", &[("1", "K", "/X"), ("2", "A", "/Y")]);
    assert_eq!(roles(&identified(&Component { arrow: ends(["1", "2"]), ..named })), ["K", "A"], "and so do names");
    // a real diode of the library too, whose symbol somebody has drawn
    let diode = part("D2", "SS34", "Own:DIODE", "Own:SMA", &[("1", "", "/X"), ("2", "", "/Y")]);
    assert_eq!(roles(&identified(&Component { arrow: ends(["1", "2"]), ..diode.clone() })), ["A", "K"]);
    assert_eq!(roles(&identified(&diode)), ["K", "A"], "only custom says it");
}

/// Two footprints of a RAMPS 1.4: a triangle on the board between the pads, and a letter beside one of them.
#[test]
fn the_marks_of_a_footprint_say_it_where_the_symbol_does_not() {
    let marks = |text: &str| arrow::of_footprint(sexpr::parse(text).unwrap().root());
    let triangle = r#"(footprint "LED_0805"
      (fp_line (start 0.3 0.4) (end -0.3 0) (layer "F.SilkS")) (fp_line (start -0.3 0) (end 0.3 -0.4) (layer "F.SilkS"))
      (fp_line (start -0.3 -0.3) (end -0.3 0.3) (layer "F.SilkS")) (fp_line (start 0.3 -0.4) (end 0.3 0.4) (layer "F.SilkS"))
      (pad "1" smd rect (at -0.9375 0) (size 0.975 1.4)) (pad "2" smd rect (at 0.9375 0) (size 0.975 1.4)))"#;
    assert_eq!(marks(triangle), ends(["2", "1"]));
    let letter = |text: &str, x: f64| {
        format!(
            r#"(footprint "D_DO-41" (fp_text user "{text}" (at {x} -2.1) (layer "F.SilkS"))
              (pad "1" thru_hole rect (at 0 0) (size 2 2)) (pad "2" thru_hole oval (at 10.16 0) (size 2 2)))"#
        )
    };
    assert_eq!(marks(&letter("K", 0.0)), ends(["2", "1"]));
    assert_eq!(marks(&letter("A", 0.0)), ends(["1", "2"]));
    assert_eq!(marks(&letter("K", 5.0)), None, "between both it says nothing");
    assert_eq!(marks(&letter("D7", 0.0)), None);

    let light = |arrow, marks| {
        let pads = [("1", "", "/X"), ("2", "", "/Y")];
        identified(&Component { arrow, marks, ..part("D1", "Green", "Own:LED", "Own:LED_0805", &pads) })
    };
    let marked = light(None, ends(["1", "2"]));
    assert_eq!(roles(&marked), ["A", "K"]);
    assert!(marked.findings.is_empty(), "{:?}", marked.findings);
    let torn = light(ends(["2", "1"]), ends(["1", "2"]));
    assert_eq!(roles(&torn), ["K", "A"], "the symbol is what somebody meant");
    let [finding] = &torn.findings[..] else { panic!("{:?}", torn.findings) };
    assert!(finding.severity == Severity::Warning && finding.message.contains("do not agree"), "{finding:?}");
}

#[test]
fn what_nothing_tells_is_said() {
    let open = light("Own:LED", "Own:LED_0805", ["1", "2"], None);
    assert_eq!(roles(&open), ["K", "A"], "KiCad's way");
    assert_eq!(open.coverage.status, Status::Assumed);
    assert!(open.coverage.why.contains("which end is which"), "{}", open.coverage.why);
    let [finding] = &open.findings[..] else { panic!("{:?}", open.findings) };
    assert!(finding.severity == Severity::Info && finding.is_about("D1") && finding.message.contains("pad 1"), "{finding:?}");
    // symbols and footprints of KiCad leave no question open
    for (symbol, footprint) in [("Device:LED", "Own:LED_0805"), ("Own:LED", "LED_SMD:LED_0805_2012Metric")] {
        let known = light(symbol, footprint, ["1", "2"], None);
        assert!(known.findings.is_empty() && known.coverage.status == Status::Modelled, "{symbol} {footprint}");
        assert_eq!(roles(&known), ["K", "A"]);
    }
}

#[test]
fn a_drawing_against_the_footprint_is_a_light_the_wrong_way_round() {
    let wrong = light("Own:LED", "LED_SMD:LED_0805_2012Metric", ["1", "2"], ends(["1", "2"]));
    let [finding] = &wrong.findings[..] else { panic!("{:?}", wrong.findings) };
    assert!(finding.severity == Severity::Error && finding.message.contains("pad 1 is A (as drawn)"), "{}", finding.message);
}

/// Parts are as in `part`, one in a line: name, value, symbol and PAD=NET or PAD:NAME=NET.
pub(super) fn board_of(lines: &str) -> Built {
    let component = |line: &str| {
        let mut words = line.split_whitespace();
        let mut word = || words.next().unwrap();
        let (reference, value, symbol) = (word(), word(), word());
        let pads: Vec<(&str, &str, &str)> = words
            .map(|text| {
                let (pad, net) = text.split_once('=').unwrap();
                let (pad, name) = pad.split_once(':').unwrap_or((pad, ""));
                (pad, name, net)
            })
            .collect();
        part(reference, value, symbol, "", &pads)
    };
    let netlist = netlist(lines.lines().map(str::trim).filter(|line| !line.is_empty()).map(component).collect());
    linked::register();
    build(Library::built_in().unwrap(), &Harness::default(), netlist, BTreeMap::new(), &[]).unwrap()
}

/// The lights that the check of the wiring says something about.
fn dark(lines: &str) -> Vec<String> {
    let built = board_of(lines);
    let dark = built.checks.iter().filter(|finding| finding.message.contains("can never light"));
    dark.map(|finding| {
        assert_eq!((finding.severity, finding.kind), (Severity::Warning, board::Kind::Silent), "{finding:?}");
        finding.parts[0].clone()
    })
    .collect()
}

const CHIP: &str =
    "U1 74HC04 74xx:74HC04 1=/IN 2=/LAMP 3=/IN 4=/LAMP2 5=/IN 6=/P3 7:GND=GND 8=/P4 9=/IN 10=/P5 11=/IN 12=/P6 13=/IN 14:VCC=+5V";

#[test]
fn a_light_that_sits_backwards_can_never_light() {
    // between a supply and ground, and at an output, with the resistor on either side
    let dark_ones = format!(
        "{CHIP}
         D1 LED Device:LED 1:K=+5V 2:A=/A1
         R1 1k Device:R 1=/A1 2=GND
         D2 LED Device:LED 1:K=/LAMP 2:A=GND
         D3 LED Device:LED 1:K=/K3 2:A=GND
         R3 1k Device:R 1=/K3 2=/LAMP2
         D4 LED Device:LED 1:K=+5V 2:A=/A4
         R4 1k Device:R 1=/A4 2=/P3
         D5 LED Device:LED 1:K=/K5 2:A=GND
         RP5 1k Device:R_Pack02 1:R1.1=/K5 2:R2.1=/X 3:R2.2=/Y 4:R1.2=+5V"
    );
    assert_eq!(dark(&dark_ones), ["D1", "D2", "D3", "D4", "D5"]);
}

#[test]
fn nothing_is_said_about_a_light_that_can_light() {
    let good = format!(
        "{CHIP}
         D1 LED Device:LED 1:K=GND 2:A=/A1
         R1 1k Device:R 1=/A1 2=+5V
         D2 LED Device:LED 1:K=GND 2:A=/LAMP
         D3 LED Device:LED 1:K=/K3 2:A=+5V
         R3 1k Device:R 1=/K3 2=/LAMP2
         D4 LED Device:LED 1:K=/P3 2:A=/P4
         D5 LED Device:LED 1:K=/P4 2:A=/P3
         D6 LED Device:LED 1:K=/OUT 2:A=GND
         C6 1uF Device:C 1=/OUT 2=/P5
         D7 LED Device:LED 1:K=/K7 2:A=+5V
         Q7 AO3400A Transistor_FET:AO3400A 1:G=/P6 2:S=GND 3:D=/K7
         D8 LED Device:LED 1:K=GND 2:A=/PANEL
         J8 x Connector_Generic:Conn_01x02 1:Pin_1=/PANEL 2:Pin_2=GND
         D9 LED Device:LED 1:K=/OPEN9 2:A=/OPEN10"
    );
    assert_eq!(dark(&good), Vec::<String>::new());
    // below ground there is room for a light whose anode is on ground
    let split = "D1 LED Device:LED 1:K=/K1 2:A=GND\nR1 1k Device:R 1=/K1 2=-12V\nJ1 x Connector_Generic:Conn_01x02 1:Pin_1=-12V 2:Pin_2=GND";
    assert_eq!(dark(split), Vec::<String>::new());
}

#[test]
fn a_nameless_light_the_wrong_way_round_shows_after_a_fault() {
    let faults = ["swap D1.1 D1.2".to_owned()];
    let netlist = |arrow| {
        let light = Component { arrow, ..part("D1", "LED", "Own:LED", "", &[("1", "", "+5V"), ("2", "", "/K")]) };
        netlist(vec![
            light,
            part("R1", "1k", "Device:R", "", &[("1", "", "/K"), ("2", "", "GND")]),
            part("U1", "74HC04", "74xx:74HC04", "", &[("7", "GND", "GND"), ("14", "VCC", "+5V")]),
        ])
    };
    let dark = |arrow, faults: &[String]| {
        linked::register();
        let built = build(Library::built_in().unwrap(), &Harness::default(), netlist(arrow), BTreeMap::new(), faults).unwrap();
        built.checks.iter().any(|finding| finding.message.contains("can never light"))
    };
    assert!(!dark(ends(["1", "2"]), &[]) && dark(ends(["1", "2"]), &faults));
    assert!(dark(ends(["2", "1"]), &[]));
}
