//! Parts that boards use without naming a product: the symbols of `KiCad` for all of a sort.
use super::polarity::board_of;
use super::*;
use crate::identify::Status;

/// Nets of a part by its roles, "A=/X B=GND".
fn nets(built: &Built, reference: &str) -> String {
    let pins: Vec<String> = find(&built.spec, reference)
        .pins
        .iter()
        .map(|pin| format!("{}={}", pin.name, pin.net.as_deref().unwrap_or("-")))
        .collect();
    pins.join(" ")
}
fn inner(built: &Built, module: &str) -> Vec<String> {
    let start = format!("{module}/");
    built.spec.parts.iter().filter(|part| part.reference.starts_with(&start)).map(|part| part.reference.clone()).collect()
}

#[test]
fn an_encoder_with_a_button_is_two_parts() {
    let built = board_of(
        "SW1 x Device:RotaryEncoder_Switch A:A=/A B:B=/B C:C=GND S1:S1=/PUSH S2:S2=GND
         SW2 x Device:RotaryEncoder A:A=/A2 B:B=/B2 C:C=GND
         SW3 x Device:RotaryEncoder_Switch_MP A:A=/A3 B:B=/B3 C:C=GND S1:S1=/P3 S2:S2=GND MP:MP=GND",
    );
    assert_eq!(inner(&built, "SW1"), ["SW1/1", "SW1/2"]);
    assert_eq!((find(&built.spec, "SW1/1").model.as_str(), find(&built.spec, "SW1/2").model.as_str()), ("Encoder", "Switch"));
    assert_eq!(nets(&built, "SW1/1"), "A=/A B=/B C=GND");
    assert_eq!(nets(&built, "SW1/2"), "1=/PUSH 2=GND");
    assert_eq!((find(&built.spec, "SW2").model.as_str(), nets(&built, "SW2").as_str()), ("Encoder", "A=/A2 B=/B2 C=GND"));
    assert_eq!(nets(&built, "SW3/2"), "1=/P3 2=GND");
}

#[test]
fn rows_of_switches_have_as_many_as_pads_say() {
    let built = board_of(
        "SW1 x Switch:SW_DIP_x02 1=/A 2=/B 3=/C 4=/D
         SW2 x Switch:SW_DIP_x04 1=/E1 2=/E2 3=/E3 4=/E4 5=/F4 6=/F3 7=/F2 8=/F1",
    );
    assert_eq!(inner(&built, "SW1"), ["SW1/1", "SW1/2"], "and none of the ten others that the entry knows");
    assert_eq!((nets(&built, "SW1/1"), nets(&built, "SW1/2")), ("1=/A 2=/D".into(), "1=/B 2=/C".into()));
    assert_eq!(inner(&built, "SW2").len(), 4);
    assert_eq!(nets(&built, "SW2/3"), "1=/E3 2=/F3");
}

/// Each winding as it is drawn: 1 and 2, or as the number in the name of the symbol says.
#[test]
fn both_lines_go_through_a_choke() {
    let built = board_of(
        "FL1 x Device:Filter_EMI_CommonMode 1:1=/P 2:2=/P2 3:3=/N 4:4=/N2
         FL2 x Device:Filter_EMI_LL_1423 1:1=/P 2:2=/N 3:3=/N3 4:4=/P3
         L3 x Device:L_Coupled_1342 1:1=/P 2:2=/N4 3:3=/P4 4:4=/N",
    );
    for (coil, ends) in [
        ("FL1/1", "1=/P 2=/P2"),
        ("FL1/2", "1=/N 2=/N2"),
        ("FL2/1", "1=/P 2=/P3"),
        ("FL2/2", "1=/N 2=/N3"),
        ("L3/1", "1=/P 2=/P4"),
    ] {
        assert_eq!((find(&built.spec, coil).model.as_str(), nets(&built, coil).as_str()), ("Ferrite", ends), "{coil}");
    }
    let mut last: Vec<_> = find(&built.spec, "L3/2").pins.iter().filter_map(|pin| pin.net.clone()).collect();
    last.sort();
    assert_eq!(last, ["/N", "/N4"]);
}

#[test]
fn two_transistors_in_a_case_are_two() {
    let built = board_of(
        "Q1 x Transistor_BJT:Q_Dual_NPN_PNP_E1B1C2E2B2C1 1:E1=GND 2:B1=/B1 3:C2=/C2 4:E2=+5V 5:B2=/B2 6:C1=/C1
         Q2 x Transistor_FET:Q_Dual_NMOS_S1G1D2S2G2D1 1:S=GND 2:G=/G1 3:D=/D2 4:S=/S2 5:G=/G2 6:D=/D1
         Q3 x Transistor_BJT:Q_Dual_NPN_NPN_BRT_E1B1C2E2B2C1 1:E1=GND 2:B1=/X 3:C2=/Y 4:E2=GND 5:B2=/Z 6:C1=/W",
    );
    assert_eq!((find(&built.spec, "Q1/1").model.as_str(), find(&built.spec, "Q1/2").model.as_str()), ("Npn", "Pnp"));
    assert_eq!((nets(&built, "Q1/1"), nets(&built, "Q1/2")), ("B=/B1 C=/C1 E=GND".into(), "B=/B2 C=/C2 E=+5V".into()));
    assert_eq!((nets(&built, "Q2/1"), nets(&built, "Q2/2")), ("D=/D1 G=/G1 S=GND".into(), "D=/D2 G=/G2 S=/S2".into()));
    assert_eq!(find(&built.spec, "Q3").model, "Unmodelled", "a transistor without its resistors would be a wrong one");
}

