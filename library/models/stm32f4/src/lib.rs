//! STM32F405: peripherals, the `Soc` that puts them on the core's bus, and `Stm32f4`, the whole chip as a
//! `Processor` of a board. Register behaviour follows the reference manual RM0090, pins and typical values the datasheet
//! DS8626.
//!
//! Time inside the chip is counted in HCLK cycles, because every bus and timer clock is a whole fraction of
//! HCLK. Only the board, USB and the watchdog clocks live in nanoseconds.
mod adc;
mod alternate;
mod clock;
mod dma;
mod events;
mod exti;
mod firmware;
mod flash;
mod gpio;
mod i2c;
mod machine;
mod misc;
mod paced;
mod pwm;
mod rcc;
mod rtc;
mod soc;
mod spi;
mod supply;
#[cfg(test)]
mod tests;
mod timer;
mod timer_bus;
mod usart;
mod watchdog;

pub use firmware::Firmware;
pub use machine::Stm32f4;
pub use rcc::ResetCause;
pub use soc::Soc;

use board::{Fabric, Model, PartId, PartSpec, Processor};
use std::path::Path;

pub const STM32F405: Model = Model {
    name: "STM32F405",
    roles: &["BOOT0", "NRST", "VBAT", "VDD", "VDDA", "VSS", "VSSA", "VCAP_1", "VCAP_2"], // and PA0..PI15
    required: &["VDD", "VSS", "NRST", "BOOT0", "PA0"],
    supplies: &[("VDD", "VSS"), ("VDDA", "VSSA"), ("VBAT", "VSS")],
    processor: true,
    ..Model::CHIP
};

fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    let firmware = program.map(Firmware::load).transpose()?;
    let mut chip = Stm32f4::new(board, part, firmware.as_ref())?;
    chip.set_figures(spec);
    Ok(Box::new(chip))
}

board::module! { processors: { &STM32F405 => new } }
