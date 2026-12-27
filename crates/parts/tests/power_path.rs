//! Charger with power path, lithium cell and boost converter, against the figures of their data sheets (SLUS810N for the
//! `BQ2407x`, SLVSF14B for the TPS61023).
mod common;
use board::{Fabric, Level};
use common::{board, close, codes, message, pin, state, volts};
use serde_json::json;

const MCU: &str = "U4 MCU VSS=GND PA0=/PG PA1=/CHG PA2=/EN1 PA3=/EN2 PA4=/CE PA5=/OFF";
const CHARGER: &str = "U3 PowerPathCharger IN=/VIN OUT=/OUT BAT=/BAT BAT=/BAT GND=GND TS=/TS CE=/CE EN1=/EN1 EN2=/EN2 ILIM=/ILIM \
                       ISET=/ISET TMR=/TMR SYSOFF=/OFF PGOOD=/PG CHG=/CHG out_volts:5.5 dppm_volts:4.3";
const AROUND: [&str; 7] = [
    MCU,
    "P3 Battery POS=/IO NEG=GND volts:3.3",
    "R1 Resistor 1=/PG 2=/IO ohms:10000",
    "R2 Resistor 1=/CHG 2=/IO ohms:10000",
    "R3 Resistor 1=/ISET 2=GND ohms:1780", // 890 / 1780 = 500 mA
    "R4 Resistor 1=/ILIM 2=GND ohms:1789", // 1610 / 1789 = 900 mA
    "TH1 Thermistor 1=/TS 2=GND ohms:10000 beta:3435",
];
const S: u64 = 1_000_000_000;

fn bench(charger: &str, extra: &[&str]) -> Fabric {
    let mut fabric = board(&[&AROUND[..], &[charger], extra].concat());
    for (name, volts) in [("PA2", 0.0), ("PA3", 3.3), ("PA4", 0.0), ("PA5", 0.0)] {
        let pin = pin(&fabric, name);
        fabric.mcu_drive(pin, volts, 30.0); // current limit from ILIM, charging allowed
    }
    fabric.advance_to(10_000_000);
    fabric
}
fn mode(fabric: &mut Fabric, name: &str, high: bool) {
    let pin = pin(fabric, name);
    fabric.mcu_drive(pin, if high { 3.3 } else { 0.0 }, 30.0);
}
fn figure(fabric: &Fabric, reference: &str, key: &str) -> Option<f64> {
    state(fabric, reference)[key].as_f64()
}
fn level(fabric: &Fabric, name: &str) -> Level {
    fabric.level(pin(fabric, name))
}

