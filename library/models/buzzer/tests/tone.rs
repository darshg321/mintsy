//! A buzzer with its other end switched to ground, as nearly every board has it.
#![allow(clippy::unwrap_used)]
use board::Ns;
use serde_json::json;
use testbench::{Bench, near, part, register, resistor};

const US: Ns = 1_000;

fn bench(active: bool) -> Bench {
    register(&buzzer::MODULE);
    let figures = json!({ "volts": 5, "ohms": 42, "active": active, "hz": 2300 });
    let buzzer = part("BZ1", "Buzzer", "", figures, &[("PLUS", "5V"), ("MINUS", "LOW")]);
    let mut bench = Bench::new(vec![buzzer, resistor("R1", 1e6, "5V", "GND")]);
    bench.drive("5V", 5.0);
    bench.wait(1_000 * US);
    bench
}

#[test]
fn a_passive_one_sounds_as_it_is_pulsed() {
    let mut bench = bench(false);
    for _ in 0..200 {
        bench.drive("LOW", 0.0);
        bench.wait(500 * US);
        bench.release("LOW");
        bench.wait(500 * US);
    }
    let state = bench.state("BZ1");
    assert_eq!(state["sounds"], true);
    near(state["hz"].as_f64().unwrap(), 1000.0, 101.0); // counted over 10 ms
    // silent as soon as it gets a steady voltage
    bench.drive("LOW", 0.0);
    bench.wait(50_000 * US);
    assert_eq!(bench.state("BZ1")["sounds"], false);
}

#[test]
fn an_active_one_has_a_tone_of_its_own() {
    let mut bench = bench(true);
    assert_eq!(bench.state("BZ1")["sounds"], false);
    bench.drive("LOW", 0.0);
    bench.wait(100_000 * US);
    let state = bench.state("BZ1");
    assert_eq!((state["sounds"].as_bool(), state["hz"].as_f64()), (Some(true), Some(2300.0)));
    bench.release("LOW");
    bench.wait(50_000 * US);
    assert_eq!(bench.state("BZ1")["sounds"], false);
}
