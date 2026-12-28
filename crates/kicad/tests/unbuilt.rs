//! Models that nobody has compiled: the board runs with everything else, and one finding says what to do.
use board::Kind;
use kicad::{Source, Status, load_board};
use std::path::Path;

#[test]
fn a_board_runs_without_models_that_are_not_compiled() {
    // the processor of the demo board is a model too, and whether somebody has compiled that must not matter here
    linked::register();
    let folder = std::env::temp_dir().join(format!("boardsim-unbuilt-{}", std::process::id()));
    let write = |name: &str, text: &str| {
        let file = folder.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/tests/demo/demo.net");
    // a module and a chip whose model is a crate in the library of this board; the module has a wire to another module
    write(
        "board.toml",
        &format!(
            "[board]\nschematic = \"{}\"\n[plugs.BAT1]\nmodel = \"Battery\"\nparams = {{ volts = 3.7 }}\nwires = {{ NEG = \"GHOST1.GND\" }}\n\
             [plugs.GHOST1]\nmodel = \"Ghost\"\nwires = {{ GND = \"GND\", OUT = \"+3V3\" }}\n",
            demo.display()
        ),
    );
    write(
        "library/models/ghost/Cargo.toml",
        "[package]\nname = \"ghost\"\nversion = \"0.1.0\"\n[package.metadata.boardsim]\nmodels = [\"Ghost\"]\n",
    );
    write(
        "library/sensors/xy1234/part.toml",
        "name = \"XY1234\"\ndescription = \"A thermometer nobody knows\"\nstatus = \"assumed\"\nmodel = \"Ghost\"\n\
         [[match]]\nwhen = [{ id = [\"XY1234*\"] }]\n",
    );
    let loaded = load_board(&folder.join("board.toml"), Source::Schematic, &[]);
    std::fs::remove_dir_all(&folder).unwrap();
    let loaded = loaded.unwrap_or_else(|error| panic!("{error:#}"));

    let unknown = loaded.coverage.iter().find(|part| part.value.starts_with("XY1234")).unwrap();
    assert_eq!((unknown.status, unknown.entry.as_str()), (Status::Unmodelled, "xy1234"));
    let about: Vec<_> = loaded.checks.iter().filter(|check| check.kind == Kind::Library).collect();
    assert_eq!(about.len(), 1, "{about:#?}");
    // the processor of this board is a compiled model too, and may not be there either
    assert!(
        [unknown.reference.as_str(), "GHOST1"].iter().all(|name| about[0].parts.iter().any(|part| part == name)),
        "{about:?}"
    );
    assert!(about[0].message.contains("parts build"), "{}", about[0].message);
    let ghost = loaded.spec.parts.iter().find(|part| part.reference == "GHOST1").unwrap();
    let wires: Vec<_> = ghost.pins.iter().map(|pin| (pin.name.as_str(), pin.net.as_deref())).collect();
    assert_eq!(wires, [("GND", Some("GND")), ("OUT", Some("+3V3"))]);
}
