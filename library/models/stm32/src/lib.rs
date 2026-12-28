//! STM32 microcontrollers: peripherals, the `Soc` that puts them on the core's bus, and `Stm32`, the whole chip as a
//! `Processor` of a board. Which chip it is says `[params.chip]` in the entry of the library, see `chip`. Register behaviour follows the reference manual RM0090, pins and typical values the datasheet
//! DS8626.
//!
//! Time inside the chip is counted in HCLK cycles, because every bus and timer clock is a whole fraction of
//! HCLK. Only the board, USB and the watchdog clocks live in nanoseconds.
mod adc;
mod channels;
mod chip;
mod clock;
mod dma;
mod events;
mod exti;
mod firmware;
mod flash;
mod flash_pages;
mod gpio;
mod i2c;
mod machine;
mod misc;
mod paced;
mod pads_f1;
mod pwm;
mod rcc;
mod rtc;
mod rtc_f1;
mod signal;
mod soc;
mod spi;
mod supply;
#[cfg(test)]
mod tests;
mod timer;
mod timer_bus;
mod usart;
mod usb_device;
mod watchdog;

pub use chip::Chip;
pub use firmware::Firmware;
pub use machine::Stm32;
pub use rcc::ResetCause;
pub use soc::Soc;

use chip::Core;
use cortexm::{Arch, V6m, V6mM0, V7em, V7m};

use board::{Fabric, Model, PartId, PartSpec, Processor};
use std::path::Path;

pub const STM32: Model = Model {
    name: "STM32",
    // and PA0..PK15
    roles: &[
        "BOOT0",
        "NRST",
        "VBAT",
        "VDD",
        "VDDA",
        "VSS",
        "VSSA",
        "VREF+",
        "VREF-",
        "VCAP_1",
        "VCAP_2",
        "PDR_ON",
        "BYPASS_REG",
        "VDDUSB",
        "VDDIO2",
        "VLCD",
        "OSC_IN",
        "OSC_OUT",
        "NC",
    ],
    required: &["VDD", "VSS", "NRST", "BOOT0", "PA0"],
    supplies: &[("VDD", "VSS"), ("VDDA", "VSSA"), ("VREF+", "VSSA"), ("VBAT", "VSS")],
    processor: true,
    ..Model::CHIP
};

fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    let firmware = program.map(Firmware::load).transpose()?;
    let chip = Chip::new(&spec.params)?;
    Ok(match chip.core {
        Core::M4F => boxed::<V7em>(chip, spec, board, part, firmware.as_ref())?,
        Core::M3 => boxed::<V7m>(chip, spec, board, part, firmware.as_ref())?,
        Core::M0Plus => boxed::<V6m>(chip, spec, board, part, firmware.as_ref())?,
        Core::M0 => boxed::<V6mM0>(chip, spec, board, part, firmware.as_ref())?,
    })
}

fn boxed<A: Arch>(
    chip: Chip,
    spec: &PartSpec,
    board: &mut Box<Fabric>,
    part: PartId,
    firmware: Option<&Firmware>,
) -> Result<Box<dyn Processor>, String> {
    let mut chip = Stm32::<A>::new(chip, board, part, firmware)?;
    chip.set_figures(spec);
    Ok(Box::new(chip))
}

board::module! { processors: { &STM32 => new } }
