//! What only some of the chips have: the USI and the fast timer of the ATtiny85, Timer/Counter 4 of the ATmega32U4.
use super::asm::*;
use super::rig::Rig;
use serde_json::json;
use testbench::part;

const MS: u64 = 1_000_000;

// registers of the ATtiny85
const DDRB: u16 = 0x37;
const PORTB: u16 = 0x38;
const USICR: u16 = 0x2D;
const USISR: u16 = 0x2E;
const USIDR: u16 = 0x2F;

/// SBIS: skips the next instruction if the bit is set.
fn sbis(address: u16, bit: u16) -> u16 {
    0x9B00 | (address - 0x20) << 3 | bit
}

#[test]
fn the_usi_is_an_spi_master() {
    // USITC toggles the clock until the counter has gone round: application note AVR319, "SPI master"
    let send = |value: u8| {
        vec![
            ldi(16, value),
            output(USIDR, 16),
            ldi(16, 0x40),
            output(USISR, 16),
            ldi(17, 0x1B),
            output(USICR, 17),
            sbis(USISR, 6),
            back(2),
        ]
    };
    let id: Vec<u16> = (0..3).flat_map(|n| [send(0), vec![input(18, USIDR)], sts(0x80 + n, 18).to_vec()].concat()).collect();
    let words = program(&[
        vec![ldi(16, 0x08), output(PORTB, 16), ldi(16, 0x0E), output(DDRB, 16), cbi(PORTB, 3)],
        send(0x9F),
        id,
        vec![sbi(PORTB, 3)],
    ]);
    let pins = [
        ("CS", "PB3"),
        ("CLK", "PB2"),
        ("DI", "PB1"),
        ("DO", "PB0"),
        ("VCC", "3V3"),
        ("GND", "GND"),
        ("WP", "3V3"),
        ("HOLD", "3V3"),
    ];
    // the internal oscillator, not divided
    let mut rig = Rig::new("ATtiny85", 0, "E2 DF FF", &words, vec![part("U2", "W25Q128", "", json!({}), &pins)]);
    rig.drive("3V3", 3.3);
    rig.run(70 * MS);
    assert_eq!(rig.status()["clock_hz"], 8_000_000);
    assert_eq!(rig.chip.data()[0x80..0x83], [0xEF, 0x40, 0x18], "{:?}", rig.board.findings());
}

#[test]
fn the_fast_timers_make_pwm_and_its_opposite() {
    // ATtiny85, timer 1: PWM on OC1A (PB1) alone, 8 MHz / 256, OCR1A = 63: a quarter
    let out = |address: u16, value: u8| vec![ldi(16, value), output(address, 16)];
    let words = program(&[out(DDRB, 3), out(0x4E, 63), out(0x50, 0x61)]);
    let mut rig = Rig::new("ATtiny85", 0, "E2 DF FF", &words, vec![]);
    rig.run(70 * MS);
    assert!((rig.volts("PB1") - 1.25).abs() < 0.01 && rig.volts("PB0") < 0.01, "{} {}", rig.volts("PB1"), rig.volts("PB0"));
    // with COM1A = 1 the inverted signal is on PB0
    let words = program(&[out(DDRB, 3), out(0x4E, 63), out(0x50, 0x51)]);
    let mut rig = Rig::new("ATtiny85", 0, "E2 DF FF", &words, vec![]);
    rig.run(70 * MS);
    assert!((rig.volts("PB1") - 1.25).abs() < 0.01 && (rig.volts("PB0") - 3.75).abs() < 0.01);

    // ATmega32U4, timer 4 as Arduino has it: phase correct, OCR4C = 255, clock / 1; OC4A is PC7, its opposite PC6
    let words = program(&[set(0x27, 0xC0), set(0xCF, 51), set(0xC3, 1), set(0xC1, 1), set(0xC0, 0x42)]);
    let mut rig = Rig::new("ATmega32U4", 16_000_000, "FF D9 FF", &words, vec![]);
    rig.run(70 * MS);
    assert!(
        (rig.volts("PC7") - 1.0).abs() < 0.01 && (rig.volts("PC6") - 4.0).abs() < 0.01,
        "{} {}",
        rig.volts("PC7"),
        rig.volts("PC6")
    );
    // clock / 64, ten bits: 1023 counts of 4 us up and down, 8.184 ms, high for twice 512 counts
    let word = |address: u16, value: u16| [set(0xBF, (value >> 8) as u8), set(address, value as u8)].concat();
    let words = program(&[set(0x27, 0x80), word(0xD1, 1023), word(0xCF, 512), set(0xC3, 1), set(0xC1, 7), set(0xC0, 0x82)]);
    let mut rig = Rig::new("ATmega32U4", 16_000_000, "FF D9 FF", &words, vec![]);
    rig.run(90 * MS);
    rig.events();
    rig.run(50 * MS);
    let edges = rig.edges("PC7");
    let high: Vec<u64> = edges.windows(2).filter(|pair| pair[0].1).map(|pair| pair[1].0 - pair[0].0).collect();
    let round: Vec<u64> = edges.windows(3).map(|three| three[2].0 - three[0].0).collect();
    assert!(high.len() >= 5 && high.iter().all(|ns| *ns == 4_096_000), "{high:?}");
    assert!(round.iter().all(|ns| *ns == 8_184_000), "{round:?}");
}

#[test]
fn a_module_has_its_crystal_and_makes_its_supply() {
    // LED pin high; 7 V at VIN give 5 V, which is there for the rest of the board as well, and 3.3 V
    let words = program(&[set(0x24, 0x20), set(0x25, 0x20)]);
    let figures = json!({ "crystal_hz": 16_000_000, "regulator": [6.2, 5.0, 0.2] });
    let mut rig = Rig::module(&words, &figures, &[("VIN", "VIN"), ("3V3", "3V3")]);
    rig.run(10 * MS);
    assert_eq!(rig.status()["state"], "no power");
    rig.drive("VIN", 7.0);
    rig.run(80 * MS);
    assert_eq!((rig.status()["state"].as_str(), rig.status()["clock_hz"].as_u64()), (Some("running"), Some(16_000_000)));
    assert!((rig.volts("VCC") - 5.0).abs() < 0.05 && (rig.volts("3V3") - 3.3).abs() < 0.05 && rig.high("PB5"));
    rig.drive("VIN", 4.0);
    rig.run(10 * MS);
    assert_eq!(rig.status()["state"], "no power");
}

/// RESET on ground from the start, or from later on: nothing would run and nobody would say why. A button is let go of before that.
#[test]
fn a_reset_that_does_not_end_is_a_finding() {
    for later in [0, 100 * MS] {
        // rjmp . and the reset is on PC6
        let mut rig = Rig::new("ATmega328P", 0, "E2 D9 FF", &[0xCFFF], vec![]);
        rig.run(later);
        for (time, reported) in [(300, false), (510, true)] {
            rig.drive("PC6", 0.0);
            rig.run(time * MS);
            assert_eq!(rig.status()["state"], "held in reset");
            rig.release("PC6");
            rig.run(100 * MS);
            assert_eq!(rig.status()["state"], "running");
            assert_eq!(rig.found("RESET is low"), reported);
        }
    }
}
