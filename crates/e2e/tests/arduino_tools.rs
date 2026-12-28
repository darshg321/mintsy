//! Arduino's own uploader, unmodified, with a board of the simulator plugged in: a netlist as KiCad exports it, with an ATmega328P in its
//! 32-pin package and an FT232RL. Skipped without the files that `arduino.rs` names and without avrdude.
#![allow(clippy::unwrap_used)]
use e2e::icey::printed;
use e2e::{exec, missing, scratch};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn tools() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tools")
}

/// The only file at `folder/*/name`, whatever the version is.
fn versioned(folder: &str, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(tools().join(folder)).ok()?.flatten().map(|version| version.path().join(name)).find(|path| path.is_file())
}

/// An Arduino Uno or Nano as a netlist: (reference, value, footprint, symbol), and the wires with their pads.
fn netlist() -> String {
    let parts = [
        ("U1", "ATmega328P-AU", "Package_QFP:TQFP-32_7x7mm_P0.8mm", "MCU_Microchip_ATmega:ATmega328P-A"),
        ("U2", "FT232RL", "Package_SO:SSOP-28_5.3x10.2mm_P0.65mm", "Interface_USB:FT232RL"),
        ("Y1", "16MHz", "Crystal:Crystal_HC49-4H_Vertical", "Device:Crystal"),
        ("C1", "100nF", "Capacitor_SMD:C_0603_1608Metric", "Device:C"),
        ("C2", "100nF", "Capacitor_SMD:C_0603_1608Metric", "Device:C"),
        ("R1", "10k", "Resistor_SMD:R_0603_1608Metric", "Device:R"),
        ("J1", "USB", "Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical", "Connector:Conn_01x04_Pin"),
    ];
    let wires: BTreeMap<&str, &str> = BTreeMap::from([
        ("+5V", "U1.4 U1.6 U1.18 U2.4 U2.20 R1.2 J1.1"),
        ("GND", "U1.3 U1.5 U1.21 U2.7 U2.18 U2.21 U2.25 U2.26 C2.2 J1.4"),
        ("/RESET", "U1.29 R1.1 C1.2"),
        ("/DTR", "U2.2 C1.1"),
        ("/RX", "U1.30 U2.1"),
        ("/TX", "U1.31 U2.5"),
        ("/X1", "U1.7 Y1.1"),
        ("/X2", "U1.8 Y1.2"),
        ("/V3", "U2.17 C2.1"),
        ("/D-", "U2.16 J1.2"),
        ("/D+", "U2.15 J1.3"),
    ]);
    let mut text = "(export (version \"E\")\n (components\n".to_owned();
    for (reference, value, footprint, symbol) in parts {
        let (lib, name) = symbol.split_once(':').unwrap();
        writeln!(text, "  (comp (ref \"{reference}\") (value \"{value}\") (footprint \"{footprint}\") (libsource (lib \"{lib}\") (part \"{name}\") (description \"\")))").unwrap();
    }
    text += " )\n (nets\n";
    for (code, (name, pads)) in (1..).zip(wires) {
        write!(text, "  (net (code \"{code}\") (name \"{name}\")").unwrap();
        for (reference, pin) in pads.split(' ').map(|pad| pad.split_once('.').unwrap()) {
            write!(text, " (node (ref \"{reference}\") (pin \"{pin}\"))").unwrap();
        }
        text += ")\n";
    }
    text + " ))\n"
}

#[test]
fn avrdude_writes_a_sketch_and_reads_it_back() {
    let files = tools().join("avr/e2e");
    let (boot, sketch) = (files.join("optiboot_atmega328.hex"), files.join("uno/avr_serial.ino.hex"));
    let avrdude = "arduino/data/packages/arduino/tools/avrdude";
    let (Some(program), Some(settings)) = (versioned(avrdude, "bin/avrdude"), versioned(avrdude, "etc/avrdude.conf")) else {
        return missing("avrdude");
    };
    if let Some(file) = [&boot, &sketch].into_iter().find(|file| !file.is_file()) {
        return missing(file.display());
    }
    let (net, board) = (scratch().join("uno.net"), scratch().join("uno.toml"));
    std::fs::write(&net, netlist()).unwrap();
    let boot = boot.canonicalize().unwrap();
    let text = format!(
        "[board]\nname = \"uno\"\nschematic = \"uno.net\"\nfirmware = {boot:?}\n[parts.U1]\nparams = {{ fuses = \"FF DE FD\" }}\n\
         [plugs.PC1]\nmodel = \"UsbHost\"\nwires = {{ VBUS = \"J1.1\", DM = \"J1.2\", DP = \"J1.3\", GND = \"J1.4\" }}\n"
    );
    std::fs::write(&board, text).unwrap();
    let write = format!("flash:w:{}:i", sketch.canonicalize().unwrap().display());
    let words =
        ["-C", settings.to_str().unwrap(), "-p", "m328p", "-c", "arduino", "-P", "/dev/ttyUSB0", "-b", "115200", "-U", &write];
    let command: Vec<String> = [program.to_str().unwrap()].into_iter().chain(words).map(str::to_owned).collect();
    let result = exec(&board, false, &command);
    let said = printed(&result);
    assert!(said.contains("bytes of flash verified") && result["exit_code"] == 0, "{result}");
    assert_ne!(result["state"]["processors"]["U1"]["state"], "empty", "{result}");
}
