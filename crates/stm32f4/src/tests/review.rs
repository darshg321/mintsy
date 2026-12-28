//! Mistakes that used to pass, found by an independent review: each firmware or wiring error here must fail the way it
//! does on the chip, and correct firmware must work.
use super::rig::{RCC, Rig, part};
use serde_json::{Value, json};

const TIM1: u32 = 0x4001_0000;
const TIM2: u32 = 0x4000_0000;
const EXTI: u32 = 0x4001_3C00;
const FLASH: u32 = 0x4002_3C00;
const TIM8: u32 = 0x4001_0400;
const TIM4: u32 = 0x4000_0800;
const GPIOC: u32 = 0x4002_0800;
const DMA1: u32 = 0x4002_6000;
const DMA2: u32 = 0x4002_6400;
const SPI1: u32 = 0x4001_3000;
const USART1: u32 = 0x4001_1000;
const ADC1: u32 = 0x4001_2000;
const MEM: u32 = 0x2000_0000;

fn wire(pads: &[&str]) -> Rig {
    let mut rig = Rig::with(pads.iter().map(|pad| part(pad, "Wire", &json!({}), &[("W", pad)])).collect());
    rig.full_speed();
    rig
}
fn waves(rig: &Rig, wire: &str) -> Vec<Value> {
    rig.state(wire)["waves"].as_array().cloned().unwrap_or_default()
}
fn volts(rig: &Rig, pad: &str) -> Option<f64> {
    rig.soc.fabric.volts(rig.pad(pad))
}

#[test]
fn complementary_output_alone_is_not_inverted() {
    let mut rig = wire(&["PA7"]);
    rig.alternate(&[("PA7", 1)]);
    rig.write(TIM1 + 0x2C, 1679); // 100 kHz
    rig.write(TIM1 + 0x18, 6 << 4 | 1 << 3);
    rig.write(TIM1 + 0x34, 420); // 25 %
    rig.write(TIM1 + 0x20, 1 << 2); // CC1NE only
    rig.write(TIM1 + 0x44, 1 << 15);
    rig.write(TIM1 + 0x14, 1);
    rig.write(TIM1, 1);
    rig.advance(5000);
    assert!((volts(&rig, "PA7").expect("driven") - 0.825).abs() < 0.01, "CHxN alone is not complemented");
    rig.write(TIM1 + 0x20, 1 << 2 | 1);
    rig.advance(5000);
    assert!((volts(&rig, "PA7").expect("driven") - 2.475).abs() < 0.01, "next to CHx it is");
}

fn dshot_pwm(rig: &mut Rig, tim: u32, ccer: u32, bdtr: u32, stream: u32, channel: u32) {
    rig.write(tim + 0x28, 7);
    rig.write(tim + 0x2C, 34);
    rig.write(tim + 0x18, 6 << 4 | 1 << 3);
    rig.write(tim + 0x20, ccer);
    rig.write(tim + 0x44, bdtr);
    rig.write(tim + 0x14, 1);
    rig.write(tim, 1 | 1 << 7);
    for bit in 0..18 {
        rig.mem.write_u16(MEM + bit * 2, if bit > 15 { 0 } else { 13 }).expect("SRAM");
    }
    rig.write(stream + 0x08, tim + 0x34);
    rig.write(stream + 0x0C, MEM);
    rig.write(stream + 0x04, 18);
    rig.write(stream, channel << 25 | 1 << 10 | 1 << 11 | 1 << 13 | 1 << 6 | 1);
    rig.write(tim + 0x0C, 1 << 9);
    rig.advance(20 * 35 * 8);
}

#[test]
fn dma_fed_pwm_respects_the_output_stage() {
    let s8 = DMA2 + 0x10 + 2 * 0x18;
    let mut rig = wire(&["PC6"]);
    rig.alternate(&[("PC6", 3)]);
    dshot_pwm(&mut rig, TIM8, 1, 0, s8, 7);
    assert_eq!(waves(&rig, "PC6").len(), 0, "main output off");
    let mut rig = wire(&["PC6"]);
    rig.alternate(&[("PC6", 3)]);
    dshot_pwm(&mut rig, TIM8, 0, 1 << 15, s8, 7);
    assert_eq!(waves(&rig, "PC6").len(), 0, "channel off");
    let mut rig = wire(&["PA7"]);
    rig.alternate(&[("PA7", 3)]);
    dshot_pwm(&mut rig, TIM8, 1 << 2, 1 << 15, s8, 7);
    let sent = waves(&rig, "PA7");
    assert_eq!(sent.len(), 1, "motor on a complementary output");
    assert_eq!((&sent[0]["idle_high"], &sent[0]["edges"][0][1]), (&json!(false), &json!(true)));
}

