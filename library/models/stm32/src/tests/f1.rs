//! The STM32F103, whose clock tree, pads, DMA, converters, flash and clock differ from those of the F4. Sections and tables are those of
//! RM0008 and DS5319.
use super::rig::{Rig, chip};
use crate::chip::{Request, Unit, line};
use crate::signal::Signal;
use board::TraceEvent;

const AFIO_MAPR: u32 = 0x4001_0004;
const PA: u32 = 0x4001_0800;
const PB: u32 = 0x4001_0C00;
const USART1: u32 = 0x4001_3800;
const DMA1: u32 = 0x4002_0000;
const RCC: u32 = 0x4002_1000;
const FLASH: u32 = 0x4002_2000;
const ADC1: u32 = 0x4001_2400;
const CRL: u32 = 0x00;
const CRH: u32 = 0x04;
const IDR: u32 = 0x08;
const ODR: u32 = 0x0C;
const BSRR: u32 = 0x10;
const BRR: u32 = 0x14;

fn rig() -> Rig {
    Rig::of("stm32f103x8", Vec::new())
}

/// Four bits of CRL or CRH for one pad.
fn configure(rig: &mut Rig, port: u32, pin: u32, bits: u32) {
    let register = port + if pin < 8 { CRL } else { CRH };
    rig.modify(register, 15 << (pin % 8 * 4), bits << (pin % 8 * 4));
}

/// The characters that went over each net since the last call.
fn sent(rig: &mut Rig, net: &str) -> Vec<u8> {
    let events = rig.soc.fabric.take_trace();
    let heard = events.into_iter().filter_map(|event| match event {
        TraceEvent::Serial { net, byte, .. } => Some((net, byte.value)),
        _ => None,
    });
    heard.filter(|(id, _)| rig.soc.fabric.net_name(*id) == net).map(|(_, value)| value).collect()
}

#[test]
fn the_description_says_what_the_manual_says() {
    let chip = chip("stm32f103x8");
    let number = |line: usize| chip.vector(line).number;
    // table 63
    assert_eq!([0, 1, 2].map(|n| number(line::USART + n)), [37, 38, 39]);
    assert_eq!([0, 1].map(|n| number(line::SPI + n)), [35, 36]);
    assert_eq!([0, 1, 2, 3, 4, 5, 6].map(|n| number(line::DMA + n)), [11, 12, 13, 14, 15, 16, 17]);
    assert_eq!([0, 1, 4, 9, 10].map(|n| number(line::EXTI + n)), [6, 7, 10, 23, 40]);
    assert_eq!((number(line::ADC), number(line::USB), number(line::EXTI + 22)), (18, 20, 3));
    // table 78, by channel
    let asks = |channel: usize, request: Request| chip.requests[channel - 1].contains(&request);
    for (channel, request) in [
        (1, Request::Adc(0)),
        (2, Request::SpiRx(0)),
        (3, Request::SpiTx(0)),
        (4, Request::UsartTx(0)),
        (5, Request::UsartRx(0)),
        (4, Request::SpiRx(1)),
        (5, Request::SpiTx(1)),
        (6, Request::I2cTx(0)),
        (7, Request::I2cRx(0)),
        (7, Request::UsartTx(1)),
    ] {
        assert!(asks(channel, request), "channel {channel}: {request:?}");
    }
    // figure 11 and 7.3
    assert_eq!((chip.at(Unit::Gpio(2)), chip.at(Unit::Flash)), (0x4001_1000, 0x4002_2000));
    assert_eq!(chip.gate(Unit::Usart(0)), chip.block(USART1).gate);
    assert_eq!((chip.sectors.len(), chip.sectors[1]), (128, (1024, 1024)));
}

/// 8 MHz times nine is the usual 72 MHz, and two thirds of it are the 48 MHz for USB.
#[test]
fn the_pll_multiplies_the_crystal() {
    let mut rig = rig();
    assert_eq!(rig.soc.clock.hz(), 8_000_000, "starts from the internal oscillator");
    rig.modify(RCC, 0, 1 << 16);
    rig.advance_ns(3_000_000);
    assert_ne!(rig.read(RCC) & 1 << 17, 0, "HSERDY");
    rig.write(FLASH, 0x12); // two wait states and the prefetch buffer
    rig.write(RCC + 4, 1 << 16 | 7 << 18 | 4 << 8 | 2 << 14);
    rig.modify(RCC, 0, 1 << 24);
    rig.advance_ns(1_000_000);
    rig.modify(RCC + 4, 3, 2);
    assert_eq!(rig.read(RCC + 4) >> 2 & 3, 2, "SWS");
    assert_eq!((rig.soc.clock.hz(), rig.soc.rcc.usb_hz()), (72_000_000, Some(48_000_000)));
    assert_eq!((rig.soc.rcc.apb_div, rig.soc.rcc.tim_div), ([2, 1], [1, 1]), "PPRE1 halves APB1, not its timers");
    assert!(!rig.found("limits"));
    rig.write(FLASH, 0x11);
    assert!(rig.found("limits"), "one wait state is not enough");
}

