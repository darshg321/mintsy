//! A UP5K on a small board: supplies, pull-ups at CRESET and CDONE, and a flash that answers bytes.
#![allow(dead_code, clippy::unwrap_used)]
use board::{
    BoardSpec, Ctx, Fabric, Finding, Kind, Level, NetId, Ns, Part, PartSpec, PinId, PinSpec, Processor, SpiTarget, TraceEvent,
};
use ice40::Ice40;
use serde_json::{Value, json};
use std::path::Path;

/// A two-column pin list: role, net.
pub fn part(reference: &str, model: &str, params: &Value, pins: &[(&str, &str)]) -> PartSpec {
    let pins = pins.iter().enumerate();
    let pins =
        pins.map(|(n, (name, net))| PinSpec { number: (n + 1).to_string(), name: (*name).into(), net: Some((*net).into()) });
    let params = params.as_object().cloned().unwrap_or_default();
    PartSpec { reference: reference.into(), model: model.into(), params, pins: pins.collect(), ..PartSpec::default() }
}

/// Holds its output at the volts of its params.
struct Supply(f64);
impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        if let Some(pin) = ctx.pin("OUT") {
            ctx.drive(pin, self.0, 0.01);
        }
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, value: &Value) -> Result<(), String> {
        let pin = ctx.pin("OUT").ok_or("no pin")?;
        ctx.drive(pin, value.as_f64().ok_or("no number")?, 0.01);
        Ok(())
    }
}

/// Pins that the test moves with `Fabric::drive`.
struct Hand;
impl Part for Hand {}

/// SPI flash with the four commands that an iCE40 knows. It answers nothing but AB when asleep.
struct Flash {
    pins: Vec<PinId>,
    contents: Vec<u8>,
    command: Vec<u8>,
    log: Vec<String>,
    asleep: bool,
}
impl Part for Flash {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["CS", "CLK", "DI", "DO"].map(|name| ctx.pin(name).unwrap()).to_vec();
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        Some(self)
    }
    fn contents(&mut self) -> Option<&mut Vec<u8>> {
        Some(&mut self.contents)
    }
    fn describe(&self) -> Value {
        json!({ "log": self.log, "asleep": self.asleep })
    }
}
impl SpiTarget for Flash {
    fn pins(&self) -> [PinId; 4] {
        [self.pins[0], self.pins[1], self.pins[2], self.pins[3]]
    }
    fn max_hz(&self) -> u32 {
        133_000_000
    }
    fn supports_mode(&self, mode: u8) -> bool {
        mode == 0 || mode == 3
    }
    fn select(&mut self, ctx: &mut Ctx, selected: bool) {
        if !selected && !self.command.is_empty() {
            let sent = self.command.iter().take(4).fold(0_u32, |sent, byte| sent << 8 | u32::from(*byte));
            self.log.push(format!("{} us: {sent:02X} {}", ctx.now() / 1_000, self.command.len()));
            match self.command[0] {
                0xAB => self.asleep = false,
                0xB9 => self.asleep = true,
                _ => {}
            }
        }
        self.command.clear();
    }
    fn exchange(&mut self, _ctx: &mut Ctx, mosi: u8) -> u8 {
        self.command.push(mosi);
        // command, three bytes of address, one byte of nothing
        let count = self.command.len();
        if self.asleep || self.command[0] != 0x0B || count < 6 {
            return 0xFF;
        }
        let address = self.command[1..4].iter().fold(0, |a, b| a << 8 | usize::from(*b));
        self.contents.get(address + count - 6).copied().unwrap_or(0xFF)
    }
}

fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "Supply" => Box::new(Supply(spec.param_f64("volts", 3.3))),
        "Hand" => Box::new(Hand),
        "Flash" => {
            let contents = std::fs::read(spec.param_str("file", "")).unwrap_or_else(|_| vec![0xFF; 1 << 17]);
            Box::new(Flash { pins: Vec::new(), contents, command: Vec::new(), log: Vec::new(), asleep: true })
        }
        _ => return None,
    })
}

pub struct Rig {
    pub board: Box<Fabric>,
    pub chip: Ice40,
    pub now: Ns,
    /// Pins whose edges are kept, and the edges.
    recorded: Vec<(NetId, String)>,
    /// Time, number of the pin, level.
    pub log: Vec<(Ns, usize, Level)>,
}

pub const PADS: [&str; 39] = [
    "2", "3", "4", "6", "9", "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "20", "21", "23", "25", "26", "27",
    "28", "31", "32", "34", "35", "36", "37", "38", "39", "40", "41", "42", "43", "44", "45", "46", "47", "48",
];

