//! Boards on a board: a Raspberry Pi Pico or a Pro Micro is one part of the schematic, and all of its own parts are simulated.
#![allow(clippy::unwrap_used)]
use board::Ns;
use e2e::Session;
use machine::Machine;
use serde_json::{Value, json};
use std::path::PathBuf;
use usb::find;

const MS: Ns = 1_000_000;

/// For the files of one test.
fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("boardsim-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}
fn problems(machine: &mut Machine) -> Vec<String> {
    let findings = machine.board().findings().iter();
    findings.filter(|finding| finding.severity == board::Severity::Error).map(|finding| finding.message.clone()).collect()
}

/// A Raspberry Pi Pico in a KiCad project: chip, flash, converter, LED, button and socket are inside of its entry in the library.
#[test]
fn a_pico_on_a_carrier_is_a_board_of_its_own() {
    let folder = folder("pico");
    let parts = [("U5", "RaspberryPi_Pico", "MCU_Module:RaspberryPi_Pico"), ("R9", "10k", "Device:R")];
    let nets: [(&str, &[&str]); 4] =
        [("GND", &["U5.3", "U5.8", "R9.2"]), ("/SIGNAL", &["U5.20", "R9.1"]), ("+BATT", &["U5.39"]), ("/VBUS", &["U5.40"])];
    std::fs::write(folder.join("carrier.net"), e2e::netlist(&parts, &nets)).unwrap();
    std::fs::write(folder.join("blink.bin"), e2e::blink()).unwrap();
    let wires = "wires = { VBUS = \"U5/J1.VBUS\", GND = \"U5/J1.GND\", DP = \"U5/J1.DP\", DM = \"U5/J1.DM\" }";
    let toml = format!(
        "[board]\nschematic = \"carrier.net\"\n[program.U5]\nfile = \"blink.bin\"\n[plugs.PC1]\nmodel = \"UsbHost\"\n{wires}\n"
    );
    let file = folder.join("board.toml");
    std::fs::write(&file, toml).unwrap();
    linked::register();
    let loaded = kicad::load_board(&file, kicad::Source::Schematic, &[]).unwrap();
    assert_eq!(loaded.programs[0].processor, "U5/U1");
    let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs).unwrap();
    machine.run_for(100 * MS).unwrap();
    // VBUS through the diode, then the converter
    let volts = |machine: &mut Machine, part: &str, pin: &str| {
        let board = machine.board();
        let pin = board.pin_of(board.part(part).unwrap(), pin).unwrap();
        board.volts(pin).unwrap()
    };
    assert!((4.3..4.95).contains(&volts(&mut machine, "U5", "VSYS")), "{}", volts(&mut machine, "U5", "VSYS"));
    assert!((3.25..3.35).contains(&volts(&mut machine, "U5/U2", "VOUT")));
    let lit = |machine: &mut Machine| machine.board().state("U5/D2")["lit"].as_bool().unwrap();
    let mut changes = 0;
    let mut was = lit(&mut machine);
    for _ in 0..460 {
        machine.run_for(MS).unwrap();
        changes += u32::from(std::mem::replace(&mut was, lit(&mut machine)) != was);
    }
    assert!((9..=11).contains(&changes), "{changes} changes");
    assert_eq!(problems(&mut machine), Vec::<String>::new());
    // with the button held and the supply switched off and on again it is a disk
    machine.board().set("U5/SW1", "closed", &json!(true)).unwrap();
    machine.board().plug("PC1", false).unwrap();
    machine.run_for(200 * MS).unwrap();
    machine.board().plug("PC1", true).unwrap();
    let found = find(&mut machine, "U5/U1");
    let volts = ["VBUS", "VSYS"].map(|pin| volts(&mut machine, "U5", pin));
    assert_eq!(found.map(|device| device.name), Ok("RP2 Boot".to_owned()), "{volts:?} {}", machine.status()["U5/U1"]);
    std::fs::remove_dir_all(folder).unwrap();
}

