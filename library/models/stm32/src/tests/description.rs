//! The description of the STM32F405 in the library, written by a program from ST's tables, against tables typed from the manuals by hand.
use super::rig::chip;
use crate::chip::{Request, Unit, line};
use crate::signal::Signal;

const A: u8 = 0;
const B: u8 = 1;
const C: u8 = 2;
const D: u8 = 3;
const E: u8 = 4;

/// `TIMx_CHy`, numbered as in the datasheet.
const fn ch(timer: u8, channel: u8) -> Signal {
    Signal::Channel(timer - 1, channel - 1)
}
const fn chn(timer: u8, channel: u8) -> Signal {
    Signal::Inverted(timer - 1, channel - 1)
}

fn alternate(port: u8, pin: u8, function: u8) -> Signal {
    use Signal::{I2cScl, I2cSda, None, SpiMiso, SpiMosi, SpiNss, SpiSck, UsartRx, UsartTx};
    match (function, port, pin) {
        (1, A, 0 | 5 | 15) => ch(2, 1),
        (1, A, 1) | (1, B, 3) => ch(2, 2),
        (1, A, 2) | (1, B, 10) => ch(2, 3),
        (1, A, 3) | (1, B, 11) => ch(2, 4),
        (1, A, 8) | (1, E, 9) => ch(1, 1),
        (1, A, 9) | (1, E, 11) => ch(1, 2),
        (1, A, 10) | (1, E, 13) => ch(1, 3),
        (1, A, 11) | (1, E, 14) => ch(1, 4),
        (1, A, 7) | (1, B, 13) | (1, E, 8) => chn(1, 1),
        (1, B, 0 | 14) | (1, E, 10) => chn(1, 2),
        (1, B, 1 | 15) | (1, E, 12) => chn(1, 3),

        (2, A, 0..=3) => ch(5, pin + 1),
        (2, A | C, 6) | (2, B, 4) => ch(3, 1),
        (2, A | C, 7) | (2, B, 5) => ch(3, 2),
        (2, B, 0) | (2, C, 8) => ch(3, 3),
        (2, B, 1) | (2, C, 9) => ch(3, 4),
        (2, B, 6..=9) => ch(4, pin - 5),
        (2, D, 12..=15) => ch(4, pin - 11),

        (3, A, 2) | (3, E, 5) => ch(9, 1),
        (3, A, 3) | (3, E, 6) => ch(9, 2),
        (3, B, 8) => ch(10, 1),
        (3, B, 9) => ch(11, 1),
        (3, C, 6..=9) => ch(8, pin - 5),
        (3, A, 5 | 7) => chn(8, 1),
        (3, B, 0 | 14) => chn(8, 2),
        (3, B, 1 | 15) => chn(8, 3),

        (4, B, 6 | 8) => I2cScl(0),
        (4, B, 7 | 9) => I2cSda(0),
        (4, B, 10) => I2cScl(1),
        (4, B, 11) => I2cSda(1),
        (4, A, 8) => I2cScl(2),
        (4, C, 9) => I2cSda(2),

        (5, A, 5) | (5, B, 3) => SpiSck(0),
        (5, A, 6) | (5, B, 4) => SpiMiso(0),
        (5, A, 7) | (5, B, 5) => SpiMosi(0),
        (5, A, 4 | 15) => SpiNss(0),
        (5, B, 10 | 13) => SpiSck(1),
        (5, B, 14) | (5, C, 2) => SpiMiso(1),
        (5, B, 15) | (5, C, 3) => SpiMosi(1),
        (5, B, 9 | 12) => SpiNss(1),

        (6, B, 3) | (6, C, 10) => SpiSck(2),
        (6, B, 4) | (6, C, 11) => SpiMiso(2),
        (6, B, 5) | (6, C, 12) => SpiMosi(2),
        (6, A, 4 | 15) => SpiNss(2),

        (7, A, 9) | (7, B, 6) => UsartTx(0),
        (7, A, 10) | (7, B, 7) => UsartRx(0),
        (7, A, 2) | (7, D, 5) => UsartTx(1),
        (7, A, 3) | (7, D, 6) => UsartRx(1),
        (7, B | C, 10) | (7, D, 8) => UsartTx(2),
        (7, B | C, 11) | (7, D, 9) => UsartRx(2),

        (8, A, 0) | (8, C, 10) => UsartTx(3),
        (8, A, 1) | (8, C, 11) => UsartRx(3),
        (8, C, 12) => UsartTx(4),
        (8, D, 2) => UsartRx(4),
        (8, C, 6) => UsartTx(5),
        (8, C, 7) => UsartRx(5),

        (9, A, 6) => ch(13, 1),
        (9, A, 7) => ch(14, 1),
        (9, B, 14) => ch(12, 1),
        (9, B, 15) => ch(12, 2),

        (10, A, 11) => Signal::UsbDm,
        (10, A, 12) => Signal::UsbDp,
        _ => None,
    }
}

