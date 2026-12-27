//! The real board: Betaflight on a simulated STM32F405, wired up as the netlist says.
use crate::console::Script;
use crate::sim::{Builder, Built, Sim};
use board::{Finding, Ns, TraceEvent};
use kicad::{Loaded, Source, load_board};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use stm32f4::{Firmware, Machine};

struct RealSim {
    machine: Machine,
    /// Mistakes visible without simulating.
    checks: Vec<Finding>,
}

impl Sim for RealSim {
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        self.machine.run_for(ns)
    }
    fn now(&self) -> Ns {
        self.machine.now()
    }
    fn describe(&mut self) -> Value {
        let mut board = self.machine.board().describe();
        if let Some(list) = board["findings"].as_array_mut() {
            // What the running board reports itself is not said twice.
            let new = |c: &&Finding| !list.iter().any(|f| f["code"] == c.code && f["refs"] == json!(c.refs));
            let extra: Vec<Value> = self.checks.iter().filter(new).map(|c| json!(c)).collect();
            list.extend(extra);
        }
        board
    }
    fn status(&self) -> Value {
        self.machine.status()
    }
    fn set(&mut self, part: &str, key: &str, value: &Value) -> Result<(), String> {
        self.machine.board().set(part, key, value)
    }
    fn usb_send(&mut self, data: &[u8]) {
        self.machine.usb().host_send(data);
    }
    fn usb_take(&mut self) -> Vec<u8> {
        self.machine.usb().host_take()
    }
    fn usb_ready(&mut self) -> bool {
        self.machine.usb().configured()
    }
    fn set_trace(&mut self, on: bool) {
        self.machine.board().set_trace(on);
    }
    fn take_trace(&mut self) -> Vec<TraceEvent> {
        self.machine.board().take_trace()
    }
}

/// Everything about the board that is needed to switch it on, with the mistakes found by looking at it.
pub fn load(path: &Path, faults: &[String]) -> Result<Loaded, String> {
    load_board(path, Source::Schematic, faults).map_err(|e| format!("{e:#}"))
}

fn start(loaded: &Loaded) -> Result<Box<dyn Sim>, String> {
    let firmware = loaded.firmware.as_ref().ok_or("board.toml names no firmware")?;
    let firmware = Firmware::load(firmware)?;
    let machine = Machine::new(&loaded.spec, parts::model, &firmware)?;
    let checks = loaded.checks.iter().chain(&loaded.copper.findings).cloned().collect();
    Ok(Box::new(RealSim { machine, checks }))
}

/// What the command line asked for.
#[derive(Debug, Clone)]
pub struct Target {
    pub path: PathBuf,
    pub faults: Vec<String>,
    pub settings: Option<Script>,
}

impl Target {
    pub fn load(&self) -> Result<Loaded, String> {
        load(&self.path, &self.faults)
    }

    /// Switches the board on and applies the settings. A board too broken for them still runs, so that problem
    /// is only a notice.
    pub fn start(&self, loaded: &Loaded) -> Result<Built, String> {
        let mut sim = start(loaded)?;
        let notice = self.settings.as_ref().and_then(|script| match script.apply(sim.as_mut()) {
            Ok(complaints) if complaints.is_empty() => None,
            Ok(complaints) => Some(format!("The firmware refused parts of {}: {}", script.name, complaints.join("; "))),
            Err(error) => Some(format!("The settings were not applied: {error}")),
        });
        Ok(Built { sim, spec: loaded.spec.clone(), merged_nets: loaded.merged_nets.clone(), notice })
    }

    pub fn builder(self) -> Builder {
        Box::new(move |faults| {
            let target = Self { faults: faults.to_vec(), ..self.clone() };
            target.start(&target.load()?)
        })
    }
}
