//! A real program on this computer, with a simulated board plugged in: a flasher, a terminal program, a test script.
use super::look::{brief_state, listed, plan};
use crate::args::Args;
use crate::session::seconds;
use crate::world::World;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus, Stdio};
use usb::Computer;
use usb::exec::Options;

type Result<T = Value> = std::result::Result<T, String>;

/// Bytes of its output that come back, the last ones.
const OUTPUT: u64 = 32 * 1024;

fn launch(
    args: &Args,
    redirect: impl FnOnce(&mut Command) -> Result<()>,
    tell: impl FnOnce(&Computer),
) -> Result<(World, ExitStatus)> {
    let mut world = World::unloaded(plan(args))?;
    if !args.flag("blank") {
        usb::load_programs(&mut world.machine);
    }
    let mut words = args.texts("program").into_iter();
    let mut command = Command::new(words.next().ok_or("which program?")?);
    command.args(words);
    redirect(&mut command)?;
    let options = Options { after: args.nanoseconds("after")?.unwrap_or(1_000_000_000), real_time: args.flag("real_time") };
    let references: Vec<String> = world.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect();
    let status = usb::exec::run(&mut world.machine, references.iter().map(String::as_str), command, options, tell)?;
    Ok((world, status))
}

/// As a shell reports it, also for a program that a signal ended.
fn code(status: ExitStatus) -> i32 {
    status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

/// Nobody watches: what the program prints is part of the result.
pub fn run(args: &Args) -> Result {
    let failed = |error: std::io::Error| format!("cannot keep the output of the program: {error}");
    let path = std::env::temp_dir().join(format!("boardsim-exec-{}-{:?}.txt", std::process::id(), std::thread::current().id()));
    let mut file = File::options().create(true).truncate(true).write(true).read(true).open(&path).map_err(failed)?;
    let _ = std::fs::remove_file(&path); // it lives on until it is closed
    let output = file.try_clone().map_err(failed)?;
    let errors = file.try_clone().map_err(failed)?;
    let redirect = |command: &mut Command| {
        command.stdin(Stdio::null()).stdout(output).stderr(errors);
        Ok(())
    };
    let (mut world, status) = launch(args, redirect, |_| ())?;
    let length = file.metadata().map_err(failed)?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(OUTPUT))).map_err(failed)?;
    let mut text = Vec::new();
    file.read_to_end(&mut text).map_err(failed)?;
    let describe = world.board().describe();
    Ok(json!({
        "exit_code": code(status), "output": String::from_utf8_lossy(&text), "seconds": seconds(world.now()),
        "state": brief_state(&mut world, &describe),
        "findings": listed(&world.findings(), false),
    }))
}

/// In a terminal: the program has it for itself. Returns its exit code.
pub fn attended(args: &Args) -> Result<i32> {
    let (mut world, status) = launch(args, |_| Ok(()), tell)?;
    for finding in listed(&world.findings(), false) {
        eprintln!(
            "boardsim: {}: {}",
            finding["severity"].as_str().unwrap_or_default(),
            finding["message"].as_str().unwrap_or_default()
        );
    }
    Ok(code(status))
}

fn tell(computer: &Computer) {
    let ports = |part: &str| -> Vec<&str> {
        computer.ports().iter().filter(|port| port.ready && port.part == part).map(|port| port.path.as_str()).collect()
    };
    let mut nothing = true;
    for (_, part, device) in computer.devices() {
        nothing = false;
        eprintln!("boardsim: {part} is {:04x}:{:04x} {} {}", device.vendor, device.product, device.name, ports(part).join(" "));
    }
    for port in computer.ports().iter().filter(|port| port.ready && port.device.is_none()) {
        nothing = false;
        eprintln!("boardsim: {} is {}", port.name, port.path);
    }
    if nothing {
        eprintln!("boardsim: this computer sees no USB device and no serial port on the board");
    }
}