#[test]
fn pads_follow_crl_crh_and_the_output_register() {
    let mut rig = rig();
    let pad = rig.pad("PA0");
    configure(&mut rig, PA, 0, 0b0011); // output, push-pull, 50 MHz
    rig.write(PA + BSRR, 1);
    assert!(rig.soc.fabric.volts(pad).is_some_and(|v| v > 3.0));
    rig.write(PA + BRR, 1);
    assert!(rig.soc.fabric.volts(pad).is_some_and(|v| v < 0.3));
    configure(&mut rig, PA, 0, 0b0111); // open drain
    rig.write(PA + BSRR, 1);
    assert_eq!(rig.soc.fabric.volts(pad), None, "lets go");
    // an input with pull resistor: the output bit picks the direction
    configure(&mut rig, PA, 0, 0b1000);
    assert_eq!(rig.read(PA + IDR) & 1, 1);
    rig.write(PA + ODR, 0);
    assert_eq!(rig.read(PA + IDR) & 1, 0);
}

/// Everybody's first mistake with this chip: PB4 does nothing until the JTAG port is switched off.
#[test]
fn the_debug_port_keeps_its_pads() {
    let mut rig = rig();
    let pad = rig.pad("PB4");
    configure(&mut rig, PB, 4, 0b0011);
    rig.write(PB + BRR, 1 << 4);
    assert!(rig.soc.fabric.volts(pad).is_some_and(|v| v > 3.0), "pulled up by the debug port");
    assert!(rig.found("program"));
    rig.write(AFIO_MAPR, 2 << 24); // JTAG off, SWD on
    assert!(rig.soc.fabric.volts(pad).is_some_and(|v| v < 0.3));
}

#[test]
fn remapping_moves_a_peripheral_to_other_pads() {
    let mut rig = rig();
    rig.soc.fabric.set_trace(true);
    configure(&mut rig, PA, 9, 0b1011);
    configure(&mut rig, PB, 6, 0b1011);
    rig.write(USART1 + 0x08, 69); // 8 MHz / 69 = 115942 baud
    rig.write(USART1 + 0x0C, 1 << 13 | 1 << 3);
    assert_eq!(rig.soc.gpio.signal_at(0, 9), Signal::UsartTx(0));
    rig.write(USART1 + 0x04, 0x41);
    rig.advance_ns(200_000);
    assert_eq!(sent(&mut rig, "PA9"), [0x41]);
    rig.write(AFIO_MAPR, 1 << 2);
    assert_eq!((rig.soc.gpio.signal_at(0, 9), rig.soc.gpio.signal_at(1, 6)), (Signal::Channel(0, 1), Signal::UsartTx(0)));
    rig.write(USART1 + 0x04, 0x42);
    rig.advance_ns(200_000);
    assert_eq!(sent(&mut rig, "PB6"), [0x42]);
}

/// PA2 is `USART2_TX` and `TIM2_CH3`: the one that is switched on has it.
#[test]
fn of_two_peripherals_at_a_pad_the_one_in_use_has_it() {
    const TIM2: u32 = 0x4000_0000;
    const USART2: u32 = 0x4000_4400;
    let mut rig = rig();
    configure(&mut rig, PA, 2, 0b1011);
    rig.write(USART2 + 0x0C, 1 << 13 | 1 << 3);
    assert_eq!(rig.soc.gpio.signal_at(0, 2), Signal::UsartTx(1));
    rig.write(USART2 + 0x0C, 0);
    rig.write(TIM2 + 0x20, 1 << 8);
    assert_eq!(rig.soc.gpio.signal_at(0, 2), Signal::Channel(1, 2));
}

