//! The probes of an oscilloscope: every voltage that a net has, with its time.
use crate::state::Core;
use crate::{Fabric, NetId, Ns};
use std::collections::VecDeque;

/// A net has had this voltage since `ns`, `None` while it floats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoltSample {
    pub ns: Ns,
    pub net: NetId,
    pub volts: Option<f64>,
}

/// The newest win when nobody takes them.
const CAPACITY: usize = 1 << 20;
/// Smaller moves are not worth a sample: an oscilloscope of 8 bits does not show them either.
const STEP: f64 = 1e-3;

#[derive(Default)]
pub(crate) struct Probes {
    /// Nets with a probe, and the last voltage that was noted.
    nets: Vec<(u32, Option<f64>)>,
    samples: VecDeque<VoltSample>,
    /// The last voltage of each net that somebody has taken.
    taken: Vec<(NetId, Option<f64>)>,
    dropped: u64,
}

impl Fabric {
    /// Puts a probe on a net or takes it off. The first sample is its voltage now. Nets without one cost nothing.
    ///
    /// With the copper of a layout, edges have the shape that arrives at a pin away from their driver, to the nanosecond. With ideal wires
    /// voltages change in steps. A clock that nobody wants edge by edge is one announcement and not seen (see `Fabric::clock`), and a fast PWM is
    /// its average.
    pub fn probe(&mut self, net: NetId, on: bool) {
        self.core.probes.nets.retain(|(other, _)| *other != net.0);
        let Some(entry) = self.core.nets.get_mut(net.0 as usize) else { return };
        entry.probed = on;
        if on {
            self.core.probes.nets.push((net.0, Some(f64::INFINITY)));
            self.core.sample(net.0);
        }
    }
    /// What the probes have seen since the last call, in the order in which it happened. Of an edge that is still ringing comes what is over.
    pub fn take_samples(&mut self) -> Vec<VoltSample> {
        let now = self.core.now;
        let all = std::mem::take(&mut self.core.probes.samples);
        let (mut over, ahead): (Vec<VoltSample>, Vec<VoltSample>) = all.into_iter().partition(|sample| sample.ns <= now);
        self.core.probes.samples = ahead.into();
        over.sort_by_key(|sample| sample.ns);
        for (net, _) in &self.core.probes.nets {
            let net = NetId(*net);
            if let Some(last) = over.iter().rev().find(|sample| sample.net == net) {
                self.core.probes.taken.retain(|(other, _)| *other != net);
                self.core.probes.taken.push((net, last.volts));
            }
        }
        over
    }
    /// Samples lost because nobody took them in time.
    pub fn samples_dropped(&self) -> u64 {
        self.core.probes.dropped
    }
}

impl Probes {
    fn push(&mut self, sample: VoltSample) {
        if self.samples.len() == CAPACITY {
            self.samples.pop_front();
            self.dropped += 1;
        }
        self.samples.push_back(sample);
    }
    /// The next change comes before the last one was over: what was still ahead does not happen. Returns the last voltage before it.
    fn cut(&mut self, net: NetId, from: Ns) -> Option<Option<f64>> {
        let recent = self.samples.len().saturating_sub(2 * POINTS * self.nets.len());
        let is_ahead = |sample: &VoltSample| sample.net == net && sample.ns > from;
        if !self.samples.range(recent..).any(is_ahead) {
            return None;
        }
        let kept: Vec<VoltSample> = self.samples.drain(recent..).filter(|sample| !is_ahead(sample)).collect();
        let last = kept.iter().rev().find(|sample| sample.net == net).map(|sample| sample.volts);
        let last = last.or_else(|| self.taken.iter().find(|(other, _)| *other == net).map(|(_, volts)| *volts));
        self.samples.extend(kept);
        last
    }
}

/// Most samples for one edge, and the part of its swing that is worth another one.
const POINTS: usize = 256;
const SHARE: f64 = 0.02;

impl Core {
    /// The voltage of a net with a probe has moved.
    pub fn sample(&mut self, net: u32) {
        let (ns, volts) = (self.at, self.net_volts(net));
        let Some(place) = self.probes.nets.iter().position(|(other, _)| *other == net) else { return };
        if let Some(before) = self.probes.cut(NetId(net), ns) {
            self.probes.nets[place].1 = before;
        }
        let last = std::mem::replace(&mut self.probes.nets[place].1, volts);
        let same = match (last, volts) {
            (Some(old), Some(new)) => (new - old).abs() < STEP,
            (old, new) => old == new,
        };
        if same {
            self.probes.nets[place].1 = last;
            return;
        }
        let shape = match (last, volts) {
            (Some(old), Some(new)) if old.is_finite() => self.edge_shape(net, old, new),
            _ => Vec::new(),
        };
        if shape.is_empty() {
            self.probes.push(VoltSample { ns, net: NetId(net), volts });
        }
        for (after, volts) in shape {
            self.probes.push(VoltSample { ns: ns + after, net: NetId(net), volts: Some(volts) });
        }
    }
    /// How the voltage gets from one value to the other at a listening pin of this net, with the copper of the board: nanoseconds after the edge,
    /// and volts. Empty for ideal wires and small moves.
    fn edge_shape(&mut self, net: u32, old: f64, new: f64) -> Vec<(Ns, f64)> {
        let Some((reply, mover)) = self.last_reply(net).filter(|_| (new - old).abs() > 0.2) else { return Vec::new() };
        let on_net = |pin: &crate::PinId| self.net(*pin) == net;
        let far = reply.pins.iter().find(|arrival| on_net(&arrival.pin) && arrival.pin != mover);
        let Some(arrival) = far.or_else(|| reply.pins.iter().find(|arrival| on_net(&arrival.pin))) else { return Vec::new() };
        let end = f64::from(arrival.volts.last().copied().unwrap_or(1.0));
        if end < 0.2 {
            return Vec::new();
        }
        let mut shape: Vec<(Ns, f64)> = Vec::new();
        for (index, share) in arrival.volts.iter().enumerate() {
            let is_full = shape.len() >= POINTS;
            let at = ((index as f64 * reply.step - reply.rise / 2.0) * 1e9).round().max(0.0) as Ns;
            let volts = old + (new - old) * f64::from(*share) / end;
            match shape.last_mut() {
                // of what happens within a nanosecond the end counts
                Some(last) if last.0 == at => last.1 = volts,
                Some(last) if (volts - last.1).abs() < SHARE * (new - old).abs() => {}
                _ if is_full => break,
                _ => shape.push((at, volts)),
            }
        }
        shape.push((((arrival.volts.len() as f64 * reply.step) * 1e9).ceil() as Ns, new));
        shape
    }
}
