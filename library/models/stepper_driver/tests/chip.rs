//! A driver between a processor and a motor, against the numbers of the TMC2209 data sheet.
#![allow(clippy::unwrap_used)]
use board::{Level, Ns, PartSpec};
use serde_json::{Value, json};
use testbench::{Bench, near, part, register, resistor};

const MS: Ns = 1_000_000;
const US: Ns = 1_000;
/// Half a step: 4000 of an eighth each second are two and a half turns, a speed at which a motor of this size starts at once.
const HALF: Ns = 125 * US;
/// Bits of 19200 baud, as Marlin sends them.
const BIT: Ns = 52_083;

const DRIVER: &[(&str, &str)] = &[
    ("VS", "24V"),
    ("VCC_IO", "3V3"),
    ("GND", "GND"),
    ("STEP", "STEP"),
    ("DIR", "DIR"),
    ("ENN", "ENN"),
    ("MS1", "MS1"),
    ("MS2", "MS2"),
    ("PDN_UART", "UART"),
    ("DIAG", "DIAG"),
    ("INDEX", "INDEX"),
    ("VREF", "VREF"),
    ("OA1", "A1"),
    ("OA2", "A2"),
    ("OB1", "B1"),
    ("OB2", "B2"),
    ("BRA", "SA"),
    ("BRB", "SB"),
];

fn motor(wires: [&str; 4]) -> PartSpec {
    let figures = json!({ "ohms": 2.0, "henry": 0.003, "amps": 1.5, "holding_nm": 0.4 });
    let wires: Vec<(&str, &str)> = ["A1", "A2", "B1", "B2"].into_iter().zip(wires).collect();
    part("M1", "StepperMotor", "", figures, &wires)
}

struct Machine {
    bench: Bench,
}

impl Machine {
    /// Sense resistors of 0.11 ohms, as on most boards.
    fn new(wires: [&str; 4], more: Vec<PartSpec>) -> Self {
        register(&stepper_driver::MODULE);
        register(&stepper_motor::MODULE);
        let names = json!(["ENN", "", "MS1", "MS2", "DIAG", "", "PDN_UART", "STEP", "SPREAD", "DIR"]);
        let figures = json!({ "supply_vs": [4.7, 29.0], "motor_volts_abs": 33.0, "microsteps": [8, 32, 64, 16], "ioin": names,
            "stallguard": true, "addressed": true, "amps_peak": 2.8, "rds_on_low": 0.17, "rds_on_high": 0.17, "loss_ohms": 0.7,
            "kelvin_per_watt": 30, "version": 0x21, "sense_extra_ohms": 0.02 });
        let mut parts = vec![
            part("U1", "TMC22xx", "", figures, DRIVER),
            motor(wires),
            resistor("R1", 0.11, "SA", "GND"),
            resistor("R2", 0.11, "SB", "GND"),
            resistor("R3", 10_000.0, "UART", "3V3"),
        ];
        parts.extend(more);
        let mut bench = Bench::new(parts);
        for (net, volts) in [("GND", 0.0), ("ENN", 0.0), ("STEP", 0.0), ("DIR", 0.0), ("MS1", 0.0), ("MS2", 0.0), ("3V3", 3.3)] {
            bench.drive(net, volts);
        }
        let supply = bench.pin("24V");
        bench.fabric.drive(supply, 24.0, 0.05);
        bench.wait(10 * MS);
        Self { bench }
    }
    fn usual() -> Self {
        Self::new(["A1", "A2", "B1", "B2"], Vec::new())
    }
    fn shorted(one: &str, other: &str) -> Self {
        let mut machine = Self::new(["A1", "A2", "B1", "B2"], vec![resistor("R9", 0.01, one, other)]);
        machine.steps(20);
        machine.bench.wait(20 * MS);
        machine
    }
    fn steps(&mut self, count: u32) {
        for _ in 0..count {
            self.bench.drive("STEP", 3.3);
            self.bench.wait(HALF);
            self.bench.drive("STEP", 0.0);
            self.bench.wait(HALF);
        }
    }
    fn motor(&self, key: &str) -> f64 {
        self.bench.state("M1")[key].as_f64().unwrap()
    }
    fn driver(&self) -> Value {
        self.bench.state("U1")
    }

