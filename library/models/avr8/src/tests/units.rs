//! The units one by one, with the numbers of the datasheets.
use super::asm::*;
use super::rig::{Rig, pull};
use board::{PinEvent, SerialByte};
use serde_json::json;
use testbench::part;

/// 16 MHz crystal, not divided, started at address 0, no brown-out detector.
const PLAIN: &str = "FF DF FF";
const MS: u64 = 1_000_000;
/// The delay after power-on with these fuses: 16K cycles and 65 ms.
const START: u64 = 67 * MS;

// registers of the ATmega328P
const PINB: u16 = 0x23;
const DDRB: u16 = 0x24;
const PORTB: u16 = 0x25;
const DDRD: u16 = 0x2A;
const PORTD: u16 = 0x2B;
const MCUSR: u16 = 0x54;
const MCUCR: u16 = 0x55;
const SMCR: u16 = 0x53;

fn uno(words: &[Vec<u16>]) -> Rig {
    let mut rig = Rig::new("ATmega328P", 16_000_000, PLAIN, &program(words), vec![]);
    rig.run(START);
    rig
}

#[test]
fn pads_drive_pull_and_read() {
    // PB0 high, PB1 low, PB2 pulled up, PB3 floats
    let mut rig = Rig::new("ATmega328P", 16_000_000, PLAIN, &program(&[set(DDRB, 3), set(PORTB, 5)]), vec![pull("PB3", "GND")]);
    rig.run(START);
    assert!((rig.volts("PB0") - 5.0).abs() < 0.01 && rig.volts("PB1") < 0.01);
    assert!((rig.volts("PB2") - 5.0).abs() < 0.01 && rig.volts("PB3") < 0.01);
    // 20k to 50k: 1 mA out of the pull-up would need 5k
    rig.drive("PB2", 0.0);
    rig.run(MS);
    assert!(rig.volts("PB2") < 0.01);

    // out, in: the old level; out, nop, in: the new one
    let read = |words: Vec<u16>| {
        let rig = uno(&[set(DDRB, 1), vec![ldi(18, 1), output(PORTB, 18)], words, sts(0x100, 19).to_vec()]);
        rig.chip.data()[0x100] & 1
    };
    assert_eq!((read(vec![input(19, PINB)]), read(vec![NOP, input(19, PINB)])), (0, 1));

    // PUD switches all pull-ups off, and a one written to PINB toggles
    let rig = uno(&[set(DDRB, 1), set(PORTB, 4), set(MCUCR, 0x10), vec![sbi(PINB, 0)]]);
    assert!(rig.high("PB0") && rig.board.volts(rig.pin("PB2")).is_none_or(|volts| volts < 0.5));
}

#[test]
fn a_program_without_its_clock_does_not_start() {
    let blink = program(&[set(DDRB, 1), set(PORTB, 1)]);
    let mut rig = Rig::new("ATmega328P", 0, PLAIN, &blink, vec![]);
    rig.run(200 * MS);
    assert!(rig.found("ask for a crystal") && rig.status()["state"] == "no clock");

    // a new chip runs at 1 MHz from inside: internal oscillator, divided by 8
    let mut rig = Rig::new("ATmega328P", 16_000_000, "62 D9 FF", &blink, vec![]);
    rig.run(100 * MS);
    assert_eq!(rig.status()["clock_hz"], 1_000_000);
    assert!(rig.high("PB0"));

    // nobody said what the fuses are: what fits the board, and that is told
    let mut rig = Rig::new("ATmega328P", 16_000_000, "", &blink, vec![]);
    rig.run(100 * MS);
    assert_eq!((rig.status()["clock_hz"].as_u64(), rig.status()["fuses"]["from"].as_str()), (Some(16_000_000), Some("assumed")));
    assert!(rig.found("without fuse settings"));
}

#[test]
fn the_reset_pin_restarts_the_program() {
    // counts the starts in memory that a reset leaves alone
    let count = [lds(18, 0x200).to_vec(), vec![0x9523], sts(0x200, 18).to_vec()].concat(); // INC R18
    let mut rig = uno(&[count, vec![input(20, MCUSR)], sts(0x201, 20).to_vec(), set(DDRB, 1)]);
    assert_eq!((rig.chip.data()[0x200], rig.chip.data()[0x201]), (1, 1), "power-on");
    rig.drive("PC6", 0.0);
    rig.run(10 * MS);
    assert_eq!(rig.status()["state"], "held in reset");
    rig.release("PC6");
    rig.run(10 * MS);
    assert_eq!(rig.status()["state"], "starting");
    rig.run(START);
    assert_eq!((rig.chip.data()[0x200], rig.chip.data()[0x201]), (2, 3), "power-on and external");
}

