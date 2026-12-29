//! What happened while the board ran, for a review that need not guess.
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Readings of a running board. Parts and nets by the names of the schematic.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Run {
    /// Simulated time before the readings were taken, in seconds.
    pub seconds: f64,
    /// Whether its processors ran their programs.
    pub with_programs: bool,
    /// Voltage of each net against ground.
    pub volts: BTreeMap<String, f64>,
    /// Amperes into each pad of a part, negative where they come out.
    pub amps: BTreeMap<String, Vec<(String, f64)>>,
    /// Chips for whose own consumption the library has no figure.
    pub unknown: Vec<String>,
    /// Clocks that ran, in hertz, by net.
    pub clocks: BTreeMap<String, f64>,
    /// Whether anything supplied it. Without that a run says nothing about the board.
    pub has_supply: bool,
    /// What the simulation found that keeps the board from working.
    pub faults: Vec<Fault>,
    /// What the copper did, if it was part of the circuit.
    pub seen: Option<Seen>,
}

/// An error of the board, in the words of the simulation.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Fault {
    pub says: String,
    /// What was measured.
    pub shows: Vec<String>,
    /// "power", "level": the kinds of findings.
    pub kind: &'static str,
    pub parts: Vec<String>,
    pub nets: Vec<String>,
    /// What tells it apart from others about the same parts and nets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
}
impl Fault {
    /// It is about the same trouble, though perhaps told in other words.
    pub fn is_same(&self, other: &Self) -> bool {
        (self.kind, &self.parts, &self.nets, &self.about) == (other.kind, &other.parts, &other.nets, &other.about)
    }
}

/// What a run with real wires showed.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Seen {
    pub disturbed: Vec<Disturbed>,
    pub sags: Vec<Sag>,
    /// Where the field of the whole board comes nearest to the limit.
    pub field: Option<Field>,
    /// Lines on which something was sent. The run says nothing about the others.
    pub moved: BTreeSet<String>,
}

/// What came over at an input. Pins as "U1.3".
#[derive(Debug, Clone, Serialize)]
pub struct Disturbed {
    pub pin: String,
    pub net: String,
    /// The line it came from.
    pub by: String,
    /// From a neighbour; else its own line rang.
    pub coupled: bool,
    pub volts: f64,
    /// The input took it for an edge.
    pub crossed: bool,
}

/// The deepest dip of a supply at a chip.
#[derive(Debug, Clone, Serialize)]
pub struct Sag {
    pub pin: String,
    pub net: String,
    pub volts: f64,
}

/// In dBµV/m at 3 m.
#[derive(Debug, Clone, Serialize)]
pub struct Field {
    pub hertz: f64,
    pub low: f64,
    pub level: f64,
    pub high: f64,
    pub limit: f64,
    /// The line that gives most of it.
    pub net: String,
}

impl Run {
    /// Amperes into a pad; 0 for one that nobody measured.
    pub fn into_pad(&self, part: &str, pad: &str) -> f64 {
        let pads = self.amps.get(part).into_iter().flatten();
        pads.filter(|(number, _)| number == pad).map(|(_, amps)| amps).sum()
    }

    /// How to name the readings in a report.
    pub fn words(&self) -> String {
        if self.with_programs {
            format!("measured while the board ran its programs for {:.1} s", self.seconds)
        } else {
            "from the board switched on without programs, with the supply currents of the datasheets".into()
        }
    }
}