const UP: u8 = 1;
const CH1: u8 = 1 << 1;
const CH2: u8 = 1 << 2;
const CH3: u8 = 1 << 3;
const CH4: u8 = 1 << 4;
const COM: u8 = 1 << 5;
const TRIG: u8 = 1 << 6;

/// RM0090 tables 42 (DMA1) and 43 (DMA2): `REQUESTS[controller][channel][stream]`. Numbers are zero-based.
static REQUESTS: [[[Request; 8]; 8]; 2] = {
    use Request::{Adc, I2cRx, I2cTx, None as __, SpiRx, SpiTx, Timer, UsartRx, UsartTx};
    [
        [
            [SpiRx(2), __, SpiRx(2), SpiRx(1), SpiTx(1), SpiTx(2), __, SpiTx(2)],
            [I2cRx(0), __, Timer(6, UP), __, Timer(6, UP), I2cRx(0), I2cTx(0), I2cTx(0)],
            [Timer(3, CH1), __, __, Timer(3, CH2), __, __, Timer(3, UP), Timer(3, CH3)],
            [__, Timer(1, UP | CH3), I2cRx(2), __, I2cTx(2), Timer(1, CH1), Timer(1, CH2 | CH4), Timer(1, UP | CH4)],
            [UsartRx(4), UsartRx(2), UsartRx(3), UsartTx(2), UsartTx(3), UsartRx(1), UsartTx(1), UsartTx(4)],
            [__, __, Timer(2, CH4 | UP), __, Timer(2, CH1 | TRIG), Timer(2, CH2), __, Timer(2, CH3)],
            [Timer(4, CH3 | UP), Timer(4, CH4 | TRIG), Timer(4, CH1), Timer(4, CH4 | TRIG), Timer(4, CH2), __, Timer(4, UP), __],
            [__, Timer(5, UP), I2cRx(1), I2cRx(1), UsartTx(2), __, __, I2cTx(1)],
        ],
        [
            [Adc(0), __, Timer(7, CH1 | CH2 | CH3), __, Adc(0), __, Timer(0, CH1 | CH2 | CH3), __],
            [__, __, Adc(1), Adc(1), __, __, __, __],
            [Adc(2), Adc(2), __, __, __, __, __, __],
            [SpiRx(0), __, SpiRx(0), SpiTx(0), __, SpiTx(0), __, __],
            [__, __, UsartRx(0), __, __, UsartRx(0), __, UsartTx(0)],
            [__, UsartRx(5), UsartRx(5), __, __, __, UsartTx(5), UsartTx(5)],
            [
                Timer(0, TRIG),
                Timer(0, CH1),
                Timer(0, CH2),
                Timer(0, CH1),
                Timer(0, CH4 | TRIG | COM),
                Timer(0, UP),
                Timer(0, CH3),
                __,
            ],
            [__, Timer(7, UP), Timer(7, CH1), Timer(7, CH2), Timer(7, CH3), __, __, Timer(7, CH4 | TRIG | COM)],
        ],
    ]
};

