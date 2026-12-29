//! A supply as a small linear network that can be advanced in time by steps of any length: a source, the copper, capacitors, and chips
//! that draw current. It gives how far the voltage at each chip is from that of the source.
//!
//! The copper between the source and the others is a matrix of resistances and one of inductances, so the currents into the capacitors
//! and chips are the states, together with the voltages on them. The network is taken apart into its modes, each of which falls to
//! rest by itself; then a step costs a few multiplications per mode, and is exact.
use crate::dense::Matrix;
use crate::method::Method;
use crate::modes::{Mode, modes};
use crate::value::{Unit, Value};
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;
use std::sync::OnceLock;

/// What hangs on the supply at one place.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Member {
    /// Holds the voltage behind this resistance and inductance: a regulator, a battery, a bead that leads to another supply.
    Source { ohms: f64, henry: f64 },
    /// With what the part itself has; the way to it comes from the copper.
    Capacitor { farad: f64, ohms: f64, henry: f64 },
    /// A chip: capacitance on the die and in the package, and the way from the pins to it.
    Load { farad: f64, ohms: f64, henry: f64 },
}

/// The network, taken apart. The members keep the numbers they were given in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rail {
    /// Number of the member behind each output.
    members: Vec<usize>,
    /// Decay in 1/s, and turning in rad/s for the first one of a pair.
    rates: Vec<f64>,
    turns: Vec<f64>,
    kinds: Vec<Kind>,
    /// Output and mode, one row after the other: volts for each mode.
    shows: Vec<f64>,
    /// Load and mode: how far each mode is from rest after an ampere is switched on.
    pushes: Vec<f64>,
    /// Output and load: volts at rest for an ampere.
    drops: Vec<f64>,
    /// Worked out when somebody first asks how low a load will go.
    #[serde(skip)]
    ahead: OnceLock<Ahead>,
}

/// The moments at which `Rail::lowest` looks, and what each mode has done by then: decay, sine and cosine. They depend on the rail alone, and
/// a processor that wakes and sleeps asks for them a million times a second.
#[derive(Debug, Clone)]
struct Ahead {
    times: Vec<f64>,
    /// Row by row, one for each moment.
    modes: Vec<[f64; 3]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    Real,
    First,
    Second,
}

/// Where a rail is on its way to rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    modes: Vec<f64>,
    amps: Vec<f64>,
    /// Volts at rest for the present loads.
    rest: Vec<f64>,
}

/// A frequency at which the supply swings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Resonance {
    pub hertz: f64,
    /// 0.5 and less does not swing.
    pub quality: f64,
    /// Impedance at this frequency at the member that was asked for, Ω.
    pub ohms: f64,
}

/// Volts against time after a load has changed.
#[derive(Debug, Clone, Serialize)]
pub struct Sag {
    pub times: Vec<f64>,
    pub volts: Vec<f64>,
    /// The deepest point, and when.
    pub deepest: Value,
    pub at: f64,
}

