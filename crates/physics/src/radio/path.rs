//! From the pin of a radio to the air: the traces and parts between it and the antenna, and what is left of its power.
use super::find::{Antenna, Kind};
use super::network::{Arrival, Load, Real, Step, arrival};
use super::response::Response;
use crate::complex::Complex;
use crate::copper::Kind as Piece;
use crate::line::Lines;
use crate::matter::MM;
use crate::method::Method;
use crate::value::{Unit, Value};
use crate::way::Way;
use kicad::layout::{NetId, Point};
use serde::Serialize;
use std::collections::VecDeque;

/// What a radio pin and the air have between them.
#[derive(Debug, Clone, Serialize)]
pub struct Path {
    pub steps: Vec<Step>,
    /// Parts in the way, as indexes into `Layout::parts`, from the radio to the antenna.
    pub parts: Vec<usize>,
    pub length_mm: f64,
}

/// Power that leaves the board against what the radio could give.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ToAir {
    pub hertz: f64,
    /// From the pin to the antenna; nothing for a module, which has that inside.
    pub arrival: Option<Arrival>,
    /// Lost in the antenna itself and in what lies around it, dB.
    pub antenna: Value,
    /// Everything together, dB.
    pub loss: Value,
    /// Of the antenna in its strongest direction with its own losses, dBi.
    pub gain: Value,
}