#[test]
fn dma1_cannot_reach_gpio() {
    let mut rig = wire(&["PC6"]);
    rig.mode("PC6", 1);
    let s = DMA1 + 0x10 + 6 * 0x18; // TIM4_UP, channel 2
    for n in 0..10 {
        rig.mem.write_u32(MEM + n * 4, if n & 1 == 0 { 1 << 6 } else { 1 << 22 }).expect("SRAM");
    }
    rig.write(TIM4 + 0x2C, 99);
    rig.write(TIM4, 1);
    rig.write(s + 0x08, GPIOC + 0x18);
    rig.write(s + 0x0C, MEM);
    rig.write(s + 0x04, 10);
    rig.write(s, 2 << 25 | 1 << 10 | 2 << 11 | 2 << 13 | 1 << 6 | 1);
    rig.write(TIM4 + 0x0C, 1 << 8);
    rig.advance(5000);
    assert_eq!(waves(&rig, "PC6").len(), 0);
    assert_eq!(rig.read(DMA1 + 4) >> 16 & 0x28, 0x08, "transfer error, not complete");
    assert!(rig.found("program"));
}

fn spi_rig() -> Rig {
    let mut rig =
        Rig::with(vec![part("U2", "Echo", &json!({}), &[("CS", "PA4"), ("SCK", "PA5"), ("SDI", "PA7"), ("SDO", "PA6")])]);
    rig.set("PA4", true);
    rig.mode("PA4", 1);
    rig.alternate(&[("PA5", 5), ("PA6", 5), ("PA7", 5)]);
    rig.write(SPI1, 1 << 6 | 1 << 2 | 3 << 8 | 3 | 1 << 3);
    rig.set("PA4", false);
    rig
}
const RX: u32 = DMA2 + 0x10;
const TX: u32 = DMA2 + 0x10 + 3 * 0x18;
fn spi_dma(rig: &mut Rig, count: u32, rx_par: u32, tx_par: u32, rx_dir: u32, tx_dir: u32) {
    for n in 0..count {
        rig.mem.write_u8(MEM + n, n as u8 + 1).expect("SRAM");
    }
    for (stream, address, par, dir) in [(TX, MEM, tx_par, tx_dir), (RX, MEM + 0x100, rx_par, rx_dir)] {
        rig.write(stream + 0x08, par);
        rig.write(stream + 0x0C, address);
        rig.write(stream + 0x04, count);
        rig.write(stream, 3 << 25 | 1 << 10 | dir << 6 | 1);
    }
    rig.write(SPI1 + 4, 3);
}
fn got(rig: &Rig, count: u32) -> Vec<u8> {
    (0..count).map(|n| rig.mem.read_u8(MEM + 0x100 + n).expect("SRAM")).collect()
}

#[test]
fn streams_need_the_right_register_and_direction() {
    let mut rig = spi_rig();
    spi_dma(&mut rig, 4, 0x4001_3000 + 0x08, 0x4000_0000, 0, 1);
    rig.advance(1000);
    assert_eq!((rig.state("U2"), got(&rig, 4)), (json!([]), vec![0; 4]));
    assert!(rig.found("program"));
    let mut rig = spi_rig();
    spi_dma(&mut rig, 4, SPI1 + 0x0C, SPI1 + 0x0C, 1, 0);
    rig.advance(1000);
    assert_eq!((rig.state("U2"), got(&rig, 4)), (json!([]), vec![0; 4]));
    assert!(rig.found("program"));
}

#[test]
fn an_unread_byte_goes_to_dma_first() {
    let mut rig = spi_rig();
    rig.write(SPI1 + 0x0C, 0x55); // a byte nobody reads
    rig.advance(100);
    spi_dma(&mut rig, 4, SPI1 + 0x0C, SPI1 + 0x0C, 0, 1);
    rig.advance(1000);
    assert_eq!(got(&rig, 4), [0xA0, 0x56, 2, 3], "the forgotten byte comes first");
}

