use super::rig::{Rig, part};
use board::Level;
use serde_json::json;

const GPIOA: u32 = 0x4002_0000;
const GPIOC: u32 = 0x4002_0800;
const EXTI: u32 = 0x4001_3C00;
const SYSCFG: u32 = 0x4001_3800;

fn level(rig: &Rig, pad: &str) -> Level {
    rig.soc.fabric.level(rig.soc.fabric.mcu_pin(pad).expect("pad exists"))
}

#[test]
fn outputs_drive_their_net_and_set_wins_over_reset() {
    let mut rig = Rig::bare();
    assert_eq!(level(&rig, "PA8"), Level::Floating);
    rig.mode("PA8", 1);
    assert_eq!(level(&rig, "PA8"), Level::Low);
    rig.write(GPIOA + 0x18, 1 << 8 | 1 << 24);
    assert_eq!(level(&rig, "PA8"), Level::High);
    assert!(rig.input("PA8"), "IDR shows the pad, also for outputs");
    // StdPeriph resets pins with a halfword write to the upper half
    rig.write16(GPIOA + 0x1A, 1 << 8);
    assert_eq!(level(&rig, "PA8"), Level::Low);
    rig.write16(GPIOA + 0x18, 1 << 8);
    assert_eq!(level(&rig, "PA8"), Level::High);
}

#[test]
fn open_drain_lets_go_and_pulls_decide() {
    let mut rig = Rig::with(vec![part("R1", "Resistor", &json!({ "ohms": 4700.0 }), &[("1", "PB10"), ("2", "+3V3")])]);
    rig.write(0x4002_0404, 1 << 10 | 1 << 11);
    rig.mode("PB10", 1);
    rig.mode("PB11", 1);
    assert_eq!((level(&rig, "PB10"), level(&rig, "PB11")), (Level::Low, Level::Low));
    rig.set("PB10", true);
    rig.set("PB11", true);
    assert_eq!((level(&rig, "PB10"), level(&rig, "PB11")), (Level::High, Level::Floating));
    rig.pull("PB11", 1);
    assert_eq!(level(&rig, "PB11"), Level::High);
}

#[test]
fn inputs_follow_the_net_and_hold_between_thresholds() {
    let mut rig = Rig::with(vec![part("W1", "Wire", &json!({}), &[("W", "PC4")])]);
    rig.poke("W1", "volts", &json!(3.3));
    assert!(rig.input("PC4"));
    rig.poke("W1", "volts", &json!(1.4));
    assert!(rig.input("PC4"), "Schmitt trigger");
    rig.poke("W1", "volts", &json!(0.2));
    assert!(!rig.input("PC4"));
    rig.poke("W1", "volts", &json!(3.3));
    rig.mode("PC4", 3);
    assert!(!rig.input("PC4"), "analog mode disconnects the digital input");
}

#[test]
fn exti_sees_edges_of_the_selected_port_only() {
    let mut rig =
        Rig::with(vec![part("W1", "Wire", &json!({}), &[("W", "PC4")]), part("W2", "Wire", &json!({}), &[("W", "PA4")])]);
    rig.write(SYSCFG + 0x0C, 2); // line 4 = port C
    rig.write(EXTI + 0x08, 1 << 4);
    rig.write(EXTI, 1 << 4);
    rig.poke("W2", "volts", &json!(3.3));
    assert!(!rig.irq(10));
    rig.poke("W1", "volts", &json!(3.3));
    assert!(rig.irq(10));
    rig.write(EXTI + 0x14, 1 << 4);
    assert!(!rig.irq(10));
    rig.poke("W1", "volts", &json!(0.0));
    assert_eq!(rig.read(EXTI + 0x14), 0, "falling edge is not selected");
    rig.write(EXTI + 0x10, 1 << 4);
    assert!(rig.irq(10), "software trigger");
}

#[test]
fn bit_band_alias_reaches_single_bits() {
    let mut rig = Rig::bare();
    rig.mode("PC6", 1);
    let alias = |address: u32, bit: u32| 0x4200_0000 + (address - 0x4000_0000) * 32 + bit * 4;
    rig.write(alias(GPIOC + 0x14, 6), 1);
    assert_eq!(level(&rig, "PC6"), Level::High);
    assert_eq!((rig.read(alias(GPIOC + 0x10, 6)), rig.read(alias(GPIOC + 0x10, 7))), (1, 0));
    rig.mem.write_u32(0x2000_0100, 0x0000_8000).expect("SRAM");
    assert_eq!(rig.read(0x2200_0000 + 0x101 * 32 + 7 * 4), 1);
    rig.write(0x2200_0000 + 0x101 * 32, 1);
    assert_eq!(rig.mem.read_u32(0x2000_0100), Ok(0x0000_8100));
}

#[test]
fn registers_are_dead_without_their_clock() {
    let mut rig = Rig::bare();
    rig.write(super::rig::RCC + 0x30, 0);
    rig.write(GPIOA, 0x5555_5555);
    assert_eq!(rig.read(GPIOA), 0);
    assert!(rig.found("mcu-clock-off"));
}

#[test]
fn a_locked_pin_keeps_its_configuration() {
    let mut rig = Rig::bare();
    rig.mode("PA8", 1);
    for value in [1 << 16 | 1 << 8, 1 << 8, 1 << 16 | 1 << 8] {
        rig.write(GPIOA + 0x1C, value);
    }
    assert_eq!(rig.read(GPIOA + 0x1C) >> 16 & 1, 1);
    rig.mode("PA8", 0);
    rig.mode("PA9", 1);
    assert_eq!(rig.read(GPIOA) >> 16 & 15, 0b0101);
}
