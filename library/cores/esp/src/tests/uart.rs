//! UART by register access, as `uart_ll.h` and `uart.c` of ESP-IDF 6.1 do it.
#![allow(clippy::decimal_bitwise_operands)] // pad numbers
use crate::gpio::signal;
use crate::interrupt::source;
use crate::rig::{Rig, part};
use serde_json::json;

const UART1: u32 = 0x6001_0000;
const FIFO: u32 = UART1;
const INT_RAW: u32 = UART1 + 0x04;
const INT_ENA: u32 = UART1 + 0x0C;
const INT_CLR: u32 = UART1 + 0x10;
const STATUS: u32 = UART1 + 0x1C;
const CONF0: u32 = UART1 + 0x20;
const CONF1: u32 = UART1 + 0x24;
const MEM_CONF: u32 = UART1 + 0x60;
const FSM: u32 = UART1 + 0x6C;

const FULL: u32 = 1;
const EMPTY: u32 = 1 << 1;
const PARITY: u32 = 1 << 2;
const FRAME: u32 = 1 << 3;
const OVERFLOW: u32 = 1 << 4;
const BREAK: u32 = 1 << 7;
const TIMEOUT: u32 = 1 << 8;
const TX_BRK_DONE: u32 = 1 << 12;
const TX_DONE: u32 = 1 << 14;

/// TX on GPIO17, RX on GPIO18, a terminal at 115200 8N1 at the other end.
fn rig() -> Rig {
    let terminal = part("T1", "Terminal", &[("TX", "GPIO18"), ("RX", "GPIO17")], &json!({}));
    let mut rig = Rig::with(vec![terminal]);
    rig.enable(0, 5);
    rig.pad(17, 0);
    rig.pad(18, 1 << 8);
    rig.route_out(17, signal::UART_DATA + 3);
    rig.route_in(18, signal::UART_DATA + 3);
    rig.baud(115_200);
    rig.write(CONF0, 3 << 2 | 1 << 4);
    rig.write(INT_CLR, 0xF_FFFF);
    rig
}

impl Rig {
    /// `_uart_ll_set_baudrate` from the 40 MHz crystal.
    fn baud(&mut self, baud: u32) {
        let (max, clock) = (0xFFF, 40_000_000_u32);
        let divider = clock.div_ceil(max * baud);
        let clkdiv = (clock << 4) / (baud * divider);
        self.write(UART1 + 0x14, clkdiv >> 4 | (clkdiv & 15) << 20);
        self.modify(UART1 + 0x78, 0xFF << 12 | 3 << 20, (divider - 1) << 12 | 3 << 20);
    }
    fn print(&mut self, text: &str) {
        for byte in text.bytes() {
            self.write(FIFO, u32::from(byte));
        }
    }
    fn hear(&mut self, text: &str) {
        for byte in text.bytes() {
            self.run(86_800);
            self.set("T1", "send", &json!(byte));
        }
    }
}

#[test]
fn sends_text_at_the_speed_of_the_wire() {
    let mut rig = rig();
    assert_eq!(rig.read(STATUS) >> 16 & 0x3FF, 0);
    rig.print("Hello\n");
    assert_eq!(rig.read(STATUS) >> 16 & 0x3FF, 5); // one is on the wire
    assert_ne!(rig.read(FSM) >> 4, 0);
    rig.write(INT_ENA, TX_DONE);
    let took = rig.wait(source::UART + 1, 10_000_000);
    // six characters of ten bits; 40 MHz * 16 / 5555 = 115211 baud
    assert!((520_781..520_790).contains(&took), "{took}");
    assert_eq!(rig.read(FSM), 0);
    assert_eq!(rig.state("T1")["heard"], "Hello\n");
    assert_eq!(rig.state("T1")["last"], json!({ "baud": 115_211, "even": false, "odd": false, "two": false }));
}

#[test]
fn the_fifo_interrupts_follow_their_thresholds() {
    let mut rig = rig();
    rig.write(CONF1, 10 << 10 | 3);
    rig.print("0123456789abcdef"); // 16, one on the wire
    rig.write(INT_CLR, EMPTY);
    assert_eq!(rig.read(INT_RAW) & EMPTY, 0);
    rig.write(INT_ENA, EMPTY);
    let took = rig.wait(source::UART + 1, 10_000_000);
    assert_eq!(rig.read(STATUS) >> 16 & 0x3FF, 9);
    assert!((6 * 86_797..6 * 86_810).contains(&took), "{took}");
    rig.write(INT_CLR, EMPTY); // comes back: the reason is still there
    assert_eq!(rig.read(INT_RAW) & EMPTY, EMPTY);

    rig.write(INT_ENA, FULL);
    rig.hear("ab");
    assert!(!rig.soc.matrix.level(source::UART + 1));
    rig.hear("c");
    assert!(rig.soc.matrix.level(source::UART + 1));
    assert_eq!(rig.read(STATUS) & 0x3FF, 3);
    assert_eq!([rig.read(FIFO), rig.read(FIFO), rig.read(FIFO)], [0x61, 0x62, 0x63]);
    rig.write(INT_CLR, FULL);
    assert!(!rig.soc.matrix.level(source::UART + 1));
}

