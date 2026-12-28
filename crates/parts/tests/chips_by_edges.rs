//! Everything that is asked of the SPI and I2C chips elsewhere, once more from a master that moves one pin at a time: an
//! FPGA, or firmware that bit-bangs. See `chips_support::BY_EDGES`.
#![allow(clippy::duplicate_mod, clippy::unwrap_used)]
#[path = "../../../library/models/bmp280/tests/chip.rs"]
mod chips_baro;
#[path = "chips_card.rs"]
mod chips_card;
#[path = "chips_flash.rs"]
mod chips_flash;
#[path = "chips_imu.rs"]
mod chips_imu;
#[path = "chips_osd.rs"]
mod chips_osd;
#[path = "chips_support.rs"]
mod chips_support;
#[path = "chips_usb_host.rs"]
mod chips_usb_host;
#[path = "coverage_usb.rs"]
mod coverage_usb;
#[path = "sensors/icm456xx.rs"]
mod icm456xx;
#[path = "sensors/mcp23xxx.rs"]
mod mcp23xxx;
#[path = "sensors/qmc6309.rs"]
mod qmc6309;
#[path = "sensors/sgp4x.rs"]
mod sgp4x;
#[path = "sensors/sht4x.rs"]
mod sht4x;
#[path = "sensors/ssd1306.rs"]
mod ssd1306;
#[path = "sensors/st25dv.rs"]
mod st25dv;
#[path = "sensors/support.rs"]
mod support;
#[path = "sensors/tcs34xx.rs"]
mod tcs34xx;
