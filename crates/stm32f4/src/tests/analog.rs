use super::rig::{Rig, part};
use board::PartSpec;
use serde_json::json;

const ADC1: u32 = 0x4001_2000;
const ADC3: u32 = 0x4001_2200;
const COMMON: u32 = 0x4001_2300;
const STREAM: u32 = 0x4002_6400 + 0x10 + 0x18;
const MEM: u32 = 0x2000_0000;

fn divider() -> Vec<PartSpec> {
    vec![
        part("W1", "Wire", &json!({}), &[("W", "VBAT_IN")]),
        part("R1", "Resistor", &json!({ "ohms": 100e3 }), &[("1", "VBAT_IN"), ("2", "PA1")]),
        part("R2", "Resistor", &json!({ "ohms": 10e3 }), &[("1", "PA1"), ("2", "GND")]),
        part("W2", "Wire", &json!({}), &[("W", "PA2")]),
    ]
}

#[test]
fn circular_scan_follows_the_board() {
    let mut rig = Rig::with(divider());
    rig.poke("W1", "volts", &json!(16.5));
    rig.poke("W2", "volts", &json!(0.66));
    rig.mode("PA1", 3);
    rig.mode("PA2", 3);
    rig.write(COMMON + 4, 3 << 16);
    rig.write(ADC3 + 4, 1 << 8);
    rig.write(ADC3 + 0x10, 7 << 3 | 7 << 6);
    rig.write(ADC3 + 0x2C, 1 << 20);
    rig.write(ADC3 + 0x34, 1 | 2 << 5);
    rig.write(ADC3 + 8, 1 | 2 | 1 << 8 | 1 << 9);
    rig.write(STREAM + 0x08, ADC3 + 0x4C);
    rig.write(STREAM + 0x0C, MEM);
    rig.write(STREAM + 0x04, 2);
    rig.write(STREAM, 2 << 25 | 1 << 13 | 1 << 11 | 1 << 10 | 1 << 8 | 1);
    rig.modify(ADC3 + 8, 0, 1 << 30);
    let read = |rig: &Rig| (rig.mem.read_u16(MEM).expect("SRAM"), rig.mem.read_u16(MEM + 2).expect("SRAM"));
    rig.advance_ns(600_000); // two conversions of 492 ADC clocks at 2 MHz
    let (battery, current) = read(&rig);
    // 16.5 V / 11 = 1.5 V
    assert!(battery.abs_diff(1861) <= 1 && current.abs_diff(819) <= 1, "{battery} {current}");
    rig.poke("W2", "volts", &json!(3.3));
    let ticks = rig.advance_ns(1_000_000);
    assert_eq!(read(&rig).1, 4095);
    assert!(ticks <= 20, "{ticks} events in a millisecond");
}

#[test]
fn injected_group_reads_reference_and_temperature() {
    let mut rig = Rig::bare();
    rig.write(COMMON + 4, 3 << 16 | 1 << 23);
    rig.write(ADC1 + 0x0C, 7 << 18 | 7 << 21);
    rig.write(ADC1 + 0x38, 1 << 20 | 17 << 10 | 16 << 15);
    rig.write(ADC1 + 4, 1 << 8);
    rig.write(ADC1 + 8, 1);
    rig.modify(ADC1 + 8, 0, 1 << 22);
    assert_eq!(rig.read(ADC1) & 4, 0);
    // two conversions of 492 ADC clocks at 2 MHz
    rig.advance_ns(491_000);
    assert_eq!(rig.read(ADC1) & 4, 0);
    rig.advance_ns(2_000);
    assert_eq!(rig.read(ADC1) & 4, 4);
    let word = |rig: &Rig, address: u32| u32::from(rig.mem.read_u16(address).expect("system memory"));
    assert!(rig.read(ADC1 + 0x3C).abs_diff(word(&rig, 0x1FFF_7A2A)) <= 1, "VDDA is the calibration voltage");
    let raw = rig.read(ADC1 + 0x40);
    let (cold, hot) = (word(&rig, 0x1FFF_7A2C), word(&rig, 0x1FFF_7A2E));
    let celsius = 30 + (raw - cold) * 80 / (hot - cold);
    assert!((38..=41).contains(&celsius), "{celsius}");
}

#[test]
fn single_conversion_and_overrun() {
    let mut rig = Rig::with(divider());
    rig.poke("W2", "volts", &json!(1.65));
    rig.write(ADC1 + 0x34, 2);
    rig.write(ADC1 + 4, 1 << 5);
    rig.write(ADC1 + 8, 1);
    rig.modify(ADC1 + 8, 0, 1 << 30);
    assert!(!rig.irq(18));
    rig.advance(2 * 15);
    assert!(rig.irq(18));
    assert!(rig.read(ADC1 + 0x4C).abs_diff(2048) <= 1);
    assert!(!rig.irq(18));
    // continuous with a signal per conversion and nobody reading
    rig.write(ADC1 + 8, 1 | 2 | 1 << 10);
    rig.modify(ADC1 + 8, 0, 1 << 30);
    rig.advance(100);
    assert_ne!(rig.read(ADC1) & 1 << 5, 0);
}
