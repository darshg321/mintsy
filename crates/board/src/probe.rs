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
    dropped: u64,
}

impl Fabric {
    /// Puts a probe on a net or takes it off. The first sample is its voltage now. Nets without one cost nothing.
    ///
    /// Voltages change in steps here: there are no slopes, ringing or noise. A clock that nobody wants edge by edge is one
    /// announcement and not seen (see `Fabric::clock`), and a fast PWM is its average.
    pub fn probe(&mut self, net: NetId, on: bool) {
        self.core.probes.nets.retain(|(other, _)| *other != net.0);
        let Some(entry) = self.core.nets.get_mut(net.0 as usize) else { return };
        entry.probed = on;
        if on {
            self.core.probes.nets.push((net.0, Some(f64::INFINITY)));
            self.core.sample(net.0);
        }
    }
    /// What the probes have seen since the last call, in the order in which it happened.
    pub fn take_samples(&mut self) -> Vec<VoltSample> {
        std::mem::take(&mut self.core.probes.samples).into()
    }
    /// Samples lost because nobody took them in time.
    pub fn samples_dropped(&self) -> u64 {
        self.core.probes.dropped
    }
}

impl Core {
    /// The voltage of a net with a probe has moved.
    pub fn sample(&mut self, net: u32) {
        let (ns, volts) = (self.at, self.net_volts(net));
        let Some((_, last)) = self.probes.nets.iter_mut().find(|(other, _)| *other == net) else { return };
        let same = match (*last, volts) {
            (Some(old), Some(new)) => (new - old).abs() < STEP,
            (old, new) => old == new,
        };
        if same {
            return;
        }
        *last = volts;
        if self.probes.samples.len() == CAPACITY {
            self.probes.samples.pop_front();
            self.probes.dropped += 1;
        }
        self.probes.samples.push_back(VoltSample { ns, net: NetId(net), volts });
    }
}
