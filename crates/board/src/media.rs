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

/// A side of something flat, seen from the front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Right,
    Bottom,
    Left,
}
impl Edge {
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Right => Self::Left,
            Self::Bottom => Self::Top,
            Self::Left => Self::Right,
        }
    }
}

/// How a display lies on its module: held so that its picture is the right way up. With the place of the pins on a board this says
/// how the picture stands there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mount {
    /// Where its row of pins is.
    pub pins: Edge,
    /// Roles of two pins in the order in which one reads: from left to right, or from the top down.
    pub from: &'static str,
    pub to: &'static str,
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