impl Rig {
    /// Every pad on a net `P9` and so on, driven by hand through U9.
    pub fn new(more: Vec<PartSpec>, params: &Value) -> Self {
        let nets: Vec<String> = PADS.iter().map(|pad| format!("P{pad}")).collect();
        let mut pads: Vec<(&str, &str)> = PADS.iter().copied().zip(nets.iter().map(String::as_str)).collect();
        let mut hands = pads.clone();
        hands.push(("CRESET", "CRESET"));
        pads.extend([("VCC", "+1V2"), ("VCCPLL0", "+1V2"), ("VCCIO_0", "+3V3"), ("VCCIO_2", "+3V3"), ("SPI_VCC", "+3V3")]);
        pads.extend([("VPP_2V5", "+3V3"), ("GND", "GND"), ("CRESET", "CRESET"), ("CDONE", "CDONE")]);
        let mut chip = json!({ "die": "5k", "package": "sg48" });
        chip.as_object_mut().unwrap().extend(params.as_object().cloned().unwrap_or_default());
        let mut parts = vec![
            part("U1", "ICE40", &chip, &pads),
            part("U9", "Hand", &json!({}), &hands),
            part("PS1", "Supply", &json!({ "volts": 3.3 }), &[("OUT", "+3V3"), ("GND", "GND")]),
            part("PS2", "Supply", &json!({ "volts": 1.2 }), &[("OUT", "+1V2"), ("GND", "GND")]),
            part("R1", "Resistor", &json!({ "ohms": 10e3 }), &[("1", "CRESET"), ("2", "+3V3")]),
            part("R2", "Resistor", &json!({ "ohms": 10e3 }), &[("1", "CDONE"), ("2", "+3V3")]),
        ];
        parts.extend(more);
        let mut nets: Vec<String> = parts.iter().flat_map(|p| p.pins.iter().filter_map(|p| p.net.clone())).collect();
        nets.sort();
        nets.dedup();
        let spec = BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
        let mut board = Box::new(Fabric::new(&spec, models).unwrap());
        let part = board.processors()[0];
        let chip = Ice40::new(&mut board, part, &spec.parts[0], None).unwrap();
        Self { board, chip, now: 0, recorded: Vec::new(), log: Vec::new() }
    }

    /// The flash the way it belongs: `SPI_SO` of the chip to its data input.
    pub fn with_flash(file: &Path) -> Self {
        Self::new(vec![flash(file, "P14", "P17")], &json!({}))
    }

    pub fn run(&mut self, ns: Ns) {
        let end = self.now + ns;
        while self.now < end {
            // the trace holds only so much
            self.now = if self.recorded.is_empty() { end } else { end.min(self.now + 100_000) };
            self.chip.run_until(&mut self.board, self.now).unwrap();
            self.keep_edges();
        }
    }
    fn keep_edges(&mut self) {
        if self.recorded.is_empty() {
            return;
        }
        assert_eq!(self.board.trace_dropped(), 0);
        for event in self.board.take_trace() {
            if let TraceEvent::Level { ns, net, level } = event
                && let Some(pin) = self.recorded.iter().position(|r| r.0 == net)
            {
                self.log.push((ns, pin, level));
            }
        }
    }
    /// Keeps the edges of these pins from now on, in `log`.
    pub fn record(&mut self, pins: &[&str]) {
        self.recorded = pins.iter().map(|pin| (self.board.net_of(self.pin_of("U1", pin)).unwrap(), (*pin).to_string())).collect();
        self.board.set_trace(!pins.is_empty());
        self.board.take_trace();
        self.log = pins.iter().enumerate().map(|(index, pin)| (self.now, index, self.level(pin))).collect();
    }
    /// Characters with eight bits and no parity.
    pub fn send(&mut self, pin: &str, bytes: &[u8], baud: u64) {
        let start = self.now;
        for (index, bit) in
            bytes.iter().flat_map(|b| (0..10).map(move |i| (u16::from(*b) << 1 | 0x200) >> i & 1 == 1)).enumerate()
        {
            self.drive(pin, bit);
            let end = start + (index as u64 + 1) * 1_000_000_000 / baud;
            self.run(end - self.now);
        }
    }
    /// The characters in the log.
    pub fn heard(&self, pin: &str, baud: u64) -> Vec<u8> {
        let pin = self.recorded.iter().position(|r| r.1 == pin).unwrap();
        let edges: Vec<(Ns, bool)> = self.log.iter().filter(|e| e.1 == pin).map(|e| (e.0, e.2 == Level::High)).collect();
        let level = |at: Ns| edges[..edges.partition_point(|e| e.0 <= at)].last().is_none_or(|e| e.1);
        let (mut bytes, mut next) = (Vec::new(), 0);
        for (start, _) in edges.iter().filter(|e| !e.1) {
            let bit = |i: u64| level(start + (2 * i + 1) * 500_000_000 / baud);
            if *start >= next && start + 10_000_000_000 / baud <= self.now + 500_000_000 / baud {
                assert!(!bit(0) && bit(9), "broken character at {start}");
                bytes.push((0..8).fold(0, |byte, i| byte | u8::from(bit(i + 1)) << i));
                next = start + 9_500_000_000 / baud;
            }
        }
        bytes
    }
    /// Runs until the net has this level, and returns the time.
    pub fn wait(&mut self, pin: &str, level: Level, step: Ns, limit: Ns) -> Option<Ns> {
        let end = self.now + limit;
        while self.now < end {
            if self.level(pin) == level {
                return Some(self.now);
            }
            self.run(step);
        }
        None
    }

