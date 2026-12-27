//! LEDC by register access, as `ledc.c` and `ledc_ll.h` of ESP-IDF do it.
use crate::gpio::signal;
use crate::interrupt::source;
use crate::rig::Rig;
use board::{Level, TraceEvent};

const LEDC: u32 = 0x6001_9000;
const TIMER: u32 = LEDC + 0xA0;
const INT_RAW: u32 = LEDC + 0xC0;
const INT_ENA: u32 = LEDC + 0xC8;
const INT_CLR: u32 = LEDC + 0xCC;
const UPDATE: u32 = 1 << 4;
const OUT: u32 = 1 << 2;

/// Channel 0 on timer 0, on GPIO5: `hz` with `bits` from the 40 MHz crystal.
fn rig(hz: u32, bits: u32) -> Rig {
    let mut rig = Rig::new(&[("GPIO5", "GPIO6", 1.0)]);
    rig.enable(0, 11);
    rig.write(LEDC + 0xD0, 1 << 31 | 3);
    // ledc_calculate_divisor
    let divider = 40_000_000 * 256 / (u64::from(hz) << bits);
    rig.write(TIMER, 1 << 25 | (divider as u32) << 4 | bits);
    rig.route_out(5, signal::LEDC_OUT);
    rig
}
impl Rig {
    /// `ledc_set_duty` and `ledc_update_duty`
    fn duty(&mut self, value: u32) {
        self.write(LEDC + 0x08, value << 4);
        self.write(LEDC + 0x0C, 1 << 30 | 1 << 20 | 1 << 10);
        self.write(LEDC, OUT);
        self.modify(LEDC + 0x0C, 1 << 31, 1 << 31);
        self.modify(LEDC, UPDATE, UPDATE);
    }
    /// Times of the edges on GPIO5 in the next `ns`.
    fn edges(&mut self, ns: u64) -> Vec<(u64, bool)> {
        self.soc.fabric.set_trace(true);
        self.soc.fabric.take_trace();
        self.run(ns);
        let net = self.soc.gpio.pin(5).and_then(|p| self.soc.fabric.net_of(p)).unwrap();
        let level = |e: TraceEvent| match e {
            TraceEvent::Level { ns, net: n, level } if n == net => Some((ns, level == Level::High)),
            _ => None,
        };
        self.soc.fabric.take_trace().into_iter().filter_map(level).collect()
    }
}

#[test]
fn fast_pwm_shows_as_its_average_and_costs_nothing() {
    let mut rig = rig(5000, 8);
    rig.duty(64);
    assert!((rig.volts(5) - 3.3 / 4.0).abs() < 0.01, "{}", rig.volts(5));
    rig.run(1_000_000);
    assert_eq!(rig.edges(10_000_000), []);
    rig.duty(256);
    assert!(rig.volts(5) > 3.29);
    rig.duty(0);
    assert!(rig.volts(5) < 0.01);
    assert_eq!(rig.read(LEDC + 0x10), 0);
}

#[test]
fn slow_pwm_has_edges_at_the_right_times() {
    let mut rig = rig(50, 14); // a servo: 1.5 ms of 20 ms
    rig.duty(1229);
    let edges = rig.edges(60_000_000);
    let rises: Vec<u64> = edges.iter().filter(|(_, high)| *high).map(|(at, _)| *at).collect();
    let falls: Vec<u64> = edges.iter().filter(|(_, high)| !high).map(|(at, _)| *at).collect();
    assert!((rises[1] - rises[0]).abs_diff(20_000_000) < 20_000, "{rises:?}");
    let fall = falls.iter().find(|at| **at > rises[0]).unwrap();
    assert!((fall - rises[0]).abs_diff(1_500_244) < 2_000, "{}", fall - rises[0]);
}

