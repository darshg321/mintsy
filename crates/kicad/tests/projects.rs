//! Real projects on the author's machine. Each test is skipped when its project or `kicad-cli` is absent.
#![allow(clippy::unwrap_used)]
use kicad::{CopperKind, Loaded, Source, Status, load_board};
use std::path::{Path, PathBuf};

fn boards() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards")
}

fn load(path: &Path, source: Source, faults: &[&str]) -> Option<Loaded> {
    let faults: Vec<String> = faults.iter().map(|fault| (*fault).to_owned()).collect();
    match load_board(path, source, &faults) {
        Ok(loaded) => Some(loaded),
        Err(error) => {
            let text = format!("{error:#}");
            let absent = text.contains("does not exist") || text.contains("kicad-cli not found");
            assert!(absent, "{text}");
            eprintln!("skipped: {text}");
            None
        }
    }
}

fn mini_air(source: Source, faults: &[&str]) -> Option<Loaded> {
    load(&boards().join("mini-air"), source, faults)
}

fn net<'a>(loaded: &'a Loaded, pad: &str) -> &'a str {
    let (reference, pin) = pad.split_once('.').unwrap();
    let part = loaded.spec.parts.iter().find(|part| part.reference == reference).unwrap();
    let pin = part.pins.iter().find(|p| p.number == pin).or_else(|| part.pins.iter().find(|p| p.name == pin));
    pin.unwrap_or_else(|| panic!("no pin {pad}")).net.as_deref().unwrap_or("-")
}

fn param(loaded: &Loaded, reference: &str, key: &str) -> f64 {
    let part = loaded.spec.parts.iter().find(|part| part.reference == reference).unwrap();
    part.param_f64(key, f64::NAN)
}

/// Pins that must share a net on the Mini-Air, by role name.
const JOINED: &[(&str, &str)] = &[
    ("U2.CS", "U4.PA4"),
    ("U2.SCLK", "U4.PA5"),
    ("U2.SDO", "U4.PA6"),
    ("U2.SDI", "U4.PA7"),
    ("U2.INT1", "U4.PC4"),
    ("U1.SCK", "U4.PB10"),
    ("U1.SDI", "U4.PB11"),
    ("U6.CS", "U4.PB0"),
    ("U6.SCLK", "U4.PC10"),
    ("U6.SDIN", "U4.PB5"),
    ("U6.SDOUT", "U4.PB4"),
    ("U7.CS", "U4.PC1"),
    ("U7.CLK", "U4.PB13"),
    ("U7.DI", "U4.PB15"),
    ("U7.DO", "U4.PC2"),
    ("X3.OSC1", "U4.PH0"),
    ("X3.OSC2", "U4.PH1"),
    ("X1.OSC1", "U6.CLKIN"),
    ("U9.DP", "U4.PA12"),
    ("U9.DM", "U4.PA11"),
    ("SW2.1", "U4.BOOT0"),
    ("U8.OUT", "U2.VDD"),
    ("U3.OUT", "U4.VDD"),
    ("U5.VOUT", "U3.IN"),
    ("D4.K", "U5.VOUT"),
    ("Q1.S", "U5.VIN"),
    ("Q1.G", "U4.VSS"),
    ("ESC1.M1", "U4.PC6"),
    ("ESC1.M4", "U4.PC9"),
    ("RX1.TX", "U4.PD2"),
    ("RX1.RX", "U4.PC12"),
    ("GPS1.TX", "U4.PB7"),
    ("MAG1.SCL", "U4.PB10"),
    ("VTX1.DATA", "U4.PA0"),
    ("CAM1.VIDEO", "C17.2"),
    ("USB1.DP", "U4.PA12"),
    ("BAT1.POS", "Q1.D"),
    ("BAT1.POS", "R12.1"),
    ("BAT1.NEG", "U4.VSS"),
];

