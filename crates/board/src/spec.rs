//! `BoardSpec`: the netlist handed from the `KiCad` importer to the simulator (also `board.json` on disk).
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BoardSpec {
    pub name: String,
    /// Reference of the microcontroller, e.g. "U4".
    pub mcu: Option<String>,
    /// Every net name. `PinSpec::net` must be one of these.
    pub nets: Vec<String>,
    pub parts: Vec<PartSpec>,
    /// Faults that were injected into this spec, for display only.
    #[serde(default)]
    pub faults: Vec<String>,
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
    #[serde(default)]
    pub params: Map<String, Value>,
    pub pins: Vec<PinSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PinSpec {
    /// Pad number, e.g. "12" or "A6".
    pub number: String,
    /// Role name from the DESIGN.md pin table, e.g. "CS". For the MCU: "PA5", "VDD", "BOOT0", "NRST"...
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
