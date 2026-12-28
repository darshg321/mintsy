//! Runs a firmware on a chip of the library that has nothing but its supply, a crystal and a USB cable, to see how far it gets and
//! what it does not find. `cargo run --profile fast -p e2e --example chip -- stm32f40x firmware.bin [hse=8] [lse] [ms=3000] [pull=PB6,PB7] [LINE...]`
//!
//! In place of the entry stands a `board.toml` for a whole board, which may name another firmware than its own.
//!
//! A LINE goes to the serial port that the firmware makes over USB, one every 200 ms. What comes back is printed, and so is what
//! leaves the chip over any UART.
use board::{BoardSpec, Line, Ns, PartSpec, PinSpec, Program, SerialPort, TraceEvent};
use machine::Machine;
use serde_json::json;
use std::collections::BTreeMap;
use usb::Computer;

const MS: Ns = 1_000_000;

fn part(reference: &str, model: &str, pins: &[(&str, &str)]) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    PartSpec { reference: reference.into(), model: model.into(), pins: pins.iter().map(pin).collect(), ..PartSpec::default() }
}

fn main() -> Result<(), String> {
    let mut words = std::env::args().skip(1);
    let (Some(entry), Some(firmware)) = (words.next(), words.next()) else {
        return Err("usage: chip ENTRY FIRMWARE [LINE...]".into());
    };
    let (mut hse, mut lse, mut ms, mut pulls, mut lines) = (8.0, false, 3000, Vec::new(), Vec::new());
    for word in words {
        match word.split_once('=') {
            Some(("hse", mhz)) => hse = mhz.parse::<f64>().map_err(|e| e.to_string())?,
            Some(("ms", time)) => ms = time.parse::<u64>().map_err(|e| e.to_string())?,
            Some(("pull", pads)) => pulls = pads.split(',').map(str::to_owned).collect(),
            _ if word == "lse" => lse = true,
            _ => lines.push(word),
        }
    }
    linked::register();
    if entry.ends_with(".toml") {
        let loaded = kicad::load_board(entry.as_ref(), kicad::Source::Schematic, &[]).map_err(|e| format!("{e:#}"))?;
        let processors: Vec<&str> = loaded.spec.processors.iter().map(String::as_str).collect();
        println!("processors: {processors:?}");
        let mut programs = loaded.programs;
        if let Some(program) = programs.first_mut().filter(|_| firmware != "-") {
            program.file = firmware.into();
        }
        return run(&loaded.spec, &programs, ms, lines);
    }
    let library = library::Library::built_in()?;
    if let Some(problem) = library.problems().find(|problem| problem.file.contains(&entry)) {
        return Err(format!("{}: {}", problem.file, problem.message));
    }
    let entry = library.entry(&entry).ok_or("no such entry")?;
    let mut pins: Vec<(String, String)> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for role in entry.package.iter().flat_map(|package| package.pads.values()).filter(|role| seen.insert(*role)) {
        let net = match role.as_str() {
            "VDD" | "VDDA" | "VBAT" | "VREF+" => "+3V3",
            "VSS" | "VSSA" | "VREF-" | "BOOT0" => "GND",
            other => other,
        };
        pins.push((role.clone(), net.to_owned()));
    }
    let pins: Vec<(&str, &str)> = pins.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let mut chip = part("U1", &entry.model, &pins);
    chip.params = entry.defaults();
    let mut battery = part("BAT1", "Battery", &[("POS", "+3V3"), ("NEG", "GND")]);
    battery.params.insert("volts".into(), json!(3.3));
    let host = [("VBUS", "VBUS"), ("DP", "PA12"), ("DM", "PA11"), ("GND", "GND")];
    let mut parts = vec![chip, battery, PartSpec { external: true, ..part("PC1", "UsbHost", &host) }];
    let osc = if pins.iter().any(|(role, _)| *role == "PH0") { ("PH0", "PH1") } else { ("PF0", "PF1") };
    let osc = if pins.iter().any(|(role, _)| *role == "PD0") && !pins.iter().any(|(role, _)| *role == osc.0) {
        ("PD0", "PD1")
    } else {
        osc
    };
    for (reference, hertz, pads, on) in [("X1", hse * 1e6, osc, hse > 0.0), ("X2", 32_768.0, ("PC14", "PC15"), lse)] {
        if on {
            let mut crystal = part(reference, "Crystal", &[("OSC1", pads.0), ("OSC2", pads.1)]);
            crystal.params.insert("hz".into(), json!(hertz));
            parts.push(crystal);
        }
    }
    for name in ["VCAP_1", "VCAP_2"].into_iter().filter(|name| pins.iter().any(|(role, _)| role == name)) {
        let mut capacitor = part(&format!("C{name}"), "Capacitor", &[("1", name), ("2", "GND")]);
        capacitor.params.insert("farads".into(), json!(2.2e-6));
        parts.push(capacitor);
    }
    for pad in &pulls {
        let mut pull = part(&format!("R{pad}"), "Resistor", &[("1", "+3V3"), ("2", pad)]);
        pull.params.insert("ohms".into(), json!(4700.0));
        parts.push(pull);
    }
    let mut nets: Vec<String> = parts.iter().flat_map(|p| p.pins.iter().filter_map(|p| p.net.clone())).collect();
    nets.sort();
    nets.dedup();
    let spec = BoardSpec { name: "chip".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    let program = Program { processor: "U1".into(), file: firmware.into(), ..Program::default() };
    run(&spec, &[program], ms, lines)
}

fn run(spec: &BoardSpec, programs: &[Program], ms: u64, lines: Vec<String>) -> Result<(), String> {
    let mut machine = Machine::new(spec, linked::model, programs)?;
    machine.board().set_trace(true);
    let mut computer = Computer::new(&mut machine, spec.processors.iter().map(String::as_str));

    let (mut told, mut opened, mut lines) = (0, None, lines.into_iter());
    let mut uarts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let began = std::time::Instant::now();
    let mut places: BTreeMap<(u64, u64), u32> = BTreeMap::new();
    for tick in 1..=ms / 10 {
        let outcome = computer.run_for(&mut machine, 10 * MS);
        let state = &machine.status()[spec.processors[0].as_str()]["registers"];
        *places.entry((state[14].as_u64().unwrap_or(0), state[15].as_u64().unwrap_or(0))).or_default() +=
            u32::from(tick * 2 > ms / 10);
        for event in machine.board().take_trace() {
            if let TraceEvent::Serial { net, byte, .. } = event {
                let name = format!("{} at {} baud", machine.board().net_name(net), byte.baud);
                uarts.entry(name).or_default().push(byte.value);
            }
        }
        let findings: Vec<String> =
            machine.board().findings().iter().skip(told).map(|f| format!("{:?} {}: {}", f.severity, f.code, f.message)).collect();
        told += findings.len();
        findings.iter().for_each(|text| println!("[{:>6} ms] {text}", tick * 10));
        if let Err(why) = outcome {
            println!("[{:>6} ms] stopped: {why}", tick * 10);
            break;
        }
        if opened.is_none()
            && let Some(port) = computer.ports().iter().position(|port| port.ready)
        {
            println!("[{:>6} ms] port {}", tick * 10, computer.port(port).ok_or("port")?.name());
            computer.port(port).ok_or("port")?.configure(Line { baud: 115_200, dtr: true, rts: true });
            opened = Some((port, tick));
        }
        if let Some((port, since)) = opened
            && let Some(port) = computer.port(port)
        {
            let heard = port.take();
            if !heard.is_empty() {
                println!("[{:>6} ms] {}", tick * 10, String::from_utf8_lossy(&heard).trim_end().replace('\n', "\n            "));
            }
            if (tick - since) % 20 == 10
                && let Some(line) = lines.next()
            {
                println!("[{:>6} ms] > {line}", tick * 10);
                port.send(format!("{line}\n").as_bytes());
            }
        }
    }
    for (name, bytes) in uarts {
        println!("{name}: {} bytes: {}", bytes.len(), String::from_utf8_lossy(&bytes[..bytes.len().min(300)]).escape_debug());
    }
    let mut places: Vec<_> = places.into_iter().collect();
    places.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let shown: Vec<String> = places.iter().take(6).map(|((lr, pc), count)| format!("{count}x {pc:x} from {lr:x}")).collect();
    println!("called in the second half: {}", shown.join(", "));
    let all = machine.status();
    let status = &all[spec.processors.first().ok_or("no processor")?.as_str()];
    let brief = ["state", "clock", "hclk_hz", "resets", "usb", "flash"].map(|key| format!("{key} {}", status[key]));
    println!(
        "{}\npc {:#x}, {:.2}x real time",
        brief.join(", "),
        status["pc"].as_u64().unwrap_or(0),
        ms as f64 / 1e3 / began.elapsed().as_secs_f64()
    );
    println!("pads {}", status["pins"]);
    for part in spec.parts.iter().filter(|part| part.model == "UsbHost") {
        for pin in part.pins.iter().filter_map(|pin| Some((pin.name.as_str(), pin.net.as_deref()?))) {
            let board = machine.board();
            let id = board.part(&part.reference).and_then(|part| board.pin_of(part, pin.0));
            let volts = id.and_then(|id| board.volts(id));
            println!("{} {} on {}: {volts:.2?} V", part.reference, pin.0, pin.1);
        }
    }
    Ok(())
}