/// Figure 9-5 of the data sheet: 900 mA from the input, 500 mA set for the cell, a cell at 3.6 V.
#[test]
fn it_shares_the_input_like_figure_9_5() {
    let charger = CHARGER.replace("out_volts:5.5 dppm_volts:4.3", "out_volts:4.4 dppm_below:0.1");
    let cell = "BT1 Battery POS=/BAT NEG=GND volts:3.6 ohms:0.05";
    let at = |load: f64, out: f64| {
        let load = format!("R9 Resistor 1=/OUT 2=GND ohms:{}", out / load);
        bench(&charger, &["P1 Battery POS=/VIN NEG=GND volts:5.5 ohms:0.05", cell, &load])
    };
    let fabric = at(0.3, 4.4);
    assert!(close(volts(&fabric, "/OUT"), 4.4, 0.01), "{:?}", volts(&fabric, "/OUT"));
    assert!(close(figure(&fabric, "U3", "charge_amps"), 0.5, 0.005) && close(figure(&fabric, "U3", "input_amps"), 0.8, 0.01));
    assert_eq!((level(&fabric, "PA0"), level(&fabric, "PA1")), (Level::Low, Level::Low), "power good, charging");
    // the board takes 800 mA: 100 mA are left for the cell and the output is at VDPPM
    let fabric = at(0.8, 4.3);
    assert!(close(volts(&fabric, "/OUT"), 4.3, 0.01), "{:?}", volts(&fabric, "/OUT"));
    assert!(close(figure(&fabric, "U3", "charge_amps"), 0.1, 0.01), "{}", state(&fabric, "U3"));
    // 1.2 A: the cell adds 300 mA, and the output falls just below it
    let fabric = at(1.2, 3.585);
    assert_eq!(state(&fabric, "U3")["path"], json!("supplement"), "{}", state(&fabric, "U3"));
    assert!(close(volts(&fabric, "/OUT"), 3.6 - 0.3 * 0.1, 0.01), "{:?}", volts(&fabric, "/OUT"));
    assert!(close(figure(&fabric, "BT1", "amps"), 0.3, 0.01), "{}", state(&fabric, "BT1"));
    assert!(close(figure(&fabric, "P1", "amps"), 0.901, 0.01), "{}", state(&fabric, "P1"));
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn the_enable_pins_choose_the_input_current() {
    let load = "R9 Resistor 1=/OUT 2=GND ohms:3.6"; // about an ampere
    let mut fabric = bench(
        CHARGER,
        &["P1 Battery POS=/VIN NEG=GND volts:5 ohms:0.05", "BT1 LiPo POS=/BAT NEG=GND level:50 capacity_mah:1000", load],
    );
    for (en1, en2, amps) in [(false, false, 0.095), (true, false, 0.475), (false, true, 0.9), (true, true, 0.0)] {
        mode(&mut fabric, "PA2", en1);
        mode(&mut fabric, "PA3", en2);
        assert!(close(figure(&fabric, "U3", "input_amps"), amps, 0.01), "EN1 {en1} EN2 {en2}: {}", state(&fabric, "U3"));
        assert!(volts(&fabric, "/OUT").is_some_and(|v| v > 3.5), "the cell helps out: {:?}", volts(&fabric, "/OUT"));
    }
    // SYSOFF takes the cell away: in standby nothing feeds the output
    mode(&mut fabric, "PA5", true);
    assert!(volts(&fabric, "/OUT").is_none_or(|v| v < 0.01), "{:?}", volts(&fabric, "/OUT"));
}

#[test]
fn a_cell_goes_through_the_whole_cycle() {
    // 1 Ah at 500 mA in a thousandth of the time
    let cell = "BT1 LiPo POS=/BAT NEG=GND level:0 capacity_mah:1000 speed:1000";
    let mut fabric = bench(CHARGER, &["P1 Battery POS=/VIN NEG=GND volts:5 ohms:0.05", cell]);
    fabric.set("BT1", "level", &json!(0)).expect("setting");
    fabric.advance_to(20_000_000);
    let start = state(&fabric, "U3");
    assert!(start["phase"] == json!("charging") || start["phase"] == json!("precharge"), "{start}");
    let mut last = 0.0;
    let mut in_constant_voltage = false;
    while fabric.now() < 20 * S {
        fabric.advance_to(fabric.now() + 50_000_000);
        let (chip, cell) = (state(&fabric, "U3"), state(&fabric, "BT1"));
        let (amps, at) = (chip["charge_amps"].as_f64().unwrap_or(0.0), cell["terminal_volts"].as_f64().unwrap_or(0.0));
        assert!(at < 4.205, "never above 4.2 V: {cell}");
        // the pin mirrors the current: 1/400 of it through the resistor
        assert!(close(volts(&fabric, "/ISET"), amps / 400.0 * 1780.0, 0.01), "{:?} {chip}", volts(&fabric, "/ISET"));
        if chip["phase"] == json!("done") {
            break;
        }
        assert_eq!(level(&fabric, "PA1"), Level::Low, "CHG shows the first cycle");
        in_constant_voltage |= at > 4.195 && amps < 0.4;
        last = amps;
    }
    assert!(in_constant_voltage && last < 0.08, "it ends at a tenth of 500 mA, last seen {last}");
    assert!(figure(&fabric, "BT1", "level").is_some_and(|percent| percent > 97.0), "{}", state(&fabric, "BT1"));
    // 1 Ah / 0.5 A = 2 h of constant current and some of constant voltage: 7 to 10 s here
    assert!((7 * S..11 * S).contains(&fabric.now()), "{}", fabric.now());
    assert_eq!((level(&fabric, "PA1"), level(&fabric, "PA0")), (Level::High, Level::Low));
    // it is topped up once it has fallen by 100 mV, and CHG keeps quiet about that
    fabric.set("BT1", "level", &json!(85)).expect("setting");
    fabric.advance_to(fabric.now() + 100_000_000);
    assert_eq!((state(&fabric, "U3")["phase"].clone(), level(&fabric, "PA1")), (json!("charging"), Level::High));
}

#[test]
fn an_empty_cell_gets_a_tenth_of_the_current_first() {
    // a source of 2.5 V stands for a cell that never recovers
    let cell = "BT1 Battery POS=/BAT NEG=GND volts:2.5 ohms:0.1";
    let mut fabric = bench(CHARGER, &["P1 Battery POS=/VIN NEG=GND volts:5 ohms:0.05", cell]);
    assert!(close(figure(&fabric, "U3", "charge_amps"), 88.0 / 1780.0, 1e-3), "{}", state(&fabric, "U3"));
    fabric.advance_to(1799 * S);
    assert_eq!(state(&fabric, "U3")["phase"], json!("precharge"));
    fabric.advance_to(1801 * S);
    assert_eq!(state(&fabric, "U3")["phase"], json!("fault"), "tPRECHG with TMR open");
    assert!(close(figure(&fabric, "U3", "charge_amps"), 0.0, 1e-6));
    let mut changes = 0;
    let mut before = level(&fabric, "PA1");
    for step in 1..=200 {
        fabric.advance_to(1801 * S + step * 10_000_000);
        let now = level(&fabric, "PA1");
        changes += u32::from(now != before);
        before = now;
    }
    assert!((7..=9).contains(&changes), "CHG flashes at 2 Hz: {changes} changes in 2 s");
    // CE starts it again; 18k at TMR gives 48 * 18 = 864 s
    let mut fabric =
        bench(CHARGER, &["P1 Battery POS=/VIN NEG=GND volts:5 ohms:0.05", cell, "R8 Resistor 1=/TMR 2=GND ohms:18000"]);
    fabric.advance_to(863 * S);
    assert_eq!(state(&fabric, "U3")["phase"], json!("precharge"));
    fabric.advance_to(865 * S);
    assert_eq!(state(&fabric, "U3")["phase"], json!("fault"));
    mode(&mut fabric, "PA4", true);
    assert_eq!(state(&fabric, "U3")["phase"], json!("off"));
    mode(&mut fabric, "PA4", false);
    assert_eq!(state(&fabric, "U3")["phase"], json!("precharge"));
}

#[test]
fn a_weak_supply_is_not_pulled_down() {
    // 5 V behind 2 ohms, USB500 mode: at 4.5 V it gives 250 mA
    let weak = "P1 Battery POS=/VIN NEG=GND volts:5 ohms:2";
    let mut fabric = bench(CHARGER, &[weak, "BT1 LiPo POS=/BAT NEG=GND level:50 capacity_mah:1000"]);
    mode(&mut fabric, "PA2", true);
    mode(&mut fabric, "PA3", false);
    assert!(close(volts(&fabric, "/VIN"), 4.5, 0.01), "{:?} {}", volts(&fabric, "/VIN"), state(&fabric, "U3"));
    assert!(close(figure(&fabric, "U3", "charge_amps"), 0.25, 0.01), "{}", state(&fabric, "U3"));
    // it is let go of when less is needed
    mode(&mut fabric, "PA4", true);
    assert!(volts(&fabric, "/VIN").is_some_and(|v| v > 4.95), "{:?} {}", volts(&fabric, "/VIN"), state(&fabric, "U3"));
    // a supply that never gets to 4.5 V gives nothing, and the cell feeds the board
    mode(&mut fabric, "PA4", false);
    fabric.set("P1", "volts", &json!(4.3)).expect("setting");
    assert!(close(volts(&fabric, "/VIN"), 4.3, 0.01), "{:?} {}", volts(&fabric, "/VIN"), state(&fabric, "U3"));
    assert!(close(figure(&fabric, "U3", "input_amps"), 0.0, 1e-3), "{}", state(&fabric, "U3"));
    fabric.set("P1", "volts", &json!(5.0)).expect("setting");
    assert!(close(figure(&fabric, "U3", "charge_amps"), 0.25, 0.01), "{}", state(&fabric, "U3"));
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
    // with ILIM in charge nothing gives way: 900 mA through 2 ohms leave less than the cell has
    fabric.set("BT1", "level", &json!(20)).expect("setting");
    mode(&mut fabric, "PA3", true);
    mode(&mut fabric, "PA2", false);
    fabric.set("P1", "volts", &json!(4.6)).expect("setting");
    fabric.advance_to(fabric.now() + 100_000_000);
    assert!(message(&fabric, "supply-too-weak").contains("/VIN"));
}

#[test]
fn input_faults_leave_the_cell_in_charge() {
    let cell = "BT1 LiPo POS=/BAT NEG=GND level:50 capacity_mah:1000";
    let load = "R9 Resistor 1=/OUT 2=GND ohms:37.4";
    let mut fabric = bench(CHARGER, &["P1 Battery POS=/VIN NEG=GND volts:5 ohms:0.05", cell, load]);
    let from_cell = |fabric: &Fabric| {
        // 3.84 V behind 0.15 ohm of cell and 0.05 ohm of switch
        close(volts(fabric, "/OUT"), 3.84 * 37.4 / 37.6, 0.005) && level(fabric, "PA0") == Level::High
    };
    assert!(!from_cell(&fabric));
    for bad in [3.0, 3.85, 7.0] {
        fabric.set("P1", "volts", &json!(bad)).expect("setting");
        fabric.advance_to(fabric.now() + 5_000_000);
        assert!(from_cell(&fabric), "{bad} V in: {:?} {}", volts(&fabric, "/OUT"), state(&fabric, "U3"));
    }
    fabric.set("P1", "volts", &json!(5.0)).expect("setting");
    assert_eq!(level(&fabric, "PA0"), Level::High, "1.2 ms of deglitch");
    fabric.advance_to(fabric.now() + 1_300_000);
    assert_eq!(level(&fabric, "PA0"), Level::Low);
    // without a cell the input feeds the board as well
    fabric.set("BT1", "connected", &json!(false)).expect("setting");
    fabric.advance_to(fabric.now() + 2 * S);
    assert!(volts(&fabric, "/OUT").is_some_and(|v| v > 4.9), "{:?}", volts(&fabric, "/OUT"));
    assert!(["absent", "charging"].contains(&state(&fabric, "U3")["phase"].as_str().unwrap_or("")), "{}", state(&fabric, "U3"));
    assert_eq!(level(&fabric, "PA1"), Level::High, "CHG is off without a battery");
    // and finds a new one
    fabric.set("BT1", "connected", &json!(true)).expect("setting");
    fabric.advance_to(fabric.now() + 2 * S);
    assert!(close(figure(&fabric, "U3", "charge_amps"), 0.5, 0.01), "{}", state(&fabric, "U3"));
}

#[test]
fn a_hot_or_cold_cell_is_not_charged() {
    let mut fabric = bench(
        CHARGER,
        &["P1 Battery POS=/VIN NEG=GND volts:5 ohms:0.05", "BT1 LiPo POS=/BAT NEG=GND level:50 capacity_mah:1000"],
    );
    assert!(close(volts(&fabric, "/TS"), 0.75, 0.01), "75 uA through 10k: {:?}", volts(&fabric, "/TS"));
    // the note below table 8.5: trip points at 0 and 50 C with a 10k thermistor
    for (celsius, charges) in [(25, true), (45, true), (55, false), (25, true), (3, true), (-5, false)] {
        fabric.set("TH1", "temperature_c", &json!(celsius)).expect("setting");
        let amps = figure(&fabric, "U3", "charge_amps").unwrap_or(0.0);
        assert_eq!(amps > 0.4, charges, "{celsius} C: {} at {:?}", state(&fabric, "U3"), volts(&fabric, "/TS"));
        assert_eq!(level(&fabric, "PA1"), Level::Low, "CHG stays on");
    }
    assert!(message(&fabric, "charger-temperature").contains("U3"));
}

#[test]
fn resistors_that_are_missing_stop_the_charge() {
    let supply = ["P1 Battery POS=/VIN NEG=GND volts:5 ohms:0.05", "BT1 LiPo POS=/BAT NEG=GND level:50"];
    // table 7-1: "Leaving ILIM unconnected disables all charging", also in the USB modes
    let mut fabric = bench(&CHARGER.replace("ILIM=/ILIM", "ILIM=-"), &supply);
    mode(&mut fabric, "PA2", true);
    mode(&mut fabric, "PA3", false);
    assert!(close(figure(&fabric, "U3", "charge_amps"), 0.0, 1e-9));
    assert!(volts(&fabric, "/OUT").is_some_and(|v| v > 4.9), "the board still runs from the input");
    assert!(message(&fabric, "charger-resistor").contains("ILIM"));
    let fabric = bench(&CHARGER.replace("ISET=/ISET", "ISET=GND"), &supply);
    assert!(close(figure(&fabric, "U3", "charge_amps"), 0.0, 1e-9));
    assert!(message(&fabric, "charger-resistor").contains("shorted"));
}

#[test]
fn an_led_from_a_status_pin_to_ground_stays_dark() {
    let led = |wiring: [&str; 2]| {
        let mut fabric = board(&[
            MCU,
            "P1 Battery POS=/VIN NEG=GND volts:5 ohms:0.05",
            &CHARGER.replace("CHG=/CHG", "CHG=-"),
            wiring[0],
            wiring[1],
            "R3 Resistor 1=/ISET 2=GND ohms:1780",
            "R4 Resistor 1=/ILIM 2=GND ohms:1789",
            "R5 Resistor 1=/TS 2=GND ohms:10000",
        ]);
        fabric.advance_to(2 * S);
        fabric
    };
    let fabric = led(["R1 Resistor 1=/VIN 2=/A ohms:1000", "D1 Led A=/A K=/PG vf:2.0"]);
    assert_eq!(state(&fabric, "D1")["lit"], json!(true));
    assert!(!codes(&fabric).contains(&"open-drain-no-pull-up"), "{:#?}", fabric.findings());
    let fabric = led(["R1 Resistor 1=/PG 2=/A ohms:1000", "D1 Led A=/A K=GND vf:2.0"]);
    assert_eq!(state(&fabric, "D1")["lit"], json!(false));
    assert!(message(&fabric, "open-drain-no-pull-up").contains("PGOOD"));
}

#[test]
fn a_short_opens_the_battery_switch() {
    let short = "SW1 Switch 1=/OUT 2=GND";
    let mut fabric = bench(CHARGER, &["BT1 LiPo POS=/BAT NEG=GND level:80 ohms:0.1 amps_max:20", short]);
    assert!(close(volts(&fabric, "/OUT"), 4.02, 0.01), "{:?}", volts(&fabric, "/OUT"));
    fabric.set("SW1", "closed", &json!(true)).expect("setting");
    fabric.advance_to(fabric.now() + S);
    assert!(volts(&fabric, "/OUT").is_none_or(|v| v < 0.01));
    assert!(message(&fabric, "supply-short").contains("U3"));
    fabric.set("SW1", "closed", &json!(false)).expect("setting");
    fabric.advance_to(fabric.now() + S);
    assert!(close(volts(&fabric, "/OUT"), 4.02, 0.01), "tries again every 60 ms: {:?}", volts(&fabric, "/OUT"));
}

#[test]
fn a_cell_runs_down_and_protects_itself() {
    // 1 Ah through 7.5 ohms: about half an ampere, two hours, in 7 seconds
    let mut fabric = board(&[
        "U4 MCU VSS=GND PA0=/BAT",
        "BT1 LiPo POS=/BAT NEG=GND NTC=/NTC level:100 capacity_mah:1000 speed:1000 ohms:0.1",
        "R1 Resistor 1=/BAT 2=GND ohms:7.5",
        "P1 Battery POS=/REF NEG=GND volts:3.3",
        "R2 Resistor 1=/REF 2=/NTC ohms:10000",
    ]);
    assert!(close(volts(&fabric, "/BAT"), 4.2 * 7.5 / 7.6, 0.005), "{:?}", volts(&fabric, "/BAT"));
    assert!(close(volts(&fabric, "/NTC"), 1.65, 0.001));
    fabric.advance_to(3_600_000_000);
    // ampere-hours: an hour at 0.52 A is half of it
    let level = figure(&fabric, "BT1", "level").unwrap_or(0.0);
    assert!((45.0..52.0).contains(&level), "{level}");
    fabric.advance_to(8 * S);
    assert_eq!(state(&fabric, "BT1")["protection"], json!("empty"), "{}", state(&fabric, "BT1"));
    assert!(volts(&fabric, "/BAT").is_none_or(|v| v < 0.01), "{:?}", volts(&fabric, "/BAT"));
    // a charger gets in through the body diode and closes it again
    let charger = pin(&fabric, "PA0");
    fabric.mcu_drive(charger, 4.2, 0.5);
    fabric.advance_to(fabric.now() + S);
    assert_eq!(state(&fabric, "BT1")["protection"], json!("closed"), "{}", state(&fabric, "BT1"));
    fabric.mcu_release(charger);
    assert!(volts(&fabric, "/BAT").is_some_and(|v| v > 3.0));

    // a short: off after its delay, on again when the short is gone
    let mut fabric = board(&["U4 MCU VSS=GND", "BT1 LiPo POS=/BAT NEG=GND", "SW1 Switch 1=/BAT 2=GND"]);
    fabric.set("SW1", "closed", &json!(true)).expect("setting");
    fabric.advance_to(100_000_000);
    assert!(close(figure(&fabric, "BT1", "amps"), 0.0, 1e-9), "{}", state(&fabric, "BT1"));
    assert!(message(&fabric, "supply-short").contains("protection"));
    fabric.set("SW1", "closed", &json!(false)).expect("setting");
    fabric.advance_to(200_000_000);
    assert!(volts(&fabric, "/BAT").is_some_and(|v| v > 3.7), "{}", state(&fabric, "BT1"));
}

const BOOST: &str = "U2 Boost VIN=/V SW=/SW VOUT=/OUT FB=/FB EN=/EN GND=GND vref:0.595 vin_min:1.7 vin_stop:0.4 vin_max:5.5 \
                     out_max:5.7 switch_amps:3.7 short_amps:0.35 pass_through:true pass_ohms:0.068 efficiency:0.9";

fn boosted(volts: f64, boost: &str, load: f64) -> Fabric {
    board(&[
        "U4 MCU VSS=GND PA0=/EN",
        &format!("P1 Battery POS=/V NEG=GND volts:{volts} ohms:0.02"),
        "R9 Resistor 1=/EN 2=/V ohms:100000",
        "L1 Ferrite 1=/V 2=/SW ohms:0.02",
        boost,
        "R1 Resistor 1=/OUT 2=/FB ohms:732000",
        "R2 Resistor 1=/FB 2=GND ohms:100000",
        &format!("R3 Resistor 1=/OUT 2=GND ohms:{load}"),
    ])
}

#[test]
fn a_boost_converter_boosts_passes_and_disconnects() {
    let set = 0.595 * 8.32;
    let mut fabric = boosted(3.7, BOOST, 10.0);
    assert!(close(volts(&fabric, "/OUT"), set, 0.01), "{:?} {}", volts(&fabric, "/OUT"), state(&fabric, "U2"));
    // power in = power out / 0.9
    let (watts, amps) = (set * set / 10.0, figure(&fabric, "P1", "amps").unwrap_or(0.0));
    assert!(close(Some(amps), watts / 0.9 / (3.7 - amps * 0.04), 0.02), "{amps}");
    // true disconnect: nothing passes when it is off
    let enable = pin(&fabric, "PA0");
    fabric.mcu_drive(enable, 0.0, 30.0);
    assert!(volts(&fabric, "/OUT").is_none_or(|v| v < 0.01), "{:?}", volts(&fabric, "/OUT"));
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
    // 7.3.5: an input above the target goes straight through
    let fabric = boosted(5.4, BOOST, 10.0);
    assert!(close(volts(&fabric, "/OUT"), 5.4 * 10.0 / 10.108, 0.01), "{:?}", volts(&fabric, "/OUT"));
    assert_eq!(state(&fabric, "U2")["mode"], json!("pass-through"));
    // 7.3.1: starts at 1.7 V, and once it runs it goes on down to 0.4 V
    let mut fabric = boosted(1.5, BOOST, 1000.0);
    assert!(volts(&fabric, "/OUT").is_none_or(|v| v < 0.01));
    assert!(message(&fabric, "undervoltage-lockout").contains("1.70 V"));
    fabric.set("P1", "volts", &json!(2.0)).expect("setting");
    fabric.set("P1", "volts", &json!(0.9)).expect("setting");
    assert_eq!(volts(&fabric, "/OUT").map(|v| v > 4.9), Some(false), "EN hangs on the input and is below 1.2 V now");
}

#[test]
fn a_boost_converter_has_limits() {
    // 3.7 A in the coil at 3 V in, 4.95 V out: 3.7 * 3 * 0.9 / 4.95 = 2 A at the output
    let fabric = boosted(3.0, BOOST, 1.5);
    assert!(volts(&fabric, "/OUT").is_some_and(|v| v < 4.9), "{:?} {}", volts(&fabric, "/OUT"), state(&fabric, "U2"));
    assert!(message(&fabric, "supply-short").contains("U2"));
    let fabric = boosted(3.7, BOOST, 0.05);
    assert!(close(figure(&fabric, "U2", "amps"), 0.35, 0.01), "{}", state(&fabric, "U2"));
    // the lower resistor is missing: FB sees the output itself and holds it at the reference. The upper one is missing:
    // it runs up to its overvoltage protection
    let lines = |line: &'static str| {
        board(&[
            "U4 MCU VSS=GND",
            "P1 Battery POS=/V NEG=GND volts:3.7",
            "L1 Ferrite 1=/V 2=/SW ohms:0.02",
            BOOST,
            line,
            "R9 Resistor 1=/EN 2=/V ohms:1000",
            "R3 Resistor 1=/OUT 2=GND ohms:100",
        ])
    };
    let fabric = lines("R2 Resistor 1=/FB 2=GND ohms:100000");
    assert!(close(volts(&fabric, "/OUT"), 5.7, 0.01), "{:?}", volts(&fabric, "/OUT"));
    assert!(message(&fabric, "boost-feedback").contains("U2"));
}

