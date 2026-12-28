//! Microchip's 8-bit AVR chips: the units around the core `avr`, and `Avr8`, the whole chip as a `Processor` of a board. Which chip it is
//! says the figure `chip` of the library entry; what is in it says a file in `chips`, see `chip`.
//!
//! Registers behave as in the datasheets DS40002061 (ATmega48 to 328), DS40002211 (ATmega640 to 2561), Atmel-7766 (ATmega16U4 and 32U4) and
//! Atmel-2586 (ATtiny25 to 85). The chapters and tables have the same names in all of them, so comments name those and not numbers.
//!
//! Time inside the chip is counted in cycles of the CPU, which is also the clock of the I/O units. The board, the watchdog, and
//! writing of flash and EEPROM live in nanoseconds.
#![allow(clippy::doc_markdown)] // names from the datasheets
#![allow(clippy::precedence)] // shifts bind tighter than masks, which rustfmt's spacing does not hide
#![cfg_attr(test, allow(clippy::unwrap_used, unused))] // TODO unused
mod adc;
mod chip;
mod clock;
mod events;
mod firmware;
mod machine;
mod map;
mod nonvolatile;
mod ports;
mod power;
mod soc;
mod spi;
mod supply;
#[cfg(test)]
mod tests;
mod timer;
mod timer_registers;
mod twi;
mod usart;
mod usb;
mod usi;

use board::{Fabric, Model, PartId, PartSpec, Processor};
use std::path::Path;

pub const AVR8: Model = Model {
    name: "AVR8",
    // and the pins of the ports, PA0 to PL7; VIN and 3V3 are those of Arduino modules
    roles: &[
        "VCC", "GND", "AVCC", "AREF", "RESET", "XTAL1", "XTAL2", "ADC6", "ADC7", "UVCC", "UGND", "UCAP", "VBUS", "D+", "D-",
        "PEN", "VIN", "3V3",
    ],
    required: &["VCC", "GND"],
    supplies: &[("VCC", "GND"), ("AVCC", "GND")],
    processor: true,
    needs: &["chip"],
    ..Model::CHIP
};

fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    let firmware = program.map(firmware::Firmware::load).transpose()?;
    Ok(Box::new(machine::Avr8::new(spec, board, part, firmware.as_ref())?))
}

board::module! { processors: { &AVR8 => new } }