/// As the boot ROM leaves UART0 (`CONF1` = 1) and `uart_write_bytes` uses it for a text longer than the FIFO: fill it, switch
/// the interrupt on, sleep until it is empty.
#[test]
fn an_empty_fifo_interrupts_at_threshold_zero() {
    let mut rig = rig();
    rig.write(CONF1, 1);
    rig.print("two");
    rig.write(INT_CLR, EMPTY);
    rig.write(INT_ENA, EMPTY);
    // the last character has left the FIFO for the wire: after two of 86.8 us
    let took = rig.wait(source::UART + 1, 10_000_000);
    assert!(took.abs_diff(2 * 86_800) < 1_000, "{took}");
}

#[test]
fn a_pause_after_a_character_times_out() {
    let mut rig = rig();
    rig.write(MEM_CONF, 10 << 17 | 1 << 4 | 1 << 1);
    rig.write(CONF1, 1 << 23 | 120);
    rig.write(INT_ENA, TIMEOUT);
    rig.hear("abcdef"); // one after the other: no time-out in between
    assert_eq!(rig.read(INT_RAW) & TIMEOUT, 0);
    let took = rig.wait(source::UART + 1, 1_000_000);
    assert!((86_800..200_000).contains(&took), "{took}"); // ten bits, late by at most one character
    rig.write(INT_CLR, TIMEOUT);
    rig.run(10_000_000);
    assert_eq!(rig.read(INT_RAW) & TIMEOUT, 0);
}

#[test]
fn more_than_the_fifo_holds_is_lost() {
    let mut rig = rig();
    for n in 0..130 {
        rig.hear(if n < 128 { "x" } else { "y" });
    }
    assert_eq!(rig.read(STATUS) & 0x3FF, 128);
    assert_ne!(rig.read(INT_RAW) & OVERFLOW, 0);
    for _ in 0..128 {
        assert_eq!(rig.read(FIFO), u32::from(b'x'));
    }
    // twice the memory for the receiver
    rig.modify(MEM_CONF, 7 << 1, 2 << 1);
    for _ in 0..200 {
        rig.hear("z");
    }
    assert_eq!(rig.read(STATUS) & 0x3FF, 200);
}

#[test]
fn parity_and_word_length_are_checked() {
    let mut rig = rig();
    rig.write(CONF0, 3 << 2 | 3 << 4 | 1 << 1 | 1); // 8O2
    rig.print("A");
    rig.run(200_000);
    assert_eq!(rig.state("T1")["last"], json!({ "baud": 115_211, "even": false, "odd": true, "two": true }));
    rig.hear("A"); // 8N1: the stop bit is taken for the parity; two ones and that one make three
    assert_eq!(rig.read(INT_RAW) & (PARITY | FRAME), 0);
    rig.hear("C"); // three ones and the stop bit: even
    assert_eq!(rig.read(INT_RAW) & (PARITY | FRAME), PARITY);
    // 7E1 looks like 8N1 with the parity on top
    rig.write(CONF0, 2 << 2 | 1 << 4 | 1 << 1);
    rig.print("C");
    rig.run(200_000);
    assert_eq!(rig.state("T1")["heard"].as_str().unwrap().chars().last(), Some('\u{FFFD}')); // 0xC3
}

#[test]
fn another_speed_gives_garbage_and_a_finding() {
    let mut rig = rig();
    rig.baud(9600);
    rig.hear("U");
    assert!(rig.found("signal"));
    assert_ne!(rig.read(FIFO), u32::from(b'U'));
}

#[test]
fn breaks_are_sent_and_heard() {
    let mut rig = rig();
    rig.print("!");
    rig.write(UART1 + 0x44, 20); // twenty bits
    rig.modify(CONF0, 1 << 8, 1 << 8);
    rig.run(100_000);
    assert!(rig.volts(17) < 0.1);
    rig.write(INT_ENA, TX_BRK_DONE);
    let took = rig.wait(source::UART + 1, 1_000_000);
    assert!((150_000..175_000).contains(&took), "{took}");
    assert!(rig.volts(17) > 3.2);
    assert_eq!(rig.state("T1")["heard"], "!");

    rig.set("T1", "low", &json!(true));
    rig.run(50_000);
    assert_eq!(rig.read(INT_RAW) & BREAK, 0);
    rig.run(50_000);
    assert_eq!(rig.read(INT_RAW) & (BREAK | FRAME), BREAK | FRAME);
    assert_eq!((rig.read(STATUS) & 0x3FF, rig.read(FIFO)), (1, 0));
}

