//! What the copper did to a board since it was switched on, as plain data for whoever judges the design.
use crate::noise::Spectrum;
use crate::{Fabric, NetId, PinId};

/// A pin that got more than the edge it should have got.
#[derive(Debug, Clone, PartialEq)]
pub struct Disturbed {
    pub pin: PinId,
    pub net: NetId,
    /// Whose edges they were.
    pub by: PinId,
    /// From a wire beside it. Otherwise its own wire rang.
    pub coupled: bool,
    /// Coupled: the most that came over. Ringing: how far the voltage went beyond where it settles.
    pub volts: f64,
    /// The input took it for an edge, while the board ran.
    pub crossed: bool,
}

/// The deepest dip of a supply at a chip, below its voltage at rest.
#[derive(Debug, Clone, PartialEq)]
pub struct Sag {
    pub pin: PinId,
    pub net: NetId,
    pub volts: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CopperRun {
    /// The strongest first; of each pin only the worst of its kind.
    pub disturbed: Vec<Disturbed>,
    pub sags: Vec<Sag>,
    /// The field, with the traffic of each wire since `spectrum`, `traffic` or this was asked for last. `Radiator::traffic` has the clock or
    /// the edges per second of its net.
    pub spectrum: Spectrum,
}

impl Fabric {
    /// `None` with ideal wires.
    pub fn copper_run(&mut self) -> Option<CopperRun> {
        let spectrum = self.spectrum()?;
        let mut disturbed: Vec<Disturbed> = Vec::new();
        for seen in self.core.disturbances() {
            match disturbed.iter_mut().find(|old| old.pin == seen.pin && old.coupled == seen.coupled) {
                Some(old) if (seen.crossed, seen.volts) > (old.crossed, old.volts) => *old = seen,
                Some(_) => {}
                None => disturbed.push(seen),
            }
        }
        disturbed.sort_by(|a, b| b.crossed.cmp(&a.crossed).then(b.volts.total_cmp(&a.volts)));
        Some(CopperRun { disturbed, sags: self.core.sags(), spectrum })
    }
}
