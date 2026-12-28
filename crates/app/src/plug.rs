//! `boardsim plug`: the USB devices of a running board as devices of this computer. `boardsim setup usb`: what that needs.
use crate::machine::load;
use board::Severity;
use machine::Machine;
use std::path::Path;
use std::process::{Command, ExitCode};
use usb::vhci::{Cables, Connection, Hub, serve, setup};

/// Runs until it is stopped. The devices leave with it.
pub fn run(path: &Path, faults: &[String]) -> Result<ExitCode, String> {
    let hub = Hub::open()?;
    let loaded = load(path, faults)?;
    let mut machine = Machine::new(&loaded.spec, parts::model, &loaded.programs)?;
    usb::load_programs(&mut machine);
    let references = loaded.spec.parts.iter().map(|part| part.reference.as_str());
    let mut cables = Cables::new(hub, &mut machine, references);
    let mut shown: Vec<Connection> = Vec::new();
    let mut reported = 0;
    loop {
        serve(&mut machine, &mut cables, 200_000_000);
        let connections = cables.connections();
        for connection in connections.iter().filter(|connection| !shown.contains(connection)) {
            let Connection { reference, plugged, files, trouble } = connection;
            let files: Vec<String> = files.iter().map(|file| file.display().to_string()).collect();
            match trouble {
                Some(trouble) => println!("{reference} cannot be plugged in: {trouble}"),
                None if *plugged => println!("{reference} is plugged in: {}", files.join(" ")),
                None => println!("{reference} is not on the bus"),
            }
        }
        shown = connections;
        let findings = machine.board().findings();
        for finding in findings.iter().skip(reported).filter(|finding| finding.severity != Severity::Info) {
            println!("{}", finding.message);
        }
        reported = findings.len();
    }
}

/// Prints the commands; it is for the user to run them.
pub fn print_setup() -> Result<ExitCode, String> {
    let group = Command::new("id").arg("-gn").output().map_err(|error| format!("cannot ask for your group: {error}"))?;
    let group = String::from_utf8_lossy(&group.stdout).trim().to_owned();
    let setup = setup(&group);
    println!("# BoardSim plugs the USB devices of a board into this computer through a virtual USB port of the Linux kernel.");
    println!("# An administrator allows that once. BoardSim does not run these commands itself.");
    for (why, command) in setup.steps {
        println!("\n# {why}\n{command}");
    }
    println!("\n# To undo all of it:");
    for line in setup.undo.lines() {
        println!("#   {line}");
    }
    println!();
    match Hub::open() {
        Ok(_) => println!("# On this computer it is done already."),
        Err(missing) => println!("# Now: {missing}"),
    }
    Ok(ExitCode::SUCCESS)
}
