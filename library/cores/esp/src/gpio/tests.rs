//! Pads seen from both sides: registers as `gpio_ll.h` and `rtc_io_ll.h` of ESP-IDF write them, voltages on the board.
#![allow(clippy::decimal_bitwise_operands)] // pad numbers
use super::*;
use crate::interrupt::source;
use crate::rig::Rig;

const GPIO: u32 = 0x6000_4000;
const MUX: u32 = 0x6000_9004;
const RTC: u32 = 0x6000_8400;
const OUT_W1TS: u32 = GPIO + 0x08;
const OUT_W1TC: u32 = GPIO + 0x0C;
const ENABLE_W1TS: u32 = GPIO + 0x24;
const IN: u32 = GPIO + 0x3C;
const STATUS: u32 = GPIO + 0x44;
const STATUS_W1TC: u32 = GPIO + 0x4C;
const PIN: u32 = GPIO + 0x74;
const IN_SEL: u32 = GPIO + 0x154;
const OUT_SEL: u32 = GPIO + 0x554;

impl Rig {
    /// Matrix function, strength 2, and the bits for input and pulls given.
    fn mux(&mut self, pad: u32, bits: u32) {
        self.write(MUX + pad * 4, 1 << 12 | 2 << 10 | bits);
    }
}

const IE: u32 = 1 << 9;
const PU: u32 = 1 << 8;
const PD: u32 = 1 << 7;

#[test]
fn an_output_drives_its_wire_as_strongly_as_it_is_set() {
    let mut rig = Rig::new(&[("GPIO4", "GND", 100.0), ("GPIO17", "GND", 100.0), ("GPIO38", "GND", 100.0)]);
    rig.write(OUT_W1TS, 1 << 4 | 1 << 17);
    assert_eq!(rig.volts(4), 0.0); // not enabled yet
    rig.write(ENABLE_W1TS, 1 << 4 | 1 << 17);
    // 20 mA by default, 33 ohm; 10 mA on GPIO17 (datasheet table 2-1, note 5)
    assert!((rig.volts(4) - 3.3 * 100.0 / 133.0).abs() < 0.01, "{}", rig.volts(4));
    assert!((rig.volts(17) - 3.3 * 100.0 / 166.0).abs() < 0.01, "{}", rig.volts(17));
    rig.write(MUX + 4 * 4, 1 << 12 | 3 << 10);
    assert!((rig.volts(4) - 3.3 * 100.0 / 116.5).abs() < 0.01);
    rig.write(OUT_W1TC, 1 << 4);
    assert!(rig.volts(4).abs() < 1e-6);
    // the upper pads have registers of their own
    rig.write(GPIO + 0x30, 1 << 6);
    rig.write(GPIO + 0x14, 1 << 6);
    assert!(rig.volts(38) > 2.4);
    assert_eq!(rig.read(GPIO + 0x10), 1 << 6);
}

#[test]
fn weak_pulls_are_45_kilohm_and_an_open_drain_only_pulls_low() {
    let mut rig = Rig::new(&[("GPIO5", "GND", 45e3), ("GPIO6", "GPIO7", 1.0)]);
    rig.mux(5, PU | IE);
    assert!((rig.volts(5) - 1.65).abs() < 1e-3, "{}", rig.volts(5));
    // GPIO6 open drain, pulled up by GPIO7
    rig.mux(6, IE);
    rig.mux(7, PU | IE);
    rig.write(PIN + 6 * 4, 1 << 2);
    rig.write(OUT_W1TS, 1 << 6);
    rig.write(ENABLE_W1TS, 1 << 6);
    assert_eq!(rig.read(IN) >> 6 & 3, 3);
    assert!((rig.volts(6) - 3.3).abs() < 1e-3);
    rig.write(OUT_W1TC, 1 << 6);
    assert_eq!(rig.read(IN) >> 6 & 3, 0);
    // a push-pull output against the pull-down of the other pad
    rig.write(PIN + 6 * 4, 0);
    rig.mux(7, PD | IE);
    rig.write(OUT_W1TS, 1 << 6);
    assert_eq!(rig.read(IN) >> 6 & 3, 3);
}

#[test]
fn an_input_that_is_off_reads_zero() {
    let mut rig = Rig::new(&[("GPIO5", "GPIO6", 1.0)]);
    rig.write(OUT_W1TS, 1 << 6);
    rig.write(ENABLE_W1TS, 1 << 6);
    rig.mux(5, 0);
    assert_eq!(rig.read(IN) >> 5 & 1, 0);
    rig.mux(5, IE);
    assert_eq!(rig.read(IN) >> 5 & 1, 1);
}

