//! Runs a program (UF2, ELF, BIN) in an RP2040 that has its flash inside, and shows what it says on UART0 (GPIO0) and on USB, how
//! often its pins moved, and how fast all of it was.
//!
//!     cargo run --profile fast -p rp2040 --example run -- PROGRAM [milliseconds] [text to send after half of the time]
#![allow(clippy::unwrap_used, clippy::print_stdout)]
use board::{BoardSpec, Control, Ctx, Fabric, Level, Part, PartSpec, PinId, PinSpec, Processor, SerialByte, UsbFunction};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;

fn part(reference: &str, model: &str, pins: &[(&str, &str)], params: &Value) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        params: params.as_object().unwrap().clone(),
        pins: pins.iter().map(pin).collect(),
        ..PartSpec::default()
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
/// Hears characters on GPIO0 and counts edges on the others.
#[derive(Default)]
struct Ears {
    text: Vec<u8>,
    edges: Vec<(PinId, String, u64)>,
    gaps: Option<String>,
    last: u64,
    shown: u32,
}
impl Part for Ears {
    fn start(&mut self, ctx: &mut Ctx) {
        self.gaps = std::env::var("RP_GAPS").ok().map(|pad| format!("G{pad}"));
        for pad in 0..30 {
            let name = format!("G{pad}");
            if let Some(pin) = ctx.pin(&name) {
                self.edges.push((pin, name, 0));
            }
        }
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _: Level) {
        // RP_GAPS=2: when GPIO2 begins and ends to move after a pause of 20 us or more
        if self.gaps.as_ref().is_some_and(|gaps| ctx.pin(gaps) == Some(pin)) {
            let at = ctx.at();
            if at - self.last > 20_000 && self.shown < 40 {
                println!("gap: {:.3} to {:.3} ms", self.last as f64 / 1e6, at as f64 / 1e6);
                self.shown += 1;
            }
            self.last = at;
        }
        if let Some((_, _, count)) = self.edges.iter_mut().find(|(other, ..)| *other == pin) {
            *count += 1;
        }
    }
    fn on_serial(&mut self, _: &mut Ctx, _: PinId, byte: SerialByte) {
        self.text.push(byte.heard_at(115_200, false).unwrap_or(b'?'));
    }
    fn describe(&self) -> Value {
        let edges: Vec<_> =
            self.edges.iter().filter(|(_, _, count)| *count > 0).map(|(_, name, count)| format!("{name}:{count}")).collect();
        json!({ "text": String::from_utf8_lossy(&self.text), "edges": edges.join(" ") })
    }
}
/// A computer: pull-downs on both lines.
struct Host;
impl Part for Host {
    fn start(&mut self, ctx: &mut Ctx) {
        for name in ["DP", "DM"] {
            if let Some(pin) = ctx.pin(name) {
                ctx.drive(pin, 0.0, 15e3);
            }
        }
    }
}
fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "Supply" => Box::new(Supply),
        "Ears" => Box::<Ears>::default(),
        "UsbHost" => Box::new(Host),
        _ => return None,
    })
}

