//! Sound on wires and pictures on screens.
use crate::{Ns, PinId};
use std::rc::Rc;

/// A stretch of analog sound on a wire. Travels along nets, series resistors (also those of an amplifier's input) and
/// coupling capacitors, not into supplies.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    pub start: Ns,
    /// Samples per second.
    pub rate: u32,
    /// Voltage around the resting level.
    pub volts: Rc<[f32]>,
    /// Resistance on the way here, from which an input works out how much of it arrives. A sender puts its own there.
    pub ohms: f64,
}

/// One frame on an I2S bus: a left and a right sample, most significant bit first in 32 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct I2sFrame {
    pub left: i32,
    pub right: i32,
    /// Frames per second.
    pub rate: u32,
    /// Significant bits of a sample, and clocks per sample.
    pub bits: u8,
    pub slot: u8,
    /// Data starts one clock after WS moves (Philips); left-justified otherwise.
    pub delayed: bool,
}

/// The wires of an I2S chip. `data` is its data input for a DAC and its output for a microphone or ADC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct I2sPins {
    pub clock: PinId,
    pub select: PinId,
    pub data: PinId,
    /// The chip sends (microphone) instead of receiving (DAC).
    pub sends: bool,
}

/// What a display shows, or a monitor displays.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    /// Red, green, blue; row by row from the top left.
    pub rgb: Vec<u8>,
    /// Counts up with every change, so that a viewer can skip what it has.
    pub version: u64,
}
