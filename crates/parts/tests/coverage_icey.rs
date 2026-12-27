//! The whole Icey board, switched on: an FPGA board, so no firmware runs, but supplies, USB and flash are real.
//! Skipped when the project or `kicad-cli` is absent.
mod common;
use board::Fabric;
use common::{close, powered, state, volts};
use kicad::{Source, load_board};
use serde_json::json;

#[test]
fn icey_powers_up_from_its_programming_port() {
    let Some(project) = std::env::home_dir().map(|home| home.join("coding/icey/PCB/Icey.kicad_sch")) else { return };
    if !project.is_file() {
        return;
    }
    let folder = std::env::temp_dir().join(format!("boardsim-icey-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("folder");
    let harness = format!(
        "[board]\nname = \"icey\"\nschematic = \"{}\"\n[plugs.PC1]\nmodel = \"UsbHost\"\n[plugs.PC1.wires]\nVBUS = \"VBUS\"\nDP = \"/PROG_D+\"\n\
         DM = \"/PROG_D-\"\nCC = \"USB2.A5\"\nGND = \"GND\"\n",
        project.display()
    );
    std::fs::write(folder.join("board.toml"), harness).expect("harness");
    let loaded = load_board(&folder, Source::Schematic, &[]);
    std::fs::remove_dir_all(&folder).expect("clean up");
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(error) if format!("{error:#}").contains("kicad-cli not found") => return,
        Err(error) => panic!("{error:#}"),
    };
    let mut fabric = Fabric::new(&loaded.spec, parts::model).expect("board builds");
    fabric.advance_to(1_500_000_000);
    assert!(close(volts(&fabric, "+3V3"), 3.3, 0.01), "{:?}", volts(&fabric, "+3V3"));
    assert!(close(volts(&fabric, "+1V2"), 1.2, 0.01), "{:?}", volts(&fabric, "+1V2"));
    assert!(close(volts(&fabric, "/VCORE"), 1.8, 0.01), "the FT2232H makes its own core voltage: {:?}", volts(&fabric, "/VCORE"));
    for chip in ["U3", "U4", "U6"] {
        assert!(powered(&fabric, chip), "{chip}");
    }
    assert_eq!(state(&fabric, "U3")["oscillator"], json!(true), "its 12 MHz crystal runs");
    assert_eq!(state(&fabric, "U6")["attached"], json!(true), "a computer sees it: {}", state(&fabric, "U6"));
    // USB1 is a host port: its pull-ups to VBUS on CC are right. Only the FPGA is missing
    let codes = common::codes(&fabric);
    assert_eq!(codes, ["no-model"], "{:#?}", fabric.findings());
}
