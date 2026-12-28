//! Matching networks with real parts: what they reflect, what they lose, and how far their tolerances move it.
use crate::capacitor::Case;
use crate::complex::{Complex, ONE, ZERO};
use crate::method::Method;
use crate::value::{Unit, Value};
use serde::Serialize;
use std::f64::consts::TAU;

/// A part as it is at radio frequencies: its value with what the body adds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Real {
    pub kind: Kind,
    /// Henry, farad or ohm.
    pub value: f64,
    /// Relative.
    pub tolerance: f64,
    /// Capacitance across an inductor, inductance in a capacitor or resistor.
    pub body: f64,
    /// Reactance over resistance at a frequency. It grows with the root of the frequency in an inductor.
    pub quality: (f64, f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Kind {
    Inductor,
    Capacitor,
    Resistor,
}

impl Real {
    /// A multilayer or wound chip inductor. Capacitance and quality are typical of the sizes 0402 and 0603: Murata LQW15A, 2.7 nH resonates at
    /// 15 GHz, 10 nH at 5.5 GHz, quality at least 25 at 250 MHz (JELF243A-0050); multilayer ones have about a third of that quality.
    pub fn inductor(henry: f64, tolerance: f64) -> Self {
        Self { kind: Kind::Inductor, value: henry, tolerance, body: 0.08e-12, quality: (16.0, 250e6) }
    }

    /// A ceramic capacitor of class 1 on a line; 0.2 Ω of resistance are typical of 0402 at 1 to 3 GHz.
    pub fn capacitor(farad: f64, tolerance: f64, case: Case) -> Self {
        const OHMS: f64 = 0.2;
        const HERTZ: f64 = 2e9;
        let quality = 1.0 / (TAU * HERTZ * farad * OHMS);
        let body = in_line(case);
        Self { kind: Kind::Capacitor, value: farad, tolerance, body, quality: (quality, HERTZ) }
    }

    /// A resistor; one of 0 Ω is a bridge of 50 mΩ at most.
    pub fn resistor(ohm: f64, case: Case) -> Self {
        let body = in_line(case);
        Self { kind: Kind::Resistor, value: ohm.max(0.03), tolerance: 0.01, body, quality: (0.0, 1.0) }
    }

    pub fn impedance(&self, hertz: f64) -> Complex {
        let omega = TAU * hertz;
        match self.kind {
            Kind::Inductor => {
                let (quality, at) = self.quality;
                let ohms = TAU * at * self.value / quality.max(0.1) * (hertz / at).sqrt();
                ONE / (ONE / Complex::new(ohms, omega * self.value) + Complex::new(0.0, omega * self.body))
            }
            Kind::Capacitor => {
                let (quality, at) = self.quality;
                let ohms = 1.0 / (TAU * at * self.value * quality.max(0.1));
                Complex::new(ohms, omega * self.body - 1.0 / (omega * self.value))
            }
            Kind::Resistor => Complex::new(self.value, omega * self.body),
        }
    }

    /// Where the part stops to be what it is called.
    pub fn resonance(&self) -> Option<f64> {
        (self.kind != Kind::Resistor && self.body > 0.0).then(|| 1.0 / (TAU * (self.value * self.body).sqrt()))
    }

    fn off_by(&self, share: f64) -> Self {
        Self { value: self.value * (1.0 + self.tolerance * share), ..*self }
    }
}

/// Inductance of a body that sits in a line over near ground: 0.25 nH for 0402. The series resonances of Johanson's S series (data sheet, chart
/// of typical series resonant frequency) are 9.8 GHz for 1 pF and 3.1 GHz for 10 pF in 0402, 1.05 GHz for 100 pF in 0603. Capacitors of a supply
/// have more, because their loop is larger (`capacitor::body_inductance`).
fn in_line(case: Case) -> f64 {
    0.125e-9 * case.length / case.width
}

/// From the source to the load.
#[derive(Debug, Clone, Copy, Serialize)]
pub enum Step {
    /// In the way.
    Series(Real),
    /// From the way to ground.
    Shunt(Real),
    /// A piece of line: impedance, delay in seconds, loss in dB.
    Line { z0: Value, delay: f64, loss: f64 },
}

/// What becomes of the power that a source could give.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Arrival {
    pub hertz: f64,
    /// What the source sees.
    pub seen: Complex,
    /// How far below the sent wave the reflected one is, dB; large is little reflection.
    pub return_loss: Value,
    /// Power that the parts and lines turn into heat, against what goes in, dB.
    pub lost: Value,
    /// Everything between what the source could give and what the load takes, dB.
    pub loss: Value,
}

