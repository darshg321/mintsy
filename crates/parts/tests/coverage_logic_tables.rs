//! The function tables of the logic library against the same functions written as formulas, for every input pattern of
//! one unit. Clocked chips run through a sequence.
#![allow(clippy::manual_is_power_of_two, clippy::verbose_bit_mask)] // bits are inputs here, not numbers
mod common;
use board::{Fabric, Level};
use common::{board, pin};

struct Chip {
    fabric: Fabric,
}

impl Chip {
    /// A chip with these signal pins on nets of the same name, everything in `low` on ground and in `high` on the supply.
    fn new(family: &str, function: &str, signals: &[&str], low: &[&str], high: &[&str]) -> Self {
        let named: Vec<String> = signals.iter().map(|name| format!("{name}=/{name}")).collect();
        let low: Vec<String> = low.iter().map(|name| format!("{name}=GND")).collect();
        let high: Vec<String> = high.iter().map(|name| format!("{name}=+3V3")).collect();
        let chip = format!(
            "U1 Logic {} {} {} VCC=+3V3 GND=GND family:\"{family}\" function:\"{function}\"",
            named.join(" "),
            low.join(" "),
            high.join(" ")
        );
        let mcu = format!("U4 MCU VSS=GND {}", named.join(" "));
        Self { fabric: board(&["B1 Battery POS=+3V3 NEG=GND volts:3.3 ohms:0.01", &mcu, &chip]) }
    }
    fn set(&mut self, name: &str, high: bool) {
        let pin = pin(&self.fabric, name);
        self.fabric.mcu_drive(pin, if high { 3.3 } else { 0.0 }, 30.0);
    }
    fn set_all(&mut self, names: &[&str], bits: u32) {
        for (at, name) in names.iter().enumerate() {
            self.set(name, bits >> at & 1 == 1);
        }
    }
    /// One character per output: L, H or Z.
    fn read(&self, names: &[&str]) -> String {
        let letter = |name: &&str| match self.fabric.level(pin(&self.fabric, name)) {
            Level::Low => 'L',
            Level::High => 'H',
            Level::Floating => 'Z',
        };
        names.iter().map(letter).collect()
    }
    fn number(&self, names: &[&str]) -> u32 {
        self.read(names).chars().enumerate().fold(0, |bits, (at, level)| bits | u32::from(level == 'H') << at)
    }
    fn clock(&mut self, name: &str) {
        self.set(name, true);
        self.set(name, false);
    }
}

fn letters(bits: impl IntoIterator<Item = bool>) -> String {
    bits.into_iter().map(|high| if high { 'H' } else { 'L' }).collect()
}

/// `formula` gets the inputs as bits, in the order given, and returns the outputs as letters.
fn table(function: &str, inputs: &[&str], outputs: &[&str], formula: impl Fn(u32) -> String) {
    let family = if function.len() == 4 && !function.contains('G') {
        "4000"
    } else if function.contains('G') {
        "LVC"
    } else {
        "HC"
    };
    let mut chip = Chip::new(family, function, &[inputs, outputs].concat(), &[], &[]);
    for bits in 0..1 << inputs.len() {
        chip.set_all(inputs, bits);
        assert_eq!(chip.read(outputs), formula(bits), "{function} with {inputs:?} = {bits:b}");
    }
}

#[test]
fn gates_and_buffers() {
    let bit = |bits: u32, at: u32| bits >> at & 1 == 1;
    let all = |bits: u32, count: u32| bits == (1 << count) - 1;
    let (two, three, four) = (["1A", "1B"], ["1A", "1B", "1C"], ["1A", "1B", "1C", "1D"]);
    for function in ["00", "37", "1G00", "2G00", "4011", "132", "4093"] {
        table(function, &two, &["1Y"], |x| letters([!all(x, 2)]));
    }
    for function in ["02", "1G02", "2G02", "4001"] {
        table(function, &two, &["1Y"], |x| letters([x == 0]));
    }
    for function in ["08", "1G08", "2G08", "4081"] {
        table(function, &two, &["1Y"], |x| letters([all(x, 2)]));
    }
    for function in ["32", "1G32", "2G32", "4071"] {
        table(function, &two, &["1Y"], |x| letters([x != 0]));
    }
    for function in ["86", "1G86", "2G86"] {
        table(function, &two, &["1Y"], |x| letters([x.count_ones() == 1]));
    }
    for function in ["03", "38", "2G38"] {
        table(function, &two, &["1Y"], |x| if all(x, 2) { "L" } else { "Z" }.into());
    }
    for function in ["10", "1G10"] {
        table(function, &three, &["1Y"], |x| letters([!all(x, 3)]));
    }
    for function in ["11", "1G11"] {
        table(function, &three, &["1Y"], |x| letters([all(x, 3)]));
    }
    for function in ["27", "1G27"] {
        table(function, &three, &["1Y"], |x| letters([x == 0]));
    }
    table("20", &four, &["1Y"], |x| letters([!all(x, 4)]));
    table("21", &four, &["1Y"], |x| letters([all(x, 4)]));
    for function in ["04", "14", "1G04", "2G14", "3G04", "4069", "40106", "4049"] {
        table(function, &["1A"], &["1Y"], |x| letters([x == 0]));
    }
    for function in ["1G34", "1G17", "2G34", "3G17", "4050"] {
        table(function, &["1A"], &["1Y"], |x| letters([x == 1]));
    }
    for function in ["05", "06", "1G06"] {
        table(function, &["1A"], &["1Y"], |x| if x == 1 { "L" } else { "Z" }.into());
    }
    for function in ["07", "1G07", "3G07"] {
        table(function, &["1A"], &["1Y"], |x| if x == 0 { "L" } else { "Z" }.into());
    }
    for (function, enabled) in
        [("125", false), ("1G125", false), ("2G125", false), ("126", true), ("1G126", true), ("2G126", true)]
    {
        table(function, &["1OE", "1A"], &["1Y"], |x| if bit(x, 0) == enabled { letters([bit(x, 1)]) } else { "Z".into() });
    }
    for (function, inverts) in [("240", true), ("244", false)] {
        table(function, &["2OE", "2A3"], &["2Y3"], |x| if bit(x, 0) { "Z".into() } else { letters([bit(x, 1) != inverts]) });
    }
    for (function, inverts) in [("540", true), ("541", false)] {
        table(
            function,
            &["OE1", "OE2", "A5"],
            &["Y5"],
            |x| if x & 3 == 0 { letters([bit(x, 2) != inverts]) } else { "Z".into() },
        );
    }
}

