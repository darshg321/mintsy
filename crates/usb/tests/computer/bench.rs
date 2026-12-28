//! A board with USB chips, a flash and stand-ins for an FPGA and for a microcontroller with a virtual serial port.
use board::{BoardSpec, Control, Ctx, Fabric, Lanes, Level, Ns, Part, PartSpec, PinId, PinSpec, SpiTarget, UsbFunction};
use serde_json::{Value, json};
use std::collections::VecDeque;

pub const MS: Ns = 1_000_000;

pub fn part(reference: &str, model: &str, params: &Value, pins: &[(&str, &str)]) -> PartSpec {
    let pin = |(at, (name, net)): (usize, &(&str, &str))| PinSpec {
        number: (at + 1).to_string(),
        name: (*name).into(),
        net: (!net.is_empty()).then(|| (*net).into()),
    };
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        params: params.as_object().cloned().unwrap_or_default(),
        pins: pins.iter().enumerate().map(pin).collect(),
        ..PartSpec::default()
    }
}

/// An iCE40 while it is being configured as an SPI slave: notes what happens on its pins, and says CDONE when it was
/// selected at the end of the reset and got as many bytes as its `size` from `0xFF 0x00 0x00 0xFF` on. Like the real one it
/// does not mind others before and after them.
#[derive(Default)]
struct Fpga {
    pins: Vec<PinId>,
    size: usize,
    /// Selected when the reset ended.
    slave: bool,
    data: Vec<u8>,
    /// "creset 0", "cs 1", "104090 bytes", with the time in microseconds.
    log: Vec<(Ns, String)>,
}
impl Fpga {
    fn note(&mut self, ctx: &Ctx, what: String) {
        self.log.push((ctx.now() / 1000, what));
    }
}
impl Part for Fpga {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["SS", "SCK", "SI", "SO", "CRESET", "CDONE"].iter().filter_map(|name| ctx.pin(name)).collect();
        ctx.drive(self.pins[5], 0.0, 30.0);
        ctx.drive(self.pins[4], 3.3, 10e3);
        ctx.drive(self.pins[0], 3.3, 10e3);
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        let high = level == Level::High;
        if pin == self.pins[4] {
            self.note(ctx, format!("creset {}", u8::from(high)));
            self.data.clear();
            self.slave = high && ctx.level(self.pins[0]) == Level::Low;
            ctx.drive(self.pins[5], 0.0, 30.0);
        } else if pin == self.pins[0] {
            if high && !self.data.is_empty() {
                self.note(ctx, format!("{} bytes", self.data.len()));
                let start = self.data.windows(4).position(|four| four == [0xFF, 0x00, 0x00, 0xFF]);
                if self.slave && start.is_some_and(|start| self.data.len() >= start + self.size) {
                    ctx.release(self.pins[5]);
                }
            }
            self.note(ctx, format!("cs {}", u8::from(high)));
        }
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        Some(self)
    }
    fn contents(&mut self) -> Option<&mut Vec<u8>> {
        Some(&mut self.data)
    }
    fn describe(&self) -> Value {
        json!(self.log)
    }
}
impl SpiTarget for Fpga {
    fn pins(&self) -> [PinId; 4] {
        [self.pins[0], self.pins[1], self.pins[2], self.pins[3]]
    }
    fn max_hz(&self) -> u32 {
        25_000_000
    }
    fn supports_mode(&self, mode: u8) -> bool {
        mode == 0
    }
    fn select(&mut self, _ctx: &mut Ctx, _selected: bool) {}
    fn exchange(&mut self, _ctx: &mut Ctx, mosi: u8) -> u8 {
        self.data.push(mosi);
        0xFF
    }
    fn lanes(&self) -> Lanes {
        Lanes::default()
    }
}

