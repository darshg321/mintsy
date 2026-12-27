//! PCNT by register access, as `pulse_cnt.c` and `pcnt_ll.h` of ESP-IDF do it.
#![allow(clippy::decimal_bitwise_operands)] // limits and dividers
use crate::gpio::signal;
use crate::interrupt::source;
use crate::rig::Rig;

const PCNT: u32 = 0x6001_7000;
const CNT: u32 = PCNT + 0x30;
const INT_CLR: u32 = PCNT + 0x4C;
const STATUS: u32 = PCNT + 0x50;
const CTRL: u32 = PCNT + 0x60;

/// GPIO1 and GPIO2 are outputs moved by hand, wired to GPIO4 and GPIO5: the A and B of an encoder.
fn rig() -> Rig {
    let mut rig = Rig::new(&[("GPIO1", "GPIO4", 1.0), ("GPIO2", "GPIO5", 1.0)]);
    rig.enable(0, 10);
    rig.write(0x6000_4024, 0b110);
    for pad in [4, 5] {
        rig.pad(pad, 0);
    }
    rig
}
impl Rig {
    fn set_pins(&mut self, a: bool, b: bool) {
        self.write(0x6000_4004, u32::from(a) << 1 | u32::from(b) << 2);
        self.run(1000);
    }
    fn count(&mut self) -> i32 {
        i32::from(self.read(CNT) as u16 as i16)
    }
    /// Lets the counter run (`pcnt_ll_clear_count`, `pcnt_ll_start_count`).
    fn start_counting(&mut self) {
        self.write(CTRL, 1 << 16 | 0x55);
        self.write(CTRL, 1 << 16 | 0x54);
    }
}

/// The settings of the rotary encoder example: both channels, each controlled by the other signal.
#[test]
fn an_encoder_counts_four_steps_per_period_in_both_directions() {
    let mut rig = rig();
    rig.route_in(4, signal::PCNT_IN); // A counts, B controls
    rig.route_in(5, signal::PCNT_IN + 2);
    rig.route_in(5, signal::PCNT_IN + 1); // B counts, A controls
    rig.route_in(4, signal::PCNT_IN + 3);
    // channel 0: rising -1, falling +1, inverted while B is low; channel 1 the other way round
    let first = 1 | 2 << 2 | 1 << 6;
    let second = 2 | 1 << 2 | 1 << 6;
    rig.write(PCNT, second << 24 | first << 16);
    rig.write(PCNT + 8, 1000 | (-1000_i16 as u16 as u32) << 16);
    rig.start_counting();
    for _ in 0..5 {
        for (a, b) in [(true, false), (true, true), (false, true), (false, false)] {
            rig.set_pins(a, b);
        }
    }
    assert_eq!(rig.count(), 20);
    for _ in 0..7 {
        for (a, b) in [(false, true), (true, true), (true, false), (false, false)] {
            rig.set_pins(a, b);
        }
    }
    assert_eq!(rig.count(), -8);
    assert_eq!(rig.read(STATUS) & 3, 2);
}

#[test]
fn watch_points_interrupt_and_the_limit_starts_over() {
    let mut rig = rig();
    rig.route_in(4, signal::PCNT_IN);
    // rising edges count up; watch the high limit of 5 and threshold 0 at 3
    rig.write(PCNT, 1 << 12 | 1 << 14 | 1 << 18);
    rig.write(PCNT + 4, 3);
    rig.write(PCNT + 8, 5);
    rig.write(PCNT + 0x48, 1);
    rig.start_counting();
    let mut events = Vec::new();
    for pulse in 1..=8 {
        rig.set_pins(true, false);
        rig.set_pins(false, false);
        if rig.soc.matrix.level(source::PCNT) {
            events.push((pulse, rig.read(STATUS) >> 2, rig.count()));
            rig.write(INT_CLR, 1);
        }
    }
    // threshold 0 is bit 3 of the status, the high limit bit 5
    assert_eq!(events, [(3, 1 << 1, 3), (5, 1 << 3, 0), (8, 1 << 1, 3)]);
}

#[test]
fn short_pulses_are_filtered_and_a_pause_stops_the_counter() {
    let mut rig = rig();
    rig.route_in(4, signal::PCNT_IN);
    rig.write(0x600C_0060, 0x400); // 80 MHz
    rig.write(PCNT, 1 << 10 | 1000 | 1 << 16); // falling edges, pulses of 12.5 us at least
    rig.start_counting();
    rig.set_pins(true, false);
    rig.set_pins(false, false); // 1 us
    assert_eq!(rig.count(), 0);
    rig.set_pins(true, false);
    rig.run(20_000);
    rig.set_pins(false, false);
    assert_eq!(rig.count(), 1);
    rig.write(CTRL, 1 << 16 | 0x56);
    rig.set_pins(true, false);
    rig.run(20_000);
    rig.set_pins(false, false);
    assert_eq!(rig.count(), 1);
}

/// LEDC on the same pad: the PWM is made edge by edge as soon as somebody counts.
#[test]
fn counts_the_periods_of_a_pwm() {
    let mut rig = Rig::new(&[]);
    rig.enable(0, 10);
    rig.enable(0, 11);
    let ledc = 0x6001_9000;
    rig.write(ledc + 0xD0, 3);
    rig.write(ledc + 0xA0, 1 << 25 | 1000 << 4 | 10); // 40 MHz * 256 / 1000 / 1024 = 10 kHz
    rig.write(ledc + 0x08, 256 << 4);
    rig.write(ledc + 0x0C, 1 << 31 | 1 << 20 | 1 << 10);
    rig.write(ledc, 1 << 4 | 1 << 2);
    rig.route_out(7, signal::LEDC_OUT);
    rig.pad(7, 0);
    rig.route_in(7, signal::PCNT_IN);
    rig.write(PCNT, 1 << 18);
    rig.start_counting();
    rig.run(10_000_000);
    assert!((99..=101).contains(&rig.count()), "{}", rig.count());
}
