//! Everything that is asked of the SPI and I2C chips elsewhere, once more from a master that moves one pin at a time: an
//! FPGA, or firmware that bit-bangs. The name of this program does it, see `testbench::by_edges`.
#![allow(clippy::unwrap_used)]
#[path = "../../../library/models/at7456e/tests/chip.rs"]
mod at7456e;
#[path = "../../../library/models/bmp280/tests/chip.rs"]
mod bmp280;
#[path = "coverage_usb.rs"]
mod coverage_usb;
#[path = "../../../library/models/icm42688p/tests/chip.rs"]
mod icm42688p;
#[path = "../../../library/models/icm456xx/tests/chip.rs"]
mod icm456xx;
#[path = "../../../library/models/max3421e/tests/chip.rs"]
mod max3421e;
#[path = "../../../library/models/mcp23xxx/tests/chip.rs"]
mod mcp23xxx;
#[path = "../../../library/models/qmc6309/tests/chip.rs"]
mod qmc6309;
#[path = "../../../library/models/sd_card/tests/chip.rs"]
mod sd_card;
#[path = "../../../library/models/sgp4x/tests/chip.rs"]
mod sgp4x;
#[path = "../../../library/models/sht4x/tests/chip.rs"]
mod sht4x;
#[path = "../../../library/models/ssd1306/tests/chip.rs"]
mod ssd1306;
#[path = "../../../library/models/st25dvxxkc/tests/chip.rs"]
mod st25dvxxkc;
#[path = "../../../library/models/tcs34xx/tests/chip.rs"]
mod tcs34xx;
#[path = "../../../library/models/w25q128/tests/chip.rs"]
mod w25q128;