/// As much of a computer as a serial port over USB needs.
#[derive(Default)]
struct Terminal {
    step: usize,
    out: Option<u8>,
    input: Option<u8>,
    text: Vec<u8>,
}
impl Terminal {
    fn look(&mut self, port: &mut dyn UsbFunction) {
        if !port.attached() {
            self.step = 0;
            return;
        }
        let asks: [([u8; 8], &[u8]); 9] = [
            ([0x80, 6, 0, 1, 0, 0, 18, 0], &[]),
            ([0x80, 6, 0, 2, 0, 0, 9, 0], &[]),
            ([0x80, 6, 0, 2, 0, 0, 255, 0], &[]),
            ([0x80, 6, 0, 3, 0, 0, 255, 0], &[]),
            ([0x80, 6, 1, 3, 9, 4, 255, 0], &[]),
            ([0x80, 6, 2, 3, 9, 4, 255, 0], &[]),
            ([0x80, 6, 3, 3, 9, 4, 255, 0], &[]),
            ([0x00, 9, 1, 0, 0, 0, 0, 0], &[]),
            // SET_CONTROL_LINE_STATE: DTR
            ([0x21, 0x22, 1, 0, 0, 0, 0, 0], &[]),
        ];
        if let Some((setup, data)) = asks.get(self.step) {
            match port.control(*setup, data) {
                Control::Later => {}
                Control::Stall => {
                    println!("usb: {setup:02x?} stalled");
                    self.step += 1;
                }
                Control::Done(answer) => {
                    println!("usb: {setup:02x?} -> {answer:02x?}");
                    if self.step == 2 {
                        self.endpoints(&answer);
                    }
                    self.step += 1;
                }
            }
        } else if let Some(input) = self.input {
            while let Some(bytes) = port.bulk_in(input, 64) {
                self.text.extend(bytes);
            }
        }
    }
    /// The bulk endpoints of the first interface that has two.
    fn endpoints(&mut self, mut descriptors: &[u8]) {
        while let [length, kind, rest @ ..] = descriptors {
            if *kind == 5 && rest.get(1).is_some_and(|attributes| attributes & 3 == 2) {
                let place = if rest[0] & 0x80 != 0 { &mut self.input } else { &mut self.out };
                place.get_or_insert(rest[0]);
            }
            descriptors = descriptors.get(usize::from(*length).max(1)..).unwrap_or_default();
        }
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let program = arguments.get(1).expect("a program");
    let ms: u64 = arguments.get(2).map_or(1000, |text| text.parse().unwrap());
    let send = arguments.get(3).cloned().unwrap_or_default().replace("\\r", "\r");
    let mut pins: Vec<(String, String)> =
        [("IOVDD", "3V3"), ("VREG_VIN", "3V3"), ("GND", "GND"), ("USB_DP", "DP"), ("USB_DM", "DM")]
            .map(|(pin, net)| (pin.to_owned(), net.to_owned()))
            .to_vec();
    pins.extend((0..30).map(|pad| (format!("GPIO{pad}"), format!("G{pad}"))));
    let chip: Vec<(&str, &str)> = pins.iter().map(|(pin, net)| (pin.as_str(), net.as_str())).collect();
    let ears: Vec<(String, String)> = (0..30).map(|pad| (format!("G{pad}"), format!("G{pad}"))).collect();
    let ears: Vec<(&str, &str)> = ears.iter().map(|(pin, net)| (pin.as_str(), net.as_str())).collect();
    let parts = vec![
        part("U1", "RP2040", &chip, &json!({ "flash_kb": 16384 })),
        part("PS1", "Supply", &[("OUT", "3V3"), ("GND", "GND")], &json!({})),
        part("J1", "Ears", &ears, &json!({})),
        part("P1", "UsbHost", &[("DP", "DP"), ("DM", "DM")], &json!({})),
    ];
    let mut names: Vec<String> = parts.iter().flat_map(|part| part.pins.iter().filter_map(|pin| pin.net.clone())).collect();
    names.sort();
    names.dedup();
    let spec = BoardSpec { name: "run".into(), processors: vec!["U1".into()], nets: names, parts, faults: Vec::new() };
    let mut board = Box::new(Fabric::new(&spec, models).unwrap());
    let id = board.part("U1").unwrap();
    let mut chip = rp2040::Rp2040::new(&mut board, id, &spec.parts[0], Some(Path::new(program))).unwrap();
    let mut terminal = Terminal::default();
    let from = Instant::now();
    let mut failed = None;
    for step in 1..=ms * 4 {
        if let Err(why) = chip.run_until(&mut board, step * 250_000) {
            failed.get_or_insert(why);
        }
        if let Some(port) = chip.usb() {
            terminal.look(port);
            if step == ms * 2
                && !send.is_empty()
                && let Some(out) = terminal.out
            {
                println!("sent {} bytes", port.bulk_out(out, send.as_bytes()));
            }
        }
    }
    let wall = from.elapsed().as_secs_f64();
    let ears = board.state("J1");
    println!("--- UART\n{}", ears["text"].as_str().unwrap_or_default());
    println!("--- USB\n{}", String::from_utf8_lossy(&terminal.text));
    println!("--- edges {}", ears["edges"]);
    let status = chip.status();
    for core in status["cores"].as_array().unwrap() {
        println!("--- core {core}");
    }
    println!("--- {} {} usb {}", status["state"], status["clock"], status["usb"]);
    // registers to look at in the end: RP_LOOK=50110098,50100080
    for address in std::env::var("RP_LOOK").unwrap_or_default().split(',').filter_map(|text| u32::from_str_radix(text, 16).ok()) {
        let value = chip.peripheral(address).or_else(|| chip.memory().read_u32(address).ok());
        println!("--- [{address:08x}] = {:08x}", value.unwrap_or(0xDEAD_DEAD));
    }
    if let Some(why) = failed {
        println!("--- FAILED {why}");
    }
    for finding in board.findings() {
        println!("--- finding: {}", finding.message);
    }
    let instructions = status["instructions"].as_u64().unwrap_or(0);
    println!(
        "--- {:.3} s for {:.3} s: {:.2}x real time, {:.0} MIPS",
        wall,
        ms as f64 / 1e3,
        ms as f64 / 1e3 / wall,
        instructions as f64 / wall / 1e6
    );
}