/// Somebody inside the chip counts: then a fast PWM has edges too.
#[test]
fn a_watched_output_is_made_edge_by_edge() {
    let mut rig = rig(10_000, 10);
    rig.pad(5, 0);
    rig.write(0x6000_4074 + 5 * 4, 1 << 7);
    rig.duty(512);
    let edges = rig.edges(1_000_000);
    assert!((19..=21).contains(&edges.len()), "{}", edges.len());
}

#[test]
fn a_fast_square_wave_is_a_clock() {
    let mut rig = rig(20_000_000, 1);
    rig.duty(1);
    let clock = rig.soc.gpio.pin(6).and_then(|pin| rig.soc.fabric.clock(pin)).expect("a clock on the wire");
    assert_eq!(clock.hz() as u64, 20_000_000);
}

/// `ledc_fade_with_time`: 100 steps of 2, each lasting 5 periods of 1 ms.
#[test]
fn a_fade_goes_step_by_step_and_ends_with_an_interrupt() {
    let mut rig = rig(1000, 10);
    rig.write(LEDC + 0x08, 100 << 4);
    rig.write(LEDC, OUT);
    rig.write(LEDC + 0x0C, 1 << 31 | 1 << 30 | 100 << 20 | 5 << 10 | 2);
    rig.modify(LEDC, UPDATE, UPDATE);
    rig.write(INT_CLR, 0xFFFFF);
    rig.write(INT_ENA, 1 << 4);
    rig.run(250_000_000);
    let half = rig.read(LEDC + 0x10) >> 4;
    assert!((198..=202).contains(&half), "{half}");
    let took = rig.wait(source::LEDC, 1_000_000_000);
    assert!(took.abs_diff(250_000_000) < 6_000_000, "{took}");
    assert_eq!(rig.read(LEDC + 0x10) >> 4, 300);
    assert!((rig.volts(5) - 3.3 * 300.0 / 1024.0).abs() < 0.01);
    assert_eq!(rig.read(LEDC + 0x0C) >> 31, 0);
}

/// `ledcFade(pin, 0, 1000, 200)` at 5 kHz: a step of 1 in every period of 200 us, many of them in each event.
#[test]
fn a_fade_of_a_fast_pwm_takes_as_long_as_its_periods() {
    let mut rig = rig(5000, 10);
    rig.write(LEDC + 0x08, 0);
    rig.write(LEDC, OUT);
    rig.write(LEDC + 0x0C, 1 << 31 | 1 << 30 | 1000 << 20 | 1 << 10 | 1);
    rig.write(INT_ENA, 1 << 4);
    rig.modify(LEDC, UPDATE, UPDATE);
    rig.run(50_000_000);
    let quarter = rig.read(LEDC + 0x10) >> 4;
    assert!((244..=251).contains(&quarter), "{quarter}");
    let took = rig.wait(source::LEDC, 1_000_000_000);
    assert!(took.abs_diff(150_000_000) < 1_000_000, "{took}");
    assert_eq!(rig.read(LEDC + 0x10) >> 4, 1000);
}

#[test]
fn a_timer_counts_and_interrupts_when_it_overflows() {
    let mut rig = rig(1000, 10);
    rig.write(INT_CLR, 1);
    rig.run(250_000);
    let count = rig.read(TIMER + 4);
    assert!((250..=262).contains(&count), "{count}");
    assert_eq!(rig.read(INT_RAW) & 1, 0);
    rig.write(INT_ENA, 1);
    let took = rig.wait(source::LEDC, 2_000_000);
    assert!(took.abs_diff(750_000) < 2_000, "{took}");
    rig.write(INT_CLR, 1);
    let took = rig.wait(source::LEDC, 2_000_000);
    assert!(took.abs_diff(1_000_000) < 2_000, "{took}");
}

#[test]
fn an_output_that_is_off_rests_at_its_idle_level() {
    let mut rig = rig(5000, 8);
    rig.duty(128);
    rig.write(LEDC, 1 << 3 | UPDATE);
    assert!(rig.volts(5) > 3.29);
    rig.write(LEDC, UPDATE);
    assert!(rig.volts(5) < 0.01);
}
