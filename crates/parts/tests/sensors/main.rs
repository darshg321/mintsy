//! Sensors, displays, expanders and memories against their datasheets, and against the transactions and formulas of
//! independent drivers. The parts are looked up in the library by part number, as the importer does it.
#![allow(clippy::unwrap_used)]
#[path = "../chips_support.rs"]
mod chips_support;
mod currents;
mod icm456xx;
mod mcp23xxx;
mod qmc6309;
mod sgp4x;
mod sht4x;
mod ssd1306;
mod st25dv;
mod support;
mod tcs34xx;
