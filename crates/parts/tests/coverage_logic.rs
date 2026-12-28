//! Logic chips on a real board: function tables, thresholds, supplies and wiring mistakes.
mod common;
use board::{Fabric, Kind, Level, PinEvent, SerialByte, Wave};
use common::{board, close, codes, events, message, pin, powered, state, volts};
use serde_json::json;

const RAILS: [&str; 2] = ["B1 Battery POS=+3V3 NEG=GND volts:3.3 ohms:0.01", "B2 Battery POS=+5V NEG=GND volts:5 ohms:0.01"];

/// A chip with its pins on nets called like the pins, next to an MCU with a pin on each.
fn bench(chip: &str, more: &[&str]) -> Fabric {
    let nets = chip.split(' ').filter_map(|word| word.split_once('=')).map(|(_, net)| net);
    let mcu: Vec<String> =
        nets.filter(|net| !matches!(*net, "+3V3" | "+5V" | "GND" | "-")).map(|net| format!("{net}={net}")).collect();
    let mcu = format!("U4 MCU VSS=GND {}", mcu.join(" "));
    board(&[&RAILS[..], &[mcu.as_str(), chip], more].concat())
}
fn set(fabric: &mut Fabric, net: &str, high: bool) {
    let pin = pin(fabric, net);
    fabric.drive(pin, if high { 3.3 } else { 0.0 }, 30.0);
}
fn set_all(fabric: &mut Fabric, nets: &[&str], bits: u32) {
    for (at, net) in nets.iter().enumerate() {
        set(fabric, net, bits >> at & 1 == 1);
    }
}
fn pulse(fabric: &mut Fabric, net: &str) {
    set(fabric, net, true);
    set(fabric, net, false);
}
fn level(fabric: &Fabric, net: &str) -> Level {
    fabric.level(pin(fabric, net))
}
fn read(fabric: &Fabric, nets: &[&str]) -> u32 {
    nets.iter().enumerate().fold(0, |bits, (at, net)| bits | u32::from(level(fabric, net) == Level::High) << at)
}

const QUAD: &str = "1A=1A 1B=1B 1Y=1Y VCC=+3V3 GND=GND family:HC";

#[test]
fn gates_follow_their_function_table() {
    // outputs for inputs AB = LL, HL, LH, HH
    let tables = [("00", 0b0111), ("02", 0b0001), ("08", 0b1000), ("32", 0b1110), ("86", 0b0110), ("132", 0b0111)];
    for (function, table) in tables {
        let mut fabric = bench(&format!("U1 Logic {QUAD} function:\"{function}\""), &[]);
        for inputs in 0..4 {
            set_all(&mut fabric, &["1A", "1B"], inputs);
            assert_eq!(read(&fabric, &["1Y"]), table >> inputs & 1, "74HC{function} with inputs {inputs:02b}");
        }
        assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
    }
}

#[test]
fn unpowered_and_half_wired_gates_do_nothing() {
    let mut fabric = bench("U1 Logic 1A=1A 1B=1B 1Y=1Y VCC=VCC GND=GND family:HC function:\"00\"", &[]);
    set_all(&mut fabric, &["1A", "1B"], 0);
    assert!(!powered(&fabric, "U1"));
    assert_eq!(level(&fabric, "1Y"), Level::Floating);
    // the supply arrives: a NAND of two lows is high
    let vcc = pin(&fabric, "VCC");
    fabric.drive(vcc, 3.3, 0.1);
    assert_eq!(level(&fabric, "1Y"), Level::High);
    fabric.drive(vcc, 0.0, 0.1);
    assert_eq!(level(&fabric, "1Y"), Level::Floating);

    // the second input was never connected
    let mut fabric = bench("U1 Logic 1A=1A 1B=- 1Y=1Y VCC=+3V3 GND=GND family:HC function:\"08\"", &[]);
    set(&mut fabric, "1A", true);
    fabric.advance_to(2_000_000_000);
    assert!(message(&fabric, "level").contains("1B"), "{:#?}", fabric.findings());
}

