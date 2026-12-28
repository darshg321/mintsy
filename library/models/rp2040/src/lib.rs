//! The RP2040 of Raspberry Pi: two Cortex-M0+, the real boot ROM, the flash on the board behind the cache, PIO, DMA, USB and the
//! rest. Numbers of chapters, sections and tables are those of the RP2040 datasheet.
//!
//! Time inside is counted in cycles of clk_sys (`time`). `soc` holds the parts together and has the address map, `chip` is the part
//! on the board. Each peripheral is a file: its state, and its registers as methods of `Soc`, because most of them reach
//! pins, interrupts or the DMA.
#![allow(clippy::doc_markdown)] // names of registers and signals, as the datasheet writes them
#![allow(clippy::verbose_bit_mask)] // register fields read better as masks
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod adc;
mod chip;
mod clocks;
mod dma;
mod gpio;
mod i2c;
mod nor;
mod pio;
mod pio_bus;
mod pwm;
mod rounds;
mod sio;
mod soc;
mod spi;
mod ssi;
mod system;
mod time;
mod timer;
mod uart;
mod usb;
mod xip;

pub use chip::Rp2040;

use board::{Fabric, Model, PartId, PartSpec, Processor};
use std::path::Path;

pub const RP2040: Model = Model {
    name: "RP2040",
    roles: &[
        "IOVDD",
        "DVDD",
        "GND",
        "USB_VDD",
        "ADC_AVDD",
        "VREG_VIN",
        "VREG_VOUT",
        "RUN",
        "TESTEN",
        "XIN",
        "XOUT",
        "SWCLK",
        "SWDIO",
        "USB_DP",
        "USB_DM",
        "QSPI_SCLK",
        "QSPI_SS",
        "QSPI_SD0",
        "QSPI_SD1",
        "QSPI_SD2",
        "QSPI_SD3",
        "GPIO0",
        "GPIO1",
        "GPIO2",
        "GPIO3",
        "GPIO4",
        "GPIO5",
        "GPIO6",
        "GPIO7",
        "GPIO8",
        "GPIO9",
        "GPIO10",
        "GPIO11",
        "GPIO12",
        "GPIO13",
        "GPIO14",
        "GPIO15",
        "GPIO16",
        "GPIO17",
        "GPIO18",
        "GPIO19",
        "GPIO20",
        "GPIO21",
        "GPIO22",
        "GPIO23",
        "GPIO24",
        "GPIO25",
        "GPIO26",
        "GPIO27",
        "GPIO28",
        "GPIO29",
    ],
    required: &["IOVDD", "GND"],
    supplies: &[("IOVDD", "GND"), ("VREG_VIN", "GND"), ("USB_VDD", "GND"), ("ADC_AVDD", "GND")],
    needs: &["run_ma", "sleep_ma", "dormant_ma"],
    processor: true,
    ..Model::CHIP
};

fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    Ok(Box::new(Rp2040::new(board, part, spec, program)?))
}

board::module! { processors: { &RP2040 => new } }
