//! Runs a board for a while and says what came out, so that this program can be compared with the installed one.
use host::time::Instant;
use machine::Machine;
use std::path::Path;

/// What a run gave. `sum` is the same whenever the board has done the same.
#[derive(Debug, Clone)]
pub struct Trial {
    pub sum: u64,
    /// States of all processors, and the findings.
    pub text: String,
    /// Seconds from the files to a board that is switched on.
    pub ready: f64,
    /// Seconds of the run.
    pub took: f64,
}

/// Runs the board at `path` for `ms`.
pub fn run(path: &str, ms: u64) -> Result<Trial, String> {
    let start = Instant::now();
    // with the faults that the board file names, as a session has them
    let faults = kicad::Harness::load(Path::new(path)).map(|harness| harness.state.faults).unwrap_or_default();
    let loaded = kicad::load_board(Path::new(path), kicad::Source::Schematic, &faults).map_err(|error| format!("{error:#}"))?;
    let mut machine = Machine::new(&loaded.spec, parts::model, &loaded.programs)?;
    if let Some(copper) = circuit::lay(&loaded, machine.board()) {
        copper.wait(|| true);
    }
    // as a session does it: some boards get their program through a USB chip, and would otherwise run without it
    usb::load_programs(&mut machine);
    let ready = start.elapsed().as_secs_f64();
    let start = Instant::now();
    let end = machine.run_for(ms * 1_000_000);
    let took = start.elapsed().as_secs_f64();
    let text = format!("{} {:?} {end:?}", machine.status(), machine.board().findings());
    let sum = text.bytes().fold(0xCBF2_9CE4_8422_2325_u64, |sum, byte| (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3));
    Ok(Trial { sum, text, ready, took })
}