/// Every STM32 in the library can be made.
#[test]
fn all_descriptions_hold_together() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mcu");
    let entries = std::fs::read_dir(folder).expect("the library").filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    let mut made = 0;
    for entry in entries.filter(|name| name.starts_with("stm32")) {
        let chip = chip(&entry);
        assert!(chip.vector(line::USART).exists() && chip.at(Unit::Rcc) != 0, "{entry}");
        assert_ne!(chip.block(chip.at(Unit::Gpio(0))).unit, Unit::None, "{entry}");
        made += 1;
    }
    assert!(made > 0);
}

/// Rows of RM0383 (F411) and RM0090 (F42x) that the F405 does not have.
#[test]
fn other_chips_differ_where_their_manuals_say() {
    let small = chip("stm32f411");
    assert_eq!((small.limits.hclk, small.flash_bytes), (100_000_000, 0x8_0000));
    assert_eq!(small.block(0x4000_0020).unit, Unit::Tim(1));
    assert_eq!(small.block(0x4000_1020).unit, Unit::None, "no TIM6");
    assert_eq!(small.requests[8][4], Request::SpiRx(3), "SPI4_RX, DMA2 stream 0 channel 4, RM0383 table 28");
    assert_eq!(small.alternate(0, 1, 5), Signal::SpiMosi(3), "PA1 AF5, DS10314 table 9");
    assert_eq!(small.vector(line::SPI + 4).number, 85, "SPI5, RM0383 table 37");
    let large = chip("stm32f42x");
    assert_eq!((large.sectors.len(), large.sectors[12]), (24, (0x10_0000, 0x4000)), "RM0090 table 6");
    assert_eq!(large.vector(line::USART + 6).number, 82, "UART7, RM0090 table 62");
    assert_eq!(large.block(0x4002_2800).unit, Unit::Gpio(10));
    assert_eq!(large.alternate(4, 8, 8), Signal::UsartTx(6), "PE8 AF8, DS9405 table 12");
}

#[test]
fn pads_carry_what_the_datasheet_says() {
    let chip = chip("stm32f40x");
    // table 9 of DS8626 as far as the LQFP64 and LQFP100 packages go; the table above has no port D and E beyond the timers
    for (port, pin, function) in
        (0..3).flat_map(|port| (0..16).flat_map(move |pin| (0..16).map(move |function| (port, pin, function))))
    {
        let (theirs, ours) = (chip.alternate(port, pin, function), alternate(port as u8, pin as u8, function as u8));
        assert_eq!(theirs, ours, "port {port} pin {pin} AF{function}");
    }
}

#[test]
fn streams_serve_what_the_manual_says() {
    let chip = chip("stm32f40x");
    // Requests that never come here: commutation and trigger
    let known = |request: Request| match request {
        Request::Timer(t, events) => Request::Timer(t, events & 0x1F),
        other => other,
    };
    for (stream, channel) in (0..16).flat_map(|stream| (0..8).map(move |channel| (stream, channel))) {
        let theirs = known(chip.requests[stream][channel]);
        assert_eq!(
            theirs,
            known(REQUESTS[stream / 8][channel][stream % 8]),
            "DMA{} stream {} channel {channel}",
            stream / 8 + 1,
            stream % 8
        );
    }
}

