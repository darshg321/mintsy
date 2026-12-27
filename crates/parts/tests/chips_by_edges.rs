//! Everything that is asked of the SPI and I2C chips elsewhere, once more from a master that moves one pin at a time: an
//! FPGA, or firmware that bit-bangs. See `chips_support::BY_EDGES`.
#![allow(clippy::duplicate_mod)]
#[path = "chips_baro.rs"]
mod chips_baro;
#[path = "chips_flash.rs"]
mod chips_flash;
#[path = "chips_imu.rs"]
mod chips_imu;
#[path = "chips_osd.rs"]
mod chips_osd;
#[path = "coverage_usb.rs"]
mod coverage_usb;
