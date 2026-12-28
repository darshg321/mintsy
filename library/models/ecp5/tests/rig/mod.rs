//! An LFE5U-25F in its 256-ball package on a small board: supplies, pull-ups, a flash, and pins that the test moves by hand.
#![allow(dead_code, clippy::unwrap_used)]
use board::{
    BoardSpec, Clock, Ctx, Fabric, Finding, Kind, Level, Ns, Part, PartSpec, PinId, PinSpec, Processor, SpiTarget, Stream,
};
use ecp5::Ecp5;
use serde_json::{Value, json};
use std::rc::Rc;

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

/// Takes the bits of a fast link in pieces and says which they were.
#[derive(Default)]
struct Ear {
    pieces: Vec<Rc<Stream>>,
    clock: Option<Clock>,
}
impl Part for Ear {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.pins_named("IN").into_iter().for_each(|pin| ctx.take_stream(pin, true));
    }
    fn on_stream(&mut self, _ctx: &mut Ctx, _pin: PinId, bits: &Rc<Stream>) {
        self.pieces.push(bits.clone());
    }
    fn on_clock(&mut self, _ctx: &mut Ctx, _pin: PinId, clock: Option<&Clock>) {
        self.clock = clock.copied();
    }
    fn describe(&self) -> Value {
        let gaps = self.pieces.windows(2).filter(|two| two[0].first + u64::from(two[0].count) != two[1].first).count();
        let bits: String = self
            .pieces
            .iter()
            .flat_map(|piece| (0..piece.count).map(|bit| if piece.bit(bit) { '1' } else { '0' }))
            .take(4_000)
            .collect();
        json!({
            "bits": bits, "gaps": gaps, "count": self.pieces.iter().map(|piece| piece.count).sum::<u32>(),
            "hertz": self.pieces.first().map(|piece| piece.clock.hz()),
            "clock": self.clock.map(|clock| clock.hz()), "rising": self.clock.map(|clock| clock.rising),
            "start": self.clock.map(|clock| clock.start),
        })
    }
}

/// SPI flash that knows the two ways of reading.
struct Flash {
    pins: Vec<PinId>,
    contents: Vec<u8>,
    command: Vec<u8>,
    log: Vec<String>,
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
        json!({ "log": self.log })
    }
}
impl Flash {
    fn answer(&self) -> u8 {
        let start = if self.command.first() == Some(&0x0B) { 5 } else { 4 };
        let address = self.command.iter().skip(1).take(3).fold(0, |address, byte| address << 8 | usize::from(*byte));
        let index = self.command.len().checked_sub(start);
        index.and_then(|index| self.contents.get(address + index)).copied().unwrap_or(0xFF)
    }
}
impl SpiTarget for Flash {
    fn pins(&self) -> [PinId; 4] {
        [self.pins[0], self.pins[1], self.pins[2], self.pins[3]]
    }
    fn max_hz(&self) -> u32 {
        100_000_000
    }
    fn supports_mode(&self, mode: u8) -> bool {
        mode == 0 || mode == 3
    }
    fn select(&mut self, _ctx: &mut Ctx, selected: bool) {
        if !selected && !self.command.is_empty() {
            let head: String = self.command.iter().take(4).map(|byte| format!("{byte:02X}")).collect();
            self.log.push(format!("{head} {}", self.command.len()));
        }
        self.command.clear();
    }
    fn exchange(&mut self, _ctx: &mut Ctx, mosi: u8) -> u8 {
        let answer = self.answer();
        self.command.push(mosi);
        answer
    }
    fn next_out(&self, _ctx: &Ctx) -> u8 {
        self.answer()
    }
}

/// The pads that `designs/board.v` uses, and those of the flash.
pub const PADS: [&str; 16] =
    ["M1", "C4", "E13", "D14", "E12", "C13", "D13", "K15", "K16", "L16", "L15", "G3", "N8", "T8", "T7", "R8"];

pub struct Rig {
    pub board: Box<Fabric>,
    pub chip: Ecp5,
    pub now: Ns,
}

fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "Supply" => Box::new(Supply(spec.param_f64("volts", 3.3))),
        "Hand" => Box::new(Hand),
        "Ear" => Box::new(Ear::default()),
        "Flash" => Box::new(Flash { pins: Vec::new(), contents: vec![0xFF; 1 << 20], command: Vec::new(), log: Vec::new() }),
        _ => return None,
    })
}

