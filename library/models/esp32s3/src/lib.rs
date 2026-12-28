//! ESP32-S3: two Xtensa LX7 cores in what `esp` has of the rest of the chip.

use board::{Fabric, Model, PartId, PartSpec, Processor};
use esp::Firmware;
use std::path::Path;
use xtensa::Cpu;

/// An ESP32-S3, alone or in a module.
pub type Esp32s3 = esp::Esp<Cpu>;

/// ESP32-S3, in a module or alone. The pads called TXD0 and RXD0 on a module are GPIO43 and GPIO44, those of the flash
/// GPIO26 to GPIO32.
#[rustfmt::skip]
const ESP32S3_PINS: &[&str] = &[
    "3V3", "GND", "EN", "VDD3P3", "VDD3P3_RTC", "VDD3P3_CPU", "VDDA", "VDD_SPI", "LNA_IN", "XTAL_P", "XTAL_N", "NC",
    "GPIO0", "GPIO1", "GPIO2", "GPIO3", "GPIO4", "GPIO5", "GPIO6", "GPIO7", "GPIO8", "GPIO9", "GPIO10", "GPIO11", "GPIO12",
    "GPIO13", "GPIO14", "GPIO15", "GPIO16", "GPIO17", "GPIO18", "GPIO19", "GPIO20", "GPIO21", "GPIO26", "GPIO27", "GPIO28",
    "GPIO29", "GPIO30", "GPIO31", "GPIO32", "GPIO33", "GPIO34", "GPIO35", "GPIO36", "GPIO37", "GPIO38", "GPIO39", "GPIO40",
    "GPIO41", "GPIO42", "GPIO43", "GPIO44", "GPIO45", "GPIO46", "GPIO47", "GPIO48",
];

pub const ESP32S3: Model = Model {
    name: "ESP32S3",
    roles: ESP32S3_PINS,
    required: &["GND", "EN", "GPIO0"],
    // a module has one supply pin, the bare chip several
    supplies: &[("3V3", "GND"), ("VDD3P3", "GND"), ("VDD3P3_RTC", "GND"), ("VDD3P3_CPU", "GND"), ("VDDA", "GND")],
    processor: true,
    // without the last three it would run and draw no current
    needs: &["supply", "flash_mb", "psram_mb", "psram_lines", "current_ma", "radio_ma", "sleep_ua"],
    ..Model::CHIP
};

fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    let firmware = program.map(Firmware::load).transpose()?;
    Ok(Box::new(Esp32s3::new(&esp::S3, vec![Cpu::new(0), Cpu::new(1)], board, part, spec, firmware.as_ref())?))
}

board::module! { processors: { &ESP32S3 => new } }