#[test]
fn compare_channels_start_conversions() {
    for (name, code, channel) in [("TIM8_CC1", 13, 0), ("TIM1_CC1", 0, 0)] {
        let mut rig = wire(&[]);
        let tim = if code == 13 { TIM8 } else { TIM1 };
        rig.write(ADC1 + 8, 1 | 1 << 28 | code << 24);
        rig.write(tim + 0x2C, 999);
        rig.write(tim + 0x34 + channel * 4, 500);
        rig.write(tim + 0x18, 6 << 4);
        rig.write(tim + 0x20, 1);
        rig.write(tim + 0x44, 1 << 15);
        rig.write(tim, 1);
        rig.advance(10_000);
        assert_eq!(rig.read(ADC1) & 0x12, 0x12, "{name}");
    }
}

#[test]
fn adc_dma_needs_its_bit_toggled() {
    let mut rig = Rig::bare();
    let s = DMA2 + 0x10;
    rig.write(ADC1 + 0x34, 17);
    rig.write(ADC1 + 8, 1 | 1 << 8); // DMA, DDS = 0
    for round in 0..2 {
        rig.write(DMA2 + 8, 0x3D);
        rig.write(s + 0x08, ADC1 + 0x4C);
        rig.write(s + 0x0C, MEM);
        rig.write(s + 0x04, 1);
        rig.write(s, 1 << 11 | 1 << 13 | 1 << 10 | 1);
        rig.modify(ADC1 + 8, 0, 1 << 30);
        rig.advance(1000);
        assert_eq!(rig.read(DMA2) & 0x20 != 0, round == 0, "requests stop until the DMA bit is toggled");
    }
    rig.write(s, 0);
    rig.write(DMA2 + 8, 0x3D);
    rig.modify(ADC1 + 8, 1 << 8, 0);
    rig.modify(ADC1 + 8, 0, 1 << 8);
    rig.write(s + 0x04, 1);
    rig.write(s, 1 << 11 | 1 << 13 | 1 << 10 | 1);
    rig.modify(ADC1 + 8, 0, 1 << 30);
    rig.advance(1000);
    assert_ne!(rig.read(DMA2) & 0x20, 0);
}

#[test]
fn dma_does_not_clear_transmission_complete() {
    let mut rig = Rig::with(vec![part("T", "Wire", &json!({}), &[("W", "PB6")])]);
    rig.alternate(&[("PB6", 7)]);
    rig.write(USART1 + 0x08, 139);
    rig.write(USART1 + 0x14, 1 << 7);
    rig.write(USART1 + 0x0C, 1 << 13 | 1 << 3);
    let stream = DMA2 + 0x10 + 7 * 0x18;
    rig.write(stream + 0x08, USART1 + 4);
    rig.write(stream + 0x0C, MEM);
    rig.write(stream + 0x04, 4);
    rig.write(stream, 4 << 25 | 1 << 10 | 1 << 6 | 1);
    rig.advance(100);
    assert_eq!(rig.read(USART1) >> 6 & 1, 1, "DMA writes do not clear TC");
}

#[test]
fn back_to_back_characters_are_not_idle() {
    let mut rig = Rig::with(vec![part("R", "Wire", &json!({}), &[("W", "PB7")])]);
    rig.alternate(&[("PB7", 7)]);
    rig.write(USART1 + 0x08, 139);
    rig.write(USART1 + 0x0C, 1 << 13 | 1 << 2 | 1 << 4); // RE, IDLEIE
    let mut idles = 0;
    // back-to-back characters from a sender 1 % slower: one every 1404 cycles instead of 1390
    for value in 0..8 {
        rig.poke("R", "send", &json!({ "value": value, "baud": 113_960 }));
        rig.advance(1404);
        if rig.read(USART1) & 0x10 != 0 && value < 7 {
            idles += 1;
        }
        rig.read(USART1 + 4);
    }
    assert_eq!(idles, 0, "no idle line inside a burst");
    rig.advance(3 * 1404);
    assert_ne!(rig.read(USART1) & 0x10, 0, "but after it");
}

#[test]
fn a_peripheral_held_in_reset_is_dead() {
    let mut rig = Rig::with(vec![part("T", "Wire", &json!({}), &[("W", "PB6")])]);
    rig.alternate(&[("PB6", 7)]);
    rig.write(RCC + 0x24, 1 << 4); // USART1RST stays set
    rig.write(USART1 + 0x08, 139);
    rig.write(USART1 + 0x0C, 1 << 13 | 1 << 3);
    rig.write(USART1 + 4, 0x55);
    rig.advance(5000);
    assert_eq!(rig.state("T")["serial"], json!([]));
    assert!(rig.found("program"));
}