#[test]
fn small_parts_by_their_symbols() {
    let named = |value: &str, symbol: &str, pads: &str| {
        let line = format!("X1 {value} {symbol} {pads}");
        let built = board_of(&line);
        let part = find(&built.spec, "X1");
        let roles: Vec<&str> = part.pins.iter().map(|pin| pin.name.as_str()).collect();
        (part.model.clone(), roles.join(" "))
    };
    let is = |model: &str, roles: &str| (model.to_owned(), roles.to_owned());
    assert_eq!(named("16MHz", "Device:Crystal_GND23", "1:1=/I 2:G=GND 3:G=GND 4:4=/O"), is("Crystal", "OSC1 GND GND OSC2"));
    assert_eq!(named("16MHz", "Device:Crystal_GND2", "1:1=/I 2:2=GND 3:3=/O"), is("Crystal", "OSC1 GND OSC2"));
    assert_eq!(named("16MHz", "Device:Crystal_GND3_Small", "1:1=/I 2:2=/O 3:3=GND"), is("Crystal", "OSC1 OSC2 GND"));
    assert_eq!(named("x", "Transistor_BJT:Q_NPN_BCEC", "1:B=/B 2:C=/C 3:E=GND 4:C=/C"), is("Npn", "B C E C"));
    assert_eq!(named("x", "Switch:SW_SPDT_312", "1:B=/X 2:C=/Y 3:A=/Z"), is("Selector", "COM T2 T1"));
    assert_eq!(named("x", "Switch:SW_SP3T", "1:1=/X 2:2=/Y 3:3=/Z 4:4=/W"), is("Selector", "T1 T2 COM T3"));
    assert_eq!(named("x", "Device:Antenna_Shield", "1:A=/RF 2:Shield=GND"), is("TestPoint", "1 2"));
    assert_eq!(named("x", "Device:LED_Dual_KAK", "1:K1=/X 2:A=/Y 3:K2=/Z"), is("DiodeArray", "K1 A K2"));
    assert_eq!(named("x", "Device:LED_GKRB", "1:GA=/X 2:K=GND 3:RA=/Y 4:BA=/Z"), is("DiodeArray", "G K R B"));
    // the names of the pins of these two are KiCad's own: they do not fit its drawing, and its drawing fits the name of the symbol
    assert_eq!(
        named("x", "Device:D_Schottky_Dual_CommonCathode_KAA_Parallel", "1:A=/X 2:K=/Y 3:K=/Z"),
        is("DiodeArray", "COM A1 A2")
    );
    assert_eq!(named("x", "Device:D_Schottky_Dual_Series_CKA_Split", "1:K=/X 2:K=/Y 3:A=/Z"), is("DiodeArray", "COM K2 A1"));
    assert_eq!(named("5V", "Relay:Relay_SPDT", "11=/C 12=/NC 14=/NO A1=/X A2=GND"), is("Relay", "COM NC NO COIL1 COIL2"));
    assert_eq!(named("Relay_SPDT", "Relay:Relay_SPDT", "11=/C 12=/NC 14=/NO A1=/X A2=GND").0, "Unmodelled", "of what voltage?");
}

#[test]
fn a_zener_diode_has_the_voltage_of_its_value() {
    for (value, volts) in [("5V1", 5.1), ("3.3V", 3.3), ("24V", 24.0), ("6.2±2%", 6.2)] {
        let found = identified(&part("D1", value, "Device:D_Zener", "", &[("1", "K", "/X"), ("2", "A", "GND")]));
        let clamp = found.part.unwrap();
        assert_eq!((clamp.model.as_str(), clamp.param_f64("zener", 0.0)), ("DiodeArray", volts), "{value}");
        assert_eq!(found.coverage.status, Status::Assumed);
    }
    let unknown = identified(&part("D1", "D_Zener", "Device:D_Zener", "", &[("1", "K", "/X"), ("2", "A", "GND")]));
    assert_eq!(unknown.coverage.status, Status::Unmodelled);
}

/// Two against each other in two pads were taken for one that shines one way only.
#[test]
fn a_light_for_both_directions_has_no_wrong_way_round() {
    let built = board_of(
        "D1 x Device:LED_Dual_Bidirectional 1:KA=/K 2:AK=GND
         R1 1k Device:R 1=/K 2=+5V
         U1 74HC04 74xx:74HC04 7:GND=GND 14:VCC=+5V",
    );
    let light = find(&built.spec, "D1");
    assert_eq!((light.model.as_str(), light.params["junctions"].as_array().unwrap().len()), ("DiodeArray", 2));
    assert!(!built.checks.iter().any(|finding| finding.message.contains("can never light")));
}

/// A1 and A2 are pins of the model for many diodes, but the entry of this one says that they are its two ends.
#[test]
fn a_clamp_for_both_directions_has_two_ends_in_any_footprint() {
    for (value, symbol) in [("SMAJ12CA", "Diode:SMAJ12CA"), ("SMF28CA", "Diode:SMF28CA")] {
        let clamp = part("D1", value, symbol, "own:clamp", &[("1", "A1", "+12V"), ("2", "A2", "GND")]);
        let roles: Vec<String> = identified(&clamp).part.unwrap().pins.into_iter().map(|pin| pin.name).collect();
        assert_eq!(roles, ["K", "A"], "{value}");
    }
}