#[test]
fn decoders_and_multiplexers() {
    let bit = |bits: u32, at: u32| bits >> at & 1 == 1;
    let eight = ["Y0", "Y1", "Y2", "Y3", "Y4", "Y5", "Y6", "Y7"];
    for (function, active) in [("138", false), ("238", true)] {
        table(function, &["A", "B", "C", "G1", "G2A", "G2B"], &eight, |x| {
            let on = bit(x, 3) && !bit(x, 4) && !bit(x, 5);
            letters((0..8).map(|n| (on && x & 7 == n) == active))
        });
    }
    table("139", &["2A", "2B", "2G"], &["2Y0", "2Y1", "2Y2", "2Y3"], |x| letters((0..4).map(|n| x != n)));
    table("151", &["A", "B", "C", "G", "D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7"], &["Y", "W"], |x| {
        let y = !bit(x, 3) && bit(x, 4 + (x & 7));
        letters([y, !y])
    });
    table("153", &["A", "B", "1G", "1C0", "1C1", "1C2", "1C3"], &["1Y"], |x| letters([!bit(x, 2) && bit(x, 3 + (x & 3))]));
    table("157", &["S", "G", "3A", "3B"], &["3Y"], |x| letters([!bit(x, 1) && bit(x, 2 + (x & 1))]));
    table("257", &["S", "OE", "3A", "3B"], &["3Y"], |x| if bit(x, 1) { "Z".into() } else { letters([bit(x, 2 + (x & 1))]) });
}

#[test]
fn registers_and_latches() {
    let data = ["1D", "2D", "3D", "4D", "5D", "6D", "7D", "8D"];
    let out = ["1Q", "2Q", "3Q", "4Q", "5Q", "6Q", "7Q", "8Q"];
    for (function, control, clock) in [
        ("273", "CLR", "CLK"),
        ("377", "CLKEN", "CLK"),
        ("374", "OE", "CLK"),
        ("574", "OE", "CLK"),
        ("373", "OE", "LE"),
        ("573", "OE", "LE"),
    ] {
        let mut chip = Chip::new("HC", function, &[&data[..], &out[..], &[control, clock]].concat(), &[], &[]);
        chip.set(clock, false);
        chip.set(control, function == "273"); // the clear is off when high, the others are on when low
        for value in [0xA5, 0x3C, 0xFF, 0x00, 0x81] {
            chip.set_all(&data, value);
            chip.clock(clock);
            assert_eq!(chip.number(&out), value, "{function}");
            chip.set_all(&data, !value & 0xFF);
            assert_eq!(chip.number(&out), value, "{function} holds");
        }
        chip.set(control, function != "273");
        match function {
            "273" => assert_eq!(chip.read(&out), "LLLLLLLL"),
            "377" => {
                chip.set_all(&data, 0x7E);
                chip.clock(clock);
                assert_eq!(chip.number(&out), 0x81, "not enabled");
            }
            _ => assert_eq!(chip.read(&out), "ZZZZZZZZ", "{function}"),
        }
    }
    // single flip-flops: the clear of the 1G175 is active low, set and reset of the CD4013 active high
    let mut chip = Chip::new("LVC", "1G175", &["1D", "1CLK", "1CLR", "1Q"], &[], &[]);
    chip.set_all(&["1D", "1CLK", "1CLR"], 0b101);
    chip.clock("1CLK");
    assert_eq!(chip.read(&["1Q"]), "H");
    chip.set("1CLR", false);
    assert_eq!(chip.read(&["1Q"]), "L");
    let mut chip = Chip::new("4000", "4013", &["2D", "2CLK", "2PRE", "2CLR", "2Q", "2QN"], &[], &[]);
    chip.set_all(&["2D", "2CLK", "2PRE", "2CLR"], 0b0001);
    chip.clock("2CLK");
    assert_eq!(chip.read(&["2Q", "2QN"]), "HL");
    chip.set("2CLR", true);
    assert_eq!(chip.read(&["2Q", "2QN"]), "LH");
    let mut chip = Chip::new("LVC", "1G79", &["1D", "1CLK", "1Q"], &[], &[]);
    chip.set_all(&["1D", "1CLK"], 0b01);
    assert_eq!(chip.read(&["1Q"]), "L");
    chip.clock("1CLK");
    assert_eq!(chip.read(&["1Q"]), "H");
}

