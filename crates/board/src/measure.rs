//! What a multimeter and a thermometer would show: voltage and current at every pin of a part, its power and an estimate of
//! its temperature. Worked out when somebody asks; until then it costs nothing.
use crate::solver::NONE;
use crate::{Fabric, PartId};
use serde::Serialize;

/// Room temperature.
const AMBIENT: f64 = 25.0;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PinReading {
    pub number: String,
    pub name: String,
    pub net: Option<String>,
    /// `None` when it floats.
    pub volts: Option<f64>,
    /// Current into the part at this pin, negative when it comes out.
    pub amps: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PartReading {
    pub powered: bool,
    pub pins: Vec<PinReading>,
    /// Power that stays in the part as heat, or goes out as light. Negative for a source that delivers it.
    pub watts: f64,
    /// Estimate from the power and the size of the package, on a board in still air.
    pub celsius: f64,
}

/// Kelvin per watt from a part to the air around it, by its number of pins. Typical values of the JEDEC tables that data
/// sheets quote (SOT-23 about 200, SO-8 about 120, QFP-48 and QFN about 40 to 60): good to a factor of two.
fn kelvin_per_watt(pins: usize) -> f64 {
    match pins {
        0..=2 => 250.0,
        3..=6 => 200.0,
        7..=16 => 120.0,
        17..=32 => 60.0,
        _ => 40.0,
    }
}

impl PartReading {
    /// How much warmer than the air it is.
    pub(crate) fn warming(&self) -> f64 {
        self.celsius - AMBIENT
    }
}

impl Fabric {
    /// Voltage and current at every pin of a part right now, its power and temperature.
    pub fn measure(&self, reference: &str) -> Option<PartReading> {
        self.read_part(self.part(reference)?.0 as usize)
    }
    pub(crate) fn read_part(&self, index: usize) -> Option<PartReading> {
        let (core, solver) = (&self.core, &self.core.solver);
        let (part, info) = (PartId(index as u32), core.part_info.get(index)?);
        let mut seen = Vec::new();
        let read = |pin: &crate::PinId| {
            let (index, net) = (pin.0 as usize, core.net(*pin));
            let mut amps = -solver.pin_amps(index);
            // what runs through the part from net to net enters at the first of its pins there
            if net != NONE && !seen.contains(&net) {
                seen.push(net);
                for edge in solver.net_edges.of(net) {
                    let through = &solver.edges[*edge as usize];
                    if through.part == part {
                        let current = solver.edge_amps(*edge as usize);
                        amps += if through.a == net { current } else { -current };
                    }
                }
                // and what its outputs give, at its supply
                let outputs = solver.feeds_from.of(net).iter().filter(|feed| solver.feeds[**feed as usize].part == part);
                amps += outputs.map(|feed| solver.feed_amps(*feed as usize)).sum::<f64>();
            }
            let pin = &core.pin_info[index];
            PinReading {
                number: pin.number.clone(),
                name: pin.name.clone(),
                net: (net != NONE).then(|| core.net_name(net).to_owned()),
                volts: core.net_volts(net),
                amps,
            }
        };
        let mut pins: Vec<PinReading> = info.pins.iter().map(read).collect();
        // what does not come out anywhere else goes back through the ground pin
        let rest: f64 = pins.iter().map(|pin| pin.amps).sum();
        if let Some(at) = info.pins.iter().position(|pin| solver.is_ground(core.net(*pin))) {
            pins[at].amps -= rest;
        }
        let watts: f64 = pins.iter().map(|pin| pin.volts.unwrap_or(0.0) * pin.amps).sum();
        let celsius = AMBIENT + watts.max(0.0) * kelvin_per_watt(pins.len());
        Some(PartReading { powered: info.powered, pins, watts, celsius })
    }
}
