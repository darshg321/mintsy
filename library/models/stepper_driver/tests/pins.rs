//! Drivers that pins set up, against the A4988 data sheet: table 1, table 2 and the formula on page 9.
#![allow(clippy::unwrap_used)]
use board::{Level, Ns};
use serde_json::{Value, json};
use testbench::{Bench, near, part, register, resistor};

const MS: Ns = 1_000_000;
const HALF: Ns = 250_000;
/// A motor without a load swings for a while when it has got to its place.
const SWINGS: Ns = 200 * MS;

struct Machine(Bench);

impl Machine {
    fn new() -> Self {
        register(&stepper_driver::MODULE);
        register(&stepper_motor::MODULE);
        let figures = json!({
            "motor_volts": [8, 35], "motor_volts_abs": 35, "logic_volts": [3, 5.5], "input_levels": [0.3, 0.7], "amps_peak": 2, "rds_on_low": 0.32,
            "rds_on_high": 0.32, "loss_ohms": 0.64, "kelvin_per_watt": 32, "microsteps": [1, 2, 4, 8, 1, 1, 1, 16], "reference_gain": 8,
        });
        let pins = [
            ("VM", "12V"),
            ("VDD", "5V"),
            ("GND", "GND"),
            ("STEP", "STEP"),
            ("DIR", "DIR"),
            ("ENABLE", "EN"),
            ("MS1", "MS1"),
            ("MS2", "MS2"),
            ("MS3", "MS3"),
            ("RESET", "RESET"),
            ("SLEEP", "5V"),
            ("VREF", "VREF"),
            ("SENSE1", "S1"),
            ("SENSE2", "S2"),
            ("OUT1A", "A1"),
            ("OUT1B", "A2"),
            ("OUT2A", "B1"),
            ("OUT2B", "B2"),
        ];
        let coils = [("A1", "A1"), ("A2", "A2"), ("B1", "B1"), ("B2", "B2")];
        let motor = json!({ "ohms": 2.0, "henry": 0.003, "amps": 1.5, "holding_nm": 0.4 });
        let mut bench = Bench::new(vec![
            part("U1", "StepDriver", "", figures, &pins),
            part("M1", "StepperMotor", "", motor, &coils),
            resistor("R1", 0.1, "S1", "GND"),
            resistor("R2", 0.1, "S2", "GND"),
        ]);
        for (net, volts) in [("GND", 0.0), ("5V", 5.0), ("STEP", 0.0), ("DIR", 5.0), ("EN", 0.0), ("RESET", 5.0), ("VREF", 0.8)] {
            bench.drive(net, volts);
        }
        let supply = bench.pin("12V");
        bench.fabric.drive(supply, 12.0, 0.05);
        bench.wait(SWINGS);
        Self(bench)
    }
    fn steps(&mut self, count: u32) {
        for _ in 0..count {
            self.0.drive("STEP", 5.0);
            self.0.wait(HALF);
            self.0.drive("STEP", 0.0);
            self.0.wait(HALF);
        }
        self.0.wait(SWINGS);
    }
    fn full_steps(&self) -> f64 {
        self.0.state("M1")["full_steps"].as_f64().unwrap()
    }
    fn driver(&self, key: &str) -> Value {
        self.0.state("U1")[key].clone()
    }
}

/// 0.8 V / (8 x 0.1 ohms) = 1 A, and at the home position both coils have 70.71 % of it.
#[test]
fn vref_and_the_sense_resistors_set_the_current() {
    let mut machine = Machine::new();
    let amps = |machine: &Machine| -> Vec<f64> {
        machine.driver("coil_amps").as_array().unwrap().iter().filter_map(Value::as_f64).collect()
    };
    for coil in amps(&machine) {
        near(coil, std::f64::consts::FRAC_1_SQRT_2, 0.01);
    }
    machine.0.drive("VREF", 0.4);
    machine.0.wait(10 * MS);
    near(amps(&machine)[0], 0.354, 0.01);
}

/// Table 1, by the levels of MS1, MS2 and MS3.
#[test]
fn the_pins_choose_the_microsteps() {
    let mut machine = Machine::new();
    for (pins, microsteps) in [([0, 0, 0], 1), ([1, 0, 0], 2), ([0, 1, 0], 4), ([1, 1, 0], 8), ([1, 1, 1], 16)] {
        let before = machine.full_steps();
        for (net, high) in ["MS1", "MS2", "MS3"].into_iter().zip(pins) {
            machine.0.drive(net, 5.0 * f64::from(high));
        }
        // a full step takes 10 ms at least, so that the motor follows from a standstill
        for _ in 0..8 {
            machine.steps(microsteps);
        }
        near(machine.full_steps() - before, 8.0, 0.15);
    }
    machine.0.drive("DIR", 0.0);
    let before = machine.full_steps();
    machine.steps(16);
    near(machine.full_steps() - before, -1.0, 0.1);
    machine.0.quiet();
}

#[test]
fn enable_takes_the_current_and_reset_the_place() {
    let mut machine = Machine::new();
    machine.0.drive("MS1", 5.0);
    machine.steps(1);
    assert_eq!(machine.driver("microstep"), 256);
    machine.0.drive("EN", 5.0);
    assert_eq!(machine.driver("outputs"), "off");
    // "remain active, independent of the ENABLE input state"
    machine.steps(1);
    assert_eq!(machine.driver("microstep"), 384);
    machine.0.drive("RESET", 0.0);
    assert_eq!(machine.driver("microstep"), 128, "45 degrees");
    machine.steps(1);
    assert_eq!(machine.driver("microstep"), 128);
    assert_eq!(machine.0.level("A1"), Level::Floating);
}

/// 4 V / (8 x 0.1 ohms) would be 5 A: what the supply manages through the motor is still more than the chip stands.
#[test]
fn too_much_current_is_found() {
    let mut machine = Machine::new();
    machine.0.drive("VREF", 4.0);
    machine.0.wait(50 * MS);
    assert!(machine.0.found("limits"));
}
