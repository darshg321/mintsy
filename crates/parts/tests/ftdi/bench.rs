//! An FT2232H on a bench: supplied, clocked, plugged into a computer that makes raw USB transfers, with one probe
//! (a pin of the fake microcontroller) on every net.
use board::{BoardSpec, Clock, Control, Ctx, Fabric, Level, Ns, Part, PartSpec, PinEvent, PinId, PinSpec, TraceEvent};
use serde_json::{Value, json};

/// Time, net, and whether it went high.
pub type Move = (Ns, String, bool);

pub const US: Ns = 1_000;
pub const MS: Ns = 1_000_000;
/// USB microframe: how often the computer looks after its transfers.
const FRAME: Ns = 125 * US;

pub fn part(reference: &str, model: &str, params: &Value, pins: &[(&str, &str)]) -> PartSpec {
    let pin = |(at, (name, net)): (usize, &(&str, &str))| PinSpec {
        number: (at + 1).to_string(),
        name: (*name).into(),
        net: Some((*net).into()),
    };
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        params: params.as_object().cloned().unwrap_or_default(),
        pins: pins.iter().enumerate().map(pin).collect(),
        ..PartSpec::default()
    }
}

/// `OUT` follows `IN` a while later, like the returned clock of a slow processor.
struct Follower([Option<PinId>; 2]);
impl Part for Follower {
    fn start(&mut self, ctx: &mut Ctx) {
        self.0 = [ctx.pin("IN"), ctx.pin("OUT")];
        if let Some(pin) = self.0[1] {
            ctx.drive_logic(pin, false);
        }
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: Level) {
        if self.0[0] == Some(pin) {
            ctx.after(700, 0);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        if let [Some(input), Some(output)] = self.0 {
            ctx.drive_logic(output, ctx.level(input) == Level::High);
        }
    }
}
fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    match spec.model.as_str() {
        "Follower" => Some(Box::new(Follower([None; 2]))),
        _ => linked::model(spec),
    }
}

pub struct Bench {
    pub fabric: Fabric,
}

impl Bench {
    /// Every pad of the two channels is on a net with its own name, unless `wires` says otherwise.
    pub fn new(wires: &[(&str, &str)], extra: Vec<PartSpec>) -> Self {
        let mut pins: Vec<(String, String)> = Vec::new();
        for bus in ["ADBUS", "ACBUS", "BDBUS", "BCBUS"] {
            for bit in 0..8 {
                let pad = format!("{bus}{bit}");
                let net = wires.iter().find(|(name, _)| *name == pad).map_or(pad.clone(), |(_, net)| (*net).to_owned());
                pins.push((pad, net));
            }
        }
        for (pad, net) in [("VREGIN", "VCC"), ("VREGOUT", "VCORE"), ("VCORE", "VCORE"), ("VCCIO", "VCC"), ("VPHY", "VCC")] {
            pins.push((pad.into(), net.into()));
        }
        pins.push(("VPLL".into(), "VCC".into()));
        for pad in ["GND", "DP", "DM", "OSCI", "OSCO", "REF", "RESET", "PWREN"] {
            pins.push((pad.into(), pad.into()));
        }
        let pins: Vec<(&str, &str)> = pins.iter().map(|(pad, net)| (pad.as_str(), net.as_str())).collect();
        let mut host = part("PC1", "UsbHost", &json!({}), &[("VBUS", "VBUS"), ("DP", "DP"), ("DM", "DM"), ("GND", "GND")]);
        host.external = true;
        let mut parts = vec![
            part("U6", "Ftdi", &json!({}), &pins),
            part("X2", "Crystal", &json!({ "hz": 12e6 }), &[("OSC1", "OSCI"), ("OSC2", "OSCO")]),
            part("R16", "Resistor", &json!({ "ohms": 12e3 }), &[("1", "REF"), ("2", "GND")]),
            host,
        ];
        parts.extend(extra);
        let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
        nets.sort();
        nets.dedup();
        let probes: Vec<(&str, &str)> = nets.iter().map(|n| (n.as_str(), n.as_str())).collect();
        parts.push(part("MCU", "Mcu", &json!({}), &probes));
        let spec = BoardSpec { name: "bench".into(), processors: vec!["MCU".into()], nets, parts, faults: vec![] };
        let mut bench = Self { fabric: Fabric::new(&spec, models).expect("board builds") };
        bench.drive("GND", 0.0);
        bench.drive("RESET", 3.3);
        bench.drive("VCC", 3.3);
        assert_eq!(bench.fabric.usb("U6", |chip| chip.attached()), Some(true), "{}", bench.state());
        bench
    }
    /// The same, set up by the computer.
    pub fn configured(wires: &[(&str, &str)], extra: Vec<PartSpec>) -> Self {
        let mut bench = Self::new(wires, extra);
        assert_eq!(bench.control([0x00, 9, 1, 0, 0, 0, 0, 0]), Control::Done(vec![]));
        bench
    }

