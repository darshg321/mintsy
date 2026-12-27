//! Runs the acceptance script on the Mini-Air and prints everything that was recorded.
//!
//! `cargo run --release -p e2e --example look -- file=boards/mini-air/straight-esc-cable.toml "swap U2.13 U2.14"`
//! `settings=<file>` types the CLI commands of that file instead of switching on the analog OSD.
use e2e::{Setup, cli_lines, run};

fn main() -> Result<(), String> {
    let mut setup = Setup::healthy();
    for argument in std::env::args().skip(1) {
        match argument.split_once('=') {
            Some(("file", file)) => setup.file = file.to_owned().leak(),
            Some(("settings", file)) => setup.settings = cli_lines(&std::fs::read_to_string(file).map_err(|e| e.to_string())?),
            _ => setup.faults.push(argument),
        }
    }
    println!("{}", run(&setup)?.page());
    Ok(())
}
