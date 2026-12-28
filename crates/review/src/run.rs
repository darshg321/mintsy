//! What happened while the board ran, for a review that need not guess.
use serde::Serialize;
use std::collections::BTreeMap;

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
