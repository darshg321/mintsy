//! The supplies of the whole Ultisense board: USB, lithium cell, both and neither. Skipped when the project or
//! `kicad-cli` is absent.
mod common;
use board::Fabric;
use common::{close, message, state, volts};
use kicad::{Source, load_board};
use serde_json::json;

/// `None` when the project or the tool to read it is not there.
fn ultisense() -> Option<Fabric> {
    let project = std::env::home_dir()?.join("coding/ultisense/Ultisense.kicad_sch");
    if !project.is_file() {
        return None;
    }
    let folder = std::env::temp_dir().join(format!("boardsim-ultisense-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("folder");
    let harness = format!(
        "[board]\nname = \"ultisense\"\nschematic = \"{}\"\n[plugs.PC1]\nmodel = \"UsbHost\"\n[plugs.PC1.wires]\nVBUS = \"VBUS\"\n\
         DP = \"/D+\"\nDM = \"/D-\"\nCC = \"J1.A5\"\nGND = \"GND\"\n[plugs.BT1]\nmodel = \"LiPo\"\nparams = {{ level = 60 }}\n\
         [plugs.BT1.wires]\nPOS = \"J2.1\"\nNEG = \"J2.2\"\n",
        project.display()
    );
    std::fs::write(folder.join("board.toml"), harness).expect("harness");
    let loaded = load_board(&folder, Source::Schematic, &[]);
    std::fs::remove_dir_all(&folder).expect("clean up");
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(error) if format!("{error:#}").contains("kicad-cli not found") => return None,
        Err(error) => panic!("{error:#}"),
    };
    Some(Fabric::new(&loaded.spec, parts::model).expect("board builds"))
}

#[test]
fn it_runs_from_usb_and_from_its_cell() {
    let Some(mut fabric) = ultisense() else { return };
    let speakers = |fabric: &mut Fabric, connected: bool| {
        for speaker in ["LS1", "LS2"] {
            fabric.set(speaker, "connected", &json!(connected)).expect("setting");
        }
    };
    speakers(&mut fabric, false); // see below
    let mut check = |usb: bool, cell: bool, rail5: Option<f64>| {
        fabric.set("PC1", "connected", &json!(usb)).expect("setting");
        fabric.set("BT1", "connected", &json!(cell)).expect("setting");
        fabric.advance_to(fabric.now() + 1_500_000_000);
        let (five, three) = (volts(&fabric, "+5V"), volts(&fabric, "+3V3"));
        match rail5 {
            // the divider asks for 0.595 V * 8.32
            Some(wanted) => assert!(close(five, wanted, 0.08) && close(three, 3.3, 0.01), "{usb} {cell}: {five:?} {three:?}"),
            None => assert!(three.is_none_or(|v| v < 0.05), "{usb} {cell}: {five:?} {three:?}"),
        }
        assert!(!common::codes(&fabric).contains(&"unstable"), "{:#?}", fabric.findings());
    };
    check(true, true, Some(4.95));
    check(true, false, Some(4.95));
    check(false, true, Some(4.95));
    check(false, false, None);
    // The amplifier's inputs hang on the converter without a capacitor, so its outputs are at the rails, and speakers get
    // direct current. The USB port alone cannot feed that.
    speakers(&mut fabric, true);
    fabric.set("PC1", "connected", &json!(true)).expect("setting");
    fabric.set("BT1", "connected", &json!(true)).expect("setting");
    fabric.advance_to(fabric.now() + 500_000_000);
    assert!(close(volts(&fabric, "+3V3"), 3.3, 0.01), "a cell and a port together can");
    assert!(message(&fabric, "amplifier-input-dc").contains("coupling"), "{:#?}", fabric.findings());
    assert!(message(&fabric, "dc-through-speaker").contains("LS"));
    fabric.set("BT1", "connected", &json!(false)).expect("setting");
    let short_of_power = (0..50).any(|_| {
        fabric.advance_to(fabric.now() + 7_000_000);
        volts(&fabric, "+3V3").is_none_or(|v| v < 3.0)
    });
    assert!(short_of_power, "6 W of direct current do not come out of a USB port");
    assert!(message(&fabric, "supply-breaks-down").contains("+5V"));
    speakers(&mut fabric, false);
    // two mistakes in the supply: ILIM has no resistor, and the status LEDs hang between open-drain outputs and ground
    fabric.set("PC1", "connected", &json!(true)).expect("setting");
    fabric.set("BT1", "connected", &json!(true)).expect("setting");
    fabric.advance_to(fabric.now() + 2_000_000_000);
    assert!(message(&fabric, "charger-resistor").contains("ILIM"));
    assert_eq!(state(&fabric, "U3")["charge_amps"], json!(0.0));
    assert!(message(&fabric, "open-drain-no-pull-up").contains("U3"));
    assert_eq!((state(&fabric, "D1")["lit"].clone(), state(&fabric, "D2")["lit"].clone()), (json!(false), json!(false)));
}
