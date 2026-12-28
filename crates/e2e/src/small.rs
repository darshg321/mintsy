//! Small things that a test makes itself: a board of a few parts, a program for it.
#![allow(clippy::unwrap_used)] // a test that cannot go on ends here

/// Blinks GPIO25, small enough to be the first 256 bytes of the flash, which the ROM loads and starts by itself (2.8.1.3):
/// takes IO_BANK0 and PADS_BANK0 out of reset, sets GPIO25_CTRL to SIO, then writes to GPIO_OUT_XOR after every 100000 rounds of
/// a loop of three cycles. Assembled with GNU as.
const BLINK: [u16; 32] = [
    0x4809, 0x490A, 0x6001, 0x480A, 0x6802, 0x400A, 0x428A, 0xD1FB, 0x4808, 0x2105, 0x6001, 0x4808, 0x2101, 0x0649, 0x6241,
    0x61C1, 0x4A06, 0x3A01, 0xD1FD, 0xE7FA, 0xF000, 0x4000, 0x0120, 0x0000, 0xC008, 0x4000, 0x40CC, 0x4001, 0x0000, 0xD000,
    0x86A0, 0x0001,
];

/// A program for any board with an RP2040 and an LED at GPIO25.
pub fn blink() -> Vec<u8> {
    first_page(&BLINK)
}

/// The checksum that the ROM wants behind the first 252 bytes: CRC-32 with the polynomial 04C11DB7, not reflected (2.8.1.3.1).
fn first_page(code: &[u16]) -> Vec<u8> {
    let mut page: Vec<u8> = code.iter().flat_map(|half| half.to_le_bytes()).collect();
    page.resize(252, 0);
    let mut crc = u32::MAX;
    for byte in &page {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = crc << 1 ^ if crc >> 31 != 0 { 0x04C1_1DB7 } else { 0 };
        }
    }
    page.extend(crc.to_le_bytes());
    page
}

/// A board as KiCad writes its netlist: parts with name, value and symbol ("Device:R"), nets with their pads ("R9.1").
pub fn netlist(parts: &[(&str, &str, &str)], nets: &[(&str, &[&str])]) -> String {
    let part = |(name, value, symbol): &(&str, &str, &str)| {
        let (library, symbol) = symbol.split_once(':').unwrap();
        format!(
            "(comp (ref \"{name}\") (value \"{value}\") (libsource (lib \"{library}\") (part \"{symbol}\") (description \"\")))"
        )
    };
    let node = |pad: &&str| {
        let (part, pin) = pad.split_once('.').unwrap();
        format!("(node (ref \"{part}\") (pin \"{pin}\"))")
    };
    let net = |(at, (name, pads)): (usize, &(&str, &[&str]))| {
        format!("(net (code \"{at}\") (name \"{name}\") {})", pads.iter().map(node).collect::<String>())
    };
    let parts: String = parts.iter().map(part).collect();
    let nets: String = nets.iter().enumerate().map(net).collect();
    format!("(export (version \"E\") (components {parts}) (nets {nets}))")
}
