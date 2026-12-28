//! Runs a flash image on a module with nothing around it but its supply, and prints what it writes on UART0. The image says for
//! which chip it is.
//! `cargo run -p esp --profile fast --example boot -- sketch.ino.merged.bin [milliseconds] [flash MB] [PSRAM MB] [lines]`
//! `FLASH_OUT=file` saves the flash afterwards, `BREAK=42001234,..` tells when code gets to an address, `PEEK=60000004,..`
//! prints registers of peripherals there and at the end.
use board::{BoardSpec, Ctx, Fabric, Part, PartSpec, PinSpec, Processor};
use corekit::Core;
use esp::{C3, Esp, Firmware, S3};
use std::io::Write as _;
use std::path::Path;
use std::time::Instant;

struct Supply;
impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        for (name, volts) in [("3V3", 3.3), ("GND", 0.0)] {
            if let Some(pin) = ctx.pin(name) {
                ctx.drive(pin, volts, 0.05);
            }
        }
    }
}

fn models(part: &PartSpec) -> Option<Box<dyn Part>> {
    if part.model == "Supply" { Some(Box::new(Supply)) } else { None }
}

fn part(reference: &str, model: &str, pins: &[(&str, &str)], params: &[(&str, f64)]) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    let params = params.iter().map(|(key, value)| ((*key).to_owned(), (*value).into())).collect();
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        params,
        pins: pins.iter().map(pin).collect(),
        ..PartSpec::default()
    }
}

/// Prints the registers that `PEEK` names.
fn peek(chip: &mut Esp<impl Core>) {
    let list = std::env::var("PEEK").unwrap_or_default();
    for address in list.split(',').filter_map(|a| u32::from_str_radix(a.trim_start_matches("0x"), 16).ok()) {
        println!("0x{address:08X}: 0x{:08X}", chip.peripheral(address).unwrap_or(0));
    }
}

/// `esp_image_header_t::chip_id`
const ESP32C3: u16 = 5;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.first().ok_or("usage: boot IMAGE [milliseconds] [flash MB] [PSRAM MB] [PSRAM lines]")?;
    let number = |n: usize, fallback: f64| args.get(n).and_then(|a| a.parse::<f64>().ok()).unwrap_or(fallback);
    let params = [("flash_mb", number(2, 8.0)), ("psram_mb", number(3, 0.0)), ("psram_lines", number(4, 4.0))];
    let image = std::fs::read(path).map_err(|error| format!("{path}: {error}"))?;
    let c3 = image.get(12..14).is_some_and(|id| id == ESP32C3.to_le_bytes());
    let mut module =
        part("U1", if c3 { "ESP32C3" } else { "ESP32S3" }, &[("3V3", "+3V3"), ("GND", "GND"), ("EN", "/EN")], &params);
    // its other pads have no wire, but they are there and hear themselves
    module.pins.extend((0..if c3 { 22 } else { 49 }).filter(|n| !(22..26).contains(n)).map(|n| PinSpec {
        number: format!("IO{n}"),
        name: format!("GPIO{n}"),
        net: None,
    }));
    let spec = BoardSpec {
        name: "module".into(),
        processors: vec!["U1".into()],
        nets: ["+3V3", "GND", "/EN"].map(String::from).to_vec(),
        parts: vec![
            module,
            part("PS1", "Supply", &[("3V3", "+3V3"), ("GND", "GND")], &[]),
            part("R1", "Resistor", &[("1", "+3V3"), ("2", "/EN")], &[("ohms", 10e3)]),
            part("C1", "Capacitor", &[("1", "/EN"), ("2", "GND")], &[("farads", 1e-6)]),
        ],
        faults: Vec::new(),
    };
    let firmware = Firmware::load(Path::new(path))?;
    let mut board = Box::new(Fabric::new(&spec, models)?);
    let unit = board.processors()[0];
    if c3 {
        let cores = vec![riscv::Cpu::new(0, riscv::Config::ESP32C3)];
        let chip = Esp::new(&C3, cores, &mut board, unit, &spec.parts[0], Some(&firmware))?;
        run(chip, board, number(1, 1000.0))
    } else {
        let cores = vec![xtensa::Cpu::new(0), xtensa::Cpu::new(1)];
        let chip = Esp::new(&S3, cores, &mut board, unit, &spec.parts[0], Some(&firmware))?;
        run(chip, board, number(1, 1000.0))
    }
}

fn run(mut chip: Esp<impl Core>, mut board: Box<Fabric>, milliseconds: f64) -> Result<(), String> {
    chip.keep_console();
    if let Ok(list) = std::env::var("BREAK") {
        for address in list.split(',').filter_map(|a| u32::from_str_radix(a.trim_start_matches("0x"), 16).ok()) {
            chip.set_breakpoint(address, true);
        }
    }
    let (start, end) = (Instant::now(), (milliseconds * 1e6) as u64);
    let mut out = std::io::stdout();
    while chip.now() < end {
        let until = chip.now() + std::env::var("STEP").ok().and_then(|s| s.parse().ok()).unwrap_or(5_000_000);
        let result = chip.run_until(&mut board, until);
        out.write_all(&chip.take_console()).map_err(|error| error.to_string())?;
        if let Err(reason) = result {
            if reason.starts_with("breakpoint") {
                let cores = [0, 1].map(|n| {
                    chip.cpu(n).map_or_else(String::new, |cpu| {
                        format!("{} cycles, a2 0x{:08x}, a10 0x{:08x}", cpu.cycles(), cpu.reg(2), cpu.reg(10))
                    })
                });
                println!("--- {} ns: {reason}; {}", chip.now(), cores.join("; "));
                peek(&mut chip);
                continue;
            }
            println!("\n--- stopped: {reason}");
            break;
        }
    }
    peek(&mut chip);
    if let Ok(path) = std::env::var("FLASH_OUT") {
        std::fs::write(path, chip.flash()).map_err(|error| error.to_string())?;
    }
    let (host, chip_time) = (start.elapsed().as_secs_f64(), chip.now() as f64 / 1e9);
    let mut status = chip.status();
    status["pins"] = serde_json::Value::Null;
    status["console"] = serde_json::Value::Null;
    let instructions = status["instructions"].as_f64().unwrap_or(0.0);
    println!("\n--- {status}");
    for finding in board.findings() {
        println!("--- {:?} {} x{}: {}", finding.severity, finding.kind.name(), finding.count, finding.message);
    }
    println!("--- {chip_time:.3} s in {host:.3} s: {:.2}x real time, {:.0} MIPS", chip_time / host, instructions / host / 1e6);
    Ok(())
}
