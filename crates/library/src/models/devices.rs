//! Things that are plugged into a board: cards, USB devices, monitors.
use super::{Model, PLUG};

const USB: Model = Model { roles: &["VBUS", "GND", "DP", "DM", "CC"], supplies: &[("VBUS", "GND")], ..PLUG };

pub(super) const MODELS: &[Model] = &[
    Model { name: "UsbKeyboard", ..USB },
    Model { name: "UsbMouse", ..USB },
    Model { name: "UsbStick", ..USB },
    Model {
        name: "SdCard",
        roles: &["VDD", "GND", "CLK", "CMD", "DAT0", "DAT1", "DAT2", "DAT3"],
        supplies: &[("VDD", "GND")],
        shared_output: Some(("DAT0", "DAT3")),
        ..PLUG
    },
    Model { name: "VgaMonitor", roles: &["RED", "GREEN", "BLUE", "HSYNC", "VSYNC", "GND"], ..PLUG },
];
