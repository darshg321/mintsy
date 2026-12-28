//! A powered board on the table.
use crate::Port;
use board::{BoardSpec, Finding, Kind, Ns};
use kicad::{Loaded, Source, load_board};
use machine::Machine;
use msp::Client;
use serde_json::Value;
use std::path::{Path, PathBuf};
use usb::Computer;

/// What is done to the board before it gets power.
#[derive(Debug, Clone, Default)]
pub struct Setup {
    /// Harness file, seen from the workspace.
    pub file: &'static str,
    /// Wiring faults in the language of DESIGN.md.
    pub faults: Vec<String>,
    /// CLI lines the pilot types and saves as soon as the USB port opens, before anything is looked at.
    pub settings: Vec<String>,
}

/// Betaflight 2026.12 draws the OSD over MSP for digital video unless told otherwise, so without the first two lines
/// the board's OSD chip is never spoken to. `config.h` and `miniair_setup.txt` of the Mini-Air do not say it. The third
/// shows the battery voltage at column 2 of row 1, because by default there is nothing but warnings to see.
pub const ANALOG_OSD: [&str; 3] =
    ["set osd_displayport_device = MAX7456", "set vcd_video_system = AUTO", "set osd_vbat_pos = 2082"];

impl Setup {
    /// The board as designed with factory-fresh firmware.
    pub fn untouched() -> Self {
        Self { file: "boards/mini-air/board.toml", ..Self::default() }
    }
    /// The board as designed, set up for its own OSD chip.
    pub fn healthy() -> Self {
        Self { settings: ANALOG_OSD.map(str::to_owned).to_vec(), ..Self::untouched() }
    }
    pub fn with(faults: &[&str]) -> Self {
        Self { faults: faults.iter().map(|f| (*f).to_owned()).collect(), ..Self::healthy() }
    }
    /// Another harness file, set up like the healthy board.
    pub fn file(file: &'static str, faults: &[&str]) -> Self {
        Self { file, ..Self::with(faults) }
    }
}

/// The commands of a file meant for pasting into the CLI. `Bench::type_settings` saves by itself.
pub fn cli_lines(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && *l != "save").map(str::to_owned).collect()
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Something that a test needs is not on this computer, and the test ends without a result. Where everything should be there, that
/// is a failure: with `BOARDSIM_E2E=all` in the environment.
pub fn missing(what: impl std::fmt::Display) {
    assert!(std::env::var_os("BOARDSIM_E2E").is_none_or(|which| which != "all"), "missing, and nothing may be skipped: {what}");
    println!("skipped: missing: {what}");
}

/// Whether everything that a board of `boards/` consists of is on this computer: its project, which is not a part of this
/// repository, and the programs of its chips, which git ignores. Any other reason why it does not load is a failure.
pub fn is_here(name: &str) -> bool {
    linked::register();
    let board = workspace().join("boards").join(name);
    let why = match load_board(&board, Source::Schematic, &[]) {
        Ok(loaded) => loaded.checks.into_iter().find(|check| check.kind == Kind::Program).map(|check| check.message),
        Err(error) => {
            let is_absent = |cause: &std::io::Error| cause.kind() == std::io::ErrorKind::NotFound;
            assert!(error.chain().filter_map(|cause| cause.downcast_ref()).any(is_absent), "{name} does not load: {error:#}");
            Some(format!("{error:#}"))
        }
    };
    if let Some(why) = &why {
        missing(why);
    }
    why.is_none()
}
pub fn mini_air_is_here() -> bool {
    is_here("mini-air")
}

/// How the only processor is doing.
pub fn status(machine: &Machine) -> Value {
    machine.processors().next().map_or(Value::Null, |(_, chip)| chip.status())
}
/// Restarts since power-on that the firmware or a watchdog caused.
fn restarts(machine: &Machine) -> u64 {
    let status = status(machine);
    let causes = status["resets"].as_object().into_iter().flatten().filter(|(cause, _)| *cause != "PowerOn");
    causes.filter_map(|(_, count)| count.as_u64()).sum()
}

pub struct Bench {
    pub machine: Machine,
    /// Whatever is a USB device on the board is plugged into it.
    pub computer: Computer,
    pub spec: BoardSpec,
    /// Mistakes the importer sees without simulating.
    pub checks: Vec<Finding>,
}

impl Bench {
    pub fn new(setup: &Setup) -> Result<Self, String> {
        let loaded: Loaded =
            registered_board(&workspace().join(setup.file), Source::Schematic, &setup.faults).map_err(|e| format!("{e:#}"))?;
        let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs)?;
        circuit::lay(&loaded, machine.board());
        let Loaded { spec, checks, .. } = loaded;
        let computer = Computer::new(&mut machine, spec.parts.iter().map(|part| part.reference.as_str()));
        Ok(Self { machine, computer, spec, checks })
    }

    pub fn port(&mut self) -> Port<'_> {
        Port { machine: &mut self.machine, computer: &mut self.computer }
    }
    pub fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        self.computer.run_for(&mut self.machine, ns)
    }

    pub fn run_ms(&mut self, ms: u64) -> Result<(), String> {
        self.run_for(ms * 1_000_000)
    }

    /// Types settings into Betaflight's CLI and saves them, which restarts the firmware. Returns the answers. The inner
    /// error is the firmware's, the outer one the simulator's.
    pub fn type_settings(&mut self, lines: &[String], limit: Ns) -> Result<Result<Vec<String>, String>, String> {
        let resets = restarts(&self.machine);
        let mut client = Client::new(self.port());
        let answers = client.cli().and_then(|mut cli| {
            let answers = lines.iter().map(|line| cli.run(line)).collect::<Result<_, _>>()?;
            cli.save()?;
            Ok(answers)
        });
        let limit = self.machine.now() + limit;
        let back = self.run_until(limit, 1_000_000, |bench| restarts(&bench.machine) > resets && bench.port().is_open())?;
        Ok(match (answers, back) {
            (Err(error), _) => Err(format!("typing settings: {error}")),
            (_, None) => Err("the USB port did not come back after saving the settings".into()),
            (Ok(answers), Some(_)) => Ok(answers),
        })
    }

    /// Runs until `done` holds, looking every `step`. The time it happened, or `None` if it did not by `limit`.
    pub fn run_until(&mut self, limit: Ns, step: Ns, mut done: impl FnMut(&mut Self) -> bool) -> Result<Option<Ns>, String> {
        while self.machine.now() < limit {
            self.run_for(step)?;
            if done(self) {
                return Ok(Some(self.machine.now()));
            }
        }
        Ok(None)
    }

    /// Live state of one part.
    pub fn part(&mut self, reference: &str) -> Value {
        self.machine.board().describe()["parts"][reference]["state"].take()
    }
}

/// The library's models are linked into the tests instead of being loaded from files.
fn registered_board(file: &std::path::Path, source: Source, faults: &[String]) -> Result<kicad::Loaded, String> {
    linked::register();
    load_board(file, source, faults).map_err(|error| format!("{error:#}"))
}
