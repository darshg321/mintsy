//! What a monitor on a resistor converter costs: nanoseconds of computer time per pin change at pixel rate.
//!
//!     cargo run -p parts --profile fast --example vga_speed
use board::{BoardSpec, Fabric, PartSpec, PinId, PinSpec};
use std::error::Error;
use std::time::Instant;

const PIXEL_NS: f64 = 1e9 / 25.125e6;
const FRAMES: u32 = 20;

fn pin(name: &str, net: &str) -> PinSpec {
    PinSpec { number: name.into(), name: name.into(), net: Some(net.into()) }
}

fn board(monitor: bool) -> Result<(Fabric, Vec<PinId>), Box<dyn Error>> {
    let mut source = PartSpec { reference: "U1".into(), model: "Source".into(), ..PartSpec::default() };
    let mut parts = Vec::new();
    for (name, bits) in [("RED", &[2000.0, 1000.0, 510.0][..]), ("GREEN", &[2000.0, 1000.0, 510.0]), ("BLUE", &[820.0, 430.0])] {
        for (bit, ohms) in bits.iter().enumerate() {
            let net = format!("/{name}_{bit}");
            source.pins.push(pin(&net, &net));
            let pins = vec![pin("1", &net), pin("2", &format!("/{name}"))];
            let mut part = PartSpec { reference: format!("R{name}{bit}"), model: "Resistor".into(), pins, ..PartSpec::default() };
            part.params.insert("ohms".into(), (*ohms).into());
            parts.push(part);
        }
    }
    source.pins.extend([pin("HSYNC", "/HSYNC"), pin("VSYNC", "/VSYNC")]);
    parts.push(source);
    if monitor {
        let roles = ["RED", "GREEN", "BLUE", "HSYNC", "VSYNC"];
        let mut pins: Vec<PinSpec> = roles.iter().map(|name| pin(name, &format!("/{name}"))).collect();
        pins.push(pin("GND", "GND"));
        parts.push(PartSpec {
            reference: "MON1".into(),
            model: "VgaMonitor".into(),
            external: true,
            pulled_out: false,
            pins,
            ..PartSpec::default()
        });
    }
    let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).chain(["GND".into()]).collect();
    nets.sort();
    nets.dedup();
    let spec = BoardSpec { name: "speed".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    let fabric = Fabric::new(&spec, linked::model)?;
    let chip = fabric.part("U1").ok_or("no source")?;
    let pins = fabric.pins(chip).map(|(pin, _)| pin).collect();
    Ok((fabric, pins))
}

fn main() -> Result<(), Box<dyn Error>> {
    for (name, monitor) in [("without a monitor", false), ("with a monitor", true)] {
        let (mut fabric, pins) = board(monitor)?;
        let (mut clocks, mut changes, mut before) = (0_u64, 0_u64, [false; 10]);
        let started = Instant::now();
        for (frame, y, x) in (0..FRAMES).flat_map(|f| (0..525_u32).flat_map(move |y| (0..800_u32).map(move |x| (f, y, x)))) {
            fabric.advance_to((clocks as f64 * PIXEL_NS) as u64);
            clocks += 1;
            let colour = if x < 640 && y < 480 { (x + frame) ^ y } else { 0 };
            let mut now = [false; 10];
            (0..8).for_each(|bit| now[bit] = colour >> bit & 1 == 1);
            (now[8], now[9]) = (!(656..752).contains(&x), !(490..492).contains(&y));
            for (index, pin) in pins.iter().enumerate().filter(|(index, _)| now[*index] != before[*index]) {
                fabric.drive(*pin, if now[index] { 3.3 } else { 0.0 }, 30.0);
                changes += 1;
            }
            before = now;
        }
        let (real, simulated) = (started.elapsed().as_secs_f64(), clocks as f64 * PIXEL_NS / 1e9);
        let each = real * 1e9 / changes as f64;
        println!("{name}: {changes} changes in {real:.2} s, {each:.0} ns each, {:.2} of real time", simulated / real);
        println!("  {}", fabric.describe()["parts"]["MON1"]["state"]["signal"]);
    }
    Ok(())
}