/// An impedance that is known only so well: `doubt` is the radius around it as a part of its size.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Load {
    pub ohms: Complex,
    pub doubt: f64,
}

/// Voltage and current at the source for one ampere in the load (chain matrices, Pozar, Microwave Engineering, table 4.1).
fn driven(steps: &[Step], load: Complex, hertz: f64) -> (Complex, Complex) {
    const NEPERS_PER_DECIBEL: f64 = 0.115_129_25;
    steps.iter().rev().fold((load, ONE), |(volts, amps), step| match step {
        Step::Series(part) => (volts + amps * part.impedance(hertz), amps),
        Step::Shunt(part) => (volts, amps + volts / part.impedance(hertz)),
        Step::Line { z0, delay, loss } => {
            let (nepers, turn) = (loss * NEPERS_PER_DECIBEL, Complex::turned(TAU * hertz * delay));
            let (up, down) = (turn * nepers.exp(), turn.conjugate() * (-nepers).exp());
            let (cosh, sinh) = ((up + down) * 0.5, (up - down) * 0.5);
            (volts * cosh + amps * sinh * z0.value, volts * sinh * (1.0 / z0.value) + amps * cosh)
        }
    })
}

/// Reflected power, power turned to heat and power that arrives, each as a share.
fn shares(steps: &[Step], source: Complex, load: Complex, hertz: f64) -> (Complex, f64, f64, f64) {
    let (volts, amps) = driven(steps, load, hertz);
    let seen = volts / amps;
    let reflected = ((seen - source.conjugate()) / (seen + source)).size().powi(2).min(1.0);
    let (taken, goes_in) = (load.re, (volts * amps.conjugate()).re);
    let kept = if goes_in > 0.0 { (taken / goes_in).clamp(0.0, 1.0) } else { 0.0 };
    (seen, reflected, kept, (1.0 - reflected) * kept)
}

/// The network between a source and a load at one frequency. The range comes from the tolerance of each part, the impedance of each line and the
/// doubt about the load, one at a time and added as independent errors are.
pub fn arrival(steps: &[Step], source: Complex, load: Load, hertz: f64) -> Arrival {
    let decibels = |share: f64| -10.0 * share.max(1e-9).log10();
    let look = |steps: &[Step], load: Complex| {
        let (seen, reflected, kept, arrives) = shares(steps, source, load, hertz);
        (seen, [decibels(reflected), decibels(kept), decibels(arrives)])
    };
    let (seen, best) = look(steps, load.ohms);
    let (mut down, mut up) = ([0.0f64; 3], [0.0f64; 3]);
    let mut compare = |others: &[[f64; 3]]| {
        for index in 0..3 {
            let off = |other: &[f64; 3]| other[index] - best[index];
            let (least, most) = others.iter().map(off).fold((0.0f64, 0.0f64), |(a, b), off| (a.min(off), b.max(off)));
            down[index] = down[index].hypot(least);
            up[index] = up[index].hypot(most);
        }
    };
    for index in 0..steps.len() {
        let with = |share: f64| {
            let mut other = steps.to_vec();
            other[index] = match other[index] {
                Step::Series(part) => Step::Series(part.off_by(share)),
                Step::Shunt(part) => Step::Shunt(part.off_by(share)),
                Step::Line { z0, delay, loss } => {
                    let value = if share < 0.0 { z0.low } else { z0.high };
                    Step::Line { z0: Value { value, ..z0 }, delay, loss }
                }
            };
            look(&other, load.ohms).1
        };
        compare(&[with(-1.0), with(1.0)]);
    }
    if load.doubt > 0.0 {
        let radius = load.ohms.size() * load.doubt;
        let around: Vec<[f64; 3]> = (0..8)
            .map(|i| Complex::turned(TAU * f64::from(i) / 8.0) * radius + load.ohms)
            .map(|other| look(steps, Complex::new(other.re.max(load.ohms.re * 0.1), other.im)).1)
            .collect();
        compare(&around);
    }
    let value = |index: usize| {
        let low = (best[index] - down[index]).max(0.0);
        Value::between(best[index], low, best[index] + up[index], Unit::Decibel, Method::Network)
    };
    Arrival { hertz, seen, return_loss: value(0), lost: value(1), loss: value(2) }
}