#[test]
fn any_signal_reaches_any_pad_and_back() {
    let mut rig = Rig::new(&[("GPIO10", "GPIO35", 1.0)]);
    let scl = signal::I2C_SCL;
    rig.mux(10, IE);
    rig.mux(35, IE);
    rig.write(OUT_SEL + 10 * 4, scl as u32);
    assert_eq!(rig.soc.gpio.output_pad(scl), rig.soc.gpio.pin(10));
    assert_eq!(rig.soc.gpio.output_pad(scl + 1), None);
    // the peripheral has not switched its output on (column "output enable signal" of TRM table 6.11-1)
    assert!(rig.volts(10).is_nan());
    rig.soc.gpio_drive(&mut rig.mem, scl, Some(Drive::High));
    rig.soc.pump(&mut rig.mem);
    assert!((rig.volts(10) - 3.3).abs() < 1e-3);
    // back in at the far end
    assert!(rig.soc.gpio.input(scl)); // nothing connected yet: rests high
    rig.write(IN_SEL + scl as u32 * 4, 1 << 7 | 35);
    assert_eq!(rig.soc.gpio.input_pad(scl), rig.soc.gpio.pin(35));
    rig.soc.gpio_drive(&mut rig.mem, scl, Some(Drive::Low));
    rig.soc.pump(&mut rig.mem);
    assert!(!rig.soc.gpio.input(scl));
    rig.write(IN_SEL + scl as u32 * 4, 1 << 7 | 1 << 6 | 35);
    assert!(rig.soc.gpio.input(scl));
    // inverted output
    rig.write(OUT_SEL + 10 * 4, 1 << 9 | scl as u32);
    assert!((rig.volts(10) - 3.3).abs() < 1e-3);
    // OEN_SEL: GPIO_ENABLE decides
    rig.write(OUT_SEL + 10 * 4, 1 << 10 | scl as u32);
    assert_eq!(rig.soc.gpio.output_pad(scl), None);
    assert!(rig.volts(10).is_nan());
    rig.write(ENABLE_W1TS, 1 << 10);
    assert!(rig.volts(10).abs() < 1e-6);
    assert_eq!(rig.soc.gpio.output_pad(scl), rig.soc.gpio.pin(10));
    // constants
    rig.write(IN_SEL + scl as u32 * 4, 1 << 7 | 0x38);
    assert!(rig.soc.gpio.input(scl));
    rig.write(IN_SEL + scl as u32 * 4, 1 << 7 | 0x3C);
    assert!(!rig.soc.gpio.input(scl));
}

#[test]
fn io_mux_connects_uart0_without_the_matrix() {
    let mut rig = Rig::new(&[]);
    let (tx, rx) = (rig.soc.gpio.pin(43), rig.soc.gpio.pin(44));
    assert_eq!(rig.soc.gpio.output_pad(signal::UART_DATA), tx);
    assert_eq!(rig.soc.gpio.input_pad(signal::UART_DATA), rx);
    rig.write(MUX + 43 * 4, 1 << 12); // GPIO function
    assert_eq!(rig.soc.gpio.output_pad(signal::UART_DATA), None);
    // the matrix wins over IO MUX for an input once SIG_IN_SEL is set
    rig.write(IN_SEL + 12 * 4, 1 << 7 | 9);
    assert_eq!(rig.soc.gpio.input_pad(signal::UART_DATA), rig.soc.gpio.pin(9));
}

#[test]
fn five_signals_pass_through_the_chip() {
    let mut rig = Rig::new(&[("GPIO1", "GPIO2", 1.0)]);
    rig.write(IN_SEL + 208 * 4, 1 << 7 | 2);
    rig.write(OUT_SEL + 9 * 4, 208);
    rig.write(ENABLE_W1TS, 1 << 1);
    assert!(rig.volts(9).abs() < 1e-6);
    rig.write(OUT_W1TS, 1 << 1);
    assert!((rig.volts(9) - 3.3).abs() < 1e-3);
}

