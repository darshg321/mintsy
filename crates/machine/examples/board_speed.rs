//! How fast whole boards run, with models from files as in the program itself, or linked in:
//! `cargo run --profile fast -p machine --example board_speed -- [--linked] [--copper] [--ms N] [--program PART FILE] board.toml`.
//! Wires are ideal without `--copper`.
//! Prints processor time, which other programs disturb less than time on the wall, and a number that is the same whenever
//! the board has done the same.
use board::{Finding, Program};
use machine::Machine;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Seconds that this thread has run, or wall-clock time where Linux does not tell.
fn worked(since: Instant) -> f64 {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    let ns = text.split(' ').next().and_then(|t| t.parse::<f64>().ok());
    ns.map_or_else(|| since.elapsed().as_secs_f64(), |ns| ns / 1e9)
}

fn main() -> Result<(), String> {
    let (mut linked, mut copper, mut ms, mut programs, mut board) = (false, false, 3_000, Vec::new(), None);
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let mut next = || arguments.next().ok_or(format!("{argument} needs a value"));
        match argument.as_str() {
            "--linked" => linked = true,
            "--copper" => copper = true,
            "--ms" => ms = next()?.parse().map_err(|error| format!("--ms: {error}"))?,
            "--program" => {
                programs.push(Program { processor: next()?, file: PathBuf::from(next()?), ..Program::default() });
            }
            _ => board = Some(argument),
        }
    }
    let board = board.ok_or("which board.toml?")?;
    if linked {
        linked::register();
    }
    let load = || kicad::load_board(Path::new(&board), kicad::Source::Schematic, &[]).map_err(|error| format!("{error:#}"));
    let mut start = Instant::now();
    let mut loaded = load()?;
    if !loader::unbuilt().is_empty() {
        for model in loader::build(&loader::unbuilt(), &mut |_| ()) {
            model.result.map_err(|error| format!("{}: {error}", model.name))?;
        }
        start = Instant::now();
        loaded = load()?;
    }
    if programs.is_empty() {
        programs.clone_from(&loaded.programs);
    }
    let read = start.elapsed();
    let mut machine = Machine::new(&loaded.spec, parts::model, &programs)?;
    if copper {
        circuit::lay(&loaded, machine.board());
    }
    usb::load_programs(&mut machine);
    let ready = start.elapsed();
    let before = worked(start);
    let end = machine.run_for(ms * 1_000_000);
    let seconds = worked(start) - before;
    // the numbers of older versions, which had no field `about`, are to stay comparable
    let findings = machine.board().findings().iter().map(|finding| Finding { about: None, ..finding.clone() });
    let findings = format!("{:?}", findings.collect::<Vec<_>>()).replace(", about: None", "");
    let text = format!("{} {findings} {end:?}", machine.status());
    let sum = text.bytes().fold(0xCBF2_9CE4_8422_2325_u64, |sum, byte| (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3));
    println!(
        "{board}: read in {read:.0?}, ready in {ready:.0?}, {ms} ms in {seconds:.3} s = {:.3} times real time, result {sum:016x}",
        ms as f64 / 1e3 / seconds
    );
    if std::env::var_os("SPEED_STATE").is_some() {
        println!("{text}");
    }
    Ok(())
}