#[test]
fn the_bit_clock_may_change_in_mid_burst() {
    let mut rig = spi_rig();
    spi_dma(&mut rig, 14, SPI1 + 0x0C, SPI1 + 0x0C, 0, 1);
    rig.advance(5 * 32);
    rig.read(TX + 4);
    let cr1 = rig.read(SPI1);
    rig.write(SPI1, cr1 | 7 << 3);
    assert_eq!(rig.read(TX + 4), 7, "seven items fetched, five on the wire");
    rig.advance(8 * 256);
    assert_eq!(rig.read(TX + 4), 6);
    rig.advance(8 * 8 * 256);
    assert_eq!(rig.state("U2"), json!((1..=14).collect::<Vec<u8>>()), "every byte once");
}

#[test]
fn adc_start_bits_clear_themselves() {
    let mut rig = Rig::bare();
    rig.write(ADC1 + 8, 1);
    rig.modify(ADC1 + 8, 0, 1 << 22);
    rig.advance(1000);
    assert_eq!(rig.read(ADC1 + 8), 1, "the start bit clears itself");
    rig.write(ADC1, 0);
    rig.modify(ADC1 + 8, 0, 1 << 11); // select left alignment
    rig.advance(1000);
    assert_eq!(rig.read(ADC1), 0);
}

#[test]
fn mode_fault_can_be_cleared() {
    let mut rig = Rig::bare();
    rig.write(SPI1, 1 << 9 | 1 << 2 | 1 << 6);
    let first = rig.read(SPI1 + 8);
    rig.write(SPI1, 3 << 8 | 1 << 2 | 1 << 6);
    assert_eq!((first & 0x20, rig.read(SPI1 + 8) & 0x20), (0x20, 0));
}

#[test]
fn a_transmit_buffer_is_free_once_fetched() {
    let mut rig = spi_rig();
    spi_dma(&mut rig, 8, SPI1 + 0x0C, SPI1 + 0x0C, 0, 1);
    rig.modify(TX, 0, 0);
    while rig.read(DMA2) >> 22 & 0x20 == 0 {
        rig.advance(8);
    }
    for n in 0..8 {
        rig.mem.write_u8(MEM + n, 0xEE).expect("SRAM");
    }
    rig.advance(1000);
    assert_eq!(rig.state("U2"), json!([1, 2, 3, 4, 5, 6, 7, 8]));
}

#[test]
fn seven_data_bits_with_parity() {
    let mut rig = Rig::with(vec![part("T", "Wire", &json!({}), &[("W", "PB6")])]);
    rig.alternate(&[("PB6", 7)]);
    rig.write(USART1 + 0x08, 139);
    rig.write(USART1 + 0x0C, 1 << 13 | 1 << 3 | 1 << 10); // PCE, M = 0: 7 data bits
    rig.write(USART1 + 4, 0xC8);
    rig.advance(5000);
    // 0x48 has two ones, so the even parity in bit 7 is zero
    assert_eq!(rig.state("T")["serial"][0][0], json!(0x48));
}

#[test]
fn clock_limits_are_checked() {
    let mut rig = wire(&[]);
    rig.advance(1000);
    assert!(rig.found("limits"));
    rig.write(RCC + 8, 2); // HPRE, PPRE1, PPRE2 = 1: APB1 at 168 MHz
    rig.advance(1000);
    assert!(rig.found("limits"));
}

#[test]
fn pads_without_five_volt_tolerance() {
    let mut rig = Rig::with(vec![part("W", "Wire", &json!({}), &[("W", "PA4")]), part("V", "Wire", &json!({}), &[("W", "PA8")])]);
    rig.poke("W", "volts", &json!(5.0));
    rig.poke("V", "volts", &json!(5.0));
    rig.advance_ns(1_000_000);
    let about = |rig: &Rig, pad: &str| rig.soc.fabric.findings().iter().filter(|f| f.message.contains(pad)).count();
    assert!(about(&rig, "PA4") > 0 && about(&rig, "PA8") == 0, "{:?}", rig.soc.fabric.findings());
    rig.mode("PA8", 3);
    rig.advance_ns(1_000_000);
    assert!(about(&rig, "PA8") > 0, "no 5 V tolerance in analog mode");
}

