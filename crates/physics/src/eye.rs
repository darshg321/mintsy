//! The worst eye that any pattern of bits can make, from one edge (peak distortion analysis: Casper, Haycock and Mooney, An accurate and efficient
//! analysis method for multi-Gb/s chip-to-chip signaling schemes, VLSI Circuits 2002).
use crate::wiring::Wiring;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Eye {
    /// Opening at its best place against the voltage of a signal at rest: 1 is a perfect one, 0 or less is closed for the worst pattern.
    pub height: f64,
    /// Time in which it is open, against the time of a bit.
    pub width: f64,
}

/// `edge` is the answer to a step, in steps of `step` seconds; after its end the signal rests. `bit` is the time of a bit in seconds.
pub fn eye(edge: &[f64], step: f64, bit: f64) -> Option<Eye> {
    const PHASES: usize = 64;
    let last = *edge.last()?;
    if last.abs() < 1e-9 || step <= 0.0 || bit <= step {
        return None;
    }
    let at = |seconds: f64| {
        let place = seconds / step;
        if place < 0.0 {
            return 0.0;
        }
        let (index, share) = (place as usize, place.fract());
        let get = |index: usize| edge.get(index).copied().unwrap_or(last) / last;
        get(index) + (get(index + 1) - get(index)) * share
    };
    // one bit among bits of the other kind: up, and down again a bit later
    let pulse = |seconds: f64| at(seconds) - at(seconds - bit);
    let bits = (edge.len() as f64 * step / bit).ceil() as usize + 1;
    let open: Vec<f64> = (0..PHASES)
        .map(|phase| {
            let first = bit * phase as f64 / PHASES as f64;
            let (mut most, mut sum) = (0.0f64, 0.0);
            for index in 0..=bits {
                let volts = pulse(first + index as f64 * bit);
                most = most.max(volts);
                sum += volts.abs();
            }
            // all other bits stand against this one
            2.0 * most - sum
        })
        .collect();
    let height = open.iter().copied().fold(f64::MIN, f64::max);
    Some(Eye { height, width: open.iter().filter(|open| **open > 0.0).count() as f64 / PHASES as f64 })
}

impl Wiring {
    /// The eye between the two pads of a receiver, for a pair whose drivers always switch against each other. `ohms`, `rise` and `held` as for
    /// `answer`. `None` if one of the pads is on none of the nets.
    pub fn pair_eye(
        &self,
        drivers: (usize, usize),
        receivers: (usize, usize),
        ohms: f64,
        rise: f64,
        held: &[(usize, f64)],
        bit: f64,
    ) -> Option<Eye> {
        let (one, other) = (self.answer(drivers.0, ohms, rise, held)?, self.answer(drivers.1, ohms, rise, held)?);
        let find = |answer: &crate::wiring::Answer, pad: usize| -> Vec<f32> {
            let all = answer.pads.iter().chain(&answer.victims);
            all.filter(|arrival| arrival.pad == pad).map(|arrival| arrival.volts.clone()).next().unwrap_or_default()
        };
        let parts = [
            (find(&one, receivers.0), one.step, 1.0),
            (find(&one, receivers.1), one.step, -1.0),
            (find(&other, receivers.1), other.step, 1.0),
            (find(&other, receivers.0), other.step, -1.0),
        ];
        if parts[0].0.is_empty() || parts[2].0.is_empty() {
            return None;
        }
        let step = one.step.min(other.step);
        let seconds = parts.iter().map(|(volts, step, _)| volts.len() as f64 * step).fold(0.0, f64::max);
        let sum = |index: usize| {
            let part = |(volts, own, sign): &(Vec<f32>, f64, f64)| {
                let place = (index as f64 * step / own) as usize;
                f64::from(volts.get(place).or(volts.last()).copied().unwrap_or(0.0)) * sign
            };
            parts.iter().map(part).sum::<f64>()
        };
        let edge: Vec<f64> = (0..=(seconds / step) as usize).map(sum).collect();
        eye(&edge, step, bit)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_circuit_closes_the_eye_by_the_known_amount() {
        // one time constant τ: the worst pattern leaves 1 - 2 e^(-T/τ)
        let (step, tau) = (1e-12, 100e-12);
        let edge: Vec<f64> = (0..4000).map(|i| 1.0 - (-f64::from(i) * step / tau).exp()).collect();
        for bits in [1.0, 2.0, 4.0] {
            let found = eye(&edge, step, bits * tau).unwrap();
            let known = 1.0 - 2.0 * (-bits).exp();
            assert!((found.height - known).abs() < 0.03, "{bits}: {found:?} {known}");
        }
        // a sharp edge: wide open
        let sharp = eye(&[0.0, 1.0, 1.0], 1e-12, 100e-12).unwrap();
        assert!(sharp.height > 0.99 && sharp.width > 0.95, "{sharp:?}");
        // an echo of a quarter after three bits takes twice as much away: once for each kind of bit
        let echo: Vec<f64> = (0..600).map(|i| if i < 350 { 0.75 } else { 1.0 }).collect();
        let found = eye(&echo, 1e-12, 100e-12).unwrap();
        assert!((found.height - 0.5).abs() < 0.02, "{found:?}");
        assert!(eye(&[], 1e-12, 1e-10).is_none() && eye(&[0.0; 5], 1e-12, 1e-10).is_none());
    }
}