/// Every interrupt type of TRM register 6.18, on the falling and the rising edge, and cleared while the level stays.
#[test]
fn interrupts_of_all_types() {
    for (kind, on_low, on_high) in [
        (0, [false, false], [false, false]),
        (1, [false, false], [true, false]),
        (2, [true, false], [false, false]),
        (3, [true, false], [true, false]),
        (4, [true, true], [false, false]),
        (5, [false, false], [true, true]),
    ] {
        let mut rig = Rig::new(&[("GPIO1", "GPIO2", 1.0)]);
        rig.write(OUT_W1TS, 1 << 1);
        rig.write(ENABLE_W1TS, 1 << 1);
        rig.write(PIN + 2 * 4, kind << 7 | 1 << 13);
        rig.write(STATUS_W1TC, 1 << 2);
        for (register, [raised, stays]) in [(OUT_W1TC, on_low), (OUT_W1TS, on_high)] {
            rig.write(register, 1 << 1);
            if matches!((kind, register), (4, OUT_W1TS) | (5, OUT_W1TC)) {
                assert!(rig.soc.matrix.level(source::GPIO), "pending from the level before");
                rig.write(STATUS_W1TC, 1 << 2);
            }
            assert_eq!(rig.read(STATUS) != 0, raised, "type {kind}");
            assert_eq!(rig.soc.matrix.level(source::GPIO), raised, "type {kind}");
            assert_eq!(rig.read(GPIO + 0x5C), if raised { 1 << 2 } else { 0 });
            rig.write(STATUS_W1TC, 1 << 2);
            assert_eq!(rig.soc.matrix.level(source::GPIO), stays, "type {kind}");
        }
    }
}

#[test]
fn a_disabled_interrupt_is_seen_in_the_status_only() {
    let mut rig = Rig::new(&[("GPIO1", "GPIO36", 1.0)]);
    rig.write(ENABLE_W1TS, 1 << 1);
    rig.write(PIN + 36 * 4, 3 << 7 | 1 << 14); // NMI only
    rig.write(OUT_W1TS, 1 << 1);
    assert_eq!(rig.read(GPIO + 0x50), 1 << 4);
    assert_eq!(rig.read(GPIO + 0x68), 0);
    assert_eq!(rig.read(GPIO + 0x6C), 1 << 4);
    assert!(!rig.soc.matrix.level(source::GPIO) && rig.soc.matrix.level(source::GPIO_NMI));
}

#[test]
fn a_pad_can_belong_to_the_rtc_side() {
    let mut rig = Rig::new(&[]);
    let pad = RTC + 0x84 + 8 * 4;
    assert_eq!(rig.read(pad), 2 << 29 | 1 << 28);
    rig.write(OUT_W1TS, 1 << 8);
    rig.write(ENABLE_W1TS, 1 << 8);
    rig.write(pad, 2 << 29 | 1 << 19 | 1 << 13); // rtc_gpio_init, input
    assert!(rig.volts(8).is_nan(), "the digital output still drives");
    rig.write(RTC + 0x04, 1 << 18); // RTC_GPIO_OUT_W1TS
    rig.write(RTC + 0x10, 1 << 18); // RTC_GPIO_ENABLE_W1TS
    assert!((rig.volts(8) - 3.3).abs() < 1e-3);
    assert_eq!(rig.read(RTC + 0x24), 1 << 18);
    rig.write(RTC + 0x08, 1 << 18);
    assert!(rig.volts(8).abs() < 1e-6);
    // pull-up of the RTC side
    rig.write(RTC + 0x14, 1 << 18);
    rig.write(pad, 1 << 27 | 1 << 19 | 1 << 13);
    assert!((rig.volts(8) - 3.3).abs() < 1e-3);
}

#[test]
fn a_held_pad_keeps_its_state_until_released() {
    let mut rig = Rig::new(&[]);
    rig.write(OUT_W1TS, 1 << 5);
    rig.write(ENABLE_W1TS, 1 << 5);
    rig.soc.gpio_hold(&mut rig.mem, 1 << 5);
    rig.write(OUT_W1TC, 1 << 5);
    rig.soc.gpio_reset(&mut rig.mem);
    assert!((rig.volts(5) - 3.3).abs() < 1e-3);
    rig.soc.gpio_hold(&mut rig.mem, 0);
    assert!(rig.volts(5).is_nan());
}

/// Datasheet table 3-1 and TRM register 6.15: GPIO0 bit 3, GPIO46 bit 2, GPIO45 bit 4, GPIO3 bit 5.
#[test]
fn straps_are_taken_at_reset() {
    assert_eq!(Rig::new(&[]).read(GPIO + 0x38), 0x08);
    assert_eq!(Rig::new(&[("GPIO0", "GND", 100.0)]).read(GPIO + 0x38), 0x00);
    let mut rig = Rig::new(&[("GPIO46", "GPIO9", 10.0)]);
    rig.write(OUT_W1TS, 1 << 9);
    rig.write(ENABLE_W1TS, 1 << 9);
    assert_eq!(rig.read(GPIO + 0x38), 0x08, "latched");
    rig.soc.gpio_sample_straps();
    assert_eq!(rig.read(GPIO + 0x38), 0x0C);
}