    fn pin_of(&self, reference: &str, name: &str) -> PinId {
        self.board.pin_of(self.board.part(reference).unwrap(), name).unwrap()
    }
    /// The pin of U9 on the wire of this pad.
    pub fn hand(&self, pin: &str) -> PinId {
        self.pin_of("U9", pin)
    }
    /// By hand, as a strong output would.
    pub fn drive(&mut self, pin: &str, high: bool) {
        let pin = self.pin_of("U9", pin);
        self.board.drive(pin, if high { 3.3 } else { 0.0 }, 20.0);
    }
    pub fn release(&mut self, pin: &str) {
        let pin = self.pin_of("U9", pin);
        self.board.release(pin);
    }
    pub fn clock(&mut self, pin: &str, clock: board::Clock) {
        let pin = self.pin_of("U9", pin);
        self.board.send_clock(pin, 3.3, clock);
    }
    pub fn level(&self, pin: &str) -> Level {
        self.board.level(self.pin_of("U1", pin))
    }
    pub fn volts(&self, pin: &str) -> Option<f64> {
        self.board.volts(self.pin_of("U1", pin))
    }
    pub fn is_done(&self) -> bool {
        self.level("CDONE") == Level::High
    }

    /// Times and levels of the edges on a net from here on.
    pub fn edges(&mut self, pin: &str, ns: Ns) -> Vec<(Ns, Level)> {
        self.record(&[pin]);
        self.run(ns);
        let edges = self.log.drain(..).skip(1).map(|(at, _, level)| (at, level)).collect();
        self.record(&[]);
        edges
    }

    pub fn findings(&self) -> Vec<&str> {
        self.board.findings().iter().map(|f| f.kind.name()).collect()
    }
    /// What is wrong with the chip.
    pub fn finding(&self, kind: Kind) -> &Finding {
        self.board
            .findings()
            .iter()
            .find(|f| f.kind == kind && f.is_about("U1"))
            .unwrap_or_else(|| panic!("no {kind:?} in {:?}", self.board.findings()))
    }
    pub fn flash_log(&self) -> Vec<String> {
        let state = &self.board.describe()["parts"]["U2"]["state"]["log"];
        state.as_array().unwrap().iter().map(|line| line.as_str().unwrap().to_string()).collect()
    }

    // ---- a programmer -------------------------------------------------------------------------------------------
    /// Reset with `SPI_SS` low, wait, eight clocks: how `iceprog` starts to load the SRAM.
    pub fn enter_slave(&mut self) {
        self.drive("15", true);
        self.drive("CRESET", false);
        self.drive("16", false);
        self.run(10_000);
        self.drive("CRESET", true);
        self.run(1_300_000);
        self.drive("16", true);
        self.shift(&[0]);
        self.drive("16", false);
    }
    /// Bytes at 5 MHz, data on the falling edge.
    pub fn shift(&mut self, bytes: &[u8]) {
        let mut before = None;
        for bit in bytes.iter().flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1)) {
            self.drive("15", false);
            if before.replace(bit) != Some(bit) {
                self.drive("17", bit);
            }
            self.run(100);
            self.drive("15", true);
            self.run(100);
        }
    }
    /// Loads an image and lets go of the pins.
    pub fn load(&mut self, image: &[u8]) {
        self.enter_slave();
        self.shift(image);
        self.drive("16", true);
        self.shift(&[0; 7]);
        for pin in ["15", "16", "17"] {
            self.release(pin);
        }
    }
}

pub fn flash(file: &Path, input: &str, output: &str) -> PartSpec {
    let pins = [("VCC", "+3V3"), ("GND", "GND"), ("CS", "P16"), ("CLK", "P15"), ("DI", input), ("DO", output)];
    part("U2", "Flash", &json!({ "file": file.to_str().unwrap() }), &pins)
}