impl Rig {
    /// Every pad on a net of its name, driven by hand through U9. `mode`: CFG_2 to CFG_0.
    pub fn new(contents: &[u8], mode: [bool; 3], more: Vec<PartSpec>) -> Self {
        let own: Vec<(&str, &str)> = PADS.iter().map(|pad| (*pad, *pad)).collect();
        let ports = ["CCLK", "PROGRAMN", "INITN", "DONE", "TCK", "TMS", "TDI", "TDO"].map(|name| (name, name));
        let hands: Vec<(&str, &str)> = own.iter().copied().chain(ports).collect();
        let level = |high: bool| if high { "+3V3" } else { "GND" };
        let mut pads = hands.clone();
        pads.extend([("VCC", "+1V1"), ("VCCAUX", "+2V5"), ("GND", "GND"), ("VCCIO8", "+3V3")]);
        pads.extend(["VCCIO0", "VCCIO1", "VCCIO2", "VCCIO3", "VCCIO6", "VCCIO7"].map(|bank| (bank, "+3V3")));
        pads.extend([("CFG_2", level(mode[0])), ("CFG_1", level(mode[1])), ("CFG_0", level(mode[2]))]);
        let supply = |name: &str, volts: f64, net: &str| {
            part(name, "Supply", &json!({ "volts": volts }), &[("OUT", net), ("GND", "GND")])
        };
        let pull = |name: &str, net: &str| part(name, "Resistor", &json!({ "ohms": 4.7e3 }), &[("1", net), ("2", "+3V3")]);
        let mut parts = vec![
            part("U1", "ECP5", &json!({ "device": "LFE5U-25F", "package": "CABGA256" }), &pads),
            part("U9", "Hand", &json!({}), &hands),
            supply("PS1", 3.3, "+3V3"),
            supply("PS2", 1.1, "+1V1"),
            supply("PS3", 2.5, "+2V5"),
            pull("R1", "PROGRAMN"),
            pull("R2", "INITN"),
            pull("R3", "DONE"),
            pull("R4", "N8"),
            part(
                "U2",
                "Flash",
                &json!({}),
                &[("VCC", "+3V3"), ("GND", "GND"), ("CS", "N8"), ("CLK", "CCLK"), ("DI", "T8"), ("DO", "T7")],
            ),
        ];
        parts.extend(more);
        let mut nets: Vec<String> = parts.iter().flat_map(|p| p.pins.iter().filter_map(|p| p.net.clone())).collect();
        nets.sort();
        nets.dedup();
        let spec = BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
        let mut board = Box::new(Fabric::new(&spec, models).unwrap());
        let flash = board.part("U2").unwrap();
        board.contents(flash).unwrap()[..contents.len()].copy_from_slice(contents);
        let part = board.processors()[0];
        let chip = Ecp5::new(&mut board, part, &spec.parts[0]).unwrap();
        Self { board, chip, now: 0 }
    }
    /// As SPI master with a flash.
    pub fn with_flash(contents: &[u8]) -> Self {
        Self::new(contents, [false, true, false], Vec::new())
    }

    pub fn run(&mut self, ns: Ns) {
        self.now += ns;
        self.chip.run_until(&mut self.board, self.now).unwrap();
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
    /// By hand, as a strong output would.
    pub fn drive(&mut self, pin: &str, high: bool) {
        let pin = self.pin_of("U9", pin);
        self.board.drive(pin, if high { 3.3 } else { 0.0 }, 20.0);
    }
    pub fn release(&mut self, pin: &str) {
        let pin = self.pin_of("U9", pin);
        self.board.release(pin);
    }
    pub fn clock(&mut self, pin: &str, clock: Clock) {
        let pin = self.pin_of("U9", pin);
        self.board.send_clock(pin, 3.3, clock);
    }
    pub fn level(&self, pin: &str) -> Level {
        self.board.level(self.pin_of("U1", pin))
    }
    pub fn announced(&self, pin: &str) -> Option<Clock> {
        self.board.clock(self.pin_of("U9", pin))
    }
    pub fn is_done(&self) -> bool {
        self.level("DONE") == Level::High
    }
    /// What is wrong with the chip.
    pub fn finding(&self, kind: Kind) -> &Finding {
        let findings = self.board.findings();
        let found = findings.iter().find(|f| f.kind == kind && f.is_about("U1"));
        found.unwrap_or_else(|| panic!("no {kind:?} in {findings:?}"))
    }
    pub fn state(&self, part: &str) -> Value {
        self.board.describe()["parts"][part]["state"].clone()
    }

    // ---- a programmer with JTAG ----------------------------------------------------------------------------
    /// One clock of TCK; returns TDO before the rising edge.
    pub fn tck(&mut self, tms: bool, tdi: bool) -> bool {
        self.drive("TMS", tms);
        self.drive("TDI", tdi);
        self.run(50);
        let tdo = self.level("TDO") == Level::High;
        self.drive("TCK", true);
        self.run(50);
        self.drive("TCK", false);
        tdo
    }
    pub fn walk(&mut self, path: &str) {
        path.bytes().for_each(|tms| _ = self.tck(tms == b'1', true));
    }
    /// From idle to idle through a scan, the bits in the order in which they go out.
    pub fn scan(&mut self, path: &str, bits: impl IntoIterator<Item = bool>) -> Vec<bool> {
        self.walk(path);
        let mut bits = bits.into_iter().peekable();
        let mut out = Vec::new();
        while let Some(bit) = bits.next() {
            let last = bits.peek().is_none();
            out.push(self.tck(last, bit));
        }
        self.walk("10");
        out
    }
    pub fn instruction(&mut self, code: u8) {
        self.scan("1100", (0..8).map(|bit| code >> bit & 1 == 1));
    }
    pub fn register(&mut self, code: u8) -> u32 {
        self.instruction(code);
        let bits = self.scan("100", [false; 32]);
        bits.iter().rev().fold(0, |word, bit| word << 1 | u32::from(*bit))
    }
}
