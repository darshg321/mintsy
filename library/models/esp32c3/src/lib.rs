//! ESP32-C3: one RISC-V core in what `esp` has of the rest of the chip.

use board::{Fabric, Model, PartId, PartSpec, Processor};
use esp::Firmware;
use riscv::{Config, Cpu};
use std::path::Path;

/// An ESP32-C3, alone or in a module.
pub type Esp32c3 = esp::Esp<Cpu>;

/// In a module or alone. The pads called TXD0 and RXD0 on a module are GPIO21 and GPIO20, those of the flash GPIO12 to GPIO17.
/// `VDD_SPI` can be GPIO11.
#[rustfmt::skip]
const ESP32C3_PINS: &[&str] = &[
    "3V3", "GND", "EN", "VDD3P3", "VDD3P3_RTC", "VDD3P3_CPU", "VDDA", "VDD_SPI", "LNA_IN", "XTAL_P", "XTAL_N", "NC",
    "GPIO0", "GPIO1", "GPIO2", "GPIO3", "GPIO4", "GPIO5", "GPIO6", "GPIO7", "GPIO8", "GPIO9", "GPIO10", "GPIO11", "GPIO12",
    "GPIO13", "GPIO14", "GPIO15", "GPIO16", "GPIO17", "GPIO18", "GPIO19", "GPIO20", "GPIO21",
];

pub const ESP32C3: Model = Model {
    name: "ESP32C3",
    roles: ESP32C3_PINS,
    required: &["GND", "EN", "GPIO9"],
    // a module has one supply pin, the bare chip several
    supplies: &[("3V3", "GND"), ("VDD3P3", "GND"), ("VDD3P3_RTC", "GND"), ("VDD3P3_CPU", "GND"), ("VDDA", "GND")],
    processor: true,
    // without the last three it would run and draw no current
    needs: &["supply", "flash_mb", "current_ma", "radio_ma", "sleep_ua"],
    ..Model::CHIP
};

fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    let firmware = program.map(Firmware::load).transpose()?;
    let core = Cpu::new(0, Config::ESP32C3);
    Ok(Box::new(Esp32c3::new(&esp::C3, vec![core], board, part, spec, firmware.as_ref())?))
}

board::module! { processors: { &ESP32C3 => new } }