/// A microcontroller's virtual serial port that sends everything back in capitals. It takes a millisecond to answer a
/// request, as firmware does.
#[derive(Default)]
struct VirtualPort {
    asked: Option<[u8; 8]>,
    answer: bool,
    echo: VecDeque<u8>,
    baud: u32,
    lines: u16,
    /// Its program hangs: it stays plugged in and refuses everything.
    hangs: bool,
    is_out: bool,
}
impl VirtualPort {
    fn descriptor(kind: u8, index: u8) -> Option<Vec<u8>> {
        let text = |text: &str| [vec![text.len() as u8 * 2 + 2, 3], text.bytes().flat_map(|b| [b, 0]).collect()].concat();
        let interfaces = [
            &[9, 4, 0, 0, 1, 2, 2, 1, 0][..], // communication, abstract control model
            &[5, 0x24, 0x06, 0, 1],
            &[7, 5, 0x82, 3, 8, 0, 10],
            &[9, 4, 1, 0, 2, 10, 0, 0, 0],
            &[7, 5, 0x01, 2, 64, 0, 0],
            &[7, 5, 0x81, 2, 64, 0, 0],
        ]
        .concat();
        match (kind, index) {
            (1, _) => Some(vec![18, 1, 0, 2, 2, 0, 0, 64, 0x83, 0x04, 0x40, 0x57, 0, 2, 0, 2, 0, 1]),
            (2, _) => Some([vec![9, 2, 9 + interfaces.len() as u8, 0, 2, 1, 0, 0xC0, 50], interfaces].concat()),
            (3, 2) => Some(text("Virtual COM Port")),
            _ => None,
        }
    }
}
impl Part for VirtualPort {
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        Some(self)
    }
    fn on_usb(&mut self, ctx: &mut Ctx) {
        if self.asked.is_some() && !self.answer {
            ctx.after(MS, 0);
        }
    }
    fn on_timer(&mut self, _ctx: &mut Ctx, _token: u32) {
        self.answer = true;
    }
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "hangs" => self.hangs = value == true,
            _ => self.is_out = value == false,
        }
        Ok(())
    }
    fn describe(&self) -> Value {
        json!({ "baud": self.baud, "lines": self.lines })
    }
}
impl UsbFunction for VirtualPort {
    fn attached(&self) -> bool {
        !self.is_out
    }
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control {
        if self.asked != Some(setup) {
            (self.asked, self.answer) = (Some(setup), false);
        }
        if !self.answer || self.hangs {
            return Control::Later;
        }
        (self.asked, self.answer) = (None, false);
        let [kind, request, low, high, ..] = setup;
        match (kind, request) {
            (0x80, 6) => Self::descriptor(high, low).map_or(Control::Stall, |mut data| {
                data.truncate(usize::from(u16::from_le_bytes([setup[6], setup[7]])));
                Control::Done(data)
            }),
            (0x21, 0x20) => {
                self.baud = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                Control::Done(vec![])
            }
            (0x21, 0x22) => {
                self.lines = u16::from_le_bytes([low, high]);
                Control::Done(vec![])
            }
            (0x00, 9) => Control::Done(vec![]),
            _ => Control::Stall,
        }
    }
    fn bulk_out(&mut self, _endpoint: u8, data: &[u8]) -> usize {
        let taken = if self.hangs { 0 } else { data.len().min(64) };
        self.echo.extend(data[..taken].to_ascii_uppercase());
        taken
    }
    fn bulk_in(&mut self, endpoint: u8, limit: usize) -> Option<Vec<u8>> {
        // the other one tells about modem lines, of which this device has none
        let count = self.echo.len().min(limit).min(64);
        (count > 0 && endpoint == 0x81 && !self.hangs).then(|| self.echo.drain(..count).collect())
    }
}

pub fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    match spec.model.as_str() {
        "Fpga" => Some(Box::new(Fpga { size: spec.param_f64("size", 0.0) as usize, ..Fpga::default() })),
        "VirtualPort" => Some(Box::<VirtualPort>::default()),
        _ => linked::model(spec),
    }
}

/// Where the lines of an FPGA are on the data bus of `U6`: select, reset, done.
pub const ICEPROG: [&str; 3] = ["ADBUS4", "ADBUS7", "ADBUS6"];
pub const OTHER: [&str; 3] = ["ADBUS3", "ADBUS4", "ADBUS5"];