#[test]
fn the_brown_out_detector_waits_for_its_voltage() {
    // BODLEVEL 101: 2.7 V
    let mut rig = Rig::new("ATmega328P", 16_000_000, "FF DF FD", &program(&[set(DDRB, 1)]), vec![]);
    rig.run(START);
    assert_eq!(rig.status()["state"], "running");
    rig.drive("VCC", 2.6);
    rig.run(2 * MS);
    assert_eq!(rig.status()["state"], "held by the brown-out detector");
    rig.drive("VCC", 2.72); // above 2.7 V, but not by the hysteresis
    rig.run(2 * MS);
    assert_eq!(rig.status()["state"], "held by the brown-out detector");
    rig.drive("VCC", 3.3);
    rig.run(START);
    assert_eq!((rig.status()["state"].as_str(), rig.status()["resets"]["BrownOut"].as_u64()), (Some("running"), Some(1)));
}

#[test]
fn timers_make_edges_of_the_right_length() {
    // timer 1, CTC, toggles OC1A (PB1) every 1000 ticks of 16 MHz / 8: 500 us
    let mut rig = uno(&[set(DDRB, 2), set(0x89, 3), set(0x88, 0xE7), set(0x80, 0x40), set(0x81, 0x0A)]);
    rig.events();
    rig.run(10 * MS);
    let edges = rig.edges("PB1");
    assert_eq!(edges.len(), 20);
    assert!(edges.windows(2).all(|pair| pair[1].0 - pair[0].0 == 500_000 && pair[1].1 != pair[0].1), "{edges:?}");

    // timer 0, fast PWM, OCR0A = 63 of 255 (PD6): 64 of 256 ticks of 4 us, that is 256 us of 1024 us
    let mut rig = uno(&[set(DDRD, 0x40), set(0x47, 63), set(0x44, 0x83), set(0x45, 3)]);
    rig.events();
    rig.run(20 * MS);
    let edges = rig.edges("PD6");
    let high: Vec<u64> = edges.windows(2).filter(|pair| pair[0].1).map(|pair| pair[1].0 - pair[0].0).collect();
    assert!(high.len() > 15 && high.iter().all(|ns| *ns == 256_000), "{high:?}");

    // the same without the prescaler, 62.5 kHz: its average is on the wire
    let mut rig = uno(&[set(DDRD, 0x40), set(0x47, 63), set(0x44, 0x83), set(0x45, 1)]);
    rig.run(MS);
    assert!((rig.volts("PD6") - 1.25).abs() < 0.01, "{}", rig.volts("PD6"));
}

#[test]
fn phase_correct_pwm_has_its_compare_values_on_both_ways() {
    // timer 1, WGM 8 (phase and frequency correct, top ICR1 = 8000), no prescaler: 1 ms. OC1A (PB1) not inverted, OC1B (PB2) inverted
    let word = |address: u16, value: u16| [set(address + 1, (value >> 8) as u8), set(address, value as u8)].concat();
    let start = |a: u16, b: u16| {
        let mut rig = uno(&[set(DDRB, 6), set(0x80, 0xB0), set(0x81, 0x11), word(0x86, 8000), word(0x88, a), word(0x8A, b)]);
        rig.run(3 * MS);
        rig.events();
        rig.run(10 * MS);
        rig
    };
    let pulses = |rig: &Rig, wire: &str, events: &[PinEvent]| -> Vec<u64> {
        let wire = rig.pin(wire);
        let own = events.iter().filter_map(|e| {
            if let PinEvent::Level { at, pin, level } = e {
                (*pin == wire).then_some((*at, *level == board::Level::High))
            } else {
                None
            }
        });
        own.collect::<Vec<_>>().windows(2).filter(|pair| pair[0].1).map(|pair| pair[1].0 - pair[0].0).collect()
    };
    let mut rig = start(3000, 6000);
    let events = rig.events();
    let (a, b) = (pulses(&rig, "PB1", &events), pulses(&rig, "PB2", &events));
    // 2 * 3000 of 16000 cycles, and 16000 - 2 * 6000
    assert!(a.len() >= 8 && a.iter().all(|ns| *ns == 375_000), "{a:?}");
    assert!(b.len() >= 8 && b.iter().all(|ns| *ns == 250_000), "{b:?}");
    // at the ends of the range there are no pulses at all
    let mut rig = start(8000, 0);
    assert!(rig.events().is_empty() && rig.high("PB1") && rig.high("PB2"));
    let mut rig = start(0, 8000);
    assert!(rig.events().is_empty() && !rig.high("PB1") && !rig.high("PB2"));
}

