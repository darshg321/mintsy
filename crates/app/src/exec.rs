//! `boardsim exec`: a program on this computer, with the simulated board plugged in.
use crate::machine::load;
use board::{Finding, Severity};
use machine::Machine;
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use usb::Computer;
use usb::exec::Options;

/// Without `loads` the programs that the board file wants loaded over USB are left to the program.
pub fn run(path: &Path, faults: &[String], loads: bool, options: Options, words: Vec<OsString>) -> Result<ExitCode, String> {
    let loaded = load(path, faults)?;
    let mut machine = Machine::new(&loaded.spec, parts::model, &loaded.programs)?;
    if loads {
        usb::load_programs(&mut machine);
    }
    let references = loaded.spec.parts.iter().map(|part| part.reference.as_str());
    let shell = || std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
    let mut words = words.into_iter();
    let mut command = Command::new(words.next().unwrap_or_else(shell));
    command.args(words);
    let status = usb::exec::run(&mut machine, references, command, options, tell)?;
    for Finding { severity, message, .. } in machine.board().findings().iter().filter(|f| f.severity != Severity::Info) {
        let kind = if *severity == Severity::Error { "error" } else { "warning" };
        eprintln!("boardsim: {kind}: {message}");
    }
    // as a shell reports a program that a signal ended
    let code = status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
    Ok(ExitCode::from(code as u8))
}

fn tell(computer: &Computer) {
    let port_of = |part: &str| -> Vec<&str> {
        computer.ports().iter().filter(|port| port.ready && port.part == part).map(|port| port.path.as_str()).collect()
    };
    let mut nothing = true;
    for (_, part, device) in computer.devices() {
        nothing = false;
        let ports = port_of(part).join(" ");
        eprintln!("boardsim: {part} is {:04x}:{:04x} {} {ports}", device.vendor, device.product, device.name);
    }
    for port in computer.ports().iter().filter(|port| port.ready && port.device.is_none()) {
        nothing = false;
        eprintln!("boardsim: {} is {}", port.name, port.path);
    }
    if nothing {
        eprintln!("boardsim: this computer sees no USB device and no serial port on the board");
    }
}
