//! A board whose processors nobody but its owner knows: an entry and a model in the `library` folder beside it, compiled and
//! loaded like those of `BoardSim`. One of the two on this board breaks down, across the border of a real module.
#![allow(clippy::unwrap_used)]
use board::{Finding, Kind};
use machine::Machine;
use std::fs;
use std::path::Path;

const MODEL: &str = r#"
use board::{Fabric, Model, Ns, PartId, PartSpec, PinId, Processor};
use serde_json::{Value, json};
use std::path::Path;

pub const TOY: Model = Model {
    name: "Toy",
    roles: &["VDD", "GND", "OUT"],
    required: &["VDD", "GND", "OUT"],
    supplies: &[("VDD", "GND")],
    processor: true,
    needs: &["blink_us"],
    ..Model::CHIP
};

struct Toy { board: Box<Fabric>, out: PinId, step: Ns, next: Ns, blinks: u64, limit: u64 }

impl Processor for Toy {
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        board::lend(self, board, |toy| &mut toy.board, |toy| {
            while toy.next <= until {
                toy.board.advance_to(toy.next);
                assert!(toy.blinks < toy.limit, "{} blinks are enough", toy.blinks);
                toy.blinks += 1;
                toy.board.drive(toy.out, if toy.blinks % 2 == 1 { 3.3 } else { 0.0 }, 30.0);
                toy.next += toy.step;
            }
            toy.board.advance_to(until);
            Ok(())
        })
    }
    fn status(&self) -> Value {
        json!({ "state": "running", "blinks": self.blinks })
    }
}

/// Its program is the number of times it may blink.
fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    let text = program.map(std::fs::read_to_string).transpose().map_err(|error| error.to_string())?;
    let limit = text.map_or(Ok(u64::MAX), |text| text.trim().parse()).map_err(|_| "its program is no number")?;
    let out = board.pin_of(part, "OUT").ok_or("no pin OUT")?;
    let step = (spec.param_f64("blink_us", 0.0) * 1e3) as Ns;
    Ok(Box::new(Toy { board: Box::default(), out, step, next: step, blinks: 0, limit }))
}
board::module! { processors: { &TOY => new } }
"#;

const MANIFEST: &str = r#"[package]
name = "toy"
version.workspace = true
edition.workspace = true
[package.metadata.boardsim]
models = ["Toy"]
[lib]
crate-type = ["cdylib", "rlib"]
[dependencies]
board.workspace = true
serde_json.workspace = true
"#;

const ENTRY: &str = r#"name = "TOY1000"
description = "A processor that only blinks"
status = "assumed"
model = "Toy"
params = { blink_us = 100 }

[[package]]
footprint = ["*SOIC-8*"]
pads = { 1 = "VDD", 2 = "GND", 3 = "OUT" }

[[match]]
when = [{ id = ["TOY1000*"] }]
"#;

fn write(file: &Path, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    // compiled only once, unless something has changed
    if fs::read_to_string(file).ok().as_deref() != Some(text) {
        fs::write(file, text).unwrap();
    }
}

fn netlist() -> String {
    let chip = |name: &str| {
        format!(
            "(comp (ref \"{name}\") (value \"TOY1000\") (footprint \"Package_SO:SOIC-8_3.9x4.9mm_P1.27mm\") (libsource (lib \"Own\") (part \
             \"TOY1000\") (description \"\")))"
        )
    };
    let net = |code: u32, name: &str, pins: &[&str]| {
        let nodes = pins.iter().map(|pin| pin.split_once('.').unwrap());
        let nodes: String = nodes.map(|(part, pad)| format!("(node (ref \"{part}\") (pin \"{pad}\"))")).collect();
        format!("(net (code \"{code}\") (name \"{name}\") {nodes})")
    };
    let nets =
        [net(1, "VCC", &["U1.1", "U2.1"]), net(2, "GND", &["U1.2", "U2.2"]), net(3, "/A", &["U1.3"]), net(4, "/B", &["U2.3"])];
    format!("(export (version \"E\") (components {} {}) (nets {}))", chip("U1"), chip("U2"), nets.concat())
}

fn problems(machine: &mut Machine, kind: Kind) -> Vec<String> {
    machine.board().findings().iter().filter(|finding| finding.kind == kind).map(Finding::text).collect()
}

#[test]
fn processors_of_a_user_run_and_one_that_breaks_down_stops_alone() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/own-processor");
    write(&folder.join("board.net"), &netlist());
    write(&folder.join("few.txt"), "42\n");
    write(&folder.join("library/mcu/toy1000/part.toml"), ENTRY);
    write(&folder.join("library/models/toy/Cargo.toml"), MANIFEST);
    write(&folder.join("library/models/toy/src/lib.rs"), MODEL);
    write(
        &folder.join("board.toml"),
        "[board]\nname = \"own\"\nschematic = \"board.net\"\n[program.U2]\nfile = \"few.txt\"\n\
         [plugs.BAT1]\nmodel = \"Battery\"\nparams = { volts = 3.3, ohms = 0.01 }\nwires = { POS = \"U1.1\", NEG = \"U1.2\" }\n",
    );
    let load = || kicad::load_board(&folder.join("board.toml"), kicad::Source::Schematic, &[]).unwrap();

    // without a compiled model the board is there, and says what is missing
    let _ = fs::remove_dir_all(folder.join("library/.built").join(board::FINGERPRINT));
    let loaded = load();
    let missing = loaded.checks.iter().find(|check| check.kind == Kind::Library).unwrap();
    assert!(missing.parts == ["U1", "U2"] && missing.message.contains("boardsim parts build"), "{missing:?}");
    Machine::new(&loaded.spec, parts::model, &loaded.programs).unwrap().run_for(1_000_000).unwrap();
    assert_eq!(loader::unbuilt().len(), 1);
    for model in loader::build(&loader::unbuilt(), &mut |_| ()) {
        assert!(model.result.is_ok(), "{:?}", model.result);
    }

    let loaded = load();
    assert_eq!(loaded.spec.processors, ["U1", "U2"]);
    let mut machine = Machine::new(&loaded.spec, parts::model, &loaded.programs).unwrap();
    machine.run_for(4_050_000).unwrap();
    let blinks = |machine: &Machine, chip: &str| machine.status()[chip]["blinks"].as_u64();
    assert_eq!((blinks(&machine, "U1"), blinks(&machine, "U2")), (Some(40), Some(40)));
    assert_eq!(problems(&mut machine, Kind::Program), [] as [std::string::String; 0]);

    machine.run_for(6_000_000).unwrap();
    assert_eq!((blinks(&machine, "U1"), machine.board().now()), (Some(100), 10_050_000));
    assert_eq!(machine.status()["U2"]["state"], "broken");
    let found = problems(&mut machine, Kind::Program);
    assert!(found.len() == 1 && found[0].contains("U2") && found[0].contains("42 blinks are enough"), "{found:?}");
    let mut volts = |chip: &str| {
        let part = machine.board().part(chip).unwrap();
        let pin = machine.board().pin_of(part, "OUT").unwrap();
        machine.board().volts(pin)
    };
    assert_eq!((volts("U1"), volts("U2")), (Some(0.0), None), "the dead one lets go of its pin");
}