#[test]
fn push_pull_i2c_gets_no_answer() {
    let mut rig = Rig::with(vec![
        part("U3", "Register", &json!({}), &[("SCL", "PB6"), ("SDA", "PB7")]),
        part("R1", "Resistor", &json!({ "ohms": 2200.0 }), &[("1", "PB6"), ("2", "+3V3")]),
        part("R2", "Resistor", &json!({ "ohms": 2200.0 }), &[("1", "PB7"), ("2", "+3V3")]),
    ]);
    let i2c = 0x4000_5400;
    rig.alternate(&[("PB6", 4), ("PB7", 4)]); // OTYPER stays 0: push-pull
    rig.write(i2c + 4, 16);
    rig.write(i2c + 0x1C, 80);
    rig.write(i2c, 1);
    rig.write(i2c, 1 | 1 << 8);
    rig.advance(1000);
    let sb = rig.read(i2c + 0x14);
    rig.write(i2c + 0x10, 0x76 << 1);
    rig.advance(3000);
    assert_eq!((sb & 1, rig.read(i2c + 0x14) & 0x402), (1, 0x400), "acknowledge failure");
    assert!(rig.found("conflict"));
}

#[test]
fn memory_copy_after_a_reset() {
    let mut rig = Rig::bare();
    let start = |rig: &mut Rig| {
        rig.write(TX + 0x08, MEM);
        rig.write(TX + 0x0C, MEM + 0x400);
        rig.write(TX + 0x04, 1000);
        rig.write(TX + 0x14, 0x07);
        rig.write(TX, 2 << 6 | 1 << 9 | 1 << 10 | 1);
    };
    start(&mut rig);
    rig.advance(100);
    rig.soc.reset(&mut rig.mem, rig.now, crate::rcc::ResetCause::Software);
    rig.write(RCC + 0x30, u32::MAX);
    rig.advance(100_000);
    start(&mut rig);
    rig.advance(100_000);
    assert_eq!(rig.read(DMA2), 0x20 << 22 | 0x10 << 22);
}

#[test]
fn two_memory_copies_at_once() {
    let mut rig = Rig::bare();
    for s in [0, 1] {
        let at = DMA2 + 0x10 + s * 0x18;
        rig.write(at + 0x08, MEM);
        rig.write(at + 0x0C, MEM + 0x400 * (s + 1));
        rig.write(at + 0x04, 100);
        rig.write(at + 0x14, 7);
        rig.write(at, 2 << 6 | 1 << 9 | 1 << 10 | 1);
    }
    rig.advance(10_000);
    assert_eq!(rig.read(DMA2) & 0xA28, 0x820, "both complete");
}

#[test]
fn stale_dma_flags_are_reported() {
    let mut rig = Rig::bare();
    let at = DMA2 + 0x10;
    for round in 0..2 {
        rig.write(at + 0x08, MEM);
        rig.write(at + 0x0C, MEM + 0x400);
        rig.write(at + 0x04, 10);
        rig.write(at + 0x14, 7);
        rig.write(at, 2 << 6 | 1 << 9 | 1 << 10 | 1 << 4 | 1);
        rig.advance(1000);
        assert_eq!(rig.found("program"), round == 1);
    }
}

#[test]
fn a_lock_covers_the_alternate_function() {
    let mut rig = Rig::bare();
    let gpiob = 0x4002_0400;
    for value in [0x1_0040, 0x40, 0x1_0040] {
        rig.write(gpiob + 0x1C, value);
    }
    rig.write(gpiob + 0x20, 7 << 24);
    assert_eq!((rig.read(gpiob + 0x1C), rig.read(gpiob + 0x20)), (0x1_0040, 0));
    assert_eq!(rig.read(0x4002_0008), 0x0C00_0000, "OSPEEDR of port A after a reset");
}

#[test]
fn analog_pads_raise_no_interrupt() {
    let mut rig = Rig::with(vec![part("W", "Wire", &json!({}), &[("W", "PA0")])]);
    rig.poke("W", "volts", &json!(0.0));
    rig.mode("PA0", 3);
    rig.write(EXTI, 1);
    rig.write(EXTI + 8, 1);
    rig.poke("W", "volts", &json!(3.3));
    assert_eq!(rig.read(EXTI + 0x14), 0);
}