/// 13.3.3: the channel stays enabled after its last item and starts again only when it was off in between.
#[test]
fn a_channel_feeds_the_usart_and_stays_enabled() {
    const CHANNEL4: u32 = DMA1 + 0x08 + 3 * 20;
    let mut rig = rig();
    rig.soc.fabric.set_trace(true);
    configure(&mut rig, PA, 9, 0b1011);
    rig.write(USART1 + 0x08, 69);
    rig.write(USART1 + 0x0C, 1 << 13 | 1 << 3);
    rig.write(USART1 + 0x14, 1 << 7);
    rig.mem.write(0x2000_0100, b"F103!").unwrap();
    let ccr = 1 << 7 | 1 << 4 | 1 << 1; // MINC, from memory, TCIE
    for (offset, value) in [(8, USART1 + 0x04), (12, 0x2000_0100), (4, 5), (0, ccr), (0, ccr | 1)] {
        rig.write(CHANNEL4 + offset, value);
    }
    rig.advance_ns(1_000_000);
    assert_eq!(sent(&mut rig, "PA9"), b"F103!");
    assert_eq!((rig.read(CHANNEL4) & 1, rig.read(CHANNEL4 + 4)), (1, 0));
    assert_eq!(rig.read(DMA1) >> 12 & 15, 0b0111, "global, complete and half");
    assert!(rig.irq(14));
    rig.write(DMA1 + 4, 0xF << 12);
    assert_eq!((rig.read(DMA1), rig.irq(14)), (0, false));
    rig.write(CHANNEL4 + 4, 2);
    assert_eq!(rig.read(CHANNEL4 + 4), 0, "protected while the channel is on");
    rig.write(CHANNEL4, ccr);
    rig.write(CHANNEL4 + 4, 2);
    rig.write(CHANNEL4, ccr | 1);
    rig.advance_ns(1_000_000);
    assert_eq!(sent(&mut rig, "PA9"), b"F1");
}

/// 11.3.3 and 11.12.3: calibration ends by itself, SWSTART needs EXTTRIG, setting ADON again starts as well.
#[test]
fn a_converter_measures_a_pad() {
    let mut rig = rig();
    let pad = rig.pad("PA1");
    configure(&mut rig, PA, 1, 0);
    rig.soc.fabric.drive(pad, 1.1, 10.0);
    rig.write(RCC + 4, 2 << 14);
    rig.write(ADC1 + 0x34, 1);
    rig.write(ADC1 + 0x08, 1);
    rig.write(ADC1 + 0x08, 1 | 1 << 2);
    assert_eq!(rig.read(ADC1 + 0x08) & 0xC, 0, "calibrated");
    rig.write(ADC1 + 0x08, 1 | 7 << 17 | 1 << 20);
    rig.write(ADC1 + 0x08, 1 | 7 << 17 | 1 << 20 | 1 << 22);
    rig.advance_ns(100_000);
    assert_eq!(rig.read(ADC1) & 2, 2, "EOC");
    assert_eq!(rig.read(ADC1 + 0x4C), 1365, "1.1 V of 3.3 V");
    assert_eq!(rig.read(ADC1) & 2, 0);
    rig.write(ADC1 + 0x08, 1 | 7 << 17 | 1 << 20);
    rig.advance_ns(100_000);
    assert_eq!(rig.read(ADC1) & 2, 2, "ADON written again");
}

/// PM0075 2.3: a page at a time, by halfwords, and only over erased ones.
#[test]
fn flash_pages_are_erased_and_programmed() {
    const PAGE: u32 = 0x0800_F000;
    let mut rig = rig();
    rig.write16(PAGE, 0x1234);
    assert_eq!(rig.mem.read_u16(PAGE), Ok(0xFFFF), "locked");
    rig.write(FLASH + 0x04, 0x4567_0123);
    rig.write(FLASH + 0x04, 0xCDEF_89AB);
    rig.write(FLASH + 0x0C, 0x3C);
    rig.write(FLASH + 0x10, 1);
    rig.write16(PAGE, 0x1234);
    rig.write16(PAGE, 0x0004);
    assert_eq!((rig.mem.read_u16(PAGE), rig.read(FLASH + 0x0C) & 1 << 2), (Ok(0x1234), 1 << 2), "PGERR");
    rig.write(FLASH + 0x10, 2);
    rig.write(FLASH + 0x14, PAGE);
    rig.write(FLASH + 0x10, 2 | 1 << 6);
    assert_eq!((rig.mem.read_u16(PAGE), rig.read(FLASH + 0x0C) & 1), (Ok(0xFFFF), 0));
}