/// A Pico, which has one button, and a Pro Micro, which has two. Nothing says what is plugged in, so each has its cable.
fn two_modules(folder: &std::path::Path) -> PathBuf {
    let parts = [
        ("U5", "RaspberryPi_Pico", "MCU_Module:RaspberryPi_Pico"),
        ("U6", "SparkFun Pro Micro RP2040", "Modules:ProMicro_RP2040"),
        ("R9", "10k", "Device:R"),
    ];
    let nets: [(&str, &[&str]); 5] = [
        ("GND", &["U5.3", "U5.8", "U6.3", "R9.2"]),
        ("/LIGHT", &["U5.20", "R9.1"]),
        ("/VSYS", &["U5.39"]),
        ("+3V3", &["U5.36"]),
        ("/VBUS", &["U5.40"]),
    ];
    let file = folder.join("two.net");
    std::fs::write(&file, e2e::netlist(&parts, &nets)).unwrap();
    std::fs::write(folder.join("blink.bin"), e2e::blink()).unwrap();
    file
}

#[test]
fn a_module_is_handled_by_its_name() {
    let folder = folder("modules");
    let board = two_modules(&folder);
    let hands = Session::load(&board, &[]);
    hands.ask("program", &json!({ "processor": "U5", "file": folder.join("blink.bin") }));
    hands.run(0.1);
    assert_eq!(hands.processor("U5/U1"), "running", "{}", hands.state());
    // most pads are open, as on a breadboard: that is no mistake of the board, and neither is a supply that the module makes itself
    let findings = hands.ask("findings", &json!({}))["findings"].to_string();
    assert!(!findings.contains("goes nowhere") && !findings.contains("is not connected"), "{findings}");
    // it has one button, so that one is meant
    assert_eq!(hands.part("press", "U5")["pressed"], "U5/SW1");
    let two = hands.attempt("press", &json!({ "part": "U6" })).unwrap_err();
    assert!(two.contains("U6/S1") && two.contains("U6/S2") && !two.contains("U5"), "{two}");
    let part = hands.part("part", "u5");
    let is_in = |name: &str| part["made_of"].as_array().unwrap().contains(&Value::from(name));
    assert!(is_in("U5/U1") && is_in("U5/D2") && !is_in("U6/U2"), "{part}");
    // probes at its pads, by number or name
    assert!((4.3..4.95).contains(&hands.volts("U5.39")), "{}", hands.volts("U5.39"));
    assert_eq!(hands.volts("U5.VSYS"), hands.volts("U5.39"));
    assert!((3.25..3.35).contains(&hands.volts("U5.3V3")), "{}", hands.volts("U5.3V3"));
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn faults_at_the_pads_of_a_module() {
    let folder = folder("module-faults");
    let board = two_modules(&folder);
    // without its pad the converter goes on inside, but the board gets nothing of it
    let cut = Session::load(&board, &["cut U5.36"]);
    cut.run(0.05);
    assert!((3.25..3.35).contains(&cut.volts("U5/U2.VOUT")), "{}", cut.volts("U5/U2.VOUT"));
    assert!(cut.volts("+3V3") < 0.1, "{}", cut.volts("+3V3"));
    // a short between two pads takes the supply from the chip inside
    let short = Session::load(&board, &["short +3V3 GND"]);
    short.run(0.05);
    assert_ne!(short.processor("U5/U1"), "running");
    assert!(short.ask("findings", &json!({}))["findings"].to_string().contains("U5/"), "{}", short.ask("findings", &json!({})));
    assert_eq!(short.processor("U6/U2"), cut.processor("U6/U2"));
    // and a part of it is taken off by its own name
    let bare = Session::load(&board, &["remove U5/U3"]);
    assert!(bare.attempt("part", &json!({ "part": "U5/U3" })).is_err());
    std::fs::remove_dir_all(folder).unwrap();
}
