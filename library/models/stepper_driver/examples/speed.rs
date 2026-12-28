//! What a turning motor costs: `cargo run --profile fast -p stepper_driver --example speed`.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use serde_json::json;
use std::time::Instant;
use testbench::{Bench, part, register, resistor};

const STEPS: u32 = 200_000;
/// 32 000 steps per second, with 64 for each full step: two and a half turns.
const HALF: u64 = 15_625;

fn bench(enabled: bool, motor: bool) -> Bench {
    register(&stepper_driver::MODULE);
    register(&stepper_motor::MODULE);
    let pins = [
        ("VS", "24V"),
        ("VCC_IO", "3V3"),
        ("GND", "GND"),
        ("STEP", "STEP"),
        ("DIR", "DIR"),
        ("ENN", "ENN"),
        ("MS1", "GND"),
        ("MS2", "3V3"),
        ("OA1", "A1"),
        ("OA2", "A2"),
        ("OB1", "B1"),
        ("OB2", "B2"),
        ("BRA", "SA"),
        ("BRB", "SB"),
    ];
    let figures = json!({ "microsteps": [8, 32, 64, 16], "amps_peak": 2.8 });
    let mut parts =
        vec![part("U1", "TMC22xx", "", figures, &pins), resistor("R1", 0.11, "SA", "GND"), resistor("R2", 0.11, "SB", "GND")];
    if motor {
        let coils = [("A1", "A1"), ("A2", "A2"), ("B1", "B1"), ("B2", "B2")];
        parts.push(part("M1", "StepperMotor", "", json!({ "mm_per_turn": 40, "length_mm": 1e6, "at_mm": 0 }), &coils));
    }
    let mut bench = Bench::new(parts);
    for (net, volts) in [("GND", 0.0), ("STEP", 0.0), ("DIR", 0.0), ("3V3", 3.3), ("ENN", if enabled { 0.0 } else { 3.3 })] {
        bench.drive(net, volts);
    }
    let supply = bench.pin("24V");
    bench.fabric.drive(supply, 24.0, 0.05);
    bench.wait(20_000_000);
    bench
}

fn main() {
    for (what, enabled, motor) in [("disabled", false, true), ("without a motor", true, false), ("with a motor", true, true)] {
        let mut bench = bench(enabled, motor);
        let begin = Instant::now();
        for step in 0..STEPS {
            // brought up to speed within a tenth of a second
            let half = HALF * 3200 / u64::from(step + 200).min(3200);
            bench.drive("STEP", 3.3);
            bench.wait(half);
            bench.drive("STEP", 0.0);
            bench.wait(half);
        }
        let each = begin.elapsed().as_nanos() / u128::from(STEPS);
        let moved = if motor { bench.state("M1")["turns"].to_string() } else { String::new() };
        println!("{what}: {each} ns for each step {moved}");
    }
}
