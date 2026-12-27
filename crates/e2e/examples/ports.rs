//! Runs any board and prints what its serial ports send to the computer, then the state of its parts and what BoardSim found:
//! `cargo run -p e2e --profile fast --example ports -- board.toml [seconds=5] [firmware=x.bin] [set=U3.temperature_c=31.5] [fault]...`
//! A `firmware` replaces the program of the only processor. `status` as an argument prints the state of the processors too.
use kicad::{Source, load_board};
use machine::Machine;
use std::io::Write as _;
use std::path::Path;
use std::time::Instant;

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let file = args.next().ok_or("which board?")?;
    let (mut seconds, mut firmware, mut faults, mut settings, mut status) = (5.0, None, Vec::new(), Vec::new(), false);
    for argument in args {
        match argument.split_once('=') {
            Some(("seconds", value)) => seconds = value.parse::<f64>().map_err(|error| error.to_string())?,
            Some(("firmware", value)) => firmware = Some(value.to_owned()),
            Some(("set", value)) => settings.push(value.to_owned()),
            _ if argument == "status" => status = true,
            _ => faults.push(argument),
        }
    }
    let mut loaded = load_board(Path::new(&file), Source::Schematic, &faults).map_err(|error| format!("{error:#}"))?;
    if let (Some(firmware), [only]) = (firmware, &loaded.spec.processors[..]) {
        loaded.programs = vec![board::Program { processor: only.clone(), file: firmware.into(), ..board::Program::default() }];
    }
    let mut machine = Machine::new(&loaded.spec, parts::model, &loaded.programs)?;
    for setting in &settings {
        let mut words = setting.splitn(2, '=');
        let (Some((part, key)), Some(text)) = (words.next().and_then(|name| name.split_once('.')), words.next()) else {
            return Err(format!("not a setting: {setting}"));
        };
        let value = serde_json::from_str(text).unwrap_or_else(|_| text.into());
        machine.board().set(part, key, &value).map_err(|error| format!("{setting}: {error}"))?;
    }
    let (start, mut out) = (Instant::now(), std::io::stdout());
    let ports = machine.ports().to_vec();
    let mut trouble = None;
    while (machine.now() as f64) < seconds * 1e9 && trouble.is_none() {
        trouble = machine.run_for(10_000_000).err();
        for (part, index) in &ports {
            let bytes = machine.serial(part, *index, |port| port.take()).unwrap_or_default();
            out.write_all(&bytes).and_then(|()| out.flush()).map_err(|error| error.to_string())?;
        }
    }
    let (simulated, real) = (machine.now() as f64 / 1e9, start.elapsed().as_secs_f64());
    println!("\n--- {simulated:.2} s in {real:.2} s: {:.2} x real time", simulated / real);
    if let Some(reason) = trouble {
        println!("stopped: {reason}");
    }
    if status {
        println!("{:#}", machine.status());
    }
    for finding in machine.board().findings() {
        println!("{:?} {}: {}", finding.severity, finding.code, finding.message);
    }
    Ok(())
}
