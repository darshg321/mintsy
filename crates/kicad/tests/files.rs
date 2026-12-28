//! Whole projects from `tests/files`, in the formats of `KiCad` 7 to 10. Nothing else is needed for these tests.
#![allow(clippy::unwrap_used)]
use kicad::{Loaded, Source, load_board};
use std::path::{Path, PathBuf};

const FORMATS: [&str; 4] = ["kicad7", "kicad8", "kicad9", "kicad10"];

fn path(format: &str, name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files").join(format).join(name)
}

fn load(path: &Path, source: Source) -> Loaded {
    load_board(path, source, &[]).unwrap_or_else(|why| panic!("{}: {why:#}", path.display()))
}

fn net<'a>(loaded: &'a Loaded, reference: &str, pad: &str) -> Option<&'a str> {
    let part = loaded.spec.parts.iter().find(|part| part.reference == reference).unwrap();
    part.pins.iter().find(|pin| pin.number == pad).unwrap().net.as_deref()
}

#[test]
fn a_schematic_is_enough() {
    for format in FORMATS {
        // the folder has one project file, so it stands for that project
        let loaded = [path(format, "small.kicad_sch"), path(format, "small.kicad_pro"), path(format, "")]
            .map(|path| load(&path, Source::Schematic));
        for loaded in &loaded {
            assert_eq!(loaded.spec.name, "small");
            let first = loaded.spec.parts.iter().find(|part| part.reference == "R1").unwrap();
            assert_eq!(first.param_f64("ohms", 0.0), 4700.0, "{format}: a value from the project's variables");
            assert_eq!(net(loaded, "U1", "7"), Some("GND"));
            assert!(!loaded.copper.compared && loaded.layout.pads.is_empty() && loaded.notes.is_empty(), "{:?}", loaded.notes);
        }
        let why = load_board(&path(format, "small.kicad_sch"), Source::Copper, &[]).unwrap_err().to_string();
        assert!(why.contains("cannot simulate the copper"), "{why}");
    }
}

#[test]
fn a_board_is_enough() {
    for format in FORMATS {
        let loaded = load(&path(format, "board.kicad_pcb"), Source::Schematic);
        assert!(loaded.notes[0].contains("there is no schematic"), "{:?}", loaded.notes);
        let first = loaded.spec.parts.iter().find(|part| part.reference == "R1").unwrap();
        assert_eq!((first.model.as_str(), first.param_f64("ohms", 0.0)), ("Resistor", 10_000.0), "{format}");
        assert_eq!((net(&loaded, "R1", "1"), net(&loaded, "J1", "1")), (Some("/A"), Some("/A")));
        // GND is on three parts: R1 reaches the area on the back through a via, J1 with the edge of its pad, U1 not at all
        assert_eq!((loaded.copper.pads, loaded.copper.vias, loaded.copper.zones), (6, 1, 1));
        assert_eq!((loaded.copper.opens, loaded.copper.shorts), (1, 0), "{format}: {:?}", loaded.copper.findings);
        let routed = load(&path(format, "board.kicad_pcb"), Source::Copper);
        assert_eq!(net(&routed, "J1", "1"), net(&routed, "R1", "1"), "joined by a track");
        assert_eq!(net(&routed, "J1", "2"), net(&routed, "R1", "2"), "joined by the area");
        assert_eq!(kicad::draw(&loaded.pcb).unwrap().parts.len(), 3);
    }
}
