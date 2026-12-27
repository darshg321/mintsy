//! The settings the app itself turns: supplies for a power cycle, and the motion chip. Everything else goes
//! straight from the page to the part.
use crate::motion::{Felt, Mount};
use crate::sim::Sim;
use board::BoardSpec;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub type Settings = BTreeMap<(String, String), Value>;

#[derive(Debug, Default)]
pub struct Knobs {
    /// Batteries and USB ports.
    supplies: Vec<String>,
    motion_chips: Vec<String>,
    felt: Option<Felt>,
}

impl Knobs {
    pub fn find(spec: &BoardSpec) -> Self {
        let named = |models: &[&str]| -> Vec<String> {
            spec.parts.iter().filter(|p| models.contains(&p.model.as_str())).map(|p| p.reference.clone()).collect()
        };
        Self { supplies: named(&["Battery", "LiPo", "UsbHost"]), motion_chips: named(&["ICM42688P"]), felt: None }
    }

    /// Off: unplugs every supply. On: plugs in again what the user had plugged in.
    pub fn power(&self, sim: &mut dyn Sim, on: bool, settings: &Settings) -> Result<(), String> {
        for part in &self.supplies {
            let wanted = settings.get(&(part.clone(), "connected".to_owned())).and_then(Value::as_bool).unwrap_or(true);
            sim.set(part, "connected", &json!(on && wanted))?;
        }
        Ok(())
    }

    /// Tells the motion chip what it feels, when that changed.
    pub fn feel(&mut self, sim: &mut dyn Sim, felt: Felt, mount: Mount) {
        if self.felt == Some(felt) {
            return;
        }
        self.felt = Some(felt);
        for chip in &self.motion_chips {
            // A chip without these settings simply does not move.
            let _ = sim.set(chip, "gyro_dps", &json!(mount.to_chip(felt.gyro_dps)));
            let _ = sim.set(chip, "accel_g", &json!(mount.to_chip(felt.accel_g)));
        }
    }
}
