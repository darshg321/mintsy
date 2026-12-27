//! Things that are plugged into a board: cards, USB devices, monitors.
use super::{Model, PLUG};

pub(super) const MODELS: &[Model] = &[Model {
    name: "SdCard",
    roles: &["VDD", "GND", "CLK", "CMD", "DAT0", "DAT1", "DAT2", "DAT3"],
    supplies: &[("VDD", "GND")],
    shared_output: Some(("DAT0", "DAT3")),
    ..PLUG
}];
