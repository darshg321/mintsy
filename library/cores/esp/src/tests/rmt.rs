//! RMT by register access, as `rmt_tx.c`, `rmt_rx.c` and `rmt_ll.h` of ESP-IDF do it.
#![allow(clippy::decimal_bitwise_operands)] // durations
use crate::gpio::signal;
use crate::interrupt::source;
use crate::rig::{Rig, part};
use board::{TraceEvent, Wave};
use serde_json::json;
use std::rc::Rc;

const RMT: u32 = 0x6001_6000;
const CONF0: u32 = RMT + 0x20;
const INT_RAW: u32 = RMT + 0x70;
const INT_ST: u32 = RMT + 0x74;
const INT_ENA: u32 = RMT + 0x78;
const INT_CLR: u32 = RMT + 0x7C;
const TX_LIM: u32 = RMT + 0xA0;
const SYS_CONF: u32 = RMT + 0xC0;
const MEM: u32 = RMT + 0x800;
const RX: u32 = 4 * 48;

/// Channel 0 with a resolution of 10 MHz: APB / 8. The memory is accessed directly.
fn rig() -> Rig {
    let led = part("D1", "Pixel", &[("DIN", "GPIO48")], &json!({}));
    let mut rig = Rig::with(vec![led]);
    rig.enable(0, 9);
    rig.write(0x600C_0060, 0x400); // the PLL, as after the boot loader
    rig.write(SYS_CONF, 1 << 31 | 1 << 26 | 1 << 24 | 1);
    rig.write(CONF0, 1 << 24 | 1 << 16 | 8 << 8 | 1 << 6 | 1 << 4);
    rig.write(INT_ENA, 0x101);
    rig.pad(48, 0); // the pad starts as SPICLK_N
    rig.route_out(48, signal::RMT);
    rig
}
/// Pulses of a WS2812 bit: 0.4 us and 0.8 us.
fn bit(one: bool) -> u32 {
    let (high, low) = if one { (8, 4) } else { (4, 8) };
    1 << 15 | high | low << 16
}
impl Rig {
    fn put(&mut self, at: usize, word: u32) {
        self.write(MEM + at as u32 * 4, word);
    }
    fn start(&mut self) {
        self.modify(CONF0, 6, 6);
        self.modify(CONF0, 1, 1);
    }
    fn waves(&mut self) -> Vec<Rc<Wave>> {
        let wave = |e| if let TraceEvent::Wave { wave, .. } = e { Some(wave) } else { None };
        self.soc.fabric.take_trace().into_iter().filter_map(wave).collect()
    }
}

#[test]
fn a_pixel_gets_its_colour_as_one_burst() {
    let mut rig = rig();
    rig.soc.fabric.set_trace(true);
    for n in 0..24 {
        rig.put(n, bit(0x12_34_56 >> (23 - n) & 1 != 0));
    }
    rig.put(24, 0);
    rig.write(TX_LIM, 48);
    rig.start();
    let waves = rig.waves();
    assert_eq!(waves.len(), 1, "known from the start");
    assert_eq!(waves[0].edges.len(), 48);
    let took = rig.wait(source::RMT, 1_000_000);
    assert_eq!(took, 24 * 1200);
    assert_eq!(rig.read(INT_ST), 1); // TX_END
    assert_eq!(rig.state("D1")["bytes"], json!([0x12, 0x34, 0x56]));
    rig.write(INT_CLR, 1);
    assert!(!rig.soc.matrix.level(source::RMT));
}

/// Three pixels do not fit the memory: the driver refills one half whenever the other one goes out.
#[test]
fn a_long_burst_is_refilled_on_the_way() {
    let mut rig = rig();
    rig.soc.fabric.set_trace(true);
    let bytes = [1_u8, 2, 3, 0x80, 0xFF, 0, 0xAA, 0x55, 0x0F];
    let mut words = bytes.iter().flat_map(|b| (0..8).map(move |n| bit(b >> (7 - n) & 1 != 0))).chain([0]);
    for n in 0..48 {
        rig.put(n, words.next().unwrap());
    }
    rig.write(TX_LIM, 24);
    rig.start();
    let mut half = 0;
    loop {
        rig.wait(source::RMT, 1_000_000);
        let flags = rig.read(INT_ST);
        rig.write(INT_CLR, flags);
        if flags & 1 != 0 {
            break;
        }
        for n in 0..24 {
            rig.put(half * 24 + n, words.next().unwrap_or(0));
        }
        half ^= 1;
    }
    assert_eq!(rig.state("D1")["bytes"], json!(bytes));
    let waves = rig.waves();
    assert_eq!((waves.len(), waves[0].length), (1, 72 * 1200));
}