/// `U6` is an FT2232H with an FPGA `U2` and its flash `U4` on channel A, the data lines of channel B are tied together.
/// Every net has a pin of the same name at the microcontroller `MCU`.
pub fn spec(lines: [&str; 3], size: usize, extra: Vec<PartSpec>) -> BoardSpec {
    let [select, reset, done] = lines;
    let mut pins: Vec<(String, String)> = Vec::new();
    for bit in 0..8 {
        pins.push((format!("ADBUS{bit}"), format!("ADBUS{bit}")));
        pins.push((format!("BDBUS{bit}"), if bit < 2 { "LOOP".into() } else { format!("BDBUS{bit}") }));
    }
    for (pad, net) in [("VREGIN", "VCC"), ("VREGOUT", "VCORE"), ("VCORE", "VCORE"), ("VCCIO", "VCC"), ("VPHY", "VCC")] {
        pins.push((pad.into(), net.into()));
    }
    for (pad, net) in
        [("VPLL", "VCC"), ("GND", "GND"), ("DP", "DP"), ("DM", "DM"), ("OSCI", "XI"), ("OSCO", "XO"), ("REF", "REF")]
    {
        pins.push((pad.into(), net.into()));
    }
    let pins: Vec<(&str, &str)> = pins.iter().map(|(pad, net)| (pad.as_str(), net.as_str())).collect();
    let host = [("VBUS", "VBUS"), ("DP", "DP"), ("DM", "DM"), ("GND", "GND")];
    let fpga = [("SS", select), ("SCK", "ADBUS0"), ("SI", "ADBUS1"), ("SO", ""), ("CRESET", reset), ("CDONE", done)];
    let flash = [("VCC", "VCC"), ("GND", "GND"), ("CS", select), ("CLK", "ADBUS0"), ("DI", "ADBUS1"), ("DO", "ADBUS2")];
    let mut parts = vec![
        part("U6", "Ftdi", &json!({}), &pins),
        part("X2", "Crystal", &json!({ "hz": 12e6 }), &[("OSC1", "XI"), ("OSC2", "XO")]),
        part("R16", "Resistor", &json!({ "ohms": 12e3 }), &[("1", "REF"), ("2", "GND")]),
        part("U2", "Fpga", &json!({ "size": size }), &fpga),
        part("R21", "Resistor", &json!({ "ohms": 10e3 }), &[("1", done), ("2", "VCC")]),
        part("U4", "W25Q128", &json!({}), &flash),
        PartSpec { external: true, ..part("PC1", "UsbHost", &json!({}), &host) },
    ];
    parts.extend(extra);
    let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let probes: Vec<(&str, &str)> = nets.iter().map(|net| (net.as_str(), net.as_str())).collect();
    parts.push(part("MCU", "Mcu", &json!({}), &probes));
    BoardSpec { name: "bench".into(), processors: vec!["MCU".into()], nets, parts, faults: vec![] }
}
pub fn board(lines: [&str; 3], size: usize, extra: Vec<PartSpec>) -> Fabric {
    let mut fabric = Fabric::new(&spec(lines, size, extra), models).expect("board builds");
    power(&mut fabric);
    fabric
}
pub fn power(fabric: &mut Fabric) {
    drive(fabric, "GND", 0.0);
    drive(fabric, "VCC", 3.3);
}
pub fn drive(fabric: &mut Fabric, net: &str, volts: f64) {
    let pin = fabric.pin_of(fabric.processors()[0], net).expect("net");
    fabric.drive(pin, volts, 0.05);
}
pub fn state(fabric: &Fabric, part: &str) -> Value {
    fabric.describe()["parts"][part]["state"].clone()
}
/// A bitstream as far as the stand-in looks at it.
pub fn bitstream(size: usize) -> Vec<u8> {
    let mut data = vec![0xFF, 0x00, 0x00, 0xFF, 0x7E, 0xAA, 0x99, 0x7E];
    data.extend((8..size).map(|n| (n * 37 % 251) as u8));
    data
}
