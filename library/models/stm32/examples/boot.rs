//! Boots a real firmware on a minimal board and prints how far it gets.
//!
//! `cargo run --release -p stm32 --example boot -- <firmware.hex | board.toml> [firmware.elf] [milliseconds]`
//!
//! With a firmware file the board is only the supply, an 8 MHz crystal and an ICM-42688-P stand-in on the pads the
//! Mini-Air uses. With a `board.toml` it is the real netlist with the real chip models. The ELF is optional and
//! only names the addresses. `trace=U6` prints the first bytes on the wire to and from one chip,
//! `fault="cut U2.1"` (repeatable) breaks the real board first, see DESIGN.md for the syntax.
use board::{BoardSpec, Ctx, Fabric, ModelFactory, Ns, Part, PartSpec, PinId, PinSpec, Processor, SpiTarget, TraceEvent};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
use stm32::{Chip, Firmware, Stm32};

/// The chip and the board it is on.
struct Machine {
    chip: Stm32,
    board: Box<Fabric>,
}

impl Machine {
    fn new(spec: &BoardSpec, models: ModelFactory, firmware: &Firmware) -> Result<Self, String> {
        let mut board = Box::new(Fabric::new(spec, models)?);
        let part = *board.processors().first().ok_or("the board has no microcontroller")?;
        let mut params = spec.parts[part.0 as usize].params.clone();
        if !params.contains_key("chip") {
            linked::register();
            params.extend(library()?.entry("stm32f40x").ok_or("no entry stm32f40x")?.defaults());
        }
        Ok(Self { chip: Stm32::new(Chip::new(&params)?, &mut board, part, Some(firmware))?, board })
    }
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        let until = self.chip.now() + ns;
        self.chip.run_until(&mut self.board, until)
    }
    fn board(&mut self) -> &mut Fabric {
        &mut self.board
    }
}

impl std::ops::Deref for Machine {
    type Target = Stm32;
    fn deref(&self) -> &Stm32 {
        &self.chip
    }
}
impl std::ops::DerefMut for Machine {
    fn deref_mut(&mut self) -> &mut Stm32 {
        &mut self.chip
    }
}

fn part(reference: &str, model: &str, params: &Value, pins: &[(&str, &str)]) -> PartSpec {
    let pins = pins
        .iter()
        .enumerate()
        .map(|(n, (name, net))| PinSpec { number: (n + 1).to_string(), name: (*name).into(), net: Some((*net).into()) })
        .collect();
    let params = params.as_object().cloned().unwrap_or_default();
    PartSpec { reference: reference.into(), model: model.into(), params, pins, ..PartSpec::default() }
}

fn library() -> Result<&'static library::Library, String> {
    let library = library::Library::built_in()?;
    match library.problems().find(|problem| problem.file.contains("stm32")) {
        Some(problem) => Err(format!("{}: {}", problem.file, problem.message)),
        None => Ok(library),
    }
}

fn board() -> BoardSpec {
    let mut mcu: Vec<(String, String)> = Vec::new();
    let mut wire = |pin: &str, net: &str| mcu.push((pin.into(), net.into()));
    for (port, count) in [('A', 16), ('B', 16), ('C', 16)] {
        for n in 0..count {
            let pad = format!("P{port}{n}");
            let net = match pad.as_str() {
                "PA4" => "ICM_CS",
                "PA5" => "ICM_SCK",
                "PA6" => "ICM_SDO",
                "PA7" => "ICM_SDI",
                "PC4" => "ICM_INT1",
                "PA11" => "USB_DM",
                "PA12" => "USB_DP",
                _ => pad.as_str(),
            };
            wire(&pad, net);
        }
    }
    for (pin, net) in [("PD2", "PD2"), ("PH0", "OSC_IN"), ("PH1", "OSC_OUT"), ("BOOT0", "GND"), ("NRST", "NRST")] {
        wire(pin, net);
    }
    for pin in ["VDD", "VDD", "VDD", "VDD", "VDDA", "VBAT"] {
        wire(pin, "+3V3");
    }
    for pin in ["VSS", "VSS", "VSSA"] {
        wire(pin, "GND");
    }
    let mcu: Vec<(&str, &str)> = mcu.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let parts = vec![
        part("U4", "STM32", &json!({}), &mcu),
        part("X3", "Crystal", &json!({ "hz": 8e6 }), &[("OSC1", "OSC_IN"), ("OSC2", "OSC_OUT")]),
        part("PS1", "Supply", &json!({}), &[("OUT", "+3V3"), ("GND", "GND")]),
        part("PC1", "UsbHost", &json!({}), &[("DP", "USB_DP"), ("DM", "USB_DM")]),
        part("R19", "Resistor", &json!({ "ohms": 2200.0 }), &[("1", "PB10"), ("2", "+3V3")]),
        part("R20", "Resistor", &json!({ "ohms": 2200.0 }), &[("1", "PB11"), ("2", "+3V3")]),
        part(
            "U2",
            "Gyro",
            &json!({}),
            &[("CS", "ICM_CS"), ("SCLK", "ICM_SCK"), ("SDI", "ICM_SDI"), ("SDO", "ICM_SDO"), ("INT1", "ICM_INT1")],
        ),
    ];
    let mut nets: Vec<String> = parts.iter().flat_map(|p| p.pins.iter().filter_map(|p| p.net.clone())).collect();
    nets.sort();
    nets.dedup();
    BoardSpec { name: "boot".into(), processors: vec!["U4".into()], nets, parts, faults: Vec::new() }
}

fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    match spec.model.as_str() {
        "Supply" => Some(Box::new(Supply)),
        "Gyro" => Some(Box::new(Gyro::default())),
        "UsbHost" => Some(Box::new(Host)),
        _ => None,
    }
}

/// The port of a PC. The USB core in `stm32` only wants to know that it is wired up and switched on, which the
/// pull-downs show.
struct Host;
impl Part for Host {
    fn start(&mut self, ctx: &mut Ctx) {
        for pin in ["DP", "DM"].map(|n| ctx.pin(n)).into_iter().flatten() {
            ctx.drive(pin, 0.0, 15e3);
        }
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

/// Just enough of an ICM-42688-P: `WHO_AM_I`, writable registers and a data-ready pulse at 8 kHz.
#[derive(Default)]
struct Gyro {
    pins: Vec<PinId>,
    registers: BTreeMap<u8, u8>,
    address: Option<u8>,
}
impl Gyro {
    const PERIOD: u64 = 125_000;
}
impl Part for Gyro {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["CS", "SCLK", "SDI", "SDO", "INT1"].iter().filter_map(|n| ctx.pin(n)).collect();
        self.registers.insert(0x75, 0x47);
        if let Some(int) = self.pins.get(4) {
            ctx.drive_logic(*int, false);
        }
        ctx.after(Self::PERIOD, 1);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        let running = self.registers.get(&0x4E).is_some_and(|power| power & 0x0C != 0);
        if token == 1 {
            ctx.after(Self::PERIOD, 1);
            if running {
                ctx.drive_logic(self.pins[4], true);
                ctx.after(8_000, 0);
            }
        } else {
            ctx.drive_logic(self.pins[4], false);
        }
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        Some(self)
    }
}
impl SpiTarget for Gyro {
    fn pins(&self) -> [PinId; 4] {
        [self.pins[0], self.pins[1], self.pins[2], self.pins[3]]
    }
    fn max_hz(&self) -> u32 {
        24_000_000
    }
    fn supports_mode(&self, mode: u8) -> bool {
        matches!(mode, 0 | 3)
    }
    fn select(&mut self, _ctx: &mut Ctx, _selected: bool) {
        self.address = None;
    }
    fn exchange(&mut self, _ctx: &mut Ctx, mosi: u8) -> u8 {
        let Some(address) = self.address else {
            self.address = Some(mosi);
            return 0xFF;
        };
        let register = address & 0x7F;
        self.address = Some(address & 0x80 | register.wrapping_add(1) & 0x7F);
        if address & 0x80 != 0 {
            // accelerometer Z reads 1 g at the default +-16 g range
            return self.registers.get(&register).copied().unwrap_or(if register == 0x23 { 0x08 } else { 0 });
        }
        self.registers.insert(register, mosi);
        0
    }
}

/// Return addresses lying on the stack, innermost first. A guess: old frames may show up too.
fn callers(machine: &Machine, names: &Firmware) -> Vec<String> {
    let top = machine.cpu().reg(13);
    let stack = (0..160).filter_map(|n| machine.memory().read_u32(top + n * 4).ok());
    std::iter::once(machine.cpu().reg(14))
        .chain(stack)
        .filter(|value| value & 1 == 1)
        .filter(|value| follows_a_call(machine, value & !1))
        .filter_map(|value| match names.symbol(value & !1) {
            _ if names.symbols.is_empty() => Some(format!("0x{:08x}", value & !1)),
            symbol => symbol.filter(|(_, offset)| *offset > 0).map(|(name, offset)| format!("{name}+0x{offset:x}")),
        })
        .take(12)
        .collect()
}

/// BL or BLX in front of this address.
fn follows_a_call(machine: &Machine, address: u32) -> bool {
    let half = |at: u32| machine.memory().read_u16(at).unwrap_or(0);
    let long = half(address.wrapping_sub(4)) & 0xF800 == 0xF000 && half(address.wrapping_sub(2)) & 0xD000 == 0xD000;
    long || half(address.wrapping_sub(2)) & 0xFF87 == 0x4780
}

/// The first bytes one chip exchanges, `mosi/miso` in hexadecimal.
struct Wiretap {
    chip: String,
    left: usize,
}
impl Wiretap {
    fn listen(&mut self, machine: &mut Machine) {
        if self.chip.is_empty() {
            return;
        }
        let board = machine.board();
        for event in board.take_trace() {
            let (ns, part, text) = match event {
                TraceEvent::Spi { ns, part, mosi, miso, .. } => (ns, Some(part), format!("{mosi:02x}/{miso:02x}")),
                TraceEvent::I2c { ns, part, kind, byte, .. } => (ns, part, format!("{kind:?} {byte:02x}")),
                _ => continue,
            };
            if self.left > 0 && part.is_some_and(|p| board.part_name(p) == self.chip) {
                self.left -= 1;
                println!("{:>12.3} us  {}  {text}", ns as f64 / 1000.0, self.chip);
            }
        }
    }
}

fn main() -> Result<(), String> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let first = Path::new(arguments.first().ok_or("usage: boot <firmware.hex | board.toml> [firmware.elf] [milliseconds]")?);
    let faults: Vec<String> = arguments.iter().filter_map(|a| a.strip_prefix("fault=")).map(str::to_owned).collect();
    let (spec, factory, image): (BoardSpec, ModelFactory, PathBuf) = if first.extension().is_some_and(|e| e == "toml") {
        linked::register();
        let loaded = kicad::load_board(first, kicad::Source::Schematic, &faults).map_err(|e| format!("{e:#}"))?;
        let program = loaded.programs.into_iter().next().ok_or("board.toml names no firmware")?;
        (loaded.spec, linked::model, program.file)
    } else {
        (board(), models, first.to_path_buf())
    };
    let firmware = Firmware::load(&image)?;
    let names = match arguments.iter().find(|a| Path::new(a).extension().is_some_and(|e| e == "elf")) {
        Some(path) => Firmware::load(Path::new(path))?,
        None => Firmware::default(),
    };
    let total: u64 = arguments.iter().find_map(|a| a.parse().ok()).unwrap_or(3000);
    let place = |pc: u32| match names.symbol(pc) {
        Some((name, offset)) => format!("{name}+0x{offset:x}"),
        None => format!("0x{pc:08X}"),
    };