#[test]
fn a_3v3_signal_is_too_low_for_hc_at_5v_but_enough_for_hct() {
    let chip = |family: &str| format!("U1 Logic 1OE=GND 1A=1A 1Y=1Y VCC=+5V GND=GND family:{family} function:\"125\"");
    let mut fabric = bench(&chip("HC"), &[]);
    set(&mut fabric, "1A", false);
    set(&mut fabric, "1A", true);
    fabric.advance_to(2_000_000_000);
    let text = message(&fabric, "level");
    assert!(text.contains("3.30 V") && text.contains("3.50 V"), "{text}");
    assert!(close(volts(&fabric, "1Y"), 0.0, 0.01), "nothing recognised");

    let mut fabric = bench(&chip("AHCT"), &["R1 Resistor 1=1Y 2=GND ohms:1000"]);
    set(&mut fabric, "1A", true);
    fabric.advance_to(2_000_000_000);
    // SN74AHCT125, page 6: 0.36 V at 8 mA are 45 ohms
    assert!(close(volts(&fabric, "1Y"), 5.0 * 1000.0 / 1045.0, 0.01), "{:?}", volts(&fabric, "1Y"));
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn five_volts_into_a_3v3_hc_input_is_reported() {
    let chip = |family: &str| format!("U1 Logic 1A=+5V 1Y=1Y VCC=+3V3 GND=GND family:{family} function:\"14\"");
    let fabric = bench(&chip("HC"), &[]);
    assert!(message(&fabric, "limits").contains("U1"), "{:#?}", fabric.findings());
    // LVC inputs take 5.5 V at any supply
    let fabric = bench(&chip("LVC"), &[]);
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn three_state_and_open_drain_outputs_let_go() {
    let chip = "U1 Logic 1OE=1OE 1A=1A 1Y=1Y VCC=+3V3 GND=GND family:HC function:\"125\"";
    let mut fabric = bench(chip, &["R1 Resistor 1=1Y 2=+3V3 ohms:10000"]);
    set(&mut fabric, "1A", false);
    set(&mut fabric, "1OE", true);
    assert!(close(volts(&fabric, "1Y"), 3.3, 0.01));
    set(&mut fabric, "1OE", false);
    assert!(close(volts(&fabric, "1Y"), 0.0, 0.05));

    // an open drain buffer shifts up to the supply of its pull-up
    let chip = "U1 Logic 1A=1A 1Y=1Y VCC=+3V3 GND=GND family:LVC function:\"1G07\"";
    let mut fabric = bench(chip, &["R1 Resistor 1=1Y 2=+5V ohms:10000"]);
    set(&mut fabric, "1A", true);
    assert!(close(volts(&fabric, "1Y"), 5.0, 0.01));
    set(&mut fabric, "1A", false);
    assert!(close(volts(&fabric, "1Y"), 0.0, 0.05));
}

const OUTPUTS: [&str; 8] = ["QA", "QB", "QC", "QD", "QE", "QF", "QG", "QH"];
const SHIFTER: &str = "QA=QA QB=QB QC=QC QD=QD QE=QE QF=QF QG=QG QH=QH QHS=QHS SRCLK=SRCLK RCLK=RCLK SER=SER OE=OE \
                       SRCLR=SRCLR VCC=+3V3 GND=GND family:HC function:\"595\"";

fn shift_out(fabric: &mut Fabric, value: u32) {
    for bit in (0..8).rev() {
        set(fabric, "SER", value >> bit & 1 == 1);
        pulse(fabric, "SRCLK");
    }
}

#[test]
fn a_595_shifts_latches_and_switches_off() {
    let mut fabric = bench(&format!("U1 Logic {SHIFTER}"), &["R1 Resistor 1=QA 2=GND ohms:10000"]);
    set_all(&mut fabric, &["SRCLR", "OE", "SRCLK", "RCLK", "SER"], 0b00001);
    shift_out(&mut fabric, 0xA6);
    assert_eq!(read(&fabric, &OUTPUTS), 0, "not latched yet");
    pulse(&mut fabric, "RCLK");
    assert_eq!(read(&fabric, &OUTPUTS), 0xA6, "first bit sent ends up in QH");
    assert_eq!(level(&fabric, "QHS"), Level::High);
    set(&mut fabric, "SRCLR", false);
    assert_eq!(read(&fabric, &OUTPUTS), 0xA6, "clear only empties the shift register");
    assert_eq!(level(&fabric, "QHS"), Level::Low);
    set(&mut fabric, "OE", true);
    assert_eq!(level(&fabric, "QB"), Level::Floating);
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn chained_595s_and_a_swapped_clock() {
    let nets = SHIFTER.replace("SER=SER", "SER=QHS").replace("QHS=QHS", "QHS=-");
    let second = "ABCDEFGH".chars().fold(nets, |line, bit| line.replace(&format!("Q{bit}=Q{bit}"), &format!("Q{bit}=/N{bit}")));
    let far: Vec<String> = "ABCDEFGH".chars().map(|bit| format!("/N{bit}")).collect();
    let mcu = |swap: bool| {
        let mut words: Vec<String> =
            ["SRCLK", "RCLK", "SER", "OE", "SRCLR"].iter().chain(&OUTPUTS).map(|n| format!("{n}={n}")).collect();
        words.extend(far.iter().map(|net| format!("{net}={net}")));
        if swap {
            (words[0], words[1]) = ("SRCLK=RCLK".into(), "RCLK=SRCLK".into());
        }
        format!("U4 MCU VSS=GND {}", words.join(" "))
    };
    let run = |swap: bool| {
        let (first, second) = (format!("U1 Logic {SHIFTER}"), format!("U2 Logic {second}"));
        let mut fabric = board(&[RAILS[0], RAILS[1], &mcu(swap), &first, &second]);
        set_all(&mut fabric, &["SRCLR", "OE", "SRCLK", "RCLK", "SER"], 0b00001);
        shift_out(&mut fabric, 0x12);
        shift_out(&mut fabric, 0x34);
        pulse(&mut fabric, "RCLK");
        let far: Vec<&str> = far.iter().map(String::as_str).collect();
        (read(&fabric, &OUTPUTS), read(&fabric, &far))
    };
    assert_eq!(run(false), (0x34, 0x12));
    assert_ne!(run(true), (0x34, 0x12), "SRCLK and RCLK swapped at the MCU");
}

/// Bytes from an SPI port reach a chain of shift registers in one piece. That has to be the same as sixteen edges, which are played as
/// soon as a processor listens to the clock as well.
#[test]
fn a_byte_is_as_good_as_its_edges() {
    let nets = SHIFTER.replace("SER=SER", "SER=QHS").replace("QHS=QHS", "QHS=END");
    let second = "ABCDEFGH".chars().fold(nets, |line, bit| line.replace(&format!("Q{bit}=Q{bit}"), &format!("Q{bit}=/N{bit}")));
    let far: Vec<String> = "ABCDEFGH".chars().map(|bit| format!("/N{bit}")).collect();
    let mut words: Vec<String> =
        ["SRCLK", "RCLK", "SER", "OE", "SRCLR", "QHS", "END"].iter().chain(&OUTPUTS).map(|n| format!("{n}={n}")).collect();
    words.extend(far.iter().map(|net| format!("{net}={net}")));
    words.push("EAR=SRCLK".into());
    let far: Vec<&str> = far.iter().map(String::as_str).collect();
    let mcu = format!("U4 MCU VSS=GND {}", words.join(" "));
    // the second chip comes first in the list, but its data come from the other one
    let (first, second) = (format!("U1 Logic {second}"), format!("U2 Logic {SHIFTER}"));
    for mode in 0..4 {
        let run = |by_edges: bool| {
            let mut fabric = board(&[RAILS[0], RAILS[1], &mcu, &first, &second]);
            set_all(&mut fabric, &["SRCLR", "OE", "SRCLK", "RCLK", "SER"], if mode < 2 { 0b00001 } else { 0b00101 });
            if by_edges {
                let ear = pin(&fabric, "EAR");
                fabric.want_edges(ear, true);
            }
            let (clock, data) = (pin(&fabric, "SRCLK"), pin(&fabric, "SER"));
            let mut seen = Vec::new();
            let mut byte = 0x5A_u32;
            for number in 0..200 {
                byte = byte.wrapping_mul(0x41C6_4E6D).wrapping_add(0x3039);
                fabric.advance_to(fabric.now() + 1_000);
                fabric.spi_transfer(Some(clock), Some(data), None, (byte >> 16) as u8, 10_000_000, mode);
                if byte >> 24 & 3 == 0 {
                    pulse(&mut fabric, "RCLK");
                }
                if number == 150 {
                    set(&mut fabric, "SRCLR", false);
                    set(&mut fabric, "SRCLR", true);
                }
                seen.push((read(&fabric, &OUTPUTS), read(&fabric, &far), level(&fabric, "QHS"), level(&fabric, "END")));
            }
            seen
        };
        let whole = run(false);
        assert!(whole.iter().any(|(near, far, ..)| *near != 0 && *far != 0), "mode {mode}: nothing came out");
        assert_eq!(whole, run(true), "mode {mode}");
    }
}

#[test]
fn a_165_loads_and_shifts_in() {
    let inputs = ["A", "B", "C", "D", "E", "F", "G", "H"];
    let chip = "U1 Logic A=A B=B C=C D=D E=E F=F G=G H=H SER=GND CLK=CLK CLKINH=GND SHLD=SHLD QH=QH QHN=QHN VCC=+3V3 GND=GND family:HC \
                function:\"165\"";
    let mut fabric = bench(chip, &[]);
    set_all(&mut fabric, &["CLK", "SHLD"], 0b10);
    set_all(&mut fabric, &inputs, 0xC5);
    set(&mut fabric, "SHLD", false);
    set(&mut fabric, "SHLD", true);
    set_all(&mut fabric, &inputs, 0);
    let mut value = 0;
    for _ in 0..8 {
        value = value << 1 | read(&fabric, &["QH"]);
        assert_ne!(level(&fabric, "QH"), level(&fabric, "QHN"));
        pulse(&mut fabric, "CLK");
    }
    assert_eq!(value, 0xC5, "H comes out first");
}

#[test]
fn flip_flops_latches_and_counters() {
    let chip = "U1 Logic 1CLR=CLR 1PRE=PRE 1CLK=CLK 1D=D 1Q=Q 1QN=QN VCC=+3V3 GND=GND family:HC function:\"74\"";
    let mut fabric = bench(chip, &[]);
    set_all(&mut fabric, &["PRE", "CLR", "CLK", "D"], 0b1011);
    assert_eq!(read(&fabric, &["Q", "QN"]), 0b10, "waits for the edge");
    set(&mut fabric, "CLK", true);
    assert_eq!(read(&fabric, &["Q", "QN"]), 0b01);
    set(&mut fabric, "D", false);
    set(&mut fabric, "CLK", false);
    assert_eq!(read(&fabric, &["Q", "QN"]), 0b01, "a falling edge does nothing");
    set(&mut fabric, "CLR", false);
    assert_eq!(read(&fabric, &["Q", "QN"]), 0b10);

    let chip = "U1 Logic OE=GND LE=LE 1D=D 1Q=Q VCC=+3V3 GND=GND family:HC function:\"573\"";
    let mut fabric = bench(chip, &[]);
    set_all(&mut fabric, &["LE", "D"], 0b11);
    assert_eq!(level(&fabric, "Q"), Level::High, "transparent");
    set(&mut fabric, "LE", false);
    set(&mut fabric, "D", false);
    assert_eq!(level(&fabric, "Q"), Level::High, "latched");

    let chip = "U1 Logic CLR=CLR CLK=CLK A=GND B=GND C=GND D=GND ENP=+3V3 ENT=+3V3 LOAD=+3V3 QA=QA QB=QB QC=QC QD=QD RCO=RCO \
                VCC=+3V3 GND=GND family:HC function:\"163\"";
    let mut fabric = bench(chip, &[]);
    set_all(&mut fabric, &["CLR", "CLK"], 0b01);
    for count in 1..=17 {
        pulse(&mut fabric, "CLK");
        assert_eq!(read(&fabric, &["QA", "QB", "QC", "QD"]), count % 16);
        assert_eq!(level(&fabric, "RCO") == Level::High, count == 15);
    }

    let chip = "U1 Logic CLK=CLK CLR=CLR QA=QA QB=QB QD=QD QL=QL VCC=+5V GND=GND family:\"4000\" function:\"4040\"";
    let mut fabric = bench(&chip.replace("+5V", "+3V3"), &[]);
    set_all(&mut fabric, &["CLK", "CLR"], 0);
    for _ in 0..2048 + 9 {
        pulse(&mut fabric, "CLK");
    }
    assert_eq!(read(&fabric, &["QA", "QB", "QD", "QL"]), 0b1101, "2048 + 9");
}

#[test]
fn a_4017_walks_and_wraps() {
    let outputs = ["Q0", "Q1", "Q2", "Q3", "Q4", "Q5", "Q6", "Q7", "Q8", "Q9"];
    let pins: Vec<String> = outputs.iter().map(|q| format!("{q}={q}")).collect();
    let chip = format!(
        "U1 Logic {} CO=CO CLK=CLK CLR=CLR CLKINH=INH VCC=+3V3 GND=GND family:\"4000\" function:\"4017\"",
        pins.join(" ")
    );
    let mut fabric = bench(&chip, &[]);
    set_all(&mut fabric, &["CLK", "CLR", "INH"], 0);
    pulse(&mut fabric, "CLR");
    for step in 0..12 {
        assert_eq!(read(&fabric, &outputs), 1 << (step % 10));
        assert_eq!(level(&fabric, "CO") == Level::High, step % 10 < 5);
        pulse(&mut fabric, "CLK");
    }
    set(&mut fabric, "INH", true);
    pulse(&mut fabric, "CLK");
    assert_eq!(read(&fabric, &outputs), 1 << 2, "held");
}

#[test]
fn decoders_and_multiplexers_select() {
    let chip = "U1 Logic A=A B=B C=C G1=+3V3 G2A=GND G2B=G Y0=Y0 Y1=Y1 Y2=Y2 Y3=Y3 Y4=Y4 Y5=Y5 Y6=Y6 Y7=Y7 VCC=+3V3 GND=GND family:HC \
                function:\"138\"";
    let mut fabric = bench(chip, &[]);
    let outputs = ["Y0", "Y1", "Y2", "Y3", "Y4", "Y5", "Y6", "Y7"];
    set(&mut fabric, "G", false);
    for select in 0..8 {
        set_all(&mut fabric, &["A", "B", "C"], select);
        assert_eq!(read(&fabric, &outputs), 0xFF ^ 1 << select);
    }
    set(&mut fabric, "G", true);
    assert_eq!(read(&fabric, &outputs), 0xFF);

    let chip = "U1 Logic A=A B=B C=C G=GND D0=GND D1=GND D2=GND D3=GND D4=GND D5=IN D6=GND D7=GND Y=Y W=W VCC=+3V3 GND=GND family:HC \
                function:\"151\"";
    let mut fabric = bench(chip, &[]);
    set(&mut fabric, "IN", true);
    for select in 0..8 {
        set_all(&mut fabric, &["A", "B", "C"], select);
        assert_eq!(read(&fabric, &["Y", "W"]), if select == 5 { 0b01 } else { 0b10 });
    }
}

#[test]
fn a_translator_has_levels_of_its_own_on_each_side() {
    let chip = "U1 Logic VCCA=+1V8 VCCB=+5V GND=GND DIR=DIR A1=/A B1=/B family:LVC function:\"1T45\"";
    let mcu = "U4 MCU VSS=GND DIR=DIR A=/A B=/B V=+1V8";
    let mut fabric = board(&[RAILS[0], RAILS[1], mcu, chip]);
    let (supply, dir, a, b) = (pin(&fabric, "V"), pin(&fabric, "DIR"), pin(&fabric, "A"), pin(&fabric, "B"));
    fabric.drive(dir, 1.8, 30.0);
    fabric.drive(a, 1.8, 30.0);
    assert_eq!(fabric.volts(b), None, "off without the A supply");
    fabric.drive(supply, 1.8, 0.01);
    assert!(close(fabric.volts(b), 5.0, 0.01), "{:?}", fabric.volts(b));
    fabric.drive(a, 0.0, 30.0);
    assert!(close(fabric.volts(b), 0.0, 0.01));
    // the other way round
    fabric.release(a);
    fabric.drive(dir, 0.0, 30.0);
    fabric.drive(b, 5.0, 30.0);
    assert!(close(fabric.volts(a), 1.8, 0.01), "{:?}", fabric.volts(a));
    // 3.3 V is not a high for a 5 V input
    fabric.drive(b, 0.0, 30.0);
    fabric.drive(b, 3.3, 30.0);
    assert!(close(fabric.volts(a), 0.0, 0.01), "{:?}", fabric.volts(a));
    fabric.advance_to(2_000_000_000);
    assert!(message(&fabric, "level").contains("3.50 V"));
}

/// A supply that somebody sets, as a Bus Pirate does for what is connected to it: levels and thresholds go along, for edges to come and
/// for an output that is high meanwhile.
#[test]
fn a_translator_follows_a_supply_that_moves() {
    let chip = "U1 Logic VCCA=+1V8 VCCB=+5V GND=GND DIR=DIR A1=/A B1=/B family:LVC function:\"1T45\"";
    let mcu = "U4 MCU VSS=GND DIR=DIR A=/A B=/B V=+1V8";
    let mut fabric = board(&[RAILS[0], RAILS[1], mcu, chip]);
    let (supply, dir, a, b) = (pin(&fabric, "V"), pin(&fabric, "DIR"), pin(&fabric, "A"), pin(&fabric, "B"));
    fabric.drive(dir, 0.0, 30.0);
    fabric.drive(b, 5.0, 30.0);
    fabric.drive(supply, 1.8, 0.01);
    assert!(close(fabric.volts(a), 1.8, 0.01), "{:?}", fabric.volts(a));
    fabric.drive(supply, 3.0, 0.01);
    assert!(close(fabric.volts(a), 3.0, 0.01), "{:?}", fabric.volts(a));
    fabric.drive(b, 0.0, 30.0);
    fabric.drive(b, 5.0, 30.0);
    assert!(close(fabric.volts(a), 3.0, 0.01), "{:?}", fabric.volts(a));
    // table 5.3: high from 1.7 V on at 2.5 V, from 2 V on at 3 V
    fabric.release(b);
    fabric.drive(dir, 3.0, 30.0);
    fabric.drive(a, 0.0, 30.0);
    fabric.drive(a, 1.85, 30.0);
    assert!(close(fabric.volts(b), 0.0, 0.01), "{:?}", fabric.volts(b));
    fabric.drive(supply, 2.5, 0.01);
    fabric.drive(a, 0.0, 30.0);
    fabric.drive(a, 1.85, 30.0);
    assert!(close(fabric.volts(b), 5.0, 0.01), "{:?}", fabric.volts(b));
}

#[test]
fn both_ends_driving_a_transceiver_is_a_conflict() {
    let chip = "U1 Logic OE=GND DIR=DIR A1=/A B1=/B VCC=+3V3 GND=GND family:HC function:\"245\"";
    let mut fabric = bench(chip, &[]);
    set_all(&mut fabric, &["DIR", "/A"], 0b11);
    assert!(close(volts(&fabric, "/B"), 3.3, 0.01));
    set(&mut fabric, "/B", false);
    fabric.advance_to(1_000_000);
    assert!(message(&fabric, "conflict").contains("U1"), "{:#?}", fabric.findings());
}

#[test]
fn characters_and_pulses_pass_through_a_buffer() {
    let chip = |function: &str| format!("U1 Logic 1OE=OE 1A=1A 1Y=1Y VCC=+3V3 GND=GND family:HC function:\"{function}\"");
    let mut fabric =
        bench(&chip("125"), &["U5 Logic 1A=1Y 1Y=/INV VCC=+3V3 GND=GND family:HC function:\"04\"", "J1 Probe 1=/INV"]);
    set_all(&mut fabric, &["OE", "1A"], 0b10);
    let (input, output) = (pin(&fabric, "1A"), pin(&fabric, "1Y"));
    let send = |fabric: &mut Fabric| {
        events(fabric);
        fabric.send_serial(input, SerialByte::new(0x5A, 115_200));
        fabric.advance_to(fabric.now() + 1_000_000);
        let events = events(fabric);
        events
            .iter()
            .any(|e| matches!(e, PinEvent::Serial { pin, byte, .. } if *pin == output && byte.value == 0x5A && !byte.inverted))
    };
    assert!(send(&mut fabric));
    let wave = Wave { start: fabric.now(), length: 2000, idle_high: false, edges: vec![(0, true), (600, false)] };
    fabric.send_wave(input, wave);
    assert_eq!(fabric.sample(output, fabric.now() + 300), Level::High);
    assert_eq!(fabric.sample(output, fabric.now() + 900), Level::Low);
    set(&mut fabric, "OE", true);
    assert!(!send(&mut fabric), "a disabled buffer blocks");
    assert_eq!(state(&fabric, "U1")["outputs"]["1Y"], json!("open"));
}

/// SN74HC00 has diodes from its pins to VCC (input clamp current for VI > VCC), SN74LVC00A has none.
#[test]
fn a_signal_feeds_a_dead_supply_through_the_protection_diodes() {
    let with = |family: &str, supply: Option<f64>| {
        let chip = format!("U1 Logic {} function:\"00\"", QUAD.replace("+3V3", "VCC").replace("HC", family));
        let mut fabric = board(&["U4 MCU VSS=GND 1A=1A 1B=1B VCC=VCC", &chip, "R1 Resistor 1=VCC 2=GND ohms:10000"]);
        let [ground, vcc, a, b] = ["VSS", "VCC", "1A", "1B"].map(|net| pin(&fabric, net));
        fabric.drive(ground, 0.0, 0.05);
        fabric.drive(b, 0.0, 30.0);
        if let Some(supply) = supply {
            fabric.drive(vcc, supply, 0.05);
        }
        fabric.drive(a, 3.3, 30.0);
        fabric.advance_to(100_000_000);
        let found: Vec<(Kind, Vec<String>)> = fabric.findings().iter().map(|f| (f.kind, f.nets.clone())).collect();
        (volts(&fabric, "VCC").unwrap_or(0.0), found)
    };
    let (rail, found) = with("HC", None);
    assert!((2.7..2.9).contains(&rail), "a diode drop below the signal: {rail}");
    assert_eq!(found, [(Kind::Power, vec!["VCC".to_owned()])]);
    let (rail, found) = with("LVC", None);
    assert!(rail < 0.01 && found.is_empty(), "{rail} {found:?}");
    for family in ["HC", "LVC"] {
        assert_eq!(with(family, Some(3.3)).1, []);
    }
}