#[test]
fn sigma_delta_shows_as_its_average() {
    let mut rig = Rig::new(&[]);
    rig.write(OUT_SEL + 7 * 4, signal::SIGMA_DELTA as u32 + 3);
    rig.write(GPIO + 0xF24, 1 << 30);
    rig.write(GPIO + 0xF0C, 79 << 8 | 0xC0); // -64: a quarter
    assert!((rig.volts(7) - 3.3 / 4.0).abs() < 1e-3, "{}", rig.volts(7));
}

#[test]
fn nothing_is_driven_without_supply() {
    let mut rig = Rig::new(&[]);
    rig.write(OUT_W1TS, 1 << 4);
    rig.write(ENABLE_W1TS, 1 << 4);
    rig.soc.gpio_supply(&mut rig.mem, 0.0);
    assert!(rig.volts(4).is_nan() && rig.volts(0).is_nan());
    rig.soc.gpio_supply(&mut rig.mem, 3.0);
    assert!((rig.volts(4) - 3.0).abs() < 1e-3 && (rig.volts(0) - 3.0).abs() < 1e-3);
}

#[test]
fn a_signal_without_a_model_is_reported_by_name() {
    let mut rig = Rig::new(&[]);
    rig.write(OUT_SEL + 7 * 4, 172);
    let findings = rig.soc.fabric.findings();
    assert!(findings.iter().any(|f| f.kind.name() == "library" && f.message.contains("SDHOST_CCLK_1")), "{findings:?}");
}

/// `dedic_gpio_cpu_ll_write_mask` with a bundle of one output and one input: a pulse of 50 ns of core 1 arrives as such.
#[test]
fn instructions_move_and_read_pads_directly() {
    use corekit::Bus as _;
    let mut rig = Rig::new(&[("GPIO5", "GPIO6", 1.0)]);
    rig.pad(5, 0);
    rig.pad(6, 0);
    rig.write(0x6000_4024, 1 << 5);
    rig.route_out(5, signal::DEDICATED[1][3]);
    rig.route_in(6, signal::DEDICATED[1][2]);
    assert_eq!(rig.soc.gpio_in(1, 0), 0);
    let net = rig.soc.gpio.pin(5).and_then(|pin| rig.soc.fabric.net_of(pin)).unwrap();
    rig.soc.fabric.set_trace(true);
    rig.soc.fabric.take_trace();
    let cycle = rig.soc.timeline.cycle(rig.soc.now + 4_800); // 10 us from now
    rig.soc.gpio_out(1, 1 << 3, cycle);
    rig.soc.gpio_out(1, 0, cycle + 1);
    rig.soc.gpio_out(1, 1 << 3, cycle + 100);
    rig.run(20_000);
    let edges: Vec<u64> = rig
        .soc
        .fabric
        .take_trace()
        .into_iter()
        .filter_map(|event| match event {
            board::TraceEvent::Level { ns, net: n, .. } if n == net => Some(ns),
            _ => None,
        })
        .collect();
    assert_eq!(edges.len(), 3, "{edges:?}");
    assert_eq!(edges[1] - edges[0], 1_000_000_000 / rig.soc.clocks.cpu_hz());
    assert_eq!((rig.soc.gpio_in(1, 0), rig.soc.gpio_in(0, 0)), (1 << 2, 0));
}

/// `gpio_hold_en` and a dedicated output outlive a reset of the core only as far as their registers do.
#[test]
fn a_reset_of_the_chip_lets_go_of_everything() {
    use crate::reset::ResetCause;
    use corekit::Bus as _;
    let mut rig = Rig::new(&[]);
    let up = |rig: &mut Rig| {
        rig.write(OUT_W1TS, 1 << 5);
        rig.write(ENABLE_W1TS, 1 << 5 | 1 << 6);
        rig.write(RTC - 0x400 + 0xD8, 1 << 5); // RTC_CNTL_PAD_HOLD
        rig.route_out(6, signal::DEDICATED[0][2]);
        rig.run(1000);
        [rig.volts(5) > 3.0, rig.volts(6) > 3.0]
    };
    rig.soc.gpio_out(0, 1 << 2, 0);
    assert_eq!(up(&mut rig), [true, true]);
    rig.soc.reset(&mut rig.mem, ResetCause::Software, [true; 2]);
    assert!(rig.volts(5) > 3.0, "the RTC part keeps its registers, and with them the hold");
    assert_eq!(up(&mut rig), [true, false], "nothing has been written to GPIO_OUT since");
    rig.soc.reset(&mut rig.mem, ResetCause::Chip, [true; 2]);
    assert!(rig.volts(5).is_nan());
}