    // ---- the board -----------------------------------------------------------------------------------------
    pub fn pin(&self, net: &str) -> PinId {
        self.fabric.pin_of(self.fabric.processors()[0], net).unwrap_or_else(|| panic!("no net {net}"))
    }
    pub fn drive(&mut self, net: &str, volts: f64) {
        let pin = self.pin(net);
        self.fabric.drive(pin, volts, if net == "VCC" { 0.05 } else { 30.0 }); // the supply is no logic output
    }
    pub fn events(&mut self) -> Vec<PinEvent> {
        self.fabric.take_events(self.fabric.processors()[0])
    }
    pub fn high(&self, net: &str) -> bool {
        self.fabric.level(self.pin(net)) == Level::High
    }
    pub fn clock(&self, net: &str) -> Option<Clock> {
        self.fabric.clock(self.pin(net))
    }
    pub fn wait(&mut self, time: Ns) {
        self.fabric.advance_to(self.fabric.now() + time);
    }
    pub fn state(&self) -> Value {
        self.fabric.describe()["parts"]["U6"]["state"].clone()
    }
    pub fn found(&self, code: &str) -> bool {
        self.fabric.findings().iter().any(|f| f.kind.name() == code)
    }
    /// Level changes since the last call as (time, net, high), and the bytes chips exchanged.
    pub fn trace(&mut self) -> (Vec<Move>, Vec<(u8, u8)>) {
        let mut levels = Vec::new();
        let mut bytes = Vec::new();
        for event in self.fabric.take_trace() {
            match event {
                TraceEvent::Level { ns, net, level } => {
                    levels.push((ns, self.fabric.net_name(net).to_owned(), level == Level::High));
                }
                TraceEvent::Spi { mosi, miso, .. } => bytes.push((mosi, miso)),
                _ => {}
            }
        }
        (levels, bytes)
    }

    // ---- the computer ----------------------------------------------------------------------------------------
    pub fn control(&mut self, setup: [u8; 8]) -> Control {
        self.fabric.usb("U6", |chip| chip.control(setup, &[])).expect("has a USB port")
    }
    /// A vendor request without data. `port` counts from 1.
    pub fn order(&mut self, request: u8, value: u16, index: u16) {
        let ([low, high], [port, top]) = (value.to_le_bytes(), index.to_le_bytes());
        assert_eq!(self.control([0x40, request, low, high, port, top, 0, 0]), Control::Done(vec![]), "{request:#x}");
    }
    pub fn ask(&mut self, request: u8, port: u8, length: u8) -> Vec<u8> {
        match self.control([0xC0, request, 0, 0, port, 0, length, 0]) {
            Control::Done(data) => data,
            other => panic!("{request:#x}: {other:?}"),
        }
    }
    pub fn write(&mut self, port: u8, mut data: &[u8]) {
        for _ in 0..80_000 {
            let taken = self.fabric.usb("U6", |chip| chip.bulk_out(2 * port, data)).expect("has a USB port");
            data = &data[taken..];
            if data.is_empty() {
                return;
            }
            self.wait(FRAME);
        }
        panic!("the chip does not take {} bytes: {}", data.len(), self.state());
    }
    /// One transfer: the packets until a short one, with their status bytes, and how long it took.
    pub fn transfer(&mut self, port: u8, limit: usize) -> (Vec<u8>, Ns) {
        let start = self.fabric.now();
        for _ in 0..8_000 {
            if let Some(data) = self.fabric.usb("U6", |chip| chip.bulk_in(0x7F + 2 * port, limit)).expect("has a USB port") {
                return (data, self.fabric.now() - start);
            }
            self.wait(FRAME);
        }
        panic!("no packet in a second: {}", self.state());
    }
    /// Reads until there are `count` bytes, or nothing more came for five packets.
    pub fn read(&mut self, port: u8, count: usize) -> Vec<u8> {
        let mut data = Vec::new();
        let mut empty = 0;
        while data.len() < count && empty < 5 {
            let (packets, _) = self.transfer(port, 4096);
            let before = data.len();
            data.extend(packets.chunks(512).flat_map(|packet| &packet[2..]));
            empty = if data.len() == before { empty + 1 } else { 0 };
        }
        data
    }

    /// Port 1 in MPSSE mode at 60 MHz / (2 * (1 + divisor)), clock low, data and select high, these three outputs.
    pub fn mpsse(&mut self, divisor: u16) {
        self.order(0x0B, 0x0200, 1);
        let [low, high] = divisor.to_le_bytes();
        self.write(1, &[0x8A, 0x86, low, high, 0x80, 0x08, 0x0B]);
        self.wait(10 * US);
        self.fabric.set_trace(true);
        self.trace();
    }
    /// Commands, and what they answer.
    pub fn exchange(&mut self, commands: &[u8], count: usize) -> Vec<u8> {
        self.write(1, commands);
        self.write(1, &[0x87]);
        let data = self.read(1, count);
        assert_eq!(data.len(), count, "{commands:02x?} answers {data:02x?}: {}", self.state());
        data
    }
}

/// What a chip reads that takes `data` at every rising (or falling) edge of `clock`, and the times of these edges. The
/// levels before the first change are given.
pub fn sampled(levels: &[Move], clock: &str, data: &str, mut high: bool, rising: bool) -> (Vec<bool>, Vec<Ns>) {
    let mut bits = Vec::new();
    let mut times = Vec::new();
    for (time, net, level) in levels {
        if net == data {
            high = *level;
        } else if net == clock && *level == rising {
            bits.push(high);
            times.push(*time);
        }
    }
    (bits, times)
}
pub fn bits(byte: u8, count: usize, lsb_first: bool) -> Vec<bool> {
    let bit = |at: usize| if lsb_first { byte >> at & 1 == 1 } else { byte >> (7 - at) & 1 == 1 };
    (0..count).map(bit).collect()
}
