//! A bench for one chip: a fake microcontroller with one pin per net, named like the net, wired through a real
//! `Fabric`. Included by the other `chips_*` tests.
#![allow(dead_code, clippy::needless_pass_by_value)]
use board::{BoardSpec, Ctx, Fabric, I2cResult, Level, Ns, Part, PartSpec, PinEvent, PinId, PinSpec, VideoSignal};
use serde_json::{Value, json};

/// `chips_by_edges.rs` runs the same tests with a master that moves one pin at a time instead of sending whole bytes.
pub const BY_EDGES: bool = matches!(env!("CARGO_CRATE_NAME").as_bytes(), b"chips_by_edges");

pub const US: Ns = 1_000;
pub const MS: Ns = 1_000_000;

pub struct Bench {
    pub fabric: Fabric,
    pub hz: u32,
    pub mode: u8,
}

/// Net "" means the pad is not connected.
pub fn part(reference: &str, model: &str, value: &str, params: Value, pins: &[(&str, &str)]) -> PartSpec {
    let pins = pins
        .iter()
        .enumerate()
        .map(|(i, (name, net))| PinSpec {
            number: (i + 1).to_string(),
            name: (*name).into(),
            net: (!net.is_empty()).then(|| (*net).to_string()),
        })
        .collect();
    let params = params.as_object().cloned().unwrap_or_default();
    PartSpec { reference: reference.into(), value: value.into(), model: model.into(), params, pins, ..PartSpec::default() }
}

pub fn resistor(reference: &str, ohms: f64, a: &str, b: &str) -> PartSpec {
    part(reference, "Resistor", "", json!({ "ohms": ohms }), &[("1", a), ("2", b)])
}

/// Sends a picture on `VIDEO` while its `on` setting is true.
struct Camera {
    reference: String,
    pal: bool,
    video: Option<PinId>,
}
impl Part for Camera {
    fn start(&mut self, ctx: &mut Ctx) {
        self.video = ctx.pin("VIDEO");
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, value: &Value) -> Result<(), String> {
        let path = vec![format!("{}.VIDEO", self.reference)];
        let signal = VideoSignal { source: self.reference.clone(), pal: self.pal, overlays: vec![], path };
        if let Some(pin) = self.video {
            ctx.set_video(pin, (value == &json!(true)).then_some(signal));
        }
        Ok(())
    }
}

/// Shows what arrives on `VIDEO`.
struct Screen(Option<PinId>, Value);
impl Part for Screen {
    fn start(&mut self, ctx: &mut Ctx) {
        self.0 = ctx.pin("VIDEO");
    }
    fn on_video(&mut self, ctx: &mut Ctx, pin: PinId) {
        self.1 = json!(ctx.video(pin));
    }
    fn describe(&self) -> Value {
        self.1.clone()
    }
}

fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    match spec.model.as_str() {
        "Camera" => Some(Box::new(Camera {
            reference: spec.reference.clone(),
            pal: spec.params.get("pal") == Some(&json!(true)),
            video: None,
        })),
        "Screen" => Some(Box::new(Screen(None, Value::Null))),
        _ => linked::model(spec),
    }
}

impl Bench {
    pub fn new(mut parts: Vec<PartSpec>) -> Self {
        let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
        nets.extend(["CS", "SCK", "MOSI", "MISO"].map(String::from));
        nets.sort();
        nets.dedup();
        let pins: Vec<(&str, &str)> = nets.iter().map(|n| (n.as_str(), n.as_str())).collect();
        parts.push(part("MCU", "Mcu", "", json!({}), &pins));
        let spec = BoardSpec { name: "bench".into(), processors: vec!["MCU".into()], nets, parts, faults: vec![] };
        let mut bench = Self { fabric: Fabric::new(&spec, models).expect("board builds"), hz: 10_000_000, mode: 3 };
        bench.drive("GND", 0.0);
        bench.drive("CS", 3.3);
        bench
    }