#[test]
fn the_rtc_clock_is_chosen_once() {
    let mut rig = Rig::bare();
    rig.write(0x4000_7000, 0x4100);
    rig.write(RCC + 0x70, 2 << 8 | 1 << 15);
    rig.write(RCC + 0x70, 1 << 8 | 1 << 15);
    assert_eq!(rig.read(RCC + 0x70) >> 8 & 3, 2);
}

#[test]
fn trigger_output_follows_the_repetition_counter() {
    let mut rig = Rig::bare();
    rig.write(ADC1 + 8, 1 | 1 << 20 | 1 << 16); // injected from TIM1_TRGO
    rig.write(TIM1 + 0x2C, 999);
    rig.write(TIM1 + 0x30, 3);
    rig.write(TIM1 + 0x04, 2 << 4);
    rig.write(TIM1 + 0x14, 1);
    rig.write(TIM1 + 0x10, 0);
    rig.write(ADC1, 0);
    rig.advance(100);
    rig.write(ADC1, 0);
    rig.write(TIM1, 1);
    let mut count = 0;
    for _ in 0..82 {
        rig.advance(100);
        if rig.read(ADC1) & 4 != 0 {
            count += 1;
            rig.write(ADC1, 0);
        }
    }
    assert_eq!(count, 2, "at the end of periods four and eight");
}

#[test]
fn a_forced_update_requests_dma() {
    let mut rig = Rig::bare();
    let s = DMA1 + 0x10 + 0x18; // TIM2_UP, channel 3
    rig.mem.write_u32(MEM, 77).expect("SRAM");
    rig.write(s + 0x08, TIM2 + 0x34);
    rig.write(s + 0x0C, MEM);
    rig.write(s + 0x04, 1);
    rig.write(s, 3 << 25 | 2 << 11 | 2 << 13 | 1 << 10 | 1 << 6 | 1);
    rig.write(TIM2 + 0x0C, 1 << 8);
    rig.write(TIM2 + 0x14, 1);
    rig.advance(100);
    assert_eq!((rig.read(TIM2 + 0x34), rig.read(s + 4)), (77, 0));
}

#[test]
fn flash_writes_may_follow_each_other() {
    let mut rig = Rig::bare();
    rig.write(FLASH + 4, 0x4567_0123);
    rig.write(FLASH + 4, 0xCDEF_89AB);
    rig.write(FLASH + 0x10, 1 | 2 << 8);
    rig.write(0x0808_0000, 1);
    rig.write(0x0808_0004, 2);
    assert_eq!((rig.read(FLASH + 0xC), rig.mem.read_u32(0x0808_0004)), (0, Ok(2)), "the bus waits, nothing is lost");
}

#[test]
fn a_timer_without_clock_stands_still() {
    let mut rig = Rig::bare();
    rig.write(TIM2, 1);
    rig.advance(100);
    rig.modify(RCC + 0x40, 1, 0);
    rig.advance(10_000);
    rig.modify(RCC + 0x40, 0, 1);
    assert_eq!(rig.read(TIM2 + 0x24), 100);
}

#[test]
fn lsi_stops_at_a_reset() {
    let mut rig = Rig::bare();
    rig.write(RCC + 0x74, 1);
    rig.advance(10_000);
    rig.soc.reset(&mut rig.mem, rig.now, crate::rcc::ResetCause::Software);
    assert_eq!(rig.read(RCC + 0x74) & 3, 0);
}

/// Another processor of the board had its turn first and moved a wire 800 ns ahead of us. We see it when we get there.
#[test]
fn what_happens_ahead_of_us_waits_for_its_time() {
    const IDR: u32 = 0x4002_0010;
    let mut rig = Rig::with(vec![part("R1", "Resistor", &json!({ "ohms": 100.0 }), &[("1", "PA0"), ("2", "PA1")])]);
    let other = rig.pad("PA1");
    rig.soc.fabric.drive(other, 0.0, 30.0);
    rig.advance_ns(1_000);
    let now = rig.soc.clock.ns(rig.now);
    rig.soc.fabric.advance_to(now + 800);
    rig.soc.fabric.drive(other, 3.3, 30.0);
    rig.soc.pump(&mut rig.mem); // our turn begins
    let mut seen = Vec::new();
    for _ in 0..4 {
        rig.advance_ns(250); // four cycles of 16 MHz
        seen.push(rig.read(IDR) & 1);
    }
    assert_eq!(seen, [0, 0, 0, 1]);
}
