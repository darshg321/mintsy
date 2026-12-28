//! Tests of the pin half: registers on one side, a few simple chips on the other.
use crate::bench;
use crate::memory::Memory;
use crate::soc::Soc;
use board::{Ctx, I2cTarget, Lanes, Ns, Part, PartSpec, PinId, PinSpec, SerialByte, SpiTarget, Wave};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::rc::Rc;

pub(crate) const RAM: u32 = 0x3FC9_0000;

pub(crate) struct Rig {
    pub soc: Soc,
    pub mem: Memory,
}

/// A part of the board: model, `(role, net)` of each pin, parameters.
pub(crate) fn part(reference: &str, model: &str, pins: &[(&str, &str)], params: &Value) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        params: params.as_object().unwrap().clone(),
        pins: pins.iter().map(pin).collect(),
        ..PartSpec::default()
    }
}

/// Resistors between nets.
pub(crate) fn resistors(list: &[(&str, &str, f64)]) -> Vec<PartSpec> {
    let one = |(index, (a, b, ohms)): (usize, &(&str, &str, f64))| {
        part(&format!("R{index}"), "Resistor", &[("1", a), ("2", b)], &json!({ "ohms": ohms }))
    };
    list.iter().enumerate().map(one).collect()
}

/// Holds +3V3 up.
fn supply() -> PartSpec {
    part("PS1", "Supply", &[("OUT", "3V3"), ("GND", "GND")], &json!({}))
}

pub(crate) fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "Supply" => Box::new(Supply),
        "Eeprom" => Box::new(Eeprom::new(spec.param_f64("address", 80.0) as u8)),
        "Terminal" => Box::new(Terminal::default()),
        "UsbHost" => Box::new(Host),
        "Pixel" => Box::new(Pixel::default()),
        "Memory" => Box::new(SpiMemory::default()),
        "Converter" | "Microphone" => crate::tests::i2s::model(spec),
        _ => return None,
    })
}

impl Rig {
    pub fn new(list: &[(&str, &str, f64)]) -> Self {
        Self::with(resistors(list))
    }
    pub fn with(mut parts: Vec<PartSpec>) -> Self {
        parts.push(supply());
        let (soc, mem) = bench::with(&parts, models);
        Self { soc, mem }
    }
    pub fn write(&mut self, address: u32, value: u32) {
        self.soc.write_word(&mut self.mem, address, value).unwrap();
    }
    pub fn read(&mut self, address: u32) -> u32 {
        self.soc.read_word(&mut self.mem, address).unwrap()
    }
    /// Sets the bits of a field, as the low-level drivers do.
    pub fn modify(&mut self, address: u32, mask: u32, value: u32) {
        let old = self.read(address);
        self.write(address, old & !mask | value);
    }
    pub fn run(&mut self, ns: Ns) {
        let until = crate::clock::ticks_at(self.soc.ns() + ns);
        self.soc.run_events(&mut self.mem, until);
    }
    /// Runs until the interrupt source is up. Returns how long it took.
    pub fn wait(&mut self, source: usize, limit: Ns) -> Ns {
        let from = self.soc.ns();
        while !self.soc.matrix.level(source) {
            let next = self.soc.events.next();
            assert!(crate::clock::ns(next) <= from + limit, "no interrupt within {limit} ns");
            self.soc.run_events(&mut self.mem, next);
        }
        self.soc.ns() - from
    }
    pub fn volts(&mut self, pad: usize) -> f64 {
        self.soc.gpio_volts(pad).unwrap_or(f64::NAN)
    }
    /// Turns the clock of a peripheral on and its reset off (`PERIP_CLK_EN0`).
    pub fn enable(&mut self, register: u32, bit: u32) {
        self.modify(0x600C_0018 + register * 4, 1 << bit, 1 << bit);
        self.modify(0x600C_0020 + register * 4, 1 << bit, 0);
    }
    /// IO MUX: matrix function, input on, strength 2, and the pull bits given.
    pub fn pad(&mut self, pad: u32, bits: u32) {
        self.write(0x6000_9004 + pad * 4, 1 << 12 | 2 << 10 | 1 << 9 | bits);
    }
    /// `esp_rom_gpio_connect_out_signal` and `gpio_set_level(1)` where it matters.
    pub fn route_out(&mut self, pad: u32, signal: usize) {
        self.write(0x6000_4554 + pad * 4, signal as u32);
    }
    pub fn route_in(&mut self, pad: u32, signal: usize) {
        self.write(0x6000_4154 + signal as u32 * 4, 1 << 7 | pad);
    }
    pub fn open_drain(&mut self, pad: u32) {
        self.modify(0x6000_4074 + pad * 4, 1 << 2, 1 << 2);
    }
    pub fn state(&self, reference: &str) -> Value {
        self.soc.fabric.describe()["parts"][reference]["state"].clone()
    }
    pub fn set(&mut self, reference: &str, key: &str, value: &Value) {
        self.soc.fabric.set(reference, key, value).unwrap();
        self.soc.pump(&mut self.mem);
    }
    pub fn found(&self, code: &str) -> bool {
        self.soc.fabric.findings().iter().any(|f| f.kind.name() == code)
    }
}