    pub fn pin(&self, net: &str) -> PinId {
        self.fabric.pin_of(self.fabric.processors()[0], net).unwrap_or_else(|| panic!("no net {net}"))
    }
    pub fn drive(&mut self, net: &str, volts: f64) {
        let pin = self.pin(net);
        self.fabric.drive(pin, volts, 1.0);
    }
    pub fn release(&mut self, net: &str) {
        let pin = self.pin(net);
        self.fabric.release(pin);
    }
    pub fn level(&self, net: &str) -> Level {
        self.fabric.level(self.pin(net))
    }
    pub fn wait(&mut self, time: Ns) {
        self.fabric.advance_to(self.fabric.now() + time);
    }
    pub fn found(&self, code: &str) -> bool {
        self.fabric.findings().iter().any(|f| f.kind.name() == code)
    }
    pub fn state(&self, reference: &str) -> Value {
        self.fabric.describe()["parts"][reference]["state"].clone()
    }
    /// What the pins of the bench heard since the last call.
    pub fn events(&mut self) -> Vec<PinEvent> {
        self.fabric.take_events(self.fabric.processors()[0])
    }
    /// Times at which `net` went to `level` since the last call.
    pub fn edges(&mut self, net: &str, level: Level) -> usize {
        let pin = self.pin(net);
        let wanted = |e: &PinEvent| matches!(e, PinEvent::Level { pin: p, level: l, .. } if *p == pin && *l == level);
        self.events().iter().filter(|e| wanted(e)).count()
    }

