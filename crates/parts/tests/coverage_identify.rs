//! From part number to running model: the importer must recognise these parts by value, footprint and pad count, and
//! the model must find every pin it needs. Catches role names that `kicad` and `parts` spell differently.
#![allow(clippy::unwrap_used)]
use board::Fabric;
use kicad::{Loaded, Source, Status, load_board};
use std::fmt::Write;

/// A netlist with one part per line of the table and every pad on a net of its own.
fn load(name: &str, rows: &[(&str, &str, usize, &str)]) -> Loaded {
    let (mut parts, mut nets) = (String::new(), String::new());
    for (index, (value, footprint, pads, _)) in rows.iter().enumerate() {
        let part = format!("U{}", index + 1);
        write!(parts, r#"(comp (ref "{part}") (value "{value}") (footprint "{footprint}") (libsource (lib "x") (part "y")))"#)
            .unwrap();
        for pad in 1..=*pads {
            write!(nets, r#"(net (code "1") (name "{part}_{pad}") (node (ref "{part}") (pin "{pad}") (pintype "passive")))"#)
                .unwrap();
        }
    }
    let path = std::env::temp_dir().join(format!("boardsim-{name}-{}.net", std::process::id()));
    std::fs::write(&path, format!(r#"(export (version "E") (components {parts}) (nets {nets}))"#)).unwrap();
    linked::register();
    let loaded = load_board(&path, Source::Schematic, &[]);
    std::fs::remove_file(&path).unwrap();
    loaded.unwrap()
}

fn check(name: &str, rows: &[(&str, &str, usize, &str)]) {
    let loaded = load(name, rows);
    for (index, (value, footprint, _, model)) in rows.iter().enumerate() {
        let reference = format!("U{}", index + 1);
        let line = loaded.coverage.iter().find(|line| line.reference == reference).unwrap();
        assert_eq!(line.model, *model, "{value} in {footprint}: {line:?}");
        assert!(matches!(line.status, Status::Modelled | Status::Assumed), "{line:?}");
        let spec = loaded.spec.parts.iter().find(|part| part.reference == reference).unwrap();
        assert!(linked::model(spec).is_some(), "{value}: no model called {model} for {:?}", spec.params);
    }
    let fabric = Fabric::new(&loaded.spec, linked::model).unwrap();
    let wrong: Vec<_> = fabric.findings().iter().filter(|f| f.kind == board::Kind::Library).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn logic() {
    let mut rows = Vec::new();
    let (dip, wide, long) = ("Package_SO:SOIC-14", "Package_SO:TSSOP-16", "Package_SO:SOIC-20W");
    for value in [
        "74HC00",
        "SN74HC02N",
        "74LS03",
        "SN74HC04D",
        "SN74HC05",
        "74LS06",
        "SN74LVC07A",
        "74HCT08",
        "74HC10",
        "74HC11",
        "74HC14D",
        "74HC20",
        "74HC21",
        "74HC27",
        "74AC32",
        "74LS38",
        "74HC74PW",
        "74HC86",
        "SN74LVTH125RGY",
        "74HC126",
        "74HC132",
        "74HC164",
        "74HC393",
        "CD4001BE",
        "CD4011BE",
        "CD4013BE",
        "CD40106BM",
        "CD4069UBE",
        "CD4071BE",
        "CD4081BE",
        "CD4093BE",
        "7400",
    ] {
        rows.push((value, dip, 14, "Logic"));
    }
    for value in [
        "74HC138",
        "74HC139",
        "74HC151",
        "74HC153",
        "74HC157",
        "74HC161",
        "74HC163",
        "74HC165",
        "SN74LV166ANS",
        "74HC238",
        "74HC257",
        "SN74LV595ARGYR",
        "CD4017BE",
        "CD4040BE",
        "74HC4040",
        "CD4049UBE",
        "74HC4050",
    ] {
        rows.push((value, wide, 16, "Logic"));
    }
    for value in [
        "74HC240",
        "74HC244",
        "74LVC245A",
        "74HC273",
        "74HC373",
        "74HC374",
        "74HC377",
        "74HC540",
        "74HC541",
        "74HC573",
        "74HC574",
    ] {
        rows.push((value, long, 20, "Logic"));
    }
    for value in [
        "SN74LVC1G00DBVR",
        "74AHCT1G02",
        "SN74LVC1G04",
        "SN74LVC1G06",
        "SN74LVC1G07DCKR",
        "SN74LVC1G08",
        "SN74LVC1G14DBVR",
        "74LVC1G17",
        "74AUP1G32",
        "74LVC1G34",
        "SN74LVC1G79",
        "74LVC1G86",
        "74AHCT1G125",
        "74LVC1G126",
    ] {
        rows.push((value, "Package_TO_SOT_SMD:SOT-23-5", 5, "Logic"));
    }
    for value in ["SN74LVC1G11", "SN74LVC1G175", "SN74LVC2G07DCKR", "SN74LVC2G14", "SN74LVC2G34", "SN74LVC1T45DCKT"] {
        rows.push((value, "Package_TO_SOT_SMD:SOT-363_SC-70-6", 6, "Logic"));
    }
    for value in ["SN74LVC2G08", "SN74LVC2G126DCT", "SN74LVC2G74", "SN74LVC3G34", "SN74LVC2T45"] {
        rows.push((value, "Package_SO:VSSOP-8_2.3x2mm_P0.5mm", 8, "Logic"));
    }
    rows.push(("SN74LXCH8T245PWR", "Package_SO:TSSOP-24", 24, "Logic"));
    rows.push(("SN74AXC8T245_UQFN", "antmicro:UQFN-24_4x2mm", 24, "Logic"));
    rows.push(("SN74AVC4T245PWR", "Package_SO:TSSOP-16", 16, "Logic"));
    rows.push(("SN74LVCH16T245DGG", "Package_SO:TSSOP-48", 48, "Logic"));
    check("logic", &rows);
}

#[test]
fn discretes_and_power() {
    let (sot, sod) = ("Package_TO_SOT_SMD:SOT-23", "Diode_SMD:D_SOD-123");
    let mut rows = Vec::new();
    for value in ["BSS138", "2N7002", "FDV301N", "DMG1012T-7", "AO3400A"] {
        rows.push((value, sot, 3, "NMosfet"));
    }
    for value in ["AO3401A", "IRLML6402", "DMG2305UX", "SI2301CDS"] {
        rows.push((value, sot, 3, "PMosfet"));
    }
    for value in ["MMBT3904", "MMBT2222A", "BC847B", "S8050"] {
        rows.push((value, sot, 3, "Npn"));
    }
    rows.push(("MMBT3906LT1G", sot, 3, "Pnp"));
    for value in ["BAT54A", "BAT54C", "BAT54S", "BAV99", "BZX84C5V1"] {
        rows.push((value, sot, 3, "DiodeArray"));
    }
    for value in ["SMAJ5.0A", "SMBJ24CA", "BZT52C3V3"] {
        rows.push((value, sod, 2, "DiodeArray"));
    }
    for value in ["SS14", "SS34", "1N4148W", "BAT46", "RB521S30T1G", "BAT54"] {
        rows.push((value, sod, 2, "Diode"));
    }
    rows.push(("USBLC6-2SC6", "Package_TO_SOT_SMD:SOT-23-6", 6, "DiodeArray"));
    rows.push(("USBLC6-2P6", "Package_TO_SOT_SMD:SOT-666", 6, "DiodeArray"));
    rows.push(("PRTR5V0U2X", "Package_TO_SOT_SMD:SOT-143", 4, "DiodeArray"));
    rows.push(("TPD4E05U06QDQARQ1", "x:USON-10", 10, "DiodeArray"));
    rows.push(("S4-3528RGBTA-A", "easyeda2kicad:LED-SMD_4P", 4, "DiodeArray"));
    rows.push(("AMS1117-3.3", "Package_TO_SOT_SMD:SOT-223-3_TabPin2", 3, "Ldo"));
    rows.push(("XC6206P332MR", sot, 3, "Ldo"));
    for value in ["AP2112K-3.3", "ME6211C33M5G-N", "RT9013-33GB", "TLV75733PDBVR", "SPX3819M5-L-3-3"] {
        rows.push((value, "Package_TO_SOT_SMD:SOT-23-5", 5, "Ldo"));
    }
    for (value, pads) in [("TPS54331DR", 8), ("TPS5430DDAR", 9)] {
        rows.push((value, "Package_SO:SOIC-8", pads, "BuckSw"));
    }
    for value in ["TPS563201DDC", "AP63203WU-7", "AP63200WU"] {
        rows.push((value, "Package_TO_SOT_SMD:TSOT-23-6", 6, "BuckSw"));
    }
    rows.push(("TLV62569DBVR", "Package_TO_SOT_SMD:SOT-23-5", 5, "BuckSw"));
    for value in ["TPS2051CDBV", "STMPS2151STR"] {
        rows.push((value, "Package_TO_SOT_SMD:SOT-23-5", 5, "LoadSwitch"));
    }
    rows.push(("TPS22918DBV", "Package_TO_SOT_SMD:SOT-23-6", 6, "LoadSwitch"));
    for value in ["MAX809SEUR", "MAX810LEUR", "APX803S-31SA", "MAX809SN293"] {
        rows.push((value, sot, 3, "Supervisor"));
    }
    rows.push(("TPS3840PL30DBVR", "Package_TO_SOT_SMD:SOT-23-5", 5, "Supervisor"));
    for value in ["LM358DR", "TL072CD", "MCP6002-I/SN", "LMV358"] {
        rows.push((value, "Package_SO:SOIC-8", 8, "OpAmp"));
    }
    rows.push(("LM393DR", "Package_SO:SOIC-8", 8, "Comparator"));
    rows.push(("LM339N", "Package_DIP:DIP-14", 14, "Comparator"));
    rows.push(("LMV321", "Package_TO_SOT_SMD:SOT-23-5", 5, "OpAmp"));
    rows.push(("SRD-05VDC-SL-C", "Relay_THT:Relay", 5, "Relay"));
    check("power", &rows);
}