struct Supply;
impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        for (name, volts) in [("OUT", 3.3), ("GND", 0.0)] {
            if let Some(pin) = ctx.pin(name) {
                ctx.drive(pin, volts, 0.01);
            }
        }
    }
}

/// 256 bytes behind a one-byte address, as a 24C02. Keeps a log of the bus.
struct Eeprom {
    address: u8,
    pins: [PinId; 2],
    memory: Vec<u8>,
    pointer: u8,
    fresh: bool,
    log: Vec<String>,
}
impl Eeprom {
    fn new(address: u8) -> Self {
        let memory = (0..=255).collect();
        Self { address, pins: [PinId(0); 2], memory, pointer: 0, fresh: false, log: Vec::new() }
    }
}
impl Part for Eeprom {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["SCL", "SDA"].map(|n| ctx.pin(n).unwrap());
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        Some(self)
    }
    fn describe(&self) -> Value {
        json!({ "log": self.log.join(" "), "memory": self.memory })
    }
}
impl I2cTarget for Eeprom {
    fn pins(&self) -> [PinId; 2] {
        self.pins
    }
    fn start(&mut self, _ctx: &mut Ctx, address: u8, read: bool) -> bool {
        self.log.push(format!("S{:02x}{}", address, if read { "r" } else { "w" }));
        self.fresh = !read;
        address == self.address
    }
    fn write(&mut self, _ctx: &mut Ctx, value: u8) -> bool {
        self.log.push(format!("{value:02x}"));
        if std::mem::take(&mut self.fresh) {
            self.pointer = value;
        } else {
            self.memory[usize::from(self.pointer)] = value;
            self.pointer = self.pointer.wrapping_add(1);
        }
        true
    }
    fn read(&mut self, _ctx: &mut Ctx) -> u8 {
        let value = self.memory[usize::from(self.pointer)];
        self.pointer = self.pointer.wrapping_add(1);
        self.log.push(format!("<{value:02x}"));
        value
    }
    fn stop(&mut self, _ctx: &mut Ctx) {
        self.log.push("P".into());
    }
}

/// The other end of a UART: hears at `baud` and says what `send` is set to.
#[derive(Default)]
struct Terminal {
    pins: Option<[PinId; 2]>,
    baud: u32,
    heard: Vec<u8>,
    last: Option<SerialByte>,
}
impl Part for Terminal {
    fn start(&mut self, ctx: &mut Ctx) {
        let pins = ["TX", "RX"].map(|n| ctx.pin(n).unwrap());
        self.baud = 115_200;
        ctx.listen(pins[1], self.baud, false);
        ctx.drive(pins[0], 3.3, 30.0);
        self.pins = Some(pins);
    }
    fn on_serial(&mut self, _ctx: &mut Ctx, _pin: PinId, byte: SerialByte) {
        self.heard.push(byte.value);
        self.last = Some(byte);
    }
    fn describe(&self) -> Value {
        let last =
            self.last.map(|b| json!({ "baud": b.baud, "even": b.even_parity, "odd": b.odd_parity, "two": b.two_stop_bits }));
        json!({ "heard": String::from_utf8_lossy(&self.heard), "last": last })
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let [tx, rx] = self.pins.unwrap();
        match key {
            "baud" => {
                self.baud = value.as_u64().unwrap() as u32;
                ctx.listen(rx, self.baud, false);
            }
            "low" => ctx.drive(tx, if value.as_bool().unwrap() { 0.0 } else { 3.3 }, 30.0),
            "send" => ctx.send_serial(tx, SerialByte::new(value.as_u64().unwrap() as u8, self.baud)),
            _ => return Err(key.into()),
        }
        Ok(())
    }
}