    let mut machine = Machine::new(&spec, factory, &firmware)?;
    let chip = arguments.iter().find_map(|a| a.strip_prefix("trace=")).unwrap_or_default().to_owned();
    machine.board().set_trace(!chip.is_empty());
    let mut wiretap = Wiretap { chip, left: 60 };
    println!(
        "{}: {} segments, {} bytes",
        firmware.name,
        firmware.segments.len(),
        firmware.segments.iter().map(|s| s.1.len()).sum::<usize>()
    );
    let began = Instant::now();
    let step = (total / 30).max(1);
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    let (mut resets, mut findings) = (0, 0);
    let mut last = (Instant::now(), 0);
    for ms in 1..=total {
        // Uneven samples make a rough profile that does not beat with the 8 kHz gyro.
        while machine.now() < ms * 1_000_000 {
            let result = machine.run_for(97_003);
            let pc = machine.cpu().pc();
            *seen.entry(names.symbol(pc).map_or_else(|| place(pc), |(name, _)| name.to_owned())).or_default() += 1;
            if let Err(reason) = result {
                println!("stopped after {ms} ms at {}: {reason}", place(pc));
                println!("{:#}", machine.status());
                return Err(reason);
            }
        }
        wiretap.listen(&mut machine);
        if machine.resets() != resets {
            resets = machine.resets();
            println!("{ms:>6} ms  reset number {resets}");
        }
        for finding in machine.board().findings().iter().skip(findings) {
            println!("{ms:>6} ms  {:?} {}: {}", finding.severity, finding.kind.name(), finding.message);
        }
        findings = machine.board().findings().len();
        if ms % step == 0 {
            let (instructions, now) = (machine.cpu().instructions(), Instant::now());
            let mips = (instructions - last.1) as f64 / now.duration_since(last.0).as_secs_f64() / 1e6;
            last = (now, instructions);
            println!("{ms:>6} ms  [{ms}/{total}]  {mips:>6.1} MIPS  at {}", place(machine.cpu().pc()));
        }
    }
    let wall = began.elapsed().as_secs_f64();
    let samples: u32 = seen.values().sum();
    println!("simulated {total} ms in {:.0} ms of wall time: {:.2}x real time", wall * 1000.0, total as f64 / 1000.0 / wall);
    let mut profile: Vec<_> = seen.into_iter().collect();
    profile.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    for (name, count) in profile.iter().take(25) {
        println!("{:>5.1} %  {name}", f64::from(*count) * 100.0 / f64::from(samples));
    }
    if !wiretap.chip.is_empty() {
        println!("{:#}", machine.board().describe()["parts"][&wiretap.chip]);
    }
    println!("callers: {}\nlast fault: {:?}", callers(&machine, &names).join(" < "), machine.cpu().last_fault());
    println!("{:#}", machine.status());
    Ok(())
}
