//! `BoardSpec`: the netlist handed from the `KiCad` importer to the simulator (also `board.json` on disk).
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BoardSpec {
    pub name: String,
    /// References of the chips that run a program: microcontrollers and FPGAs, e.g. `["U4"]`.
    #[serde(default)]
    pub processors: Vec<String>,
    /// Every net name. `PinSpec::net` must be one of these.
    pub nets: Vec<String>,
    pub parts: Vec<PartSpec>,
    /// Faults that were injected into this spec, for display only.
    #[serde(default)]
    pub faults: Vec<String>,
}

/// A program for one of the processors and the way it gets there: `[program.U2]` in `board.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Program {
    /// Reference of the processor that runs it.
    pub processor: String,
    pub file: PathBuf,
    /// Put it into this memory chip before power-on, `offset` bytes from its start.
    pub into: Option<String>,
    pub offset: usize,
    /// Load it through this USB chip after power-on, as a programming tool on the computer does.
    pub over: Option<String>,
    /// What that tool drives: its name for a line -> pin of the USB chip.
    pub pins: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PartSpec {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub value: String,
    /// Simulation model name from the DESIGN.md pin table, "Unmodelled" when there is none.
    pub model: String,
    /// Plugged into a connector rather than soldered on.
    #[serde(default)]
    pub external: bool,
    /// A plug that is not in its connector at the start.
    #[serde(default)]
    pub pulled_out: bool,
    #[serde(default)]
    pub params: Map<String, Value>,
    pub pins: Vec<PinSpec>,
    /// Of a part without a model: what its pads may do to the rest of the board.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gives: BTreeMap<String, Gives>,
    /// Pads that need a supply, of a part whose model does not say so to the board: one without a model, or a processor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<String>,
}

/// What a pad of a part without a model may do, as far as its symbol tells. The likeliest to hold a net at a voltage comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Gives {
    /// It is the output of a supply.
    Power,
    /// It drives a signal.
    Signal,
    /// Its symbol does not say.
    Perhaps,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PinSpec {
    /// Pad number, e.g. "12" or "A6".
    pub number: String,
    /// Role name from the DESIGN.md pin table, e.g. "CS". For a processor: "PA5", "VDD", "BOOT0", "NRST"...
    pub name: String,
    /// `None` when the pad is not connected.
    pub net: Option<String>,
}

impl PartSpec {
    pub fn param_f64(&self, key: &str, fallback: f64) -> f64 {
        self.params.get(key).and_then(Value::as_f64).unwrap_or(fallback)
    }
    pub fn param_str<'a>(&'a self, key: &str, fallback: &'a str) -> &'a str {
        self.params.get(key).and_then(Value::as_str).unwrap_or(fallback)
    }
}