/// The end of a USB cable: pull-downs on both data lines while it is plugged in.
struct Host;
impl Host {
    fn plug(ctx: &mut Ctx, on: bool) {
        for pin in ["DP", "DM"].map(|n| ctx.pin(n).unwrap()) {
            if on { ctx.drive(pin, 0.0, 15e3) } else { ctx.release(pin) }
        }
    }
}
impl Part for Host {
    fn start(&mut self, ctx: &mut Ctx) {
        Self::plug(ctx, true);
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, value: &Value) -> Result<(), String> {
        Self::plug(ctx, value.as_bool().unwrap());
        Ok(())
    }
}

/// An SPI flash that knows three reading commands. Each byte of its contents is the lowest byte of its address.
#[derive(Default)]
struct SpiMemory {
    pins: Vec<PinId>,
    got: Vec<u8>,
    log: String,
}
impl SpiMemory {
    fn answer(&self) -> Option<u8> {
        let address = self.got.get(3).copied().unwrap_or(0);
        match (self.got.first()?, self.got.len()) {
            (0x9F, n @ 1..=3) => Some([0xEF, 0x40, 0x18][n - 1]),
            (0x03, n) if n >= 4 => Some(address.wrapping_add((n - 4) as u8)),
            (0x0B | 0x6B, n) if n >= 5 => Some(address.wrapping_add((n - 5) as u8)),
            _ => None,
        }
    }
}
impl Part for SpiMemory {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["CS", "CLK", "DI", "DO", "WP", "HOLD"].into_iter().filter_map(|n| ctx.pin(n)).collect();
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        Some(self)
    }
    fn describe(&self) -> Value {
        json!({ "log": self.log.trim_start() })
    }
}
impl SpiTarget for SpiMemory {
    fn pins(&self) -> [PinId; 4] {
        [self.pins[0], self.pins[1], self.pins[2], self.pins[3]]
    }
    fn max_hz(&self) -> u32 {
        50_000_000
    }
    fn supports_mode(&self, mode: u8) -> bool {
        matches!(mode, 0 | 3)
    }
    /// 6Bh, "fast read quad output": the data comes on four lines.
    fn lanes(&self) -> Lanes {
        let quad = self.got.first() == Some(&0x6B) && self.got.len() >= 5;
        if quad { Lanes { count: 4, reads: false } } else { Lanes::default() }
    }
    fn quad_pins(&self) -> Option<[PinId; 2]> {
        Some([*self.pins.get(4)?, *self.pins.get(5)?])
    }
    fn select(&mut self, _ctx: &mut Ctx, selected: bool) {
        self.got.clear();
        self.log += if selected { " [" } else { "]" };
    }
    /// The log has what the chip got, or its answer when it gives one.
    fn exchange(&mut self, _ctx: &mut Ctx, mosi: u8) -> u8 {
        let answer = self.answer();
        let gap = if self.log.ends_with('[') { "" } else { " " };
        let _ = write!(self.log, "{gap}{:02x}", answer.unwrap_or(mosi));
        self.got.push(mosi);
        answer.unwrap_or(0xFF)
    }
}

/// An LED with a WS2812 in it: a bit is one when its pulse is longer than 0.6 us.
#[derive(Default)]
struct Pixel {
    bytes: Vec<u8>,
}
impl Part for Pixel {
    fn on_wave(&mut self, _ctx: &mut Ctx, _pin: PinId, wave: &Rc<Wave>) {
        let rises = wave.edges.windows(2).filter(|pair| pair[0].1);
        let bits: Vec<bool> = rises.map(|pair| pair[1].0 - pair[0].0 > 600).collect();
        self.bytes.extend(bits.chunks(8).map(|bits| bits.iter().fold(0, |byte, bit| byte << 1 | u8::from(*bit))));
    }
    fn describe(&self) -> Value {
        json!({ "bytes": self.bytes })
    }
}