    // ---- the wire, bit by bit
    fn send(&mut self, bytes: &[u8]) {
        for byte in bytes {
            let bits = std::iter::once(false).chain((0..8).map(|bit| byte >> bit & 1 == 1)).chain([true]);
            for high in bits {
                self.bench.drive("UART", if high { 3.3 } else { 0.0 });
                self.bench.wait(BIT);
            }
        }
        self.bench.release("UART");
    }
    fn write(&mut self, register: u8, value: u32) {
        let mut bytes = vec![0x05, 0, register | 0x80];
        bytes.extend(value.to_be_bytes());
        bytes.push(checksum(&bytes));
        self.send(&bytes);
        self.bench.wait(2 * MS);
    }
    /// The eight bytes that come back, sampled in the middle of their bits.
    fn read(&mut self, register: u8) -> Option<u32> {
        let mut bytes = vec![0x05, 0, register];
        bytes.push(checksum(&bytes));
        self.send(&bytes);
        let mut waited = 0;
        while self.bench.level("UART") == Level::High {
            self.bench.wait(US);
            waited += 1;
            if waited > 5_000 {
                return None;
            }
        }
        self.bench.wait(BIT / 2);
        let mut answer = Vec::new();
        for _ in 0..8 {
            self.bench.wait(BIT);
            let mut byte = 0;
            for bit in 0..8 {
                byte |= u8::from(self.bench.level("UART") == Level::High) << bit;
                self.bench.wait(BIT);
            }
            answer.push(byte);
            self.bench.wait(BIT);
        }
        assert_eq!(answer[..3], [0x05, 0xFF, register]);
        assert_eq!(answer[7], checksum(&answer[..7]));
        self.bench.wait(2 * MS);
        Some(u32::from_be_bytes(answer[3..7].try_into().unwrap()))
    }
}

/// Section 4.2, written once more from the text: CRC = (CRC << 1) OR (CRC.7 XOR CRC.1 XOR CRC.0 XOR new bit), as a polynomial.
fn checksum(bytes: &[u8]) -> u8 {
    let mut crc = 0_u16;
    for bit in bytes.iter().flat_map(|byte| (0..8).map(move |at| u16::from(byte >> at & 1))) {
        crc = (crc << 1) ^ if (crc >> 7 ^ bit) & 1 == 1 { 0x107 } else { 0 };
        crc &= 0xFF;
    }
    crc as u8
}

/// 1/8 of a step with MS1 and MS2 low, 200 steps for a turn.
#[test]
fn it_turns_as_far_as_it_is_told_and_back() {
    let mut machine = Machine::usual();
    machine.steps(1600);
    machine.bench.wait(20 * MS);
    near(machine.motor("turns"), 1.0, 0.002);
    machine.bench.drive("DIR", 3.3);
    machine.steps(800);
    machine.bench.wait(20 * MS);
    near(machine.motor("turns"), 0.5, 0.002);
    // the other settings of the pins, section 3.4
    for (ms1, ms2, microsteps) in [(3.3, 0.0, 32), (0.0, 3.3, 64), (3.3, 3.3, 16)] {
        let before = machine.motor("turns");
        machine.bench.drive("MS1", ms1);
        machine.bench.drive("MS2", ms2);
        machine.steps(microsteps * 10);
        machine.bench.wait(20 * MS);
        near(machine.motor("turns"), before - 0.05, 0.002);
    }
    assert_eq!(machine.motor("lost_steps"), 0.0);
    machine.bench.quiet();
}

