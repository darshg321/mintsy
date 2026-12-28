//! Boards of other people as they come from their makers, without a board.toml: what a stranger opens first. They lie in `.ref/boards`.
#![allow(clippy::unwrap_used)]
use board::{Finding, Kind, PartSpec, Severity};
use kicad::{Loaded, load_board};
use machine::Machine;
use std::path::Path;

struct Bench {
    loaded: Loaded,
    machine: Machine,
}

impl Bench {
    fn new(board: &str, faults: &[&str]) -> Option<Self> {
        linked::register();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.ref/boards").join(board);
        if !path.exists() {
            e2e::missing(path.display());
            return None;
        }
        let faults: Vec<String> = faults.iter().map(|fault| (*fault).to_owned()).collect();
        let loaded = load_board(&path, kicad::Source::Schematic, &faults).unwrap();
        let machine = Machine::new(&loaded.spec, linked::model, &loaded.programs).unwrap();
        Some(Self { loaded, machine })
    }
    fn run(&mut self, ms: u64) {
        self.machine.run_for(ms * 1_000_000).unwrap();
    }
    fn part(&self, name: &str) -> &PartSpec {
        self.loaded.spec.parts.iter().find(|part| part.reference == name).unwrap_or_else(|| panic!("no {name}"))
    }
    /// What the drawing shows and what the running board says.
    fn findings(&mut self) -> Vec<Finding> {
        self.loaded.checks.iter().chain(self.machine.board().findings()).cloned().collect()
    }
    fn volts(&mut self, part: &str, pin: &str) -> f64 {
        let pins = self.machine.board().meter().read(part).unwrap().pins;
        pins.iter().find(|own| own.name == pin || own.number == pin).and_then(|own| own.volts).unwrap_or(0.0)
    }
}

/// A miner that gets 5 V through a jack and uses USB for its data only. Its converter and its main chips are not in the library.
#[test]
fn a_board_with_a_jack_has_a_supply_and_says_when_it_is_gone() {
    let Some(mut bench) = Bench::new("bitaxe-gamma", &[]) else { return };
    let jack = bench.part("SUPPLY-J1").clone();
    assert!((jack.param_f64("volts", 0.0) - 5.0).abs() < 1e-9 && !jack.pulled_out && jack.external, "{jack:?}");
    bench.run(700);
    assert!((bench.volts("J1", "1") - 5.0).abs() < 0.05);
    let errors = |all: &[Finding]| all.iter().filter(|finding| finding.severity == Severity::Error).cloned().collect::<Vec<_>>();
    let found = bench.findings();
    assert!(errors(&found).is_empty(), "{:#?}", errors(&found));
    assert!(!found.iter().any(|finding| finding.message.contains("CABLE-J5 supply pin VBUS")), "USB is for data only");
    // the display of its header is offered, and lies beside the board
    assert!(bench.part("DISPLAY-J3").pulled_out);

    let mut dark = Bench::new("bitaxe-gamma", &[]).unwrap();
    dark.machine.board().plug("SUPPLY-J1", false).unwrap();
    dark.run(700);
    let found = dark.findings();
    let source = found.iter().find(|finding| finding.kind == Kind::Power && finding.nets == ["/3V3"]);
    let source = source.unwrap_or_else(|| panic!("nothing about /3V3: {found:#?}"));
    assert!(source.parts.contains(&"U4".to_owned()), "{source:?}");
    assert!(source.message.contains("SUPPLY-J1 would, but it is not plugged in"), "{}", source.message);
}

/// Without its regulator all that hangs on 3.3 V is named, the processor too.
#[test]
fn a_missing_regulator_leaves_the_processor_without_a_supply() {
    let Some(mut bench) = Bench::new("bitaxe-gamma", &["remove U3"]) else { return };
    bench.run(700);
    let found = bench.findings();
    let dead = found.iter().find(|finding| finding.kind == Kind::Power && finding.nets == ["/3V3"]).unwrap();
    assert!(dead.parts.contains(&"U4".to_owned()), "{dead:?}");
}

/// Three boards with the same level shifter, whose value is the number of an LVC chip and whose symbol that of an AVC chip.
#[test]
fn a_level_shifter_and_a_flash_are_what_their_value_says() {
    let Some(bench) = Bench::new("picorom/hardware/PicoROM-28", &[]) else { return };
    let shifter = bench.part("U10");
    let role = |pad: &str| shifter.pins.iter().find(|pin| pin.number == pad).map(|pin| pin.name.as_str());
    assert_eq!([role("1"), role("2"), role("22"), role("24")], [Some("VCCA"), Some("DIR"), Some("OE"), Some("VCCB")]);
    assert_eq!(shifter.param_str("family", ""), "LVC1G");
    // 2 MB, not the 16 MB of the symbol
    assert!((bench.part("U2").param_f64("capacity_kb", 0.0) - 2048.0).abs() < 1e-9);
    // "ABM3-12.000MHZ-D2Y-T"
    assert!((bench.part("Y1").param_f64("hz", 0.0) - 12e6).abs() < 1.0);
    let wrong: Vec<&Finding> = bench.loaded.checks.iter().filter(|finding| finding.severity == Severity::Error).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}