impl Lines<'_> {
    /// Follows the copper and the parts with two pads from one pad to another one. `real` knows the parts by their index; a part that it does not
    /// know ends the way, as do parts with more pads.
    pub fn path(&self, from: usize, to: usize, real: &dyn Fn(usize) -> Option<Real>) -> Option<Path> {
        let copper = self.copper;
        let layout = copper.layout;
        let (first, goal) = (layout.pads[from].net?, layout.pads[to].net?);
        let is_bridge = |pad: usize| {
            let part = layout.pads[pad].part;
            let range = layout.parts[part].pad_range();
            let other = range.clone().find(|other| *other != pad)?;
            (range.len() == 2 && part != layout.pads[to].part && part != layout.pads[from].part).then_some((part, other))
        };
        // net, pad where it is entered, and the step before it
        let mut seen: Vec<(NetId, usize, Option<(usize, usize, usize)>)> = vec![(first, from, None)];
        let mut open = VecDeque::from([0]);
        let end = loop {
            let at = open.pop_front()?;
            let (net, entered, _) = seen[at];
            if net == goal {
                break at;
            }
            for pad in copper.nets[net].pads.iter().copied().filter(|pad| *pad != entered) {
                let Some((part, other)) = is_bridge(pad) else { continue };
                let Some(next) = layout.pads[other].net else { continue };
                if copper.is_ground(next) || seen.iter().any(|(known, ..)| *known == next) || real(part).is_none() {
                    continue;
                }
                seen.push((next, other, Some((at, pad, part))));
                open.push_back(seen.len() - 1);
            }
        };
        let mut chain = Vec::new();
        let (mut at, mut leave) = (end, to);
        loop {
            let (net, entered, before) = seen[at];
            chain.push((net, entered, leave));
            let Some((earlier, pad, part)) = before else { break };
            chain.push((usize::MAX, part, part));
            (at, leave) = (earlier, pad);
        }
        chain.reverse();
        let mut path = Path { steps: Vec::new(), parts: Vec::new(), length_mm: 0.0 };
        for (net, entered, left) in chain {
            if net == usize::MAX {
                path.steps.push(Step::Series(real(entered)?));
                path.parts.push(entered);
            } else {
                self.along(net, entered, left, real, &mut path)?;
            }
        }
        Some(path)
    }

    /// The trace of one net, and what hangs on it to ground.
    fn along(&self, net: NetId, from: usize, to: usize, real: &dyn Fn(usize) -> Option<Real>, path: &mut Path) -> Option<()> {
        let layout = self.copper.layout;
        let way = if from == to { None } else { Some(self.way(net, from, to)?) };
        let pieces = way.as_ref().map_or(0, |way| way.parts.len());
        let mut hanging: Vec<(usize, usize, Real)> = Vec::new();
        for pad in self.copper.nets[net].pads.iter().copied().filter(|pad| *pad != from && *pad != to) {
            let part = layout.pads[pad].part;
            let range = layout.parts[part].pad_range();
            let is_shunt = range.len() == 2
                && range.clone().any(|other| layout.pads[other].net.is_some_and(|net| self.copper.is_ground(net)));
            if let (true, Some(real)) = (is_shunt, real(part)) {
                hanging.push((way.as_ref().map_or(0, |way| self.nearest(way, layout.pads[pad].at)), part, real));
            }
        }
        for index in 0..=pieces {
            for (_, part, real) in hanging.iter().filter(|(place, ..)| *place == index) {
                path.steps.push(Step::Shunt(*real));
                path.parts.push(*part);
            }
            let Some(piece) = way.as_ref().and_then(|way| way.parts.get(index)) else { continue };
            let length = piece.to_mm - piece.from_mm;
            let line = match (piece.kind, piece.around) {
                (Piece::Track(track), Some(around)) => self.of(track, &around),
                _ => None,
            };
            // at one frequency of the band; it changes little over it
            let loss = line.map_or(0.0, |line| line.loss(2.4e9).value * length * MM);
            path.steps.push(Step::Line { z0: piece.z0, delay: piece.delay.value, loss });
            path.length_mm += length;
        }
        Some(())
    }

    /// Before which piece of a way something hangs that sits at this point.
    fn nearest(&self, way: &Way, at: Point) -> usize {
        let layout = self.copper.layout;
        let far = |index: usize| {
            let piece = way.parts.get(index).or(way.parts.last());
            let Some(Piece::Track(track)) = piece.map(|piece| piece.kind) else { return f64::INFINITY };
            let (from, to) = piece.map_or((0.0, 0.0), |piece| (piece.from_mm, piece.to_mm));
            let mm = if index < way.parts.len() { from } else { to };
            if layout.tracks[track].length() > 0.0 { self.copper.along(track, mm).distance(at) } else { f64::INFINITY }
        };
        (0..=way.parts.len()).min_by(|a, b| far(*a).total_cmp(&far(*b))).unwrap_or(0)
    }

    /// Power from a pin of a radio through a path to an antenna and into the air. For a printed antenna its response must be given; other
    /// antennas count as what their makers promise: 50 Ω with 10 dB of return loss, half of the power lost at worst.
    pub fn to_air(
        &self,
        antenna: &Antenna,
        path: Option<&Path>,
        source: Complex,
        response: Option<&Response>,
        hertz: f64,
    ) -> ToAir {
        let value = |value: f64, low: f64, high: f64, unit| Value::between(value, low, high, unit, Method::AntennaWaves);
        let decibels = |share: f64| -10.0 * share.max(1e-6).log10();
        let (load, lost, gain) = match (&antenna.kind, response) {
            (Kind::Printed(_), Some(response)) => {
                let share = response.efficiency(hertz);
                let lost = value(decibels(share.value), decibels(share.high), decibels(share.low), Unit::Decibel);
                (response.load(hertz), lost, response.gain(hertz))
            }
            // a cable and an antenna at its end
            (Kind::Connector, _) => (
                Load { ohms: Complex::from(50.0), doubt: 0.35 },
                value(1.0, 0.3, 3.0, Unit::Decibel),
                value(2.0, -1.0, 4.0, Unit::DecibelIsotropic),
            ),
            // ceramic antennas of 2.4 GHz: average gain -0.5 to -3 dBi, peak 0.5 to 2 dBi (data sheets of Johanson 2450AT18A100, 2450AT43B100)
            (Kind::Chip, _) => (
                Load { ohms: Complex::from(50.0), doubt: 0.6 },
                value(2.0, 1.0, 5.0, Unit::Decibel),
                value(0.5, -3.0, 2.0, Unit::DecibelIsotropic),
            ),
            // the antennas of modules have a peak of 2 to 4 dBi with an efficiency of a half or a little more
            _ => (
                Load { ohms: Complex::from(50.0), doubt: 0.0 },
                value(2.0, 1.0, 4.0, Unit::Decibel),
                value(2.0, -1.0, 4.0, Unit::DecibelIsotropic),
            ),
        };
        let arrival = match (&antenna.kind, path) {
            (Kind::Module | Kind::Coil(_), _) => None,
            (_, path) => Some(arrival(path.map_or(&[][..], |path| &path.steps[..]), source, load, hertz)),
        };
        let mut loss = arrival.map_or(lost, |arrival| arrival.loss.plus(lost));
        if let Kind::Module = antenna.kind {
            let band = (hertz * 0.985, hertz * 1.015);
            if let Some(standing) = self.copper.standing(antenna, band) {
                loss = loss.plus(Value { method: Method::StandIn, ..standing.loss });
            }
        }
        ToAir { hertz, arrival, antenna: lost, loss: Value { low: loss.low.max(0.0), ..loss }, gain }
    }
}