/// Section 9: 325 mV at 110 + 20 milliohms are 2.5 A peak, and with VREF open 73 % of that.
#[test]
fn the_sense_resistors_and_vref_set_the_current() {
    let mut machine = Machine::usual();
    machine.steps(1);
    near(machine.driver()["amps_peak"].as_f64().unwrap(), 2.5 * 0.72, 0.05);
    machine.bench.drive("VREF", 1.25);
    machine.steps(4);
    near(machine.driver()["amps_peak"].as_f64().unwrap(), 1.25, 0.03);
    // the coils really carry it
    let amps: Vec<f64> = machine.bench.state("M1")["coil_amps"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    near(amps[0].hypot(amps[1]), 1.25, 0.05);
}

#[test]
fn registers_answer_at_the_speed_of_the_question() {
    let mut machine = Machine::usual();
    // table 5.1: version 0x21, UART high; after power-on GCONF has bits 0 and 8, and the reset flag is set
    assert_eq!(machine.read(0x06).unwrap() & 0xFF00_0041, 0x2100_0040);
    assert_eq!(machine.read(0x00), Some(0x101));
    assert_eq!(machine.read(0x01), Some(1));
    let before = machine.read(0x02).unwrap();
    // IRUN 15, IHOLD 7, internal reference, microsteps from the register: 1/2
    machine.write(0x10, 0x0F07);
    machine.write(0x00, 0b1100_0000);
    machine.write(0x6C, 7 << 24 | 0x53);
    assert_eq!(machine.read(0x02), Some(before + 3), "IFCNT counts what was written");
    // slowly, because half steps at the usual rate are too fast for a motor that stands
    for _ in 0..100 {
        machine.steps(1);
        machine.bench.wait(2 * MS);
    }
    near(machine.motor("full_steps"), 50.0, 1.0);
    near(machine.driver()["amps_peak"].as_f64().unwrap(), 1.25, 0.03); // 16/32 of 2.5 A
    assert_eq!(machine.read(0x6A), Some(64 + 128 * (100 % 8)), "MSCNT in the middle of a half step, section 13.2");
    // standstill after 2^20 clocks, IHOLD after 20 * 2^18 more and 8 steps of 2^18 clocks, at 12 MHz
    machine.bench.wait(90 * MS);
    assert_eq!(machine.read(0x6F).unwrap() >> 31, 1);
    machine.bench.wait(900 * MS);
    near(machine.driver()["amps_peak"].as_f64().unwrap(), 0.625, 0.03);
    assert_eq!(machine.read(0x6F).unwrap() >> 16 & 0x1F, 7, "CS_ACTUAL");
}

#[test]
fn a_wrong_checksum_and_another_address_change_nothing() {
    let mut machine = Machine::usual();
    machine.send(&[0x05, 0, 0x80, 0, 0, 0, 0, 0x55]);
    machine.bench.wait(2 * MS);
    assert_eq!(machine.read(0x00), Some(0x101));
    assert_eq!(machine.driver()["wrong_datagrams"], 1);
    machine.bench.drive("MS1", 3.3);
    assert_eq!(machine.read(0x00), None, "it has address 1 now");
}

/// The third thing it cannot use may be noise, which nobody speaks of. The next wrong checksum counts all the same.
#[test]
fn wrong_checksums_are_told_also_after_noise() {
    let mut machine = Machine::usual();
    let wrong = [0x05, 0, 0x80, 0, 0, 0, 0, 0x55];
    for datagram in [&wrong[..], &wrong, &[0x03], &wrong] {
        assert!(!machine.bench.found("signal"));
        machine.send(datagram);
        machine.bench.wait(2 * MS);
    }
    assert_eq!(machine.driver()["wrong_datagrams"], 4);
    assert!(machine.bench.found("signal"));
}

/// With the wires of one coil turned round it runs the other way.
#[test]
fn turned_coil_runs_backwards() {
    let mut machine = Machine::new(["A2", "A1", "B1", "B2"], Vec::new());
    machine.steps(1600);
    machine.bench.wait(20 * MS);
    near(machine.motor("turns"), -1.0, 0.02);
}

#[test]
fn an_open_coil_shows_and_the_motor_does_not_turn() {
    let mut machine = Machine::new(["A1", "NOWHERE", "B1", "B2"], Vec::new());
    machine.steps(1600);
    machine.bench.wait(MS);
    assert!(machine.motor("turns").abs() < 0.9, "{}", machine.motor("turns"));
    assert_eq!(machine.driver()["open_load"], true, "{} {:?}", machine.driver(), machine.bench.fabric.findings());
    assert_eq!(machine.read(0x6F).unwrap() >> 6 & 3, 1, "OLA and not OLB");
}

#[test]
fn a_short_switches_it_off_until_it_is_disabled() {
    for (one, other) in [("B1", "GND"), ("A2", "24V"), ("A1", "A2")] {
        let machine = Machine::shorted(one, other);
        assert_eq!(machine.driver()["outputs"], "off after a short", "{one} to {other}");
    }
    let mut machine = Machine::shorted("B1", "GND");
    assert_eq!(machine.bench.level("DIAG"), Level::High);
    assert!(machine.bench.found("limits"));
    machine.bench.drive("ENN", 3.3);
    assert_eq!(machine.bench.level("DIAG"), Level::Low);
}

#[test]
fn it_needs_both_supplies_and_enable() {
    let mut machine = Machine::usual();
    machine.bench.drive("ENN", 3.3);
    machine.steps(400);
    assert_eq!(machine.motor("turns"), 0.0);
    machine.bench.drive("ENN", 0.0);
    machine.bench.release("24V");
    machine.steps(400);
    assert_eq!(machine.motor("turns"), 0.0);
}

/// 2.8 W at 1.4 A RMS and 30 K/W: section 20.3.
#[test]
fn it_gets_warm_as_the_data_sheet_says() {
    let mut machine = Machine::usual();
    machine.write(0x00, 1 << 6); // full scale is 2.5 A peak, and 25/32 of it 1.38 A RMS
    machine.write(0x10, 0x1818);
    machine.bench.wait(60_000 * MS);
    let warm = machine.driver()["temperature_c"].as_f64().unwrap();
    near(warm, 25.0 + 2.8 * 30.0, 8.0);
}

/// A blocked motor turns no magnet: `StallGuard` falls below its threshold, and DIAG tells.
#[test]
fn stallguard_tells_a_blocked_motor() {
    let mut machine = Machine::usual();
    machine.write(0x14, 0xF_FFFF); // TCOOLTHRS: at every speed
    machine.write(0x40, 100); // SGTHRS
    machine.steps(2000);
    let free = machine.driver()["stallguard"].as_f64().unwrap();
    assert!(free > 350.0, "{free}");
    assert_eq!(machine.bench.level("DIAG"), Level::Low);
    machine.bench.fabric.set("M1", "blocked", &json!(true)).unwrap();
    machine.steps(200);
    assert_eq!(machine.bench.level("DIAG"), Level::High, "{}", machine.driver());
    assert!(machine.motor("lost_steps") >= 20.0);
}

/// Section 3.3, "5V Only Supply": motor, chip and logic at the same 5 V. The current of the coils is that of the supply and nothing else.
#[test]
fn one_supply_for_all_of_it() {
    register(&stepper_driver::MODULE);
    register(&stepper_motor::MODULE);
    let figures = json!({ "supply_vs": [4.7, 29.0], "motor_volts_abs": 33.0, "microsteps": [8, 32, 64, 16], "sense_extra_ohms": 0.02,
        "amps_peak": 2.8, "stallguard": true, "rds_on_low": 0.17, "rds_on_high": 0.17, "loss_ohms": 0.7 });
    let mut pins: Vec<(&str, &str)> = DRIVER.to_vec();
    (pins[0].1, pins[1].1) = ("5V", "5V");
    pins.push(("5VOUT", "5V"));
    let parts = vec![
        part("U1", "TMC22xx", "", figures, &pins),
        motor(["A1", "A2", "B1", "B2"]),
        resistor("R1", 0.22, "SA", "GND"),
        resistor("R2", 0.22, "SB", "GND"),
        resistor("R3", 10_000.0, "UART", "5V"),
    ];
    let mut bench = Bench::new(parts);
    for (net, volts) in [("GND", 0.0), ("ENN", 0.0), ("STEP", 0.0), ("DIR", 0.0), ("MS1", 0.0), ("MS2", 0.0)] {
        bench.drive(net, volts);
    }
    let supply = bench.pin("5V");
    bench.fabric.drive(supply, 5.0, 0.05);
    bench.wait(10 * MS);
    let mut machine = Machine { bench };
    for _ in 0..80 {
        machine.bench.drive("STEP", 5.0);
        machine.bench.wait(4 * HALF);
        machine.bench.drive("STEP", 0.0);
        machine.bench.wait(4 * HALF);
    }
    machine.bench.wait(100 * MS);
    near(machine.motor("full_steps"), 10.0, 0.2);
    // 0.325 V x 0.72 / 0.24 ohms are 0.98 A: 1.9 W in the coils, 0.7 W in the chip
    let amps = (5.0 - machine.bench.fabric.volts(supply).unwrap()) / 0.05;
    near(amps, (0.98 * 0.98 * 2.0 + 0.7 + 0.04) / 4.97, 0.06);
    machine.bench.quiet();
}