#[test]
fn a_counter_that_is_past_its_top_goes_all_the_way_round() {
    // timer 1, CTC, clock / 64, OCR1A = 10000; 65536 rounds of SBIW and BRNE later, that is 16.4 ms or 4096 counts, OCR1A = 100
    let high_low = |address: u16, value: u16| [set(address + 1, (value >> 8) as u8), set(address, value as u8)].concat();
    let wait = vec![ldi(24, 0), ldi(25, 0), 0x9701, 0xF7F1];
    let mut rig = uno(&[set(DDRB, 2), high_low(0x88, 10_000), set(0x80, 0x40), set(0x81, 0x0B), wait, high_low(0x88, 100)]);
    rig.events();
    rig.run(300 * MS);
    let edges = rig.edges("PB1");
    // the first match only after the end at 65536
    let first = edges[0].0 - 66_025_000;
    assert!(first.abs_diff((65_536 + 101) * 4_000) < 100_000, "{first}");
    assert!(edges.windows(2).all(|pair| pair[1].0 - pair[0].0 == 404_000), "{edges:?}");
}

#[test]
fn timers_count_and_capture_edges() {
    // timer 1 counts rising edges at T1 (PD5)
    let mut rig = uno(&[set(0x81, 7)]);
    for _ in 0..5 {
        rig.drive("PD5", 5.0);
        rig.run(10_000);
        rig.drive("PD5", 0.0);
        rig.run(10_000);
    }
    assert_eq!(rig.chip.soc.timer_count(1), 5);

    // input capture at ICP1 (PB0), rising edge, 16 MHz: two edges 1 ms apart
    let capture = with_handler(
        10,
        &[&lds(18, 0x86)[..], &lds(19, 0x87), &sts(0x210, 18), &sts(0x211, 19), &[RETI]].concat(),
        &[set(0x6F, 0x20), set(0x81, 0x41), vec![SEI]],
    );
    let mut rig = Rig::new("ATmega328P", 16_000_000, PLAIN, &capture, vec![pull("PB0", "GND")]);
    rig.run(START);
    let mut captured = || {
        rig.drive("PB0", 5.0);
        rig.run(100_000);
        rig.drive("PB0", 0.0);
        rig.run(900_000);
        u16::from_le_bytes([rig.chip.data()[0x210], rig.chip.data()[0x211]])
    };
    let (first, second) = (captured(), captured());
    assert!(second.wrapping_sub(first).abs_diff(16_000) <= 1, "{first} {second}");
}

#[test]
fn the_usart_talks_and_listens() {
    // 9600 baud: UBRR 103; sends what it receives
    let echo = [wait_for(0xC0, 7), lds(18, 0xC6).to_vec(), sts(0xC6, 18).to_vec(), vec![back(8)]].concat();
    let mut rig = Rig::new("ATmega328P", 16_000_000, PLAIN, &program(&[set(0xC4, 103), set(0xC1, 0x18), echo]), vec![]);
    rig.run(START);
    let wire = rig.pin("PD0");
    assert!(rig.high("PD1"), "the line rests high");
    rig.events();
    let byte =
        SerialByte { value: 0x5A, baud: 9600, inverted: false, two_stop_bits: false, even_parity: false, odd_parity: false };
    rig.board.send_serial(wire, byte);
    rig.run(3 * MS);
    let heard: Vec<SerialByte> =
        rig.events().iter().filter_map(|e| if let PinEvent::Serial { byte, .. } = e { Some(*byte) } else { None }).collect();
    // 16 MHz / 16 / 104 = 9615
    assert_eq!(heard.last().map(|byte| (byte.value, byte.baud)), Some((0x5A, 9615)));

    // at another speed the character is garbage, and that is told
    rig.board.send_serial(wire, SerialByte { baud: 19200, ..byte });
    rig.run(3 * MS);
    assert!(rig.found("receives garbage"));
}

