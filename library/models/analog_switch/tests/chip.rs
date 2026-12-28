#![allow(clippy::unwrap_used)]
use testbench::{Bench, MS, chip, near, register, resistor};

/// A CD74HC4067 with a voltage at two of its channels and a load at the common pin.
fn bench(supply: f64) -> Bench {
    register(&analog_switch::MODULE);
    let pins = [
        ("COM", "OUT"),
        ("Y0", "A"),
        ("Y5", "B"),
        ("S0", "S0"),
        ("S1", "S1"),
        ("S2", "S2"),
        ("S3", "S3"),
        ("EN", "EN"),
        ("VCC", "+5V"),
        ("GND", "GND"),
    ];
    let mut bench = Bench::new(vec![chip("U1", "CD74HC4067", &pins), resistor("R1", 10e3, "OUT", "GND")]);
    bench.drive("+5V", supply);
    bench.drive("A", 1.0);
    bench.drive("B", 3.0);
    for net in ["S0", "S1", "S2", "S3", "EN"] {
        bench.drive(net, 0.0);
    }
    bench.wait(MS);
    bench
}
fn out(bench: &mut Bench) -> f64 {
    bench.wait(2 * MS);
    bench.fabric.volts(bench.pin("OUT")).unwrap_or(0.0)
}

/// The truth table on page 5: S0 is the lowest bit, and a high E switches all channels off. The resistance is the typical 70 ohms.
#[test]
fn one_of_sixteen() {
    let mut bench = bench(5.0);
    near(out(&mut bench), 10_000.0 / 10_070.0, 1e-3);
    bench.drive("S0", 5.0);
    near(out(&mut bench), 0.0, 1e-3);
    bench.drive("S2", 5.0);
    near(out(&mut bench), 3.0 * 10_000.0 / 10_070.0, 1e-3);
    assert_eq!(bench.state("U1")["connected"]["COM"], "Y5");
    bench.drive("EN", 5.0);
    near(out(&mut bench), 0.0, 1e-3);
    // the other way round: what is driven into the common pin comes out of the channel
    bench.release("B");
    bench.drive("EN", 0.0);
    bench.drive("OUT", 2.0);
    bench.wait(2 * MS);
    near(bench.fabric.volts(bench.pin("B")).unwrap(), 2.0, 1e-3);
    bench.quiet();
}

/// 3.3 V at an input of an HC chip on 5 V is below the 3.5 V that count as high for sure. It works, and there is a finding.
#[test]
fn a_weak_level_is_found_and_works() {
    let mut bench = bench(5.0);
    bench.drive("S0", 3.3);
    bench.drive("S2", 3.3);
    near(out(&mut bench), 3.0 * 10_000.0 / 10_070.0, 1e-3);
    bench.wait(1_000 * MS);
    assert!(bench.found("level"), "{:?}", bench.fabric.findings());
    // an open input too
    let mut open = self::bench(3.3);
    open.release("S1");
    open.wait(1_000 * MS);
    assert!(open.found("level"), "{:?}", open.fabric.findings());
}

#[test]
fn without_supply_nothing_is_connected() {
    let mut bench = bench(0.0);
    near(out(&mut bench), 0.0, 1e-3);
}
