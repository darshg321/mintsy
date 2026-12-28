//! Clock modules and resistor arrays, against what a meter and a counter would show on the bench.
mod common;
use board::{Clock, Fabric};
use common::{board, close, pin, volts};

const MS: u64 = 1_000_000;

/// A 12 MHz module that takes 5 ms to start. The board's supply and its enable pin are held by U4.
fn module(enable: &str) -> Fabric {
    let chip = format!("X1 Oscillator VDD=/VDD GND=GND OUT=/CLK {enable} hz:12000000 vin_min:1.62 vin_max:3.63 start_ms:5");
    let mut fabric = board(&["U4 MCU VSS=GND VDD=/VDD CLK=/CLK OE=/OE", &chip]);
    let ground = pin(&fabric, "VSS");
    fabric.drive(ground, 0.0, 0.05);
    fabric
}
fn drive(fabric: &mut Fabric, name: &str, volts: f64) {
    let pin = pin(fabric, name);
    fabric.drive(pin, volts, 0.05);
}
fn hertz(fabric: &Fabric) -> Option<f64> {
    fabric.clock(pin(fabric, "CLK")).as_ref().map(Clock::hz)
}
fn wait(fabric: &mut Fabric, ms: u64) {
    fabric.advance_to(fabric.now() + ms * MS);
}

#[test]
fn a_clock_module_runs_while_it_has_its_supply() {
    let mut fabric = module("OE=-");
    wait(&mut fabric, 20);
    assert_eq!(hertz(&fabric), None, "without a supply");
    drive(&mut fabric, "VDD", 3.3);
    wait(&mut fabric, 4);
    assert_eq!(hertz(&fabric), None, "before the start-up time is over");
    wait(&mut fabric, 2);
    assert_eq!(hertz(&fabric), Some(12e6), "an enable pin that nobody holds is pulled up inside");
    drive(&mut fabric, "VDD", 0.0);
    wait(&mut fabric, 1);
    assert_eq!(hertz(&fabric), None, "after the supply went away");
    drive(&mut fabric, "VDD", 1.2);
    wait(&mut fabric, 20);
    assert_eq!(hertz(&fabric), None, "at 1.2 V, below its range");
}

#[test]
fn its_enable_pin_stops_and_starts_it() {
    let mut fabric = module("OE=/OE");
    drive(&mut fabric, "VDD", 3.3);
    drive(&mut fabric, "OE", 0.0);
    wait(&mut fabric, 20);
    assert_eq!(hertz(&fabric), None, "held off");
    drive(&mut fabric, "OE", 3.3);
    wait(&mut fabric, 6);
    assert_eq!(hertz(&fabric), Some(12e6));
    drive(&mut fabric, "OE", 0.0);
    wait(&mut fabric, 1);
    assert_eq!(hertz(&fabric), None, "stopped again");
}

#[test]
fn every_resistor_of_an_array_is_on_its_own() {
    // 1k over 1k between 3.3 V and ground, and 1k that pulls /B up
    let pack = "RN1 ResistorPack 1.1=/VDD 1.2=/A 2.1=/A 2.2=GND 3.1=/VDD 3.2=/B ohms:1000";
    let mut fabric = board(&["U4 MCU VSS=GND VDD=/VDD A=/A B=/B", pack]);
    drive(&mut fabric, "VSS", 0.0);
    drive(&mut fabric, "VDD", 3.3);
    assert!(close(volts(&fabric, "/A"), 1.65, 0.01), "{:?}", volts(&fabric, "/A"));
    assert!(close(volts(&fabric, "/B"), 3.3, 0.01), "{:?}", volts(&fabric, "/B"));
}

#[test]
fn an_array_with_a_common_pad_pulls_all_lines_the_same_way() {
    let pack = "RN1 ResistorPack COM=/VDD 1.1=/A 2.1=/B ohms:10000";
    let mut fabric = board(&["U4 MCU VSS=GND VDD=/VDD A=/A B=/B", pack]);
    drive(&mut fabric, "VSS", 0.0);
    drive(&mut fabric, "VDD", 3.3);
    drive(&mut fabric, "B", 0.0);
    assert!(close(volts(&fabric, "/A"), 3.3, 0.01) && close(volts(&fabric, "/B"), 0.0, 0.01));
}
