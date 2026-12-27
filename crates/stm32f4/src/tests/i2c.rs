use super::rig::{Rig, part};
use serde_json::json;

const I2C2: u32 = 0x4000_5800;
const START: u32 = 1 << 8;
const STOP: u32 = 1 << 9;
const ACK: u32 = 1 << 10;
const POS: u32 = 1 << 11;
const SB: u32 = 1;
const ADDR: u32 = 2;
const BTF: u32 = 4;
const RXNE: u32 = 0x40;
const AF: u32 = 1 << 10;

fn rig(pull_ups: bool) -> Rig {
    let mut parts = vec![part("U1B", "Register", &json!({}), &[("SCL", "PB10"), ("SDA", "PB11")])];
    if pull_ups {
        parts.push(part("R1", "Resistor", &json!({ "ohms": 2200.0 }), &[("1", "PB10"), ("2", "+3V3")]));
        parts.push(part("R2", "Resistor", &json!({ "ohms": 2200.0 }), &[("1", "PB11"), ("2", "+3V3")]));
    }
    let mut rig = Rig::with(parts);
    rig.write(0x4002_0404, 3 << 10); // open drain
    rig.alternate(&[("PB10", 4), ("PB11", 4)]);
    rig.write(I2C2 + 4, 16);
    rig.write(I2C2 + 0x1C, 80); // 100 kHz at 16 MHz
    rig.write(I2C2, 1 | ACK);
    rig
}

/// Wait for a status flag like a driver does, at most 100 byte times.
fn wait(rig: &mut Rig, flags: u32) -> u32 {
    for _ in 0..10_000 {
        let status = rig.read(I2C2 + 0x14);
        if status & (flags | AF) != 0 {
            return status;
        }
        rig.advance(16);
    }
    panic!("flag {flags:#x} never came, SR1 = {:#x}", rig.read(I2C2 + 0x14));
}

fn address(rig: &mut Rig, byte: u32) -> u32 {
    rig.modify(I2C2, 0, START);
    wait(rig, SB);
    rig.write(I2C2 + 0x10, byte);
    wait(rig, ADDR)
}

/// Register read with the closing sequences of RM0090 27.3.3 for one, two and more bytes.
fn read(rig: &mut Rig, register: u32, count: usize) -> Vec<u32> {
    address(rig, 0xEC);
    rig.read(I2C2 + 0x18);
    rig.write(I2C2 + 0x10, register);
    wait(rig, BTF);
    rig.modify(I2C2, POS, ACK | if count == 2 { POS } else { 0 });
    address(rig, 0xED);
    let mut data = Vec::new();
    match count {
        1 => {
            rig.modify(I2C2, ACK, 0);
            rig.read(I2C2 + 0x18);
            rig.modify(I2C2, 0, STOP);
            wait(rig, RXNE);
            data.push(rig.read(I2C2 + 0x10));
        }
        2 => {
            rig.read(I2C2 + 0x18);
            rig.modify(I2C2, ACK, 0);
            wait(rig, BTF);
            rig.modify(I2C2, 0, STOP);
            data.extend([rig.read(I2C2 + 0x10), rig.read(I2C2 + 0x10)]);
        }
        _ => {
            rig.read(I2C2 + 0x18);
            while data.len() < count - 3 {
                wait(rig, RXNE);
                data.push(rig.read(I2C2 + 0x10));
            }
            wait(rig, BTF);
            rig.modify(I2C2, ACK, 0);
            data.push(rig.read(I2C2 + 0x10));
            rig.modify(I2C2, 0, STOP);
            data.push(rig.read(I2C2 + 0x10));
            wait(rig, RXNE);
            data.push(rig.read(I2C2 + 0x10));
        }
    }
    rig.advance(16 * 400);
    assert_eq!(rig.read(I2C2) & STOP, 0, "STOP was sent");
    assert_eq!(rig.read(I2C2 + 0x18), 0, "bus free");
    data
}

#[test]
fn reads_of_every_length_deliver_exactly_what_was_asked() {
    for count in 1..=6 {
        let mut rig = rig(true);
        let expected: Vec<u32> = (0..count as u32).map(|n| 0xF7 + n).collect();
        assert_eq!(read(&mut rig, 0xF7, count), expected);
        assert_eq!(rig.state("U1B")["pointer"], json!(0xF7 + count), "no byte too many was clocked");
        assert_eq!(rig.state("U1B")["stops"], json!(1));
        assert_eq!(read(&mut rig, 0x10, 2), [0x10, 0x11], "and the next transfer works");
    }
}

#[test]
fn writes_arrive_at_bus_speed() {
    let mut rig = rig(true);
    let begin = rig.now;
    address(&mut rig, 0xEC);
    rig.read(I2C2 + 0x18);
    for byte in [0xF4, 0x57] {
        wait(&mut rig, 0x80);
        rig.write(I2C2 + 0x10, byte);
    }
    wait(&mut rig, BTF);
    let bits = (rig.now - begin) / 160;
    assert!((28..=30).contains(&bits), "start and three bytes take 28 clocks, not {bits}");
    rig.modify(I2C2, 0, STOP);
    rig.advance(1000);
    assert_eq!(rig.state("U1B")["writes"], json!([[0xF4, 0x57]]));
}

#[test]
fn nobody_at_the_address_means_acknowledge_failure() {
    let mut rig = rig(true);
    rig.write(I2C2 + 4, 16 | 1 << 8);
    let status = address(&mut rig, 0x3C);
    assert_eq!(status & (AF | ADDR), AF);
    assert!(rig.irq(34));
    rig.modify(I2C2, 0, STOP);
    rig.write(I2C2 + 0x14, 0);
    assert!(!rig.irq(34));
    rig.advance(1000);
    assert_eq!(rig.read(I2C2) & STOP, 0);
}

#[test]
fn a_bus_without_pull_ups_never_starts() {
    let mut rig = rig(false);
    rig.modify(I2C2, 0, START);
    rig.advance_ns(10_000_000);
    assert_eq!(rig.read(I2C2 + 0x14) & SB, 0);
    assert_ne!(rig.read(I2C2) & START, 0);
    assert!(rig.found("i2c-bus-low"));
    // the driver gives up and resets the peripheral
    rig.write(I2C2, 0);
    assert_eq!(rig.read(I2C2), 0);
}