#[test]
fn memory_without_an_end_marker_is_an_error() {
    let mut rig = rig();
    rig.modify(CONF0, 1 << 4, 0);
    for n in 0..48 {
        rig.put(n, bit(true));
    }
    rig.start();
    rig.run(100_000);
    assert_eq!(rig.read(INT_RAW) & 0x11, 1 << 4);
}

/// The transmitter repeats itself a number of times (`loop_count`).
#[test]
fn loops_are_counted() {
    let mut rig = rig();
    rig.put(0, 1 << 15 | 100 | 100 << 16);
    rig.put(1, 0);
    rig.write(TX_LIM, 1 << 21 | 1 << 19 | 5 << 9 | 48);
    rig.modify(CONF0, 1 << 3, 1 << 3);
    rig.write(INT_ENA, 1 << 12);
    rig.start();
    assert_eq!(rig.wait(source::RMT, 1_000_000), 5 * 20_000);
}

/// A 38 kHz carrier, as for infrared: 1 ms has 38 pulses.
#[test]
fn a_carrier_chops_the_high_level() {
    let mut rig = rig();
    rig.soc.fabric.set_trace(true);
    let period = 80_000_000 / 38_000;
    rig.write(RMT + 0x80, (period / 3 - 1) << 16 | (period - period / 3 - 1));
    rig.modify(CONF0, 7 << 20, 7 << 20);
    rig.put(0, 1 << 15 | 10_000 | 10_000 << 16);
    rig.put(1, 0);
    rig.start();
    let wave = rig.waves().remove(0);
    let rises = wave.edges.iter().filter(|(_, high)| *high).count();
    assert_eq!((rises, wave.length), (39, 2_000_000)); // the 39th begins just before the end
}

/// Channel 4 listens to a pin that is moved by hand, 1 us resolution, idle after 100 us.
#[test]
fn a_receiver_measures_pulses() {
    let mut rig = Rig::new(&[("GPIO4", "GPIO5", 1.0)]);
    rig.enable(0, 9);
    rig.write(0x600C_0060, 0x400);
    rig.write(SYS_CONF, 1 << 31 | 1 << 26 | 1 << 24 | 1);
    rig.pad(5, 0);
    rig.route_in(5, signal::RMT);
    rig.write(0x6000_4024, 1 << 4);
    rig.write(RMT + 0x30, 1 << 24 | 100 << 8 | 80);
    rig.write(INT_ENA, 1 << 16);
    rig.write(RMT + 0x34, 1 << 15 | 7);
    for (index, us) in [20, 50, 70, 30].into_iter().enumerate() {
        rig.write(if index % 2 == 0 { 0x6000_4008 } else { 0x6000_400C }, 1 << 4);
        rig.run(us * 1000);
    }
    let took = rig.wait(source::RMT, 1_000_000);
    assert!(took.abs_diff(70_000) < 1000, "{took}");
    let words = [0, 1].map(|n| rig.read(MEM + (RX + n) * 4));
    assert_eq!(words, [1 << 15 | 20 | 50 << 16, 1 << 15 | 70]);
    assert_eq!(rig.read(RMT + 0x60) & 0x3FF, RX + 2);
}

/// One pad for both, as `onewire_bus_rmt.c` has it: the receiver gets back what the transmitter sends.
#[test]
fn a_receiver_hears_the_transmitter_on_its_own_pad() {
    let mut rig = rig();
    rig.pad(18, 0);
    rig.route_out(18, signal::RMT);
    rig.route_in(18, signal::RMT);
    let words: Vec<u32> = (0..24).map(|n| bit(0xA5_C3_F0 >> (23 - n) & 1 != 0)).chain([0]).collect();
    for (at, word) in words.iter().enumerate() {
        rig.put(at, *word);
    }
    rig.write(TX_LIM, 48);
    rig.write(RMT + 0x30, 1 << 24 | 1000 << 8 | 8); // 10 MHz, idle after 100 us
    rig.write(INT_ENA, 1 << 16);
    rig.write(RMT + 0x34, 1 << 15 | 7);
    rig.start();
    let took = rig.wait(source::RMT, 1_000_000);
    assert!(took.abs_diff(23 * 1200 + 400 + 100_000) < 1000, "{took}"); // the last bit is a 0, high for 0.4 us
    let heard: Vec<u32> = (0..24).map(|n| rig.read(MEM + (RX + n) * 4)).collect();
    assert_eq!(heard[..23], words[..23]);
    assert_eq!(heard[23], words[23] & 0xFFFF, "nothing ends the last low pulse");
}
