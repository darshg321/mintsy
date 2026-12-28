//! Runs any board and prints what its serial ports send to the computer, then the state of its parts and the findings:
//! `cargo run -p e2e --profile fast --example ports -- board.toml [seconds=5] [firmware=x.bin] [set=U3.temperature_c=31.5]
//! [set=SW1.closed=true@2.5] [show=U3] [times] [status] [fault]...`
//! A `firmware` replaces the program of the only processor, a setting may wait for its time in seconds, `show` prints the state
//! of a part at the end, `status` that of the processors, `times` puts the time in front of each line, and `i2c` prints what
//! goes over the I2C buses, with `-` where nobody answers.
use board::{Fabric, I2cKind, Ns, TraceEvent};
use kicad::{Source, load_board};
use machine::Machine;
use serde_json::Value;
use std::path::Path;
use std::time::Instant;

/// The I2C transfers since the last call, one per line: start in milliseconds, chip, and address with the bytes.
fn print_i2c(board: &mut Fabric, open: &mut Option<(Ns, String)>) {
    for event in board.take_trace() {
        let TraceEvent::I2c { ns, part, kind, byte, .. } = event else { continue };
        match kind {
            I2cKind::Start => {
                let line = open.get_or_insert_with(|| (ns, String::new()));
                let name = part.map_or("-", |part| board.part_name(part));
                line.1 += &format!(" [{name} {:02X} {}]", byte >> 1, if byte & 1 == 0 { "w" } else { "r" });
            }
            I2cKind::Write | I2cKind::Read => {
                if let Some((_, line)) = open {
                    *line += &format!(" {byte:02X}");
                }
            }
            I2cKind::Stop => {
                if let Some((from, line)) = open.take() {
                    println!("{:12.4} .. {:9.4} {line}", from as f64 / 1e6, ns as f64 / 1e6);
                }
            }
        }
    }
}

struct Setting {
    part: String,
    key: String,
    value: Value,
    /// Seconds after power-on.
    at: f64,
}

impl Setting {
    fn parse(text: &str) -> Result<Self, String> {
        let (rest, at) = text.rsplit_once('@').unwrap_or((text, "0"));
        let names = rest.split_once('=').and_then(|(name, value)| Some((name.split_once('.')?, value)));
        let (Some(((part, key), value)), Ok(at)) = (names, at.parse()) else { return Err(format!("not a setting: {text}")) };
        let value = serde_json::from_str(value).unwrap_or_else(|_| value.into());
        Ok(Self { part: part.to_owned(), key: key.to_owned(), value, at })
    }
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let file = args.next().ok_or("which board?")?;
    let (mut seconds, mut firmware, mut status, mut times, mut i2c) = (5.0, None, false, false, false);
    let (mut faults, mut settings, mut shown) = (Vec::new(), Vec::new(), Vec::new());
    for argument in args {
        match argument.split_once('=') {
            Some(("seconds", value)) => seconds = value.parse::<f64>().map_err(|error| error.to_string())?,
            Some(("firmware", value)) => firmware = Some(value.to_owned()),
            Some(("set", value)) => settings.push(Setting::parse(value)?),
            Some(("show", value)) => shown.push(value.to_owned()),
            _ if argument == "status" => status = true,
            _ if argument == "times" => times = true,
            _ if argument == "i2c" => i2c = true,
            _ => faults.push(argument),
        }
    }
    linked::register();
    let mut loaded = load_board(Path::new(&file), Source::Schematic, &faults).map_err(|error| format!("{error:#}"))?;
    if let (Some(firmware), [only]) = (firmware, &loaded.spec.processors[..]) {
        loaded.programs = vec![board::Program { processor: only.clone(), file: firmware.into(), ..board::Program::default() }];
    }
    let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs)?;
    let start = Instant::now();
    let ports = machine.ports().to_vec();
    let (mut trouble, mut transfer) = (None, None);
    machine.board().set_trace(i2c);
    let mut lines = vec![Vec::new(); ports.len()];
    while (machine.now() as f64) < seconds * 1e9 && trouble.is_none() {
        let now = machine.now() as f64 / 1e9;
        for Setting { part, key, value, .. } in settings.extract_if(.., |setting| setting.at <= now) {
            machine.board().set(&part, &key, &value).map_err(|error| format!("{part}.{key}: {error}"))?;
        }
        trouble = machine.run_for(10_000_000).err();
        if i2c {
            print_i2c(machine.board(), &mut transfer);
        }
        for ((part, index), line) in ports.iter().zip(&mut lines) {
            for byte in machine.serial(part, *index, |port| port.take()).unwrap_or_default() {
                line.push(byte);
                if byte == b'\n' {
                    let stamp = if times { format!("{now:8.2}  ") } else { String::new() };
                    print!("{stamp}{}", String::from_utf8_lossy(&std::mem::take(line)));
                }
            }
        }
    }
    for line in &lines {
        print!("{}", String::from_utf8_lossy(line));
    }
    let (simulated, real) = (machine.now() as f64 / 1e9, start.elapsed().as_secs_f64());
    println!("\n--- {simulated:.2} s in {real:.2} s: {:.2} x real time", simulated / real);
    if let Some(reason) = trouble {
        println!("stopped: {reason}");
    }
    if status {
        println!("{:#}", machine.status());
    }
    for part in &shown {
        println!("{part}: {:#}", machine.board().describe()["parts"][part]);
    }
    for finding in machine.board().findings() {
        println!("{:?} {}: {}", finding.severity, finding.brief(), finding.text());
    }
    Ok(())
}