/// Reflected against sent wave at an impedance, as an amplitude.
pub fn reflection(ohms: Complex, reference: f64) -> f64 {
    let reference = Complex::from(reference);
    let sum = ohms + reference;
    if sum == ZERO { 1.0 } else { ((ohms - reference) / sum).size() }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const NO_LOSS: f64 = 1e9;

    fn ideal(kind: Kind, value: f64) -> Real {
        Real { kind, value, tolerance: 0.05, body: 0.0, quality: (NO_LOSS, 1e9) }
    }

    #[test]
    fn the_network_of_the_book_matches() {
        // Pozar, Microwave Engineering, example 5.1: 200 - j100 Ω to 100 Ω at 500 MHz with 0.92 pF across and 38.8 nH in the way
        let load = Load { ohms: Complex::new(200.0, -100.0), doubt: 0.0 };
        let steps = [Step::Series(ideal(Kind::Inductor, 38.8e-9)), Step::Shunt(ideal(Kind::Capacitor, 0.92e-12))];
        let found = arrival(&steps, Complex::from(100.0), load, 500e6);
        assert!(found.return_loss.value > 35.0, "{found:?}");
        assert!(found.loss.value < 0.01 && found.lost.value < 0.001);
        // parts of 5 % leave some reflection, never less than none
        assert!((20.0..32.0).contains(&found.return_loss.low), "{found:?}");
        assert!(found.loss.high < 0.05 && found.loss.low >= 0.0);
        // without the network a reflection of 0.447: 7 dB
        let bare = arrival(&[], Complex::from(100.0), load, 500e6);
        assert!((bare.return_loss.value - 6.99).abs() < 0.05, "{bare:?}");
    }

    #[test]
    fn a_quarter_of_a_wave_turns_an_impedance_over() {
        let z0 = Value::new(70.71, Unit::Ohm, Method::Network);
        let line = Step::Line { z0, delay: 0.25e-9, loss: 0.0 };
        let found = arrival(&[line], Complex::from(50.0), Load { ohms: Complex::from(100.0), doubt: 0.0 }, 1e9);
        assert!((found.seen - Complex::from(50.0)).size() < 0.01, "{found:?}");
        // a matched line of 1 dB keeps 1 dB
        let line = Step::Line { z0: Value::new(50.0, Unit::Ohm, Method::Network), delay: 0.1e-9, loss: 1.0 };
        let found = arrival(&[line], Complex::from(50.0), Load { ohms: Complex::from(50.0), doubt: 0.0 }, 1e9);
        assert!((found.loss.value - 1.0).abs() < 1e-3 && (found.lost.value - 1.0).abs() < 1e-3);
    }

    #[test]
    fn real_parts_resonate_and_lose() {
        // Murata LQW15A 10 nH: 5.5 GHz
        let part = Real::inductor(10e-9, 0.02);
        assert!((4.5e9..7e9).contains(&part.resonance().unwrap()));
        let case = Case::imperial("0402").unwrap();
        // the chart of Johanson: 3.1 GHz for 10 pF in 0402, 1.05 GHz for 100 pF in 0603
        let own = |farad: f64, size: &str| Real::capacitor(farad, 0.05, Case::imperial(size).unwrap()).resonance().unwrap();
        assert!((own(10e-12, "0402") / 3.1e9 - 1.0).abs() < 0.1 && (own(100e-12, "0603") / 1.05e9 - 1.0).abs() < 0.1);
        let part = Real::capacitor(100e-12, 0.05, case);
        let own = part.resonance().unwrap();
        assert!(part.impedance(0.8 * own).im < 0.0 && part.impedance(1.2 * own).im > 0.0);
    }
}