    // ---- SPI --------------------------------------------------------------------------------------------
    pub fn byte(&mut self, value: u8) -> u8 {
        if BY_EDGES {
            return self.byte_by_edges(value);
        }
        let (sck, mosi, miso) = (self.pin("SCK"), self.pin("MOSI"), self.pin("MISO"));
        let answer = self.fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), value, self.hz, self.mode);
        self.wait(8_000_000_000 / u64::from(self.hz));
        answer
    }
    fn set(&mut self, net: &str, high: bool) {
        let pin = self.pin(net);
        self.fabric.drive(pin, if high { 3.3 } else { 0.0 }, 30.0);
    }
    /// In odd modes data changes at the first edge of each clock and is taken at the second, in even ones it is taken at the
    /// first. The clock rests high in modes 2 and 3.
    pub fn byte_by_edges(&mut self, value: u8) -> u8 {
        let start = self.fabric.now();
        let hz = u64::from(self.hz);
        let (rest, late) = (self.mode & 2 != 0, self.mode & 1 != 0);
        let miso = self.pin("MISO");
        let mut answer = 0;
        for bit in 0..8 {
            if late {
                self.set("SCK", !rest);
            }
            self.set("MOSI", value << bit & 0x80 != 0);
            self.fabric.advance_to(start + (2 * bit + 1) * 500_000_000 / hz);
            answer = answer << 1 | u8::from(self.fabric.level(miso) != Level::Low);
            self.set("SCK", rest == late);
            self.fabric.advance_to(start + (2 * bit + 2) * 500_000_000 / hz);
            if !late {
                self.set("SCK", rest);
            }
        }
        answer
    }
    /// One transaction: CS low, bytes, CS high.
    pub fn transfer(&mut self, bytes: &[u8]) -> Vec<u8> {
        if BY_EDGES {
            self.set("SCK", self.mode & 2 != 0);
        }
        self.drive("CS", 0.0);
        let answer = bytes.iter().map(|b| self.byte(*b)).collect();
        self.drive("CS", 3.3);
        answer
    }
    /// Betaflight's `spiWriteReg`.
    pub fn write_reg(&mut self, register: u8, value: u8) {
        self.transfer(&[register, value]);
    }
    /// Betaflight's `spiReadRegMsk`.
    pub fn read_reg(&mut self, register: u8) -> u8 {
        self.transfer(&[register | 0x80, 0xFF])[1]
    }

    // ---- I2C --------------------------------------------------------------------------------------------
    pub fn i2c_write(&mut self, address: u8, bytes: &[u8]) -> bool {
        if BY_EDGES {
            return self.i2c_start_by_edges(address << 1) && {
                let taken = bytes.iter().all(|byte| self.i2c_send_by_edges(*byte));
                self.i2c_stop_by_edges();
                taken
            };
        }
        let (scl, sda) = (Some(self.pin("SCK")), Some(self.pin("MOSI")));
        let mut ok = self.fabric.i2c_start(scl, sda, address, false) == I2cResult::Ack;
        for byte in bytes {
            ok = ok && self.fabric.i2c_write(scl, *byte);
        }
        self.fabric.i2c_stop(scl);
        self.wait(25 * US * (1 + bytes.len() as u64));
        ok
    }
    /// Register address, repeated start, `count` bytes.
    pub fn i2c_read(&mut self, address: u8, register: u8, count: usize) -> Option<Vec<u8>> {
        if BY_EDGES {
            return self.i2c_ask_by_edges(address, &[register], count);
        }
        let (scl, sda) = (Some(self.pin("SCK")), Some(self.pin("MOSI")));
        if self.fabric.i2c_start(scl, sda, address, false) != I2cResult::Ack || !self.fabric.i2c_write(scl, register) {
            self.fabric.i2c_stop(scl);
            return None;
        }
        if self.fabric.i2c_start(scl, sda, address, true) != I2cResult::Ack {
            return None;
        }
        let bytes = (0..count).map(|_| self.fabric.i2c_read(scl)).collect();
        self.fabric.i2c_stop(scl);
        self.wait(25 * US * (3 + count as u64));
        Some(bytes)
    }
    /// `count` bytes without naming a register first.
    pub fn i2c_receive(&mut self, address: u8, count: usize) -> Option<Vec<u8>> {
        if BY_EDGES {
            return self.i2c_ask_by_edges(address, &[], count);
        }
        let (scl, sda) = (Some(self.pin("SCK")), Some(self.pin("MOSI")));
        let ok = self.fabric.i2c_start(scl, sda, address, true) == I2cResult::Ack;
        let bytes = ok.then(|| (0..count).map(|_| self.fabric.i2c_read(scl)).collect());
        self.fabric.i2c_stop(scl);
        self.wait(25 * US * (1 + if ok { count as u64 } else { 0 }));
        bytes
    }

    /// Lets a line go or pulls it low, at 400 kHz.
    fn i2c_line(&mut self, net: &str, high: bool) {
        if high {
            self.release(net);
        } else {
            self.set(net, false);
        }
        self.wait(625);
    }
    /// False when nobody answers; the bus is free again then. Also for a start in the middle of a transaction.
    fn i2c_start_by_edges(&mut self, first: u8) -> bool {
        self.i2c_line("MOSI", true);
        self.i2c_line("SCK", true);
        if self.level("MOSI") != Level::High || self.level("SCK") != Level::High {
            return false; // no master starts on a bus that is not free
        }
        self.i2c_line("MOSI", false);
        self.i2c_line("SCK", false);
        let taken = self.i2c_send_by_edges(first);
        if !taken {
            self.i2c_stop_by_edges();
        }
        taken
    }
    fn i2c_stop_by_edges(&mut self) {
        for (net, high) in [("MOSI", false), ("SCK", true), ("MOSI", true)] {
            self.i2c_line(net, high);
        }
    }
    /// One clock: what we put on the data line and what is there.
    fn i2c_bit(&mut self, high: bool) -> bool {
        self.i2c_line("MOSI", high);
        self.i2c_line("SCK", true);
        let seen = self.level("MOSI") != Level::Low;
        self.wait(625);
        self.i2c_line("SCK", false);
        seen
    }
    /// `out` if there is any, then a start (again) and `count` bytes.
    pub fn i2c_ask_by_edges(&mut self, address: u8, out: &[u8], count: usize) -> Option<Vec<u8>> {
        let told =
            out.is_empty() || self.i2c_start_by_edges(address << 1) && out.iter().all(|byte| self.i2c_send_by_edges(*byte));
        let there = told && self.i2c_start_by_edges(address << 1 | 1);
        let bytes = there.then(|| (0..count).map(|n| self.i2c_receive_by_edges(n + 1 < count)).collect());
        self.i2c_stop_by_edges();
        bytes
    }
    fn i2c_send_by_edges(&mut self, byte: u8) -> bool {
        for bit in 0..8 {
            self.i2c_bit(byte << bit & 0x80 != 0);
        }
        !self.i2c_bit(true)
    }
    fn i2c_receive_by_edges(&mut self, more: bool) -> u8 {
        let byte = (0..8).fold(0, |byte, _| byte << 1 | u8::from(self.i2c_bit(true)));
        self.i2c_bit(!more);
        byte
    }
}