impl Rail {
    /// Members with the resistances and inductances of the copper: entry (i, j) is the voltage at member i for an ampere (for an ampere per
    /// second) that flows from the first member to member j. The first member must be a source. `None` if it is not, or if the numbers do not
    /// describe a passive network.
    pub fn new(members: &[Member], ohms: &[Vec<f64>], henry: &[Vec<f64>]) -> Option<Self> {
        let Some(Member::Source { ohms: source_ohms, henry: source_henry }) = members.first().copied() else { return None };
        let branches = members.len() - 1;
        if branches == 0 || ohms.len() < members.len() || henry.len() < members.len() {
            return None;
        }
        // capacitors and loads have a voltage of their own
        let charged: Vec<(usize, f64)> = members[1..]
            .iter()
            .enumerate()
            .filter_map(|(branch, member)| match member {
                Member::Capacitor { farad, .. } | Member::Load { farad, .. } => Some((branch, farad.max(LEAST_FARAD))),
                Member::Source { .. } => None,
            })
            .collect();
        let size = branches + charged.len();
        let own = |member: &Member| match *member {
            Member::Source { ohms, henry } | Member::Capacitor { ohms, henry, .. } | Member::Load { ohms, henry, .. } => {
                (ohms, henry)
            }
        };
        // M x' = -K x + B u, with the currents first and the voltages after them
        let (mut inductance, mut k) = (Matrix::new(branches), Matrix::new(size));
        for row in 0..branches {
            for column in 0..branches {
                let mean = |matrix: &[Vec<f64>]| f64::midpoint(matrix[row + 1][column + 1], matrix[column + 1][row + 1]);
                let (mut r, mut l) = (mean(ohms) + source_ohms, mean(henry) + source_henry);
                if row == column {
                    let (more_ohms, more_henry) = own(&members[row + 1]);
                    r += more_ohms.max(LEAST_OHMS);
                    l += more_henry.max(LEAST_HENRY);
                }
                k.row_mut(row)[column] = r;
                inductance.row_mut(row)[column] = l;
            }
        }
        for (index, (branch, _)) in charged.iter().enumerate() {
            k.row_mut(*branch)[branches + index] = 1.0;
            k.row_mut(branches + index)[*branch] = -1.0;
        }
        let root = Root::new(&inductance, branches, charged.iter().map(|(_, farad)| *farad))?;
        // in coordinates in which the energy is the sum of the squares, the network is well-behaved
        let scaled = root.around(&k, size);
        let found = modes(&scaled.scaled(-1.0), size)?;
        let back = found.vectors.clone().inverse()?;
        let loads: Vec<usize> = charged
            .iter()
            .enumerate()
            .filter(|(_, (branch, _))| matches!(members[branch + 1], Member::Load { .. }))
            .map(|(i, _)| i)
            .collect();
        let mut rail = Self {
            members: loads.iter().map(|load| charged[*load].0 + 1).collect(),
            rates: Vec::new(),
            turns: Vec::new(),
            kinds: Vec::new(),
            shows: Vec::new(),
            pushes: Vec::new(),
            drops: Vec::new(),
            ahead: OnceLock::new(),
        };
        for mode in &found.modes {
            let (rate, turn, kind) = match *mode {
                Mode::Real(rate) => (rate, 0.0, Kind::Real),
                Mode::Pair { rate, turn } => (rate, turn, Kind::First),
                Mode::Second => (rail.rates.last().copied()?, 0.0, Kind::Second),
            };
            if rate >= 0.0 {
                return None;
            }
            rail.rates.push(rate);
            rail.turns.push(turn);
            rail.kinds.push(kind);
        }
        // at rest: K x = B u, where a load takes its ampere out of its own capacitance
        let mut rest: Vec<Vec<f64>> =
            loads.iter().map(|load| (0..size).map(|row| if row == branches + load { -1.0 } else { 0.0 }).collect()).collect();
        k.solve(&mut rest)?;
        for load in &loads {
            // volts = row of the inverse root, turned into modes
            let row = root.inverse_row(branches + load, size);
            rail.shows.extend((0..size).map(|mode| (0..size).map(|at| row[at] * found.vectors.row(at)[mode]).sum::<f64>()));
            rail.drops.extend(rest.iter().map(|rest| rest[branches + load]));
        }
        for rest in &rest {
            let energy = root.transposed_times(rest);
            rail.pushes.extend((0..size).map(|mode| -(0..size).map(|at| back.row(mode)[at] * energy[at]).sum::<f64>()));
        }
        Some(rail)
    }

    /// Numbers of the members that are loads; the outputs and inputs below count these.
    pub fn loads(&self) -> &[usize] {
        &self.members
    }

    /// At rest without any load.
    pub fn start(&self) -> State {
        let loads = self.members.len();
        State { modes: vec![0.0; self.rates.len()], amps: vec![0.0; loads], rest: vec![0.0; loads] }
    }

