//! The chips of Espressif's ESP32-S3 generation: boot ROM, flash cache, peripherals and pins, as a `board::Processor` around any
//! CPU core. A chip is a module of the library that hands its cores and its [`Chip`] to [`Esp::new`].
//!
//! Registers, signals of the GPIO matrix and interrupt sources have the numbers and the layout of the ESP32-S3 everywhere in this
//! crate. Its relatives have the same peripherals with other numbers; `layout.rs` translates where the bus and the board come in, so
//! no peripheral knows which chip it is in.
//!
//! Register behaviour follows the ESP32-S3 Technical Reference Manual ("TRM", version 1.8), that of the ESP32-C3 ("C3 TRM",
//! version 1.4) and the register headers of ESP-IDF (Apache-2.0, `components/soc`), electrical figures the datasheets.
//!
//! Time inside the chip is counted in ticks of 480 MHz, the PLL: every bus and timer clock is a whole number of them. See
//! `clock.rs`. How a peripheral is put into the crate, and who looks after which file, is at the top of `soc.rs`.
// While the crate grows: the CPU, and with it most callers, is still to come, and some files have empty bodies.
#![allow(dead_code, clippy::unused_self)]
#![allow(clippy::doc_markdown)] // names from the manual
#![allow(clippy::verbose_bit_mask)] // register fields read better as masks
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod adc;
mod adc_once;
mod bus;
mod cache;
mod chip;
mod chips;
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
mod layout;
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

pub use chip::{Esp, Variant};
pub use chips::{C3, Chip, S3};
pub use firmware::Firmware;

#[cfg(test)]
mod bench;
#[cfg(test)]
mod rig;
#[cfg(test)]
mod tests;