#[test]
fn the_watchdog_bites_after_its_time() {
    // WDTCSR: change enable, then reset mode, 16 ms (2K cycles of 128 kHz)
    let start = |more: Vec<u16>| {
        uno(&[
            lds(20, MCUSR).to_vec(),
            sts(0x201, 20).to_vec(),
            vec![ldi(17, 0x18), ldi(16, 0x08)],
            sts(0x60, 17).to_vec(),
            sts(0x60, 16).to_vec(),
            more,
        ])
    };
    let mut rig = start(vec![]);
    rig.run(15 * MS);
    assert!(rig.status()["resets"]["Watchdog"].is_null());
    rig.run(3 * MS);
    assert_eq!(rig.status()["resets"]["Watchdog"], 1);
    // the program never clears WDRF, so the watchdog stays on and bites again and again
    rig.run(1700 * MS);
    assert!(rig.found("because its watchdog expires"));

    // WDR in time keeps it quiet
    let mut rig = start(vec![WDR, back(1)]);
    rig.run(300 * MS);
    assert!(rig.status()["resets"]["Watchdog"].is_null());
}

#[test]
fn power_down_ends_with_a_change_at_a_pin() {
    // PCINT2 (PD2) wakes; the handler raises PB0
    let words = with_handler(
        5,
        &[sbi(PORTB, 0), RETI],
        &[set(DDRB, 1), set(PORTD, 4), set(0x6D, 4), set(0x68, 4), set(SMCR, 5), vec![SEI, SLEEP]],
    );
    let mut rig = Rig::new("ATmega328P", 16_000_000, PLAIN, &words, vec![]);
    rig.run(START + 20 * MS);
    assert_eq!(rig.status()["state"], "in power-down");
    rig.events();
    rig.drive("PD2", 0.0);
    let since = rig.board.now();
    rig.run(5 * MS);
    let edges = rig.edges("PB0");
    // the crystal needs 16K cycles, 1.024 ms
    assert!(edges.len() == 1 && (1_024_000..1_030_000).contains(&(edges[0].0 - since)), "{edges:?} since {since}");
}

#[test]
fn the_eeprom_needs_its_time() {
    // EEAR 5, EEDR 0x42, EEMPE, EEPE; waits for the end and raises PB0
    let write =
        [set(0x41, 5), set(0x40, 0x42), vec![sbi(0x3F, 2), sbi(0x3F, 1), sbi(PORTB, 1), 0x99F9, back(1), sbi(PORTB, 0)]].concat();
    let mut rig = uno(&[set(DDRB, 3), write]);
    rig.run(5 * MS);
    let edges = rig.events();
    assert_eq!(rig.chip.soc.nonvolatile.eeprom[5], 0x42);
    let (start, end) = (rig.pin("PB1"), rig.pin("PB0"));
    let at = |wire| {
        edges
            .iter()
            .rev()
            .find_map(|e| if let PinEvent::Level { at, pin, .. } = e { (*pin == wire).then_some(*at) } else { None })
            .unwrap()
    };
    assert!((3_390_000..3_410_000).contains(&(at(end) - at(start))), "{}", at(end) - at(start));
}

#[test]
fn the_boot_loader_writes_the_flash() {
    const SPMCSR: u16 = 0x57;
    // the 512 bytes at the end are the boot section with BOOTSZ = 3; the program there erases page 0x100, fills the first word and writes it
    let spm = |bits: u8| {
        [set(SPMCSR, bits), vec![SPM], lds(18, SPMCSR).to_vec(), sts(0x210, 18).to_vec(), wait_until_clear(SPMCSR)].concat()
    };
    let z = vec![ldi(30, 0x00), ldi(31, 0x01), ldi(20, 0x34), 0x2E04, ldi(20, 0x12), 0x2E14]; // R1:R0 = 0x1234
    let code = program(&[z, spm(3), spm(1), spm(5), sts(0x211, 18).to_vec(), spm(0x11), vec![0x9144], sts(0x212, 20).to_vec()]); // LPM R20, Z
    let mut words = vec![0xFFFF; 0x4000];
    words[0x80..0xC0].fill(0xABCD);
    words[0x3F00..0x3F00 + code.len()].copy_from_slice(&code);
    let mut rig = Rig::new("ATmega328P", 16_000_000, "FF DE FF", &words, vec![]);
    rig.run(START + 10 * MS);
    let data = rig.chip.data();
    assert_eq!(data[0x211] & 0x40, 0x40, "RWWSB while the page is written");
    assert_eq!(data[0x212], 0x34, "LPM reads the new word");
    let flash = rig.chip.flash();
    assert_eq!((flash.word(0x80), flash.word(0x81), flash.word(0xBF), flash.word(0xC0)), (0x1234, 0xFFFF, 0xFFFF, 0xFFFF));
    assert_eq!(rig.status()["pages_written"], 1);
}