#[test]
fn an_inverted_line_rests_low() {
    let mut rig = rig();
    rig.modify(CONF0, 1 << 22, 1 << 22);
    assert!(rig.volts(17) < 0.1);
    // inverted twice: the matrix undoes it
    rig.write(0x6000_4554 + 17 * 4, 1 << 9 | 15);
    assert!(rig.volts(17) > 3.2);
    rig.print("ok");
    rig.run(200_000);
    assert_eq!(rig.state("T1")["heard"], "ok");
}

#[test]
fn a_loop_inside_the_chip_or_through_one_pad() {
    let mut rig = rig();
    rig.modify(CONF0, 1 << 14, 1 << 14);
    rig.print("in");
    rig.run(200_000);
    assert_eq!([rig.read(FIFO), rig.read(FIFO)], [0x69, 0x6E]);
    // uart_internal_loopback of Arduino: RXD taken from the pad of TXD
    rig.modify(CONF0, 1 << 14, 0);
    rig.route_in(17, signal::UART_DATA + 3);
    rig.print("pad");
    rig.run(300_000);
    assert_eq!([rig.read(FIFO), rig.read(FIFO), rig.read(FIFO)], [0x70, 0x61, 0x64]);
}

#[test]
fn the_other_side_holds_the_transmitter() {
    let mut rig = rig();
    rig.pad(5, 1 << 8); // pulled up: not clear to send
    rig.route_in(5, signal::UART_FLOW + 3);
    rig.modify(CONF0, 1 << 15, 1 << 15);
    rig.print("wait");
    rig.run(1_000_000);
    assert_eq!(rig.state("T1")["heard"], "");
    rig.pad(5, 1 << 7);
    rig.run(1_000_000);
    assert_eq!(rig.state("T1")["heard"], "wait");
}

/// `uart_ll_force_xoff` and `uart_ll_force_xon`, which every light sleep of ESP-IDF calls (TRM 26.4.10.2).
#[test]
fn the_transmitter_can_be_held() {
    let mut rig = rig();
    rig.write(UART1 + 0x34, 1 << 3 | 1);
    rig.print("later");
    rig.run(1_000_000);
    assert_eq!(rig.state("T1")["heard"], "");
    for value in [1, 1 << 2 | 1, 0] {
        rig.write(UART1 + 0x34, value);
    }
    rig.run(1_000_000);
    assert_eq!(rig.state("T1")["heard"], "later");
    assert_eq!(rig.soc.fabric.findings().len(), 0);
}

/// UART0 on its usual pads needs no matrix (IO MUX function 0).
#[test]
fn uart0_works_after_reset() {
    let terminal = part("T1", "Terminal", &[("TX", "GPIO44"), ("RX", "GPIO43")], &json!({}));
    let mut rig = Rig::with(vec![terminal]);
    assert!(rig.volts(43) > 3.2, "rests high");
    // the ROM: 40 MHz crystal, 115200 baud
    rig.write(0x6000_0014, 347 | 3 << 20);
    for byte in b"ESP-ROM" {
        rig.write(0x6000_0000, u32::from(*byte));
    }
    rig.run(1_000_000);
    assert_ne!(rig.state("T1")["heard"], "ESP-ROM", "sclk is divided by two after reset");
    rig.modify(0x6000_0078, 0xFF << 12, 0);
    for byte in b"ESP-ROM" {
        rig.write(0x6000_0000, u32::from(*byte));
    }
    rig.run(1_000_000);
    assert!(rig.state("T1")["heard"].as_str().unwrap().ends_with("ESP-ROM"));
}

/// TRM 26.4.8: rising edges on RXD, `UART_ACTIVE_THRESHOLD` and three more. "U" (55h) has five of them.
#[test]
fn characters_wake_the_chip_from_light_sleep() {
    let mut rig = rig();
    let rtc = 0x6000_8000;
    rig.write(UART1 + 0x38, 4); // seven edges
    rig.write(rtc + 0x3C, 1 << 7 << 15); // source UART1
    rig.write(rtc + 0x18, 1 << 31);
    rig.hear("U");
    assert!(rig.soc.sleep.is_some());
    rig.hear("U");
    assert!(rig.soc.sleep.is_none());
    assert_eq!(rig.read(rtc + 0x130), 1 << 7);
    assert_eq!(rig.read(STATUS) & 0x3FF, 0, "what was sent meanwhile is lost");
    rig.hear("x");
    assert_eq!(rig.read(FIFO), u32::from(b'x'));
}