    /// A load now takes this current.
    pub fn load(&self, state: &mut State, load: usize, amps: f64) {
        let change = amps - state.amps[load];
        if change == 0.0 {
            return;
        }
        state.amps[load] = amps;
        let modes = self.rates.len();
        for (mode, push) in state.modes.iter_mut().zip(&self.pushes[load * modes..]) {
            *mode += push * change;
        }
        let loads = self.members.len();
        for (output, rest) in state.rest.iter_mut().enumerate() {
            *rest += self.drops[output * loads + load] * change;
        }
    }

    /// The longest time constant, seconds.
    pub fn slowest(&self) -> f64 {
        self.rates.iter().map(|rate| 1.0 / rate.abs()).fold(0.0, f64::max)
    }

    /// Lets so many seconds pass with the loads as they are.
    pub fn advance(&self, state: &mut State, seconds: f64) {
        if seconds == 0.0 {
            return;
        }
        let mut at = 0;
        while at < self.rates.len() {
            let decay = (self.rates[at] * seconds).exp();
            if self.kinds[at] == Kind::First {
                let (one, other) = (state.modes[at], state.modes[at + 1]);
                if decay < 1e-12 {
                    (state.modes[at], state.modes[at + 1]) = (0.0, 0.0);
                } else {
                    let (sin, cos) = (self.turns[at] * seconds).sin_cos();
                    state.modes[at] = decay * (cos * one + sin * other);
                    state.modes[at + 1] = decay * (cos * other - sin * one);
                }
                at += 2;
            } else {
                state.modes[at] *= decay;
                at += 1;
            }
        }
    }

    /// Volts at a load above those of the source: negative while it draws current.
    pub fn volts(&self, state: &State, load: usize) -> f64 {
        state.rest[load] + self.shown(load).iter().zip(&state.modes).map(|(show, mode)| show * mode).sum::<f64>()
    }

    /// Volts that a load will go to if nothing changes any more.
    pub fn rest(&self, state: &State, load: usize) -> f64 {
        state.rest[load]
    }

    /// No swing from here on can go lower than this. Cheap, and often enough to know that nothing happens.
    pub fn floor(&self, state: &State, load: usize) -> f64 {
        let shown = self.shown(load);
        let mut most = 0.0;
        for (at, kind) in self.kinds.iter().enumerate() {
            most += match kind {
                Kind::Real => (shown[at] * state.modes[at]).min(0.0).abs(),
                Kind::First => shown[at].hypot(shown[at + 1]) * state.modes[at].hypot(state.modes[at + 1]),
                Kind::Second => 0.0,
            };
        }
        state.rest[load] - most
    }

    fn look_ahead(&self) -> Ahead {
        const STEPS: usize = 400;
        let fastest = self.rates.iter().zip(&self.turns).map(|(rate, turn)| rate.hypot(*turn)).fold(0.0, f64::max);
        let slowest = self.rates.iter().map(|rate| rate.abs()).fold(f64::INFINITY, f64::min);
        // the slow modes need no small steps: these grow from a part of the fastest one's period to a part of the slowest one's
        let (first, last) = (0.2 / fastest, 5.0 / slowest);
        let growth = (last / first).max(1.0).powf(1.0 / STEPS as f64);
        let (mut now, mut step) = (0.0, first);
        let next = |_| {
            now += step;
            step = (now * (growth - 1.0)).max(first);
            now
        };
        let times: Vec<f64> = (0..STEPS).map(next).collect();
        let mode = |now: f64| {
            self.rates.iter().zip(&self.turns).map(move |(rate, turn)| {
                let (sin, cos) = (turn * now).sin_cos();
                [(rate * now).exp(), sin, cos]
            })
        };
        let modes = times.iter().flat_map(|now| mode(*now)).collect();
        Ahead { times, modes }
    }

