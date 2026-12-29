//! The board engine: nets, pins, voltages, buses and findings. Knows nothing about any CPU.
//!
//! A pin either floats or drives its net as a voltage behind a resistance. Logic levels are always read back
//! from the solved net, and bus traffic only reaches a chip if the netlist really connects it, so wiring
//! faults show up as the behaviour they would cause.
mod bounce;
mod bus;
mod charge;
mod checks;
mod chip_guard;
mod clock;
mod copper;
mod ears;
mod edges;
mod fabric;
mod feeds;
mod figures;
mod finding;
mod guard;
mod inspect;
mod measure;
mod media;
mod model;
mod module;
pub mod needs;
mod noise;
mod over;
mod part;
mod paths;
mod play;
mod probe;
mod processor;
mod pulls;
mod rails;
mod setting;
mod settle;
mod shock;
mod silence;
mod solver;
mod sound;
mod spec;
mod state;
mod summary;
mod takers;
mod trace;
mod transfer;
mod trouble;
mod unknown;
mod unrest;
mod usb;
mod wires;

/// Where a model gets files and the time of day from, so that it also works in a browser.
pub use host;

pub use bus::I2cResult;
pub use charge::CHARGES_FROM;
pub use chip_guard::{lend, processor as guarded_processor};
pub use clock::Clock;
pub use copper::{Arrival, Copper, Curve, Reply, Source};
pub use fabric::{Fabric, ModelFactory, PinEvent};
pub use figures::Figures;
pub use finding::{Evidence, Finding, Kind, Story};
pub use guard::part as guarded_part;
pub use measure::{Meter, PartReading, PinReading};
pub use media::{Edge, I2sFrame, I2sPins, Mount, Screen, Sound};
pub use model::Model;
pub use module::{FINGERPRINT, Module, NewPart, NewProcessor};
pub use noise::{Field, Radiator, Rate, Spectrum, Traffic};
pub use part::{Branch, Ctx, I2cTarget, I2sTarget, Lanes, Part, PdmTarget, SpiTarget};
pub use probe::VoltSample;
pub use processor::{Ahead, Control, Line, Processor, SerialPort, UsbFunction};
pub use rails::Supply;
pub use setting::{Setting, SettingKind};
pub use shock::{Air, Struck};
pub use spec::{BoardSpec, Gives, PartSpec, PinSpec, Program};
pub use summary::{CopperRun, Disturbed, Sag};
pub use trace::{I2cKind, TraceEvent};
pub use usb::{UsbDevice, UsbPacket, UsbReply, UsbToken};
pub use wires::{EdgeAt, EdgeLook, Feeder};

/// Virtual time in nanoseconds since power-on.
pub type Ns = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PinId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PartId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Low,
    High,
    /// Undriven, or between the input thresholds.
    Floating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// One UART character on a wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SerialByte {
    pub value: u8,
    pub baud: u32,
    pub inverted: bool,
    pub two_stop_bits: bool,
    pub even_parity: bool,
    pub odd_parity: bool,
}

impl SerialByte {
    /// 8N1, not inverted.
    pub fn new(value: u8, baud: u32) -> Self {
        Self { value, baud, inverted: false, two_stop_bits: false, even_parity: false, odd_parity: false }
    }

    /// Time the character occupies the wire.
    pub fn duration(&self) -> Ns {
        let bits = 10 + u64::from(self.two_stop_bits) + u64::from(self.even_parity || self.odd_parity);
        bits * 1_000_000_000 / u64::from(self.baud.max(1))
    }

    /// The bits on the wire up to the stop bit, the first one lowest, and how many: start bit 0, data, parity.
    pub(crate) fn frame(&self) -> (u16, u32) {
        let mut frame = u16::from(self.value) << 1;
        let mut bits = 9;
        if self.even_parity || self.odd_parity {
            let ones = self.value.count_ones() as u16 + u16::from(self.odd_parity);
            frame |= (ones & 1) << bits;
            bits += 1;
        }
        (frame, bits)
    }

    /// Within the 3 percent or so that a UART tolerates.
    pub fn matches(&self, baud: u32, inverted: bool) -> bool {
        self.inverted == inverted && u64::from(self.baud.abs_diff(baud)) * 100 <= u64::from(baud) * 3
    }

    /// What an 8N1 receiver set to `baud` makes of this character: the byte itself when the settings match,
    /// a garbled one when they do not, `None` when it sees no start bit or a broken stop bit.
    pub fn heard_at(&self, baud: u32, inverted: bool) -> Option<u8> {
        if self.baud == 0 || baud == 0 {
            return None;
        }
        let (frame, bits) = self.frame();
        let level = |bit: u64| -> bool {
            (if bit < u64::from(bits) { frame >> bit & 1 == 1 } else { true }) != (self.inverted != inverted)
        };
        // The receiver triggers on the first falling edge it sees and samples in the middle of its own bits.
        let start = if self.inverted == inverted {
            0
        } else {
            (0..=u64::from(bits)).find(|b| !level(*b) && (*b == 0 || level(*b - 1)))?
        };
        let sample = |bit: u64| level(start + (2 * bit + 1) * u64::from(self.baud) / (2 * u64::from(baud)));
        if sample(0) || !sample(9) {
            return None;
        }
        Some((0..8).fold(0, |value, bit| value | u8::from(sample(bit + 1)) << bit))
    }
}

/// A fast digital burst handled as one object instead of one event per edge (`DShot`, ESC telemetry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wave {
    pub start: Ns,
    pub length: Ns,
    /// Level outside the burst.
    pub idle_high: bool,
    /// (offset from `start`, level from then on), sorted by offset.
    pub edges: Vec<(u32, bool)>,
}

impl Wave {
    pub fn level_at(&self, time: Ns) -> bool {
        let Some(offset) = time.checked_sub(self.start).filter(|o| *o < self.length) else {
            return self.idle_high;
        };
        let after = self.edges.partition_point(|(at, _)| Ns::from(*at) <= offset);
        if after == 0 { self.idle_high } else { self.edges[after - 1].1 }
    }
}

/// Bits that a chip sends one after the other and far faster than anybody wants single edges, such as the lanes of a digital
/// video link: a few hundred at a time, when they are over. Bit `first + k` is on the wire from edge `first + k` of the
/// clock to the next one, so lanes with the same clock fit together, and nothing is lost between two pieces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    pub clock: Clock,
    pub first: u64,
    pub count: u32,
    /// 64 each, the first one lowest.
    pub words: Vec<u64>,
}

impl Stream {
    /// Bit `index`, counted from `first`.
    pub fn bit(&self, index: u32) -> bool {
        self.words.get((index / 64) as usize).is_some_and(|word| word >> (index % 64) & 1 == 1)
    }
}

/// An analog video signal. Pixels are rendered by the app; the board tracks who made the picture, which OSD
/// chips drew on it and the hops it took.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct VideoSignal {
    /// Part that generates the picture, e.g. "CAM1".
    pub source: String,
    pub pal: bool,
    /// OSD chips that drew on it, in order.
    pub overlays: Vec<String>,
    /// `CAM1.VIDEO`, `/CAM_VID`, `C17`, `U6.VIN`, ...
    pub path: Vec<String>,
}