#[test]
fn shift_registers_and_counters() {
    let out = ["QA", "QB", "QC", "QD", "QE", "QF", "QG", "QH"];
    let mut chip = Chip::new("HC", "164", &[&out[..], &["A", "CLK", "CLR"]].concat(), &[], &["B"]);
    chip.set_all(&["A", "CLK", "CLR"], 0b100);
    let mut model = 0;
    for bit in [true, false, true, true, false, false, true, false, true, true] {
        chip.set("A", bit);
        chip.clock("CLK");
        model = (model << 1 | u32::from(bit)) & 0xFF;
        assert_eq!(chip.number(&out), model);
    }
    chip.set("CLR", false);
    assert_eq!(chip.number(&out), 0);

    // the 166 loads on the clock, not at once
    let inputs = ["A", "B", "C", "D", "E", "F", "G", "H"];
    let mut chip = Chip::new("LV", "166", &[&inputs[..], &["CLK", "SHLD", "QH"]].concat(), &["SER", "CLKINH"], &["CLR"]);
    chip.set_all(&["CLK", "SHLD"], 0);
    chip.set_all(&inputs, 0b1011_0010);
    assert_eq!(chip.read(&["QH"]), "L", "no clock yet");
    chip.clock("CLK");
    chip.set("SHLD", true);
    let mut value = 0;
    for _ in 0..8 {
        value = value << 1 | chip.number(&["QH"]);
        chip.clock("CLK");
    }
    assert_eq!(value, 0b1011_0010);

    let count = ["QA", "QB", "QC", "QD"];
    let load = ["A", "B", "C", "D"];
    for (function, at_once) in [("161", true), ("163", false)] {
        let pins = [&count[..], &load[..], &["CLK", "CLR", "LOAD", "ENP", "ENT", "RCO"]].concat();
        let mut chip = Chip::new("HC", function, &pins, &[], &[]);
        chip.set_all(&["CLK", "CLR", "LOAD", "ENP", "ENT"], 0b11010);
        chip.set_all(&load, 13);
        assert_eq!(chip.number(&count), 0, "loads on the clock");
        chip.clock("CLK");
        assert_eq!(chip.number(&count), 13);
        chip.set("LOAD", true);
        for expected in [14, 15, 0, 1] {
            chip.clock("CLK");
            assert_eq!((chip.number(&count), chip.read(&["RCO"]) == "H"), (expected, expected == 15), "{function}");
        }
        chip.set("ENP", false);
        chip.clock("CLK");
        assert_eq!(chip.number(&count), 1, "not enabled");
        chip.set("CLR", false);
        assert_eq!(chip.number(&count) == 0, at_once, "{function}");
        chip.clock("CLK");
        assert_eq!(chip.number(&count), 0);
    }

    let mut chip = Chip::new("HC", "393", &["2CLK", "2CLR", "2QA", "2QB", "2QC", "2QD"], &[], &[]);
    chip.set_all(&["2CLK", "2CLR"], 0);
    for expected in 1..=20 {
        chip.clock("2CLK");
        assert_eq!(chip.number(&["2QA", "2QB", "2QC", "2QD"]), expected % 16);
    }
    chip.set("2CLR", true);
    assert_eq!(chip.number(&["2QA", "2QB", "2QC", "2QD"]), 0);
}

#[test]
fn transceivers_turn_around() {
    let mut chip = Chip::new("HC", "245", &["OE", "DIR", "A7", "B7"], &[], &[]);
    for (to_b, value) in [(true, true), (true, false), (false, true), (false, false)] {
        let (from, to) = if to_b { ("A7", "B7") } else { ("B7", "A7") };
        chip.set("OE", true); // off while the direction changes
        let release = pin(&chip.fabric, to);
        chip.fabric.mcu_release(release);
        chip.set("DIR", to_b);
        chip.set(from, value);
        assert_eq!(chip.read(&[to]), "Z");
        chip.set("OE", false);
        assert_eq!(chip.read(&[to]), letters([value]), "{from} to {to}");
    }
}