    /// How low the voltage at a load will go from here on, and when.
    pub fn lowest(&self, state: &State, load: usize) -> (f64, f64) {
        /// Volts that are nothing.
        const GONE: f64 = 1e-9;
        // what each mode does at this load alone: its place, the shares of cosine and sine, and the most of both
        let (shown, own) = (self.shown(load), &state.modes);
        let swing = |(at, kind): (usize, &Kind)| {
            let (even, odd) = match kind {
                Kind::Real => (shown[at] * own[at], 0.0),
                Kind::First => {
                    (shown[at] * own[at] + shown[at + 1] * own[at + 1], shown[at] * own[at + 1] - shown[at + 1] * own[at])
                }
                Kind::Second => return None,
            };
            Some((at, even, odd, even.hypot(odd)))
        };
        let mut swings: Vec<(usize, f64, f64, f64)> = self.kinds.iter().enumerate().filter_map(swing).collect();
        let rest = state.rest[load];
        let mut best = (self.volts(state, load), 0.0);
        let ahead = self.ahead.get_or_init(|| self.look_ahead());
        for (now, modes) in ahead.times.iter().zip(ahead.modes.chunks_exact(self.rates.len().max(1))) {
            let (mut volts, mut floor) = (rest, rest);
            swings.retain(|(at, even, odd, most)| {
                let [decay, sin, cos] = modes[*at];
                volts += decay * (cos * even + sin * odd);
                floor -= decay * most;
                decay * most > GONE
            });
            if volts < best.0 {
                best = (volts, *now);
            }
            if floor >= best.0 {
                break; // it cannot get there any more
            }
        }
        best
    }

    fn shown(&self, load: usize) -> &[f64] {
        let modes = self.rates.len();
        &self.shows[load * modes..(load + 1) * modes]
    }

    /// Volts at a load for a current of one ampere into another one (or itself) at a frequency, real and imaginary part.
    pub fn transfer(&self, to: usize, from: usize, hertz: f64) -> (f64, f64) {
        let omega = TAU * hertz;
        let (modes, loads) = (self.rates.len(), self.members.len());
        let (shown, pushes) = (self.shown(to), &self.pushes[from * modes..]);
        // a step of current has the answer rest + Σ show·push·exp(λt); a sine has rest + Σ show·push·jω/(jω - λ)
        let (mut real, mut imaginary) = (self.drops[to * loads + from], 0.0);
        for at in 0..modes {
            let (s, p) = (shown[at], pushes[at]);
            match self.kinds[at] {
                Kind::Real => {
                    let (re, im) = share(omega, self.rates[at], 0.0);
                    real += s * p * re;
                    imaginary += s * p * im;
                }
                Kind::First => {
                    // both of a pair as two complex modes, rate ± j·turn
                    let (s2, p2) = (shown[at + 1], pushes[at + 1]);
                    let (even, odd) = (f64::midpoint(s * p, s2 * p2), (s * p2 - s2 * p) / 2.0);
                    let (one, other) =
                        (share(omega, self.rates[at], self.turns[at]), share(omega, self.rates[at], -self.turns[at]));
                    real += even * (one.0 + other.0) + odd * (one.1 - other.1);
                    imaginary += even * (one.1 + other.1) - odd * (one.0 - other.0);
                }
                Kind::Second => {}
            }
        }
        (-real, -imaginary)
    }

    /// Impedance a load sees at its die.
    pub fn impedance(&self, load: usize, hertz: f64) -> f64 {
        let (real, imaginary) = self.transfer(load, load, hertz);
        real.hypot(imaginary)
    }

    /// Where the supply swings by itself, as a load sees it, the lowest frequency first.
    pub fn resonances(&self, load: usize) -> Vec<Resonance> {
        let pairs = self.rates.iter().zip(&self.turns).zip(&self.kinds).filter(|(_, kind)| **kind == Kind::First);
        let mut found: Vec<Resonance> = pairs
            .map(|((rate, turn), _)| {
                let natural = rate.hypot(*turn);
                let hertz = turn / TAU;
                Resonance { hertz, quality: natural / (-2.0 * rate), ohms: self.impedance(load, hertz) }
            })
            .collect();
        found.sort_by(|a, b| a.hertz.total_cmp(&b.hertz));
        found
    }