/// RM0090 table 61, the vector table.
#[test]
fn interrupts_have_the_numbers_of_the_vector_table() {
    let chip = chip("stm32f40x");
    let number = |line: usize| Some(chip.vector(line)).filter(|v| v.exists()).map(|v| v.number);
    for (n, expected) in [37, 38, 39, 52, 53, 71].into_iter().enumerate() {
        assert_eq!(number(line::USART + n), Some(expected), "USART{}", n + 1);
    }
    for (n, expected) in [35, 36, 51].into_iter().enumerate() {
        assert_eq!(number(line::SPI + n), Some(expected), "SPI{}", n + 1);
    }
    for (n, expected) in [(31, 32), (33, 34), (72, 73)].into_iter().enumerate() {
        assert_eq!(
            (number(line::I2C_EVENT + n), number(line::I2C_ERROR + n)),
            (Some(expected.0), Some(expected.1)),
            "I2C{}",
            n + 1
        );
    }
    for (n, expected) in [11, 12, 13, 14, 15, 16, 17, 47, 56, 57, 58, 59, 60, 68, 69, 70].into_iter().enumerate() {
        assert_eq!(number(line::DMA + n), Some(expected), "stream {n}");
    }
    let timers: [[u8; 4]; 14] = [
        [25, 27, 26, 24],
        [28; 4],
        [29; 4],
        [30; 4],
        [50; 4],
        [54; 4],
        [55; 4],
        [44, 46, 45, 43],
        [24; 4],
        [25; 4],
        [26; 4],
        [43; 4],
        [44; 4],
        [45; 4],
    ];
    for (t, expected) in timers.into_iter().enumerate() {
        let first = line::TIM + t * 4;
        assert_eq!(number(first), Some(expected[0]), "TIM{}", t + 1);
        for (n, other) in expected.into_iter().enumerate().skip(1) {
            assert_eq!(number(first + n).unwrap_or(expected[0]), other, "TIM{} line {n}", t + 1);
        }
    }
    for (n, expected) in
        [6, 7, 8, 9, 10, 23, 23, 23, 23, 23, 40, 40, 40, 40, 40, 40, 1, 41, 42, 62, 76, 2, 3].into_iter().enumerate()
    {
        assert_eq!(number(line::EXTI + n), Some(expected), "EXTI line {n}");
    }
    let single = [(line::WWDG, 0), (line::FLASH, 4), (line::RCC, 5), (line::ADC, 18), (line::USB, 67), (line::RNG, 80)];
    for (line, expected) in single {
        assert_eq!(number(line), Some(expected), "line {line}");
    }
}

/// RM0090 table 1 and the enable registers in 7.3.
#[test]
fn units_lie_where_the_memory_map_says() {
    let chip = chip("stm32f40x");
    for (unit, at, register, bit) in [
        (Unit::Tim(1), 0x4000_0000, 3, 0),
        (Unit::Tim(12), 0x4000_1C00, 3, 7),
        (Unit::Usart(4), 0x4000_5000, 3, 20),
        (Unit::I2c(2), 0x4000_5C00, 3, 23),
        (Unit::Tim(7), 0x4001_0400, 4, 1),
        (Unit::Usart(5), 0x4001_1400, 4, 5),
        (Unit::Spi(0), 0x4001_3000, 4, 12),
        (Unit::Gpio(8), 0x4002_2000, 0, 8),
        (Unit::Dma(1), 0x4002_6400, 0, 22),
        (Unit::Backup, 0x4002_4000, 0, 18),
        (Unit::Otg, 0x5000_0000, 1, 7),
        (Unit::Rng, 0x5006_0800, 1, 6),
    ] {
        let block = chip.block(at + 0x20);
        assert_eq!((block.unit, chip.at(unit)), (unit, at));
        assert_eq!((block.gate.register, block.gate.bit), (register, bit), "{unit:?}");
        assert_eq!(chip.behind_gate(usize::from(register), u32::from(bit)), Some(unit));
    }
    assert!(matches!(chip.block(0xA000_0010).unit, Unit::Unmodelled(_)), "FSMC");
    assert!(matches!(chip.block(0x4004_0010).unit, Unit::Unmodelled(_)), "USB OTG HS");
    assert_eq!(chip.block(0x4000_7C00).unit, Unit::None);
    assert_eq!(chip.block(0x6000_0000).unit, Unit::None);
    assert_eq!(chip.behind_gate(3, 14), Some(Unit::Spi(1)), "and not the I2S extension that shares it");
}

/// RM0090 table 5.
#[test]
fn sectors_cover_the_flash_without_gaps() {
    let chip = chip("stm32f40x");
    let mut next = 0;
    for (number, (start, bytes)) in chip.sectors.iter().copied().enumerate() {
        assert_eq!(start, next, "sector {number}");
        assert_eq!((chip.sector_of(start), chip.sector_of(start + bytes - 1)), (number, number));
        next = start + bytes;
    }
    assert_eq!((next, chip.sectors.len()), (0x10_0000, 12));
    assert_eq!(chip.sectors[3..6], [(0xC000, 0x4000), (0x1_0000, 0x1_0000), (0x2_0000, 0x2_0000)]);
}
