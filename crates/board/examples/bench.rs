//! Cost of the hot paths on a board the size of a small flight controller.
//! `cargo run --release -p board --example bench`
use board::{BoardSpec, Ctx, Fabric, Part, PartSpec, PinEvent, PinId, PinSpec, SerialByte, SpiTarget, Wave};
use serde_json::json;
use std::hint::black_box;
use std::time::Instant;

struct Supply;
impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        if let Some(out) = ctx.pin("OUT") {
            ctx.drive(out, 3.3, 0.05);
        }
    }
}

struct Chip([PinId; 4], u8);
impl Part for Chip {
    fn start(&mut self, ctx: &mut Ctx) {
        self.0 = ["CS", "SCK", "SDI", "SDO"].map(|n| ctx.pin(n).unwrap_or(PinId(0)));
        if let (Some(vcc), Some(gnd)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(vcc, gnd, 1.8, 3.6);
        }
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        Some(self)
    }
}
impl SpiTarget for Chip {
    fn pins(&self) -> [PinId; 4] {
        self.0
    }
    fn max_hz(&self) -> u32 {
        24_000_000
    }
    fn supports_mode(&self, mode: u8) -> bool {
        mode == 0 || mode == 3
    }
    fn select(&mut self, _ctx: &mut Ctx, _selected: bool) {
        self.1 = 0;
    }
    fn exchange(&mut self, _ctx: &mut Ctx, mosi: u8) -> u8 {
        self.1 = self.1.wrapping_add(mosi);
        self.1
    }
}

/// Four 8 kHz timers, like a gyro with its data-ready pin.
struct Ticker(Option<PinId>, bool);
impl Part for Ticker {
    fn start(&mut self, ctx: &mut Ctx) {
        self.0 = ctx.pin("INT");
        ctx.after(125_000, 0);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        ctx.after(62_500, 0);
        self.1 = !self.1;
        if let Some(pin) = self.0 {
            ctx.drive_logic(pin, self.1);
        }
    }
}

fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    match spec.model.as_str() {
        "Supply" => Some(Box::new(Supply)),
        "Chip" => Some(Box::new(Chip([PinId(0); 4], 0))),
        "Ticker" => Some(Box::new(Ticker(None, false))),
        _ => None,
    }
}

fn part(reference: &str, model: &str, ohms: f64, pins: &[(&str, String)]) -> PartSpec {
    let pins = pins.iter().enumerate().map(|(i, (name, net))| PinSpec {
        number: (i + 1).to_string(),
        name: (*name).into(),
        net: Some(net.clone()),
    });
    let mut spec = PartSpec { reference: reference.into(), model: model.into(), pins: pins.collect(), ..PartSpec::default() };
    spec.params.insert("ohms".into(), json!(ohms));
    spec
}

/// `events` handled `count` times: nanoseconds each.
fn time(what: &str, count: u64, mut action: impl FnMut(u64)) {
    let start = Instant::now();
    for n in 0..count {
        action(n);
    }
    println!("{what:<44} {:>8.1} ns", start.elapsed().as_nanos() as f64 / count as f64);
}

fn main() -> Result<(), String> {
    let gnd = || "GND".to_string();
    let rail = || "+3V3".to_string();
    let mut parts = vec![part("P1", "Supply", 0.0, &[("OUT", rail())]), part("Y1", "Ticker", 0.0, &[("INT", "/INT".into())])];
    let mut mcu = vec![("GND", gnd()), ("VDD", rail()), ("INT", "/INT".into())];
    let names: Vec<String> = (0..4).flat_map(|b| ["CS", "SCK", "MOSI", "MISO"].map(|s| format!("{s}{b}"))).collect();
    let nets: Vec<String> = names.iter().map(|n| format!("/{n}")).collect();
    for (bus, lines) in nets.chunks(4).enumerate() {
        let [cs, sck, mosi, miso] = lines else { return Err("four lines a bus".into()) };
        parts.push(part(
            &format!("U{bus}"),
            "Chip",
            0.0,
            &[
                ("CS", cs.clone()),
                ("SCK", sck.clone()),
                ("SDI", mosi.clone()),
                ("SDO", miso.clone()),
                ("VCC", rail()),
                ("GND", gnd()),
            ],
        ));
    }
    parts.push(part("R1", "Resistor", 10e3, &[("1", nets[0].clone()), ("2", rail())]));
    for n in 0..30 {
        parts.push(part(&format!("R{}", n + 10), "Resistor", 4.7e3, &[("1", format!("/PULL{n}")), ("2", rail())]));
    }
    mcu.extend(names.iter().map(String::as_str).zip(nets.iter().cloned()));
    parts.push(part("U100", "MCU", 0.0, &mcu));
    let mut all: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
    all.sort();
    all.dedup();
    let spec = BoardSpec { name: "bench".into(), processors: vec!["U100".into()], nets: all, parts, faults: Vec::new() };
    let mut fabric = Fabric::new(&spec, models)?;
    let cpu = fabric.part("U100").ok_or("no processor")?;
    let pin = |fabric: &Fabric, name: &str| fabric.pin_of(cpu, name).ok_or_else(|| format!("no pin {name}"));
    let [cs, sck, mosi, miso] = ["CS0", "SCK0", "MOSI0", "MISO0"].map(|n| pin(&fabric, n));
    let (cs, sck, mosi, miso) = (cs?, sck?, mosi?, miso?);
    let plain = pin(&fabric, "CS1")?;
    let mut events: Vec<PinEvent> = Vec::new();
    fabric.drive(cs, 0.0, 30.0);

    for round in 0..2 {
        if round == 1 {
            println!("-- with the trace on");
            fabric.set_trace(true);
        }
        time("SPI byte", 20_000_000, |n| {
            black_box(fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), n as u8, 10_000_000, 0));
        });
        time("chip select edge, 10k pull-up, events read", 5_000_000, |n| {
            fabric.drive(cs, if n & 1 == 0 { 3.3 } else { 0.0 }, 30.0);
            fabric.swap_events(cpu, &mut events);
            black_box(events.len());
        });
        time("chip select edge, no pull-up, events read", 5_000_000, |n| {
            fabric.drive(plain, if n & 1 == 0 { 3.3 } else { 0.0 }, 30.0);
            fabric.swap_events(cpu, &mut events);
            black_box(events.len());
        });
        time("pin write that changes nothing", 20_000_000, |_| fabric.drive(plain, 0.0, 30.0));
        let base = fabric.now();
        time("timer that moves an interrupt pin", 5_000_000, |n| {
            fabric.advance_to(base + 62_500 * (n + 1));
            fabric.swap_events(cpu, &mut events);
        });
        time("clock advance with nothing due", 20_000_000, |_| fabric.advance_to(black_box(0)));
        let now = fabric.now();
        time("level sample for DMA capture", 20_000_000, |n| {
            black_box(fabric.sample(plain, now + n));
        });
        time("UART character", 5_000_000, |n| {
            fabric.send_serial(plain, SerialByte::new(n as u8, 420_000));
        });
        time("DShot burst", 500_000, |n| {
            let edges = (0..32).map(|e| (e * 800, e % 2 == 0)).collect();
            fabric.send_wave(plain, Wave { start: now + n, length: 26_000, idle_high: false, edges });
        });
        fabric.take_trace();
    }
    for finding in fabric.findings() {
        println!("{}: {}", finding.code, finding.message);
    }
    Ok(())
}