    /// The voltage at a load when its current rises by so many amperes within a time.
    pub fn sag(&self, load: usize, amps: f64, rise: f64, seconds: f64, points: usize) -> Sag {
        const PARTS: usize = 24;
        let mut state = self.start();
        let (mut times, mut volts) = (vec![0.0], vec![0.0]);
        for part in 0..PARTS {
            self.load(&mut state, load, amps * (part as f64 + 0.5) / PARTS as f64);
            self.advance(&mut state, rise / PARTS as f64);
            times.push(rise * (part + 1) as f64 / PARTS as f64);
            volts.push(self.volts(&state, load));
        }
        self.load(&mut state, load, amps);
        let (low, when) = self.lowest(&state, load);
        let step = seconds / points.max(1) as f64;
        for point in 0..points {
            self.advance(&mut state, step);
            times.push(rise + step * (point + 1) as f64);
            volts.push(self.volts(&state, load));
        }
        let early = volts[..=PARTS].iter().copied().enumerate().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0));
        let (deepest, at) = if early.1 < low { (early.1, times[early.0]) } else { (low, rise + when) };
        Sag { times, volts, deepest: Value::new(deepest, Unit::Volt, Method::RailModel), at }
    }
}

/// jω/(jω - (rate + j·turn))
fn share(omega: f64, rate: f64, turn: f64) -> (f64, f64) {
    let (re, im) = (-rate, omega - turn);
    let square = re * re + im * im;
    // jω·(re - j·im)/square
    (omega * im / square, omega * re / square)
}

/// Nothing real has less; without these numbers a matrix would have no inverse.
const LEAST_FARAD: f64 = 1e-12;
const LEAST_OHMS: f64 = 1e-4;
const LEAST_HENRY: f64 = 1e-11;

/// M = G·Gᵀ, with the inductances in the first block and the capacitances on the diagonal after it.
struct Root {
    branches: usize,
    lower: Matrix,
    /// Inverse of it.
    inverse: Matrix,
    farads: Vec<f64>,
}

impl Root {
    fn new(inductance: &Matrix, branches: usize, farads: impl Iterator<Item = f64>) -> Option<Self> {
        let mut lower = Matrix::new(branches);
        for row in 0..branches {
            for column in 0..=row {
                let sum: f64 = (0..column).map(|k| lower.row(row)[k] * lower.row(column)[k]).sum();
                let rest = inductance.row(row)[column] - sum;
                let value = if row == column {
                    // not positive: the inductances contradict each other
                    if rest <= 0.0 {
                        return None;
                    }
                    rest.sqrt()
                } else {
                    rest / lower.row(column)[column]
                };
                lower.row_mut(row)[column] = value;
            }
        }
        let inverse = lower.clone().inverse()?;
        Some(Self { branches, lower, inverse, farads: farads.map(f64::sqrt).collect() })
    }

    /// G⁻¹·K·G⁻ᵀ
    fn around(&self, k: &Matrix, size: usize) -> Matrix {
        let left = |matrix: &Matrix| {
            let mut result = Matrix::new(size);
            for row in 0..size {
                for column in 0..size {
                    result.row_mut(row)[column] = match row.checked_sub(self.branches) {
                        Some(at) => matrix.row(row)[column] / self.farads[at],
                        None => (0..=row).map(|k| self.inverse.row(row)[k] * matrix.row(k)[column]).sum(),
                    };
                }
            }
            result
        };
        let turned = |matrix: &Matrix| {
            let mut result = Matrix::new(size);
            (0..size).for_each(|row| (0..size).for_each(|column| result.row_mut(column)[row] = matrix.row(row)[column]));
            result
        };
        turned(&left(&turned(&left(k))))
    }

    /// Row of G⁻ᵀ: what a state is made of.
    fn inverse_row(&self, state: usize, size: usize) -> Vec<f64> {
        let mut row = vec![0.0; size];
        match state.checked_sub(self.branches) {
            Some(at) => row[state] = 1.0 / self.farads[at],
            None => (0..self.branches).for_each(|column| row[column] = self.inverse.row(column)[state]),
        }
        row
    }