#[test]
fn mini_air_schematic() {
    let Some(loaded) = mini_air(Source::Schematic, &[]) else { return };
    assert_eq!(loaded.spec.processors, ["U4"]);
    for (a, b) in JOINED {
        assert_eq!(net(&loaded, a), net(&loaded, b), "{a} and {b}");
        assert_ne!(net(&loaded, a), "-", "{a}");
    }
    for (reference, key, value) in [
        ("R23", "ohms", 47_000.0),
        ("R5", "ohms", 1370.0),
        ("R9", "ohms", 0.0),
        ("C30", "farads", 18e-12),
        ("X1", "hz", 27e6),
        ("X3", "hz", 8e6),
        ("U3", "volts", 3.3),
        ("U5", "vref", 0.596),
        ("U5", "ratio_min", 1.3),
        ("L1", "ohms", 0.5),
    ] {
        let got = param(&loaded, reference, key);
        assert!((got - value).abs() <= value * 1e-9, "{reference}.{key} = {got}, expected {value}");
    }
    // the chips' names match the datasheets, and every electrical part has a model
    assert!(!loaded.checks.iter().any(|f| f.code == "symbol-pinout"), "{:?}", loaded.checks);
    let without: Vec<_> = loaded.coverage.iter().filter(|c| c.status == Status::Unmodelled).collect();
    assert!(without.is_empty(), "{without:?}");
    assert_eq!(loaded.coverage.iter().filter(|c| c.status == Status::Mechanical).count(), 4, "mounting holes");
    // known issue A1 in the project's ISSUES.md
    assert!(loaded.checks.iter().any(|f| f.code == "capacitor-voltage" && f.refs[0] == "C11"), "{:?}", loaded.checks);
    let program = loaded.programs.first().expect("its firmware");
    assert_eq!((program.processor.as_str(), program.file.extension().and_then(|e| e.to_str())), ("U4", Some("hex")));
}

/// `KiCad`'s own DRC says 0 unconnected and 0 errors for this board.
#[test]
fn mini_air_copper_agrees_with_the_schematic() {
    let Some(loaded) = mini_air(Source::Copper, &[]) else { return };
    assert!(loaded.copper.compared);
    assert!(loaded.copper.findings.is_empty(), "{:#?}", loaded.copper.findings);
    for (a, b) in JOINED {
        assert_eq!(net(&loaded, a), net(&loaded, b), "{a} and {b}");
    }
    let Some(drawn) = mini_air(Source::Schematic, &[]) else { return };
    let table = |loaded: &Loaded| serde_json::to_string(&loaded.spec.parts).unwrap();
    assert_eq!(table(&loaded), table(&drawn), "same nets, same names");
}

#[test]
fn mini_air_routing_is_there_to_draw() {
    let Some(loaded) = mini_air(Source::Schematic, &[]) else { return };
    let kinds = |net: &str, kind: CopperKind| loaded.copper_of(net).filter(|copper| copper.kind == kind).count();
    assert!(kinds("/ICM_SCK", CopperKind::Track) > 0);
    assert_eq!(kinds("/ICM_SCK", CopperKind::Zone), 0);
    assert!(kinds("GND", CopperKind::Zone) > 0);
    // the battery feeds J1 and the ESC cable: two nets on the board, one in the simulation
    let battery = net(&loaded, "BAT1.POS");
    let drawn: std::collections::BTreeSet<_> = loaded.copper_of(battery).filter_map(|copper| copper.net.as_deref()).collect();
    assert_eq!(drawn.into_iter().collect::<Vec<_>>(), ["/V_ESC", "Net-(J1-Pin_2)"]);
}

