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

#[cfg(test)]
mod bench;
#[cfg(test)]
mod rig;
#[cfg(test)]
mod tests;