    /// Gᵀ·x
    fn transposed_times(&self, x: &[f64]) -> Vec<f64> {
        let currents =
            (0..self.branches).map(|column| (column..self.branches).map(|row| self.lower.row(row)[column] * x[row]).sum());
        currents.chain(self.farads.iter().zip(&x[self.branches..]).map(|(root, volts)| root * volts)).collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[track_caller]
    fn near(found: f64, expected: f64, tolerance: f64) {
        assert!((found / expected - 1.0).abs() <= tolerance, "{found:.6e} instead of {expected:.6e}");
    }

    /// A source with 0.2 Ω and 10 nH, and a chip with 100 nF: a single swinging circuit.
    fn simple() -> Rail {
        let members = [Member::Source { ohms: 0.2, henry: 10e-9 }, Member::Load { farad: 100e-9, ohms: 0.0, henry: 0.0 }];
        Rail::new(&members, &vec![vec![0.0; 2]; 2], &vec![vec![0.0; 2]; 2]).unwrap()
    }

    #[test]
    fn a_single_circuit_swings_as_the_formula_says() {
        let rail = simple();
        let (r, l, c) = (0.2001_f64, 10.01e-9_f64, 100e-9_f64);
        let (damping, natural) = (r / 2.0 * (c / l).sqrt(), 1.0 / (l * c).sqrt());
        let turn = natural * (1.0 - damping * damping).sqrt();
        let mut state = rail.start();
        rail.load(&mut state, 0, 2.0);
        assert!(rail.volts(&state, 0).abs() < 1e-12, "the capacitor holds the voltage");
        // -I·R - I·e^(-αt)·( -R·cos + ((1/C - R·α)/ω)·sin ) for a step of current out of the capacitor of an RL source
        let alpha = damping * natural;
        for time in [10e-9, 50e-9, 100e-9, 300e-9] {
            let mut now = state.clone();
            // any division of the time gives the same
            rail.advance(&mut now, time * 0.3);
            rail.advance(&mut now, time * 0.7);
            let expected = -2.0
                * (r + (-alpha * time).exp() * (-r * (turn * time).cos() + (1.0 / c - r * alpha) / turn * (turn * time).sin()));
            near(rail.volts(&now, 0), expected, 1e-6);
        }
        near(rail.rest(&state, 0), -2.0 * r, 1e-9);
        // the deepest point as in small steps
        let mut walk = state.clone();
        let small = (1..4000).map(|n| {
            rail.advance(&mut walk, 0.1e-9);
            (rail.volts(&walk, 0), f64::from(n) * 0.1e-9)
        });
        let (deepest, at) = small.fold((0.0, 0.0), |least, now| if now.0 < least.0 { now } else { least });
        let found = rail.lowest(&state, 0);
        assert!((found.0 - deepest).abs() < 2e-3 * deepest.abs() && (found.1 - at).abs() < 0.05 * at, "{found:?} {deepest} {at}");
        let resonance = rail.resonances(0)[0];
        near(resonance.hertz, turn / TAU, 1e-9);
        near(resonance.quality, 1.0 / (2.0 * damping), 1e-9);
        // the impedance is that of the capacitor beside R + jωL
        let hertz = 3e6;
        let omega = TAU * hertz;
        let bottom = (1.0 - omega * omega * l * c).hypot(omega * r * c);
        near(rail.impedance(0, hertz), r.hypot(omega * l) / bottom, 1e-6);
        near(rail.impedance(0, 1.0), r, 1e-6);
    }

    #[test]
    fn the_deepest_point_is_found() {
        let rail = simple();
        let mut state = rail.start();
        rail.load(&mut state, 0, 1.0);
        let (low, when) = rail.lowest(&state, 0);
        let mut deepest: (f64, f64) = (0.0, 0.0);
        for step in 1..20_000 {
            rail.advance(&mut state, 0.1e-9);
            let volts = rail.volts(&state, 0);
            if volts < deepest.0 {
                deepest = (volts, f64::from(step) * 0.1e-9);
            }
        }
        near(low, deepest.0, 2e-3);
        near(when, deepest.1, 0.05);
        let mut fresh = rail.start();
        rail.load(&mut fresh, 0, 1.0);
        assert!(rail.floor(&fresh, 0) <= low);
    }

    /// What is kept for the look ahead is what the rail does: the same as letting the time pass.
    #[test]
    fn the_look_ahead_is_what_happens() {
        let rail = simple();
        let mut state = rail.start();
        for (amps, pause) in [(0.7, 13e-9), (0.1, 41e-9), (1.3, 5e-9), (0.4, 220e-9)] {
            rail.load(&mut state, 0, amps);
            let (low, when) = rail.lowest(&state, 0);
            let volts = |after: f64| {
                let mut then = state.clone();
                rail.advance(&mut then, after);
                rail.volts(&then, 0)
            };
            assert!((volts(when) - low).abs() < 1e-12, "{low} at {when}");
            let ahead = rail.ahead.get().unwrap();
            assert!(ahead.times.iter().all(|after| volts(*after) >= low - 1e-9));
            rail.advance(&mut state, pause);
        }
    }

    #[test]
    fn two_capacitors_have_an_antiresonance() {
        // 10 µF with 5 nH and 100 nF with 1 nH, without losses worth the name: a pole near 1/(2π√((L1+L2)·C2)) where the larger one is
        // a coil already and the smaller one still a capacitor (Smith et al., IEEE Trans. Advanced Packaging 22 (1999) 284)
        let members = [
            Member::Source { ohms: 1.0, henry: 1e-6 },
            Member::Capacitor { farad: 10e-6, ohms: 5e-3, henry: 5e-9 },
            Member::Capacitor { farad: 100e-9, ohms: 20e-3, henry: 1e-9 },
            Member::Load { farad: 1e-12, ohms: 1e-3, henry: 1e-11 },
        ];
        let rail = Rail::new(&members, &vec![vec![0.0; 4]; 4], &vec![vec![0.0; 4]; 4]).unwrap();
        assert_eq!(rail.loads(), [3]);
        let expected = 1.0 / (TAU * f64::sqrt(6e-9 * (100e-9 * 10e-6 / (100e-9 + 10e-6))));
        let sharpest = rail.resonances(0).into_iter().filter(|r| r.hertz < 1e8).max_by(|a, b| a.ohms.total_cmp(&b.ohms)).unwrap();
        near(sharpest.hertz, expected, 0.02);
        // between both the impedance is above that of either side
        assert!(rail.impedance(0, expected) > 5.0 * rail.impedance(0, expected / 3.0));
    }

    #[test]
    fn a_network_of_forty_parts_stays_quiet_and_quick() {
        let count = 45;
        let mut members = vec![Member::Source { ohms: 0.05, henry: 100e-9 }];
        members.extend((1..count).map(|n| match n % 4 {
            0 => Member::Load { farad: 1e-9, ohms: 0.1, henry: 2e-9 },
            1 => Member::Capacitor { farad: 10e-6, ohms: 5e-3, henry: 0.8e-9 },
            _ => Member::Capacitor { farad: 80e-9, ohms: 30e-3, henry: 0.5e-9 },
        }));
        // a trace along which everything sits: what two members share is the way to the nearer one
        let shared =
            |per: f64| (0..count).map(|a| (0..count).map(|b| per * a.min(b) as f64).collect()).collect::<Vec<Vec<f64>>>();
        let rail = Rail::new(&members, &shared(2e-3), &shared(1e-9)).unwrap();
        let mut state = rail.start();
        rail.load(&mut state, 10, 0.5);
        let member = rail.loads()[10] as f64;
        near(rail.rest(&state, 10), -0.5 * (0.05 + 2e-3 * member + 0.1), 1e-6);
        // energy only leaves: after a long time it is at rest
        rail.advance(&mut state, 1.0);
        near(rail.volts(&state, 10), rail.rest(&state, 10), 1e-6);
    }
}