/// `kicad-cli` likes to leave files next to what it opens; we promise not to touch the project.
#[test]
fn the_project_folder_is_not_written_to() {
    let Some(loaded) = mini_air(Source::Schematic, &[]) else { return };
    // a copy, because somebody may be working on the real one
    let dir = std::env::temp_dir().join(format!("boardsim-readonly-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let schematic = dir.join(loaded.schematic.file_name().unwrap());
    std::fs::copy(&loaded.schematic, &schematic).unwrap();
    let state = || (std::fs::metadata(&dir).unwrap().modified().unwrap(), std::fs::read_dir(&dir).unwrap().count());
    let before = state();
    let copy = load(&schematic, Source::Schematic, &[]);
    let after = state();
    std::fs::remove_dir_all(&dir).unwrap();
    let (plugs, soldered): (Vec<_>, Vec<_>) = copy.unwrap().spec.parts.into_iter().partition(|part| part.external);
    assert_eq!(soldered.len(), 97, "the project file is optional");
    // no board.toml says what is plugged in, so the connectors have what fits them
    let plugs: Vec<_> = plugs.iter().map(|plug| (plug.reference.as_str(), plug.pulled_out)).collect();
    assert_eq!(plugs, [("BATTERY-J1", false), ("CABLE-U9", false)]);
    assert_eq!(before, after);
}

/// Known issue B1: the ESC cable as supplied, plugged in pin 1 to pin 1.
#[test]
fn mini_air_straight_cable_is_a_dead_short() {
    let Some(loaded) = load(&boards().join("mini-air/straight-esc-cable.toml"), Source::Schematic, &[]) else { return };
    assert_eq!(net(&loaded, "BAT1.POS"), net(&loaded, "BAT1.NEG"));
    assert!(loaded.checks.iter().any(|f| f.code == "supply-short" && f.message.contains("dead short")));
}

#[test]
fn mini_air_faults() {
    let Some(loaded) = mini_air(Source::Schematic, &["swap U2.13 U2.14", "cut U1.4", "value X3 16MHz"]) else { return };
    assert_eq!(net(&loaded, "U2.SCLK"), net(&loaded, "U4.PA7"));
    assert_eq!(net(&loaded, "U1.SCK"), "-");
    assert_eq!(param(&loaded, "X3", "hz"), 16e6);
}

/// The library entries were written for the Mini-Air; a second board must find them unchanged.
#[test]
fn icey_uses_the_same_library() {
    let Some(home) = std::env::home_dir() else { return };
    let Some(icey) = load(&home.join("coding/icey/PCB/Icey.kicad_sch"), Source::Schematic, &[]) else { return };
    let entry = |loaded: &Loaded, reference: &str| {
        let line = loaded.coverage.iter().find(|line| line.reference == reference).unwrap();
        let entry = loaded.library.entry(&line.entry).unwrap_or_else(|| panic!("{reference} has no entry"));
        (entry.id.clone(), entry.status.to_string())
    };
    for (reference, id, status) in [
        ("U1", "ams1117", "tested"),
        ("U5", "ams1117", "tested"),
        ("U4", "w25q128", "verified"),
        ("LED4", "s4-3528rgbta", "tested"),
        ("X1", "yxc-crystal", "tested"),
        ("R3", "resistor", "assumed"),
        ("U3", "max3421e", "tested"),
        ("U6", "ft2232h", "tested"),
        ("U2", "ice40up5k", "tested"),
    ] {
        assert_eq!(entry(&icey, reference), (id.to_owned(), status.to_owned()), "{reference}");
    }
    assert_eq!(param(&icey, "U1", "volts"), 1.2);
    assert_eq!(param(&icey, "U5", "volts"), 3.3);
    assert_eq!(param(&icey, "X1", "hz"), 12e6);
    assert!(!icey.checks.iter().any(|f| f.code == "symbol-pinout"), "{:?}", icey.checks);
    let Some(mini_air) = mini_air(Source::Schematic, &[]) else { return };
    assert_eq!(entry(&mini_air, "U7"), entry(&icey, "U4"), "the same flash chip on both boards");
    // on the first board every chip has an entry of its own
    for line in mini_air.coverage.iter().filter(|line| line.kind == kicad::Kind::Chip) {
        let entry = mini_air.library.entry(&line.entry).unwrap_or_else(|| panic!("{} has no entry", line.reference));
        assert!(!entry.generic && !entry.datasheet.is_empty(), "{}", line.reference);
    }
}

/// The real board works, so nothing there is an error. The card socket's shell pads have other numbers than the symbol, and
/// IO6 ends at a test point that is only on the board.
#[test]
fn ultisense_has_small_mistakes_only() {
    let path = std::env::home_dir().unwrap().join("coding/ultisense/Ultisense.kicad_sch");
    let Some(loaded) = load(&path, Source::Schematic, &[]) else { return };
    let found = |code: &str| {
        let mut all = loaded.checks.iter().chain(&loaded.copper.findings).filter(|f| f.code == code);
        let first = all.next().map(|f| (f.severity, f.refs.last().cloned().unwrap_or_default(), f.message.clone())).unwrap();
        assert!(all.next().is_none(), "more than one {code}");
        first
    };
    let (severity, part, message) = found("missing-pad");
    assert_eq!((severity, part.as_str()), (board::Severity::Warning, "J3"), "{message}");
    assert!(message.contains("pin 9") && message.contains("shell"), "{message}");
    let (severity, part, message) = found("single-pin-net");
    assert_eq!((severity, part.as_str()), (board::Severity::Info, "U1"), "{message}");
    assert!(message.contains("the pad IO6 on the board"), "{message}");
    assert!(loaded.checks.iter().chain(&loaded.copper.findings).all(|f| f.severity != board::Severity::Error));
}