/// Waits until SPMEN is 0.
fn wait_until_clear(address: u16) -> Vec<u16> {
    let [a, b] = lds(17, address);
    vec![a, b, 0xFD10, back(3)] // SBRC R17, 0
}

#[test]
fn the_adc_measures() {
    // AVCC as reference, channel 0, prescaler 128
    let convert = |mux: u8| {
        [
            set(0x7C, mux),
            set(0x7A, 0xC7),
            wait_for(0x7A, 4),
            lds(18, 0x78).to_vec(),
            lds(19, 0x79).to_vec(),
            sts(0x210, 18).to_vec(),
            sts(0x211, 19).to_vec(),
        ]
        .concat()
    };
    let measure = |mux: u8, volts: f64| {
        let mut rig = Rig::new("ATmega328P", 16_000_000, PLAIN, &program(&[convert(mux)]), vec![]);
        rig.drive("PC0", volts);
        rig.run(START + MS);
        u16::from_le_bytes([rig.chip.data()[0x210], rig.chip.data()[0x211]])
    };
    assert!(measure(0x40, 2.5).abs_diff(512) <= 1);
    assert!(measure(0x40, 5.0) >= 1022 && measure(0x40, 0.0) <= 1);
    // 1.1 V inside, measured with 5 V: 225
    assert!(measure(0x4E, 0.0).abs_diff(225) <= 1);
    // 25 C: 314 mV with the reference of 1.1 V, 292
    assert!(measure(0xC8, 0.0).abs_diff(292) <= 1);
}

#[test]
fn spi_and_twi_reach_the_chips_of_the_board() {
    // JEDEC ID of a flash chip at SS (PB2): EF 40 18
    let send = |value: u8| [set(0x4E, value), wait_for(0x4D, 7), lds(18, 0x4E).to_vec()].concat();
    let id: Vec<u16> = (0..3_u16).flat_map(|n| [send(0), sts(0x210 + n, 18).to_vec()].concat()).collect();
    let words =
        program(&[set(DDRB, 0x2C), set(PORTB, 4), set(0x4C, 0x50), vec![cbi(PORTB, 2)], send(0x9F), id, vec![sbi(PORTB, 2)]]);
    let flash = part(
        "U2",
        "W25Q128",
        "",
        json!({}),
        &[
            ("CS", "PB2"),
            ("CLK", "PB5"),
            ("DI", "PB3"),
            ("DO", "PB4"),
            ("VCC", "3V3"),
            ("GND", "GND"),
            ("WP", "3V3"),
            ("HOLD", "3V3"),
        ],
    );
    let mut rig = Rig::new("ATmega328P", 16_000_000, PLAIN, &words, vec![flash]);
    rig.drive("3V3", 3.3);
    rig.run(START + MS);
    assert_eq!(rig.chip.data()[0x210..0x213], [0xEF, 0x40, 0x18], "{:?} {}", rig.board.findings(), rig.status());

    // SHT4x at 0x44 answers its address, nobody answers at 0x45: status 0x18 and 0x20. SCL at 100 kHz.
    let twi = |bits: u8| [set(0xBC, bits), wait_for(0xBC, 7), lds(18, 0xB9).to_vec()].concat();
    let ask =
        |address: u8, to: u16| [twi(0xA4), set(0xBB, address << 1), twi(0x84), sts(to, 18).to_vec(), set(0xBC, 0x94)].concat();
    let words = program(&[set(0xB8, 72), ask(0x44, 0x210), vec![NOP; 400], ask(0x45, 0x211)]);
    let sensor = part("U3", "SHT4x", "", json!({}), &[("SDA", "PC4"), ("SCL", "PC5"), ("VDD", "3V3"), ("GND", "GND")]);
    let mut rig = Rig::new("ATmega328P", 16_000_000, PLAIN, &words, vec![sensor, pull("PC4", "3V3"), pull("PC5", "3V3")]);
    rig.drive("3V3", 3.3);
    rig.run(START + 5 * MS);
    assert_eq!(rig.chip.data()[0x210..0x212], [0x18, 0x20], "{:?}", rig.board.findings());
}

#[test]
fn too_fast_for_the_supply() {
    // DS40002061 figure 29-1: 10 MHz at 2.7 V, 20 MHz at 4.5 V, so 13.3 MHz at 3.3 V. The figures are in the library entry.
    let mut rig = Rig::new("ATmega328P", 16_000_000, PLAIN, &program(&[vec![NOP]]), vec![]);
    rig.drive("VCC", 3.3);
    rig.run(START);
    assert!(rig.found("allows 13.3 MHz"), "{:?}", rig.board.findings());
}
