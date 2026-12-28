//! Boots the real firmware of a real board, with or without wiring faults, and writes down what happened.
//!
//! `run` plays the same script on every board, whatever is wrong with it, and nothing here looks at the faults.
//! A test can therefore hold a faulty board and the healthy one against the same assertion.
mod bench;
pub mod chip;
pub mod icey;
mod pilot;
mod record;
mod session;
mod small;

pub use bench::{ANALOG_OSD, Bench, Setup, cli_lines, is_here, mini_air_is_here, status};
pub use pilot::{FirmwareView, Port};
pub use record::{Outcome, SLIDERS, TILT_DEG, Traffic, run};
pub use session::{Session, board, exec, scratch};
pub use small::{blink, netlist};
pub use testbench::missing;
