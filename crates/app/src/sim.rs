//! What the app needs from a running board. `Machine` is the real one, `FakeSim` stands in for UI work.
use board::{BoardSpec, Ns, TraceEvent};
use serde_json::Value;
use std::collections::BTreeMap;

pub trait Sim {
    fn run_for(&mut self, ns: Ns) -> Result<(), String>;
    fn now(&self) -> Ns;
    /// Same shape as `Fabric::describe`.
    fn describe(&mut self) -> Value;
    /// `{reference: {clock, resets, boot mode, ...}}` for every processor, as `Machine::status`.
    fn status(&self) -> Value;
    fn set(&mut self, part: &str, key: &str, value: &Value) -> Result<(), String>;
    fn usb_send(&mut self, data: &[u8]);
    fn usb_take(&mut self) -> Vec<u8>;
    /// The firmware finished USB enumeration.
    fn usb_ready(&mut self) -> bool;
    fn set_trace(&mut self, on: bool);
    fn take_trace(&mut self) -> Vec<TraceEvent>;
}

/// A freshly powered board and the netlist it was built from.
pub struct Built {
    pub sim: Box<dyn Sim>,
    pub spec: BoardSpec,
    /// Nets that a fault joined to another one: old name, name in `spec`.
    pub merged_nets: BTreeMap<String, String>,
    /// Something the user should know although the board runs.
    pub notice: Option<String>,
}

impl Built {
    /// `Sim::status` of the first processor, null on a board without one.
    pub fn first_status(&self) -> Value {
        self.spec.processors.first().map_or(Value::Null, |name| self.sim.status()[name].take())
    }
}

/// Builds the board with these faults. Called on the simulation thread, because a `Sim` cannot move between
/// threads.
pub type Builder = Box<dyn Fn(&[String]) -> Result<Built, String> + Send>;