#[test]
fn a_boost_converter_with_a_diode_leaks_through_when_off() {
    let mut fabric = board(&[
        "U4 MCU VSS=GND PA0=/EN",
        "P1 Battery POS=/V NEG=GND volts:3.7 ohms:0.02",
        "L1 Ferrite 1=/V 2=/SW ohms:0.05",
        "U2 Boost VIN=/V SW=/SW FB=/FB EN=/EN GND=GND vref:0.6 vin_min:2 vin_max:24 out_max:28 switch_amps:4",
        "D1 Diode A=/SW K=/OUT vf:0.35 ohms:0.05 amps_max:3",
        "R1 Resistor 1=/OUT 2=/FB ohms:190000",
        "R2 Resistor 1=/FB 2=GND ohms:10000",
        "R3 Resistor 1=/OUT 2=GND ohms:100",
    ]);
    assert!(volts(&fabric, "/OUT").is_some_and(|v| (3.2..3.4).contains(&v)), "{:?}", volts(&fabric, "/OUT"));
    let enable = pin(&fabric, "PA0");
    fabric.mcu_drive(enable, 3.3, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 12.0, 0.02), "{:?} {}", volts(&fabric, "/OUT"), state(&fabric, "U2"));
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
}

/// Whatever is wired together, it settles and stays within what its sources can give.
#[test]
fn random_chargers_and_converters_settle() {
    const NETS: [&str; 7] = ["GND", "GND", "/A", "/B", "/C", "/D", "/E"];
    let mut seed = 0x2F6E_2B1D_u32;
    let mut random = move |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % below
    };
    let mut unstable = 0;
    for _ in 0..400 {
        let mut lines =
            vec!["U4 MCU VSS=GND PA0=/A PA1=/B".to_string(), "B1 Battery POS=/A NEG=GND volts:5 ohms:0.2".to_string()];
        for n in 0..9 {
            let kind = random(8);
            let mut net = || NETS[random(NETS.len())];
            let (a, b, c, d) = (net(), net(), net(), net());
            lines.push(match kind {
                0 => format!(
                    "U1{n} PowerPathCharger IN={a} OUT={b} BAT={c} GND=GND TS={d} EN1={a} EN2=GND ISET=/I{n} ILIM=/I{n} out_volts:5.5 \
                     dppm_volts:4.3"
                ),
                1 => format!("BT{n} LiPo POS={a} NEG=GND level:30 capacity_mah:300 speed:1000"),
                2 => format!("{} vin_min:1.8", BOOST.replace("U2", &format!("U2{n}")).replace("/V", a).replace("/OUT", b).replace("/FB", c)),
                3 => format!("L1{n} Ferrite 1={a} 2=/SW ohms:0.05"),
                4 => format!("U3{n} Ldo IN={a} OUT={b} EN={a} GND=GND volts:3.3"),
                5 => format!("D1{n} Diode A={a} K={b}"),
                6 => format!("R1{n} Resistor 1={a} 2={b} ohms:1000"),
                _ => format!("R1{n} Resistor 1={a} 2={b} ohms:20"),
            });
            if kind == 0 {
                lines.push(format!("R2{n} Resistor 1=/I{n} 2=GND ohms:1500"));
            }
        }
        let mut fabric = board(&lines.iter().map(String::as_str).collect::<Vec<_>>());
        fabric.advance_to(2 * S);
        if codes(&fabric).contains(&"unstable") {
            unstable += 1;
            println!("{lines:#?} {:?}", message(&fabric, "unstable"));
            continue;
        }
        for net in &NETS[1..] {
            let volts = volts(&fabric, net).unwrap_or(0.0);
            assert!(volts.abs() < 20.0, "{net} at {volts} V on {lines:#?}");
        }
    }
    println!("{unstable} of 400 oscillate");
    assert!(unstable < 8, "{unstable} of 400 boards oscillate");
}
