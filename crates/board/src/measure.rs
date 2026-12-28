//! What a multimeter and a thermometer would show: voltage and current at every pin of a part, its power and an estimate of
//! its temperature. Worked out when somebody asks; until then it costs nothing.
use crate::solver::{NONE, Solver};
use crate::state::Core;
use crate::{Fabric, PartId};
use serde::Serialize;
use std::borrow::Cow;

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
    /// The real temperature is somewhere in here: such an estimate is good to a factor of two.
    pub celsius_range: [f64; 2],
}

/// Kelvin per watt from a part to the air around it, by its number of pins. Typical values of the JEDEC tables that data
/// sheets quote (SOT-23 about 200, SO-8 about 120, QFP-48 and QFN about 40 to 60): good to a factor of two.
const UNSURE: f64 = 2.0;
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
    /// How hot it is at least.
    pub(crate) fn coolest(&self) -> f64 {
        self.celsius_range[0]
    }
}

/// The board at one moment, for as many readings as wanted. While it runs, small changes of current wait until there are enough
/// of them; here they are all in, so that the currents at every net add up to within a few microamperes.
pub struct Meter<'a> {
    fabric: &'a Fabric,
    solver: Cow<'a, Solver>,
}

impl Fabric {
    pub fn meter(&self) -> Meter<'_> {
        let mut solver = Cow::Borrowed(&self.core.solver);
        if !solver.is_exact() {
            // on a copy: looking at a board must not change what it does
            let solver = solver.to_mut();
            solver.catch_up();
            solver.solve();
        }
        Meter { fabric: self, solver }
    }
    /// Voltage and current at every pin of a part right now, its power and temperature. For many parts take one `meter`.
    pub fn measure(&self, reference: &str) -> Option<PartReading> {
        self.meter().read(reference)
    }
    /// The same without the small changes, for a rough look at no cost.
    pub(crate) fn estimate(&self, index: usize) -> Option<PartReading> {
        read_part(&self.core, &self.core.solver, index)
    }
}
impl Meter<'_> {
    pub fn read(&self, reference: &str) -> Option<PartReading> {
        read_part(&self.fabric.core, &self.solver, self.fabric.part(reference)?.0 as usize)
    }
}

fn read_part(core: &Core, solver: &Solver, index: usize) -> Option<PartReading> {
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
            volts: solver.volts.get(net as usize).copied().filter(|volts| !volts.is_nan()),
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
    let warmer = watts.max(0.0) * kelvin_per_watt(pins.len());
    let [celsius, coolest, hottest] = [1.0, 1.0 / UNSURE, UNSURE].map(|share| AMBIENT + share * warmer);
    Some(PartReading { powered: info.powered, pins, watts, celsius, celsius_range: [coolest, hottest] })
}
