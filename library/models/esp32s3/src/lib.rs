//! ESP32-S3: two Xtensa LX7 cores, the boot ROM, the flash cache, the peripherals and the pins, as a `board::Processor`.
//!
//! Register behaviour follows the ESP32-S3 Technical Reference Manual ("TRM", version 1.8) and the register headers of
//! ESP-IDF (Apache-2.0, `components/soc/esp32s3`), electrical figures the ESP32-S3 datasheet.
//!
//! Time inside the chip is counted in ticks of 480 MHz, the PLL: every bus and timer clock is a whole number of them. See
//! `clock.rs`. How a peripheral is put into the crate, and who looks after which file, is at the top of `soc.rs`.
// While the crate grows: the CPU, and with it most callers, is still to come, and some files have empty bodies.
#![allow(dead_code, clippy::unused_self)]
#![allow(clippy::doc_markdown)] // names from the manual
#![allow(clippy::verbose_bit_mask)] // register fields read better as masks
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod adc;
mod bus;
mod cache;
mod chip;
mod clock;
mod console;
mod counter;
mod crypto;
mod efuse;
mod events;
mod firmware;
mod flash;
mod gdma;
mod gpio;
mod i2c;
mod i2s;
mod interrupt;
mod lcd_cam;
mod ledc;
mod mcpwm;
mod memory;
mod nor;
mod outside;
mod pcnt;
mod pdm;
mod plain;
mod psram;
mod radio;
mod reset;
mod rmt;
mod rtc;
mod sleep;
mod soc;
mod spi;
mod supply;
mod system;
mod systimer;
mod timer_group;
mod uart;
mod unit;
mod usb_device;
mod usb_otg;
mod usb_serial_jtag;

pub use chip::{Esp32s3, Variant};
pub use firmware::Firmware;

use board::{Fabric, Model, PartId, PartSpec, Processor};
use std::path::Path;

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
    Ok(Box::new(Esp32s3::new(board, part, spec, firmware.as_ref())?))
}

// the tests of this crate link the whole library, and with it the module that is made of this crate
#[cfg(not(test))]
board::module! { processors: { &ESP32S3 => new } }

#[cfg(test)]
mod bench;
#[cfg(test)]
mod rig;
#[cfg(test)]
mod tests;
