//! Two transceivers on one pair, against the function tables of the MAX3078E.
#![allow(clippy::unwrap_used)]
use board::{Level, PartSpec};
use serde_json::json;
use testbench::{Bench, part, register, resistor};

fn chip(name: &str, side: &str, pair: [&str; 2]) -> PartSpec {
    let nets = ["DI", "DE", "RO", "RE"].map(|pin| (pin, format!("{pin}{side}")));
    let mut pins: Vec<(&str, &str)> = nets.iter().map(|(pin, net)| (*pin, net.as_str())).collect();
    pins.extend([("VCC", "3V3"), ("GND", "GND"), ("A", pair[0]), ("B", pair[1])]);
    let figures = json!({ "supply": [3.0, 3.6], "threshold": [-0.2, -0.05], "driver_ohms": 17, "input_ohms": 96_000 });
    part(name, "Rs485", "", figures, &pins)
}
fn bus(second: [&str; 2]) -> Bench {
    register(&rs485::MODULE);
    let mut bench = Bench::new(vec![chip("U1", "1", ["A", "B"]), chip("U2", "2", second), resistor("R1", 120.0, "A", "B")]);
    bench.drive("3V3", 3.3);
    for net in ["DI1", "DE1", "RE1", "DI2", "DE2", "RE2"] {
        bench.drive(net, 0.0);
    }
    bench.wait(1_000);
    bench
}

#[test]
fn what_one_side_sends_the_other_hears() {
    let mut bench = bus(["A", "B"]);
    // "true fail-safe": high while nobody drives and the pair is terminated
    assert_eq!((bench.level("RO1"), bench.level("RO2")), (Level::High, Level::High));
    bench.drive("DE1", 3.3);
    for high in [true, false, true, false] {
        bench.drive("DI1", if high { 3.3 } else { 0.0 });
        let wanted = if high { Level::High } else { Level::Low };
        assert_eq!((bench.level("RO1"), bench.level("RO2")), (wanted, wanted));
        let volts = |net: &str| bench.fabric.volts(bench.pin(net)).unwrap();
        // at least 1.5 V at 54 ohms are promised, and this pair has 120
        assert!((volts("A") - volts("B")).abs() > 1.5);
    }
    bench.drive("RE2", 3.3);
    assert_eq!(bench.level("RO2"), Level::Floating);
    bench.quiet();
}

#[test]
fn turned_wires_turn_the_level() {
    let mut bench = bus(["B", "A"]);
    bench.drive("DE1", 3.3);
    bench.drive("DI1", 3.3);
    assert_eq!(bench.level("RO2"), Level::Low);
    bench.drive("DI1", 0.0);
    assert_eq!(bench.level("RO2"), Level::High);
}

#[test]
fn two_at_a_time_are_a_conflict() {
    let mut bench = bus(["A", "B"]);
    bench.drive("DE1", 3.3);
    bench.drive("DE2", 3.3);
    bench.drive("DI2", 3.3);
    bench.wait(1_000);
    assert!(bench.found("conflict"));
}
