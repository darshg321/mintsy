//! What the board radiates while it runs. Edges are only counted as they happen, per wire and kind of transfer. When somebody looks, the
//! counts since the last look become a spectrum: how strong the field is at 3 m, and which wire it comes from.
use crate::copper::Source;
use crate::solver::{Mover, NONE};
use crate::wires::USUAL_OHMS;
use crate::{Fabric, NetId, Ns, PinId};
use std::collections::BTreeMap;

/// What a wire does in time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rate {
    /// Up and down with this frequency, for this share of the time.
    Clock { hertz: f64, share: f64 },
    /// So many edges per second without order.
    Data { edges: f64 },
}

/// A wire that has been moving.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Traffic {
    pub net: NetId,
    pub pin: PinId,
    pub ohms: f64,
    pub swing: f64,
    pub rate: Rate,
}

/// Field strengths in dBµV/m at 3 m: the least that is likely, the estimate, and the most.
pub type Field = [f64; 3];

/// One wire in the spectrum.
#[derive(Debug, Clone, PartialEq)]
pub struct Radiator {
    pub traffic: Traffic,
    pub field: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spectrum {
    pub hertz: Vec<f64>,
    /// All wires together.
    pub total: Vec<Field>,
    pub wires: Vec<Radiator>,
    /// Over which time the edges were counted.
    pub time: Ns,
}

/// From 30 MHz to 1 GHz, 24 frequencies for a factor of ten.
const STEPS: usize = 37;
const FROM: f64 = 30e6;
const TO: f64 = 1e9;

/// Levels in decibels of sources that have nothing to do with each other: their powers add up.
fn sum(one: Field, other: Field) -> Field {
    std::array::from_fn(|n| 10.0 * (10_f64.powf(one[n] / 10.0) + 10_f64.powf(other[n] / 10.0)).log10())
}

impl Fabric {
    /// What the wires have done since the last call, or since the copper was there.
    pub fn traffic(&mut self) -> Vec<Traffic> {
        let core = &mut self.core;
        let time = core.now.saturating_sub(core.wires.counted_from).max(1);
        core.wires.counted_from = core.now;
        let seconds = time as f64 * 1e-9;
        let mut found: Vec<(PinId, f64, Rate)> = Vec::new();
        for (signal, moves) in core.solver.moves.iter_mut().enumerate().filter(|(_, moves)| **moves > 0) {
            let edges = std::mem::take(moves) as f64 / seconds;
            let Some(Mover { pin, siemens, .. }) = core.solver.movers.get(signal).copied().filter(|mover| mover.pin != NONE)
            else {
                continue;
            };
            let ohms = if siemens > 0.0 { 1.0 / f64::from(siemens) } else { USUAL_OHMS };
            found.push((PinId(pin), ohms, Rate::Data { edges }));
        }
        found.extend(core.wires.transfers.take_counts(seconds).into_iter().map(|(pin, rate)| (pin, USUAL_OHMS, rate)));
        found.extend(core.clocks.iter().map(|clock| {
            let (pin, clock) = clock.sent();
            (pin, USUAL_OHMS, Rate::Clock { hertz: clock.hz(), share: 1.0 })
        }));
        let line = |(pin, ohms, rate): (PinId, f64, Rate)| {
            let driven = core.solver.drives[pin.0 as usize].siemens;
            let ohms = if driven > 0.0 { 1.0 / driven } else { ohms };
            let net = NetId(core.net(pin));
            (net.0 != NONE).then(|| Traffic { net, pin, ohms, swing: core.info(pin).io_volts, rate })
        };
        found.into_iter().filter_map(line).collect()
    }
    /// The field at 3 m from everything that moved since the last call. `None` with ideal wires.
    pub fn spectrum(&mut self) -> Option<Spectrum> {
        if !self.is_laid() {
            return None;
        }
        let time = self.core.now.saturating_sub(self.core.wires.counted_from).max(1);
        let hertz: Vec<f64> = (0..STEPS).map(|n| FROM * (TO / FROM).powf(n as f64 / (STEPS - 1) as f64)).collect();
        let mut wires: BTreeMap<(NetId, PinId), Radiator> = BTreeMap::new();
        for traffic in self.traffic() {
            let Traffic { net, pin, ohms, swing, rate } = traffic;
            let rise = Some(self.core.pin_info[pin.0 as usize].rise).filter(|rise| *rise > 0.0);
            let source = Source { pin, ohms, rise, held: &[], loose: &[] };
            let Some(field) = self.core.wires.radiates(&source, swing, rate, &hertz) else { continue };
            let strongest = |field: &[Field]| field.iter().map(|level| level[1]).fold(f64::NEG_INFINITY, f64::max);
            let add = |old: &mut Radiator| {
                // named after what is loudest on it
                if strongest(&field) > strongest(&old.field) {
                    old.traffic = traffic;
                }
                old.field.iter_mut().zip(&field).for_each(|(old, new)| *old = sum(*old, *new));
            };
            wires.entry((net, pin)).and_modify(add).or_insert_with(|| Radiator { traffic, field: field.clone() });
        }
        let wires: Vec<Radiator> = wires.into_values().collect();
        let quiet = [-100.0; 3];
        let total = (0..hertz.len()).map(|n| wires.iter().fold(quiet, |all, wire| sum(all, wire.field[n]))).collect();
        Some(Spectrum { hertz, total, wires, time })
    }
}