/// 18.3: seconds from the internal 40 kHz oscillator.
#[test]
fn the_clock_counts_seconds() {
    const RTC: u32 = 0x4000_2800;
    let mut rig = rig();
    rig.write(0x4000_7000, 1 << 8);
    rig.write(RCC + 0x24, 1);
    rig.advance_ns(1_000_000);
    rig.write(RCC + 0x20, 2 << 8 | 1 << 15);
    for (offset, value) in
        [(0x04, 1 << 4 | 1 << 5), (0x0C, 39_999), (0x18, 0), (0x1C, 100), (0x20, 0), (0x24, 103), (0x00, 3), (0x04, 0)]
    {
        rig.write(RTC + offset, value);
    }
    rig.advance_ns(2_500_000_000);
    assert_eq!(rig.read(RTC + 0x1C), 102);
    assert_eq!((rig.read(RTC + 0x04) & 3, rig.irq(3)), (1, true), "SECF, no alarm yet");
    rig.advance_ns(1_000_000_000);
    assert_eq!((rig.read(RTC + 0x1C), rig.read(RTC + 0x04) & 3), (103, 3));
}

/// 7.3.3: every converter has a reset bit of its own.
#[test]
fn resetting_one_converter_leaves_the_others_alone() {
    let mut rig = Rig::of("stm32f103xe", Vec::new());
    for adc in [ADC1, 0x4001_2800, 0x4001_3C00] {
        rig.write(adc + 0x08, 1 | 7 << 17 | 1 << 20);
    }
    for (bit, left) in [(10, [true, false, true]), (15, [true, false, false]), (9, [false; 3])] {
        rig.write(RCC + 0x0C, 1 << bit);
        rig.write(RCC + 0x0C, 0);
        let on = [ADC1, 0x4001_2800, 0x4001_3C00].map(|adc| rig.read(adc + 0x08) & 1 != 0);
        assert_eq!(on, left, "after bit {bit}");
    }
}

/// Marlin on the F1: two pads over and over, read as words and stored as halfwords.
#[test]
fn a_channel_collects_a_continuous_scan() {
    let mut rig = rig();
    configure(&mut rig, PA, 0, 0);
    configure(&mut rig, 0x4001_1000, 4, 0);
    for (pad, volts) in [("PA0", 3.0), ("PC4", 0.5)] {
        let pad = rig.pad(pad);
        rig.soc.fabric.drive(pad, volts, 10.0);
    }
    rig.write(RCC + 4, 2 << 14);
    for (offset, value) in [(0x04, 1 << 8), (0x2C, 1 << 20), (0x34, 14 << 5), (0x08, 1 | 7 << 17 | 1 << 20)] {
        rig.write(ADC1 + offset, value);
    }
    let ccr = 1 << 5 | 1 << 7 | 2 << 8 | 1 << 10; // CIRC, MINC, words from the converter, halfwords in memory
    for (offset, value) in [(8, ADC1 + 0x4C), (12, 0x2000_0200), (4, 2), (0, ccr), (0, ccr | 1)] {
        rig.write(DMA1 + 0x08 + offset, value);
    }
    rig.modify(ADC1 + 0x08, 0, 1 << 8);
    rig.modify(ADC1 + 0x08, 0, 1 << 1);
    rig.modify(ADC1 + 0x08, 0, 1 << 22);
    rig.advance_ns(1_000_000);
    assert_eq!([0, 2].map(|offset| rig.mem.read_u16(0x2000_0200 + offset).unwrap()), [3723, 620]);
}

/// `HAL_DeInit` resets everything behind APB2 before a boot loader starts the program, which counts on pads that nobody has moved.
#[test]
fn a_reset_of_afio_moves_the_pads_back() {
    const AFIO: u32 = 0x4001_0000;
    const RCC: u32 = 0x4002_1000;
    let mut rig = Rig::of("stm32f103x8", Vec::new());
    rig.write(RCC + 0x18, 1);
    // USART1 on PB6 and PB7, no debug port, EXTI1 at port B
    rig.write(AFIO + 4, 1 << 2 | 4 << 24);
    rig.write(AFIO + 8, 1 << 4);
    let state = |rig: &mut Rig| [rig.read(AFIO + 4), rig.read(AFIO + 8)];
    assert_ne!(state(&mut rig), [0, 0]);
    rig.write(RCC + 0x0C, u32::MAX);
    rig.write(RCC + 0x0C, 0);
    assert_eq!(state(&mut rig), [0, 0]);
}
