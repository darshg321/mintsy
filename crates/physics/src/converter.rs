//! Switching converters: the loop in which the current is switched, how it rings, what is left of the switching at the output, and the field near it.
//!
//! A buck switches the current of its input: the loop runs from the input capacitors through the switch and the low side (or the diode) back. A
//! boost switches that of its output. The caller says which pads these are; everything else comes from the copper.
use crate::complex::{Complex, Matrix, ONE, ZERO};
use crate::matter::MU_0;
use crate::method::Method;
use crate::radiate::loop_field;
use crate::rail::Member;
use crate::supply::{Loop, Placed, Supplies};
use crate::value::{Unit, Value};
use kicad::layout::NetId;
use serde::Serialize;
use std::f64::consts::{PI, TAU};

/// Where the switched current runs, by pads of the layout.
#[derive(Debug, Clone)]
pub struct Switched {
    /// The supply with the pulses: the input of a buck, the output of a boost.
    pub supply: NetId,
    /// Where the current leaves this supply and where it comes back: a chip with both switches inside has both pads. With a diode, one of the
    /// two is at the diode.
    pub pads: (usize, usize),
    /// Capacitors between this supply and ground, each with its own capacitance, resistance and inductance.
    pub capacitors: Vec<Placed>,
    /// With a diode: the net between switch and diode, and the pads of both on it.
    pub between: Option<(NetId, usize, usize)>,
}

/// The switched loop.
#[derive(Debug, Clone, Serialize)]
pub struct FastLoop {
    /// Of the copper and the bodies of the capacitors, all of them together. The chip's own is not in it.
    pub inductance: Value,
    pub resistance: Value,
    /// Part of the fast current that each capacitor carries, in the order they were given; `None` for one that the copper does not reach.
    pub shares: Vec<Option<f64>>,
    /// Magnetic moment of the loop for one ampere, A·m².
    pub moment: f64,
}

/// How a converter works at the moment.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Working {
    pub hertz: f64,
    /// Part of the time in which the switch conducts.
    pub duty: f64,
    /// Voltage that is switched, and the current of the coil in the mean.
    pub volts: f64,
    pub amps: f64,
    /// Of the switching edges, 0 to 100 %, in seconds.
    pub rise: f64,
    pub henry: f64,
}

/// A swing after each edge.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Ringing {
    pub frequency: Value,
    /// Above the switched voltage, V.
    pub overshoot: Value,
    /// Swings until it has fallen to a tenth.
    pub swings: f64,
}

/// What is left of the switching at a place of a supply.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Ripple {
    /// From the lowest to the highest value, V and A.
    pub volts: Value,
    pub coil_amps: f64,
}

/// A network of capacitors behind the copper of a supply, as a current into its first place sees it.
#[derive(Debug, Clone)]
struct Seen {
    /// At the first place.
    ohms: Complex,
    /// Volts at each place for one ampere into the first one.
    volts: Vec<Complex>,
    /// Current into each capacitor for the same.
    amps: Vec<Complex>,
}

fn impedance(member: &Member, omega: f64) -> Option<Complex> {
    match *member {
        Member::Capacitor { farad, ohms, henry } if farad > 0.0 => {
            Some(Complex::new(ohms, omega * henry - 1.0 / (omega * farad)))
        }
        // others do not take the fast current
        _ => None,
    }
}

/// Resistances and inductances as `Supplies::matrices` gives them: entry (i, j) is the voltage between the first place and place i for a current
/// from the first one to place j.
fn seen(members: &[Member], ohms: &[Vec<f64>], henry: &[Vec<f64>], hertz: f64) -> Option<Seen> {
    let omega = TAU * hertz;
    let copper = |i: usize, j: usize| Complex::new(ohms[i][j], omega * henry[i][j]);
    let takers: Vec<(usize, Complex)> =
        members.iter().enumerate().skip(1).filter_map(|(index, member)| Some((index, impedance(member, omega)?))).collect();
    let size = takers.len();
    if size == 0 {
        return None;
    }
    // the voltage at the first place is that over each capacitor and the copper before it; the currents make one ampere
    let mut system = Matrix::new(size + 1);
    for (row, (i, own)) in takers.iter().enumerate() {
        for (column, (j, _)) in takers.iter().enumerate() {
            system.set(row, column, copper(*i, *j) + if row == column { *own } else { ZERO });
        }
        system.set(row, size, -ONE);
        system.set(size, row, ONE);
    }
    let mut result = vec![ZERO; size + 1];
    result[size] = ONE;
    system.solve(&mut result)?;
    let first = result[size];
    let volts = (0..members.len())
        .map(|place| takers.iter().zip(&result).fold(first, |sum, ((j, _), amps)| sum - copper(place, *j) * *amps))
        .collect();
    let mut amps = vec![ZERO; members.len()];
    for ((index, _), found) in takers.iter().zip(&result) {
        amps[*index] = *found;
    }
    Some(Seen { ohms: first, volts, amps })
}

impl Supplies<'_> {
    /// The loop of the switched current. `None` if the copper does not join the pads with any of the capacitors.
    pub fn fast_loop(&self, switched: &Switched) -> Option<FastLoop> {
        /// Where the capacitors are inductances already and the loop is still small against a wave.
        const HERTZ: f64 = 100e6;
        let mut placed =
            vec![Placed { supply: switched.pads.0, ground: switched.pads.1, member: Member::Source { ohms: 0.0, henry: 0.0 } }];
        placed.extend(switched.capacitors.iter().cloned());
        let (there, ohms, henry) = self.matrices(switched.supply, &placed)?;
        let members: Vec<Member> = there.iter().map(|at| placed[*at].member).collect();
        let seen = seen(&members, &ohms, &henry, HERTZ)?;
        let between = switched.between.map(|(net, from, to)| self.piece(net, from, to));
        let between = match between {
            Some(None) => return None,
            Some(Some(piece)) => Some(piece),
            None => None,
        };
        let value = |number: f64, unit| Value::new(number, unit, Method::LoopInductance);
        // what is left of the capacitors at this frequency is no inductance: 1 / (ω² C)
        let mut inductance = value((seen.ohms.im / (TAU * HERTZ)).max(1e-11), Unit::Henry);
        let mut resistance = value(seen.ohms.re.max(0.0), Unit::Ohm);
        let mut moment = self.moment(switched.supply, &placed, &there, &seen.amps);
        if let Some((piece, more)) = between {
            inductance = inductance.plus(piece.inductance);
            resistance = resistance.plus(Value { method: Method::LoopInductance, ..piece.resistance });
            moment += more;
        }
        let mut shares = vec![None; switched.capacitors.len()];
        for (row, at) in there.iter().enumerate().skip(1) {
            shares[*at - 1] = Some(seen.amps[row].re);
        }
        Some(FastLoop { inductance, resistance, shares, moment })
    }

    /// The voltage that the ripple of the coil makes at places of a supply: the first of `placed` is the end of the coil, with the ground pad of the
    /// chip; capacitors take the ripple, others only look. One result for each, `None` where the copper does not reach.
    pub fn ripple(&self, net: NetId, placed: &[Placed], working: &Working) -> Option<Vec<Option<Ripple>>> {
        let (there, ohms, henry) = self.matrices(net, placed)?;
        let members: Vec<Member> = there.iter().map(|at| placed[*at].member).collect();
        let found = ripple(&members, &ohms, &henry, working)?;
        let mut all = vec![None; placed.len()];
        for (at, ripple) in there.iter().zip(found) {
            all[*at] = Some(ripple);
        }
        Some(all)
    }

    /// Between two pads of one net, there and back.
    fn piece(&self, net: NetId, from: usize, to: usize) -> Option<(Loop, f64)> {
        self.between(net, from, to)
    }
}

/// Harmonics that matter: up to where the edges end.
const HARMONICS: usize = 160;

fn ripple(members: &[Member], ohms: &[Vec<f64>], henry: &[Vec<f64>], working: &Working) -> Option<Vec<Ripple>> {
    const STEPS: usize = 640;
    let Working { hertz, duty, volts, henry: coil, .. } = *working;
    let duty = duty.clamp(0.01, 0.99);
    let swing = volts * duty * (1.0 - duty) / (hertz * coil);
    // a triangle that rises for the duty and falls for the rest (Bronshtein, tables of Fourier series)
    let harmonic = |n: usize| {
        let n = n as f64;
        let size = swing / (duty * (1.0 - duty) * (PI * n).powi(2)) * (PI * n * duty).sin();
        // the rounded corners of a real edge
        let round = PI * n * hertz * working.rise;
        size * if round > 1e-6 { round.sin() / round } else { 1.0 }
    };
    let answers: Vec<Seen> = (1..=HARMONICS).map(|n| seen(members, ohms, henry, n as f64 * hertz)).collect::<Option<_>>()?;
    let harmonics: Vec<f64> = (1..=HARMONICS).map(harmonic).collect();
    // every harmonic goes through the same places of the circle
    let turns: Vec<Complex> = (0..STEPS).map(|step| Complex::turned(TAU * step as f64 / STEPS as f64)).collect();
    let result = (0..members.len()).map(|place| {
        let at = |step: usize| {
            let part = |(index, (answer, harmonic)): (usize, (&Seen, &f64))| {
                (answer.volts[place] * turns[(index + 1) * step % STEPS]).im * harmonic
            };
            answers.iter().zip(&harmonics).enumerate().map(part).sum::<f64>()
        };
        let (low, high) = (0..STEPS).map(at).fold((f64::MAX, f64::MIN), |(low, high), v| (low.min(v), high.max(v)));
        Ripple { volts: Value::new(high - low, Unit::Volt, Method::ConverterRipple), coil_amps: swing }
    });
    Some(result.collect())
}

impl FastLoop {
    /// The swing of the switched node when the switch closes: the inductance of the loop with the capacitance of the open switch or diode, damped by
    /// the resistance of the closed switch and the copper. `own` is the inductance inside the chip.
    pub fn ringing(&self, working: &Working, farad: f64, ohms: f64, own: f64) -> Ringing {
        let at = |henry: f64| 1.0 / (TAU * (henry * farad).sqrt());
        let total = |henry: f64| henry + own;
        let best = at(total(self.inductance.value));
        // the capacitance of a switch changes with its voltage by a factor of two or more
        let frequency = Value::between(
            best,
            at(2.0 * total(self.inductance.high)),
            at(0.6 * total(self.inductance.low)),
            Unit::Hertz,
            Method::Ringing,
        );
        let damping = f64::midpoint(ohms, self.resistance.value) * (farad / total(self.inductance.value)).sqrt();
        let overshoot = |hertz: f64| {
            // an edge that is long against a period starts less of a swing
            let turn = PI * hertz * working.rise;
            let edge = if turn > 1e-6 { (turn.sin() / turn).abs().max(1.0 / (1.0 + turn)) } else { 1.0 };
            let fall = if damping < 1.0 { (-PI * damping / (1.0 - damping * damping).sqrt()).exp() } else { 0.0 };
            working.volts * edge * fall
        };
        let (a, b) = (overshoot(frequency.low), overshoot(frequency.high));
        let middle = overshoot(best);
        Ringing {
            frequency,
            overshoot: Value::between(
                middle,
                a.min(b).min(middle) * 0.6,
                a.max(b).max(middle) * 1.4,
                Unit::Volt,
                Method::Ringing,
            ),
            swings: if damping > 0.0 { 10f64.ln() / (TAU * damping) } else { f64::INFINITY },
        }
    }

    /// Voltage that the loop makes while the current is switched, V: the spike on the supply pins of the chip.
    pub fn spike(&self, working: &Working) -> Value {
        self.inductance.times(working.amps / working.rise.max(1e-10), Unit::Volt)
    }

    /// Magnetic field at a distance in metres above the board, tesla: that of a small loop on its axis for the whole current, for things that are
    /// near it, such as coils, sensors and antennas.
    pub fn near_field(&self, amps: f64, metres: f64) -> f64 {
        MU_0 * self.moment * amps / (TAU * metres.powi(3))
    }

    /// Field at a distance from the harmonic of the switching that is nearest to a frequency, dBµV/m, as an average detector sees it.
    pub fn far_field(&self, working: &Working, hertz: f64, metres: f64) -> Value {
        let n = (hertz / working.hertz).round().max(1.0);
        // the envelope of a trapezoid: 2 A d · 1/(π n d) · 1/(π n f tr) (Ott, 12.1.3), effective
        let edge = PI * n * working.hertz * working.rise;
        let amps = 2.0 * working.amps * working.duty.min(1.0 / (PI * n)) * (1.0 / edge).min(1.0) / 2f64.sqrt();
        crate::radiate::strength(loop_field(self.moment * amps, hertz, metres), Method::LoopRadiation)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const WORKING: Working = Working { hertz: 1e6, duty: 0.275, volts: 12.0, amps: 2.0, rise: 5e-9, henry: 4.7e-6 };

    fn one(member: Member) -> Ripple {
        let nothing = vec![vec![0.0; 2]; 2];
        ripple(&[Member::Source { ohms: 0.0, henry: 0.0 }, member], &nothing, &nothing, &WORKING).unwrap()[1]
    }

    #[test]
    fn ripple_is_that_of_the_formulas() {
        // Erickson and Maksimović, Fundamentals of Power Electronics, 2.5: ΔI = V D (1 - D) / (f L), ΔV = ΔI / (8 f C)
        let swing = 12.0 * 0.275 * 0.725 / 4.7;
        let bare = one(Member::Capacitor { farad: 22e-6, ohms: 0.0, henry: 0.0 });
        assert!((bare.coil_amps - swing).abs() < 1e-9);
        assert!((bare.volts.value / (swing / (8.0 * 22.0)) - 1.0).abs() < 0.01, "{:?}", bare.volts);
        // a resistance alone: the triangle itself
        let lossy = one(Member::Capacitor { farad: 1.0, ohms: 0.05, henry: 0.0 });
        assert!((lossy.volts.value / (swing * 0.05) - 1.0).abs() < 0.02, "{:?}", lossy.volts);
        // an inductance alone: a square of L times the slopes, dI/dt = V / L in sum
        let slow = one(Member::Capacitor { farad: 1.0, ohms: 0.0, henry: 5e-9 });
        let step = 5e-9 * 12.0 / 4.7e-6;
        // the sum of a square overshoots its step a little
        assert!((1.0..1.25).contains(&(slow.volts.value / step)), "{:?} {step}", slow.volts);
    }

    #[test]
    fn capacitors_share_by_their_inductance() {
        // two equal capacitors, one 1 nH and one 3 nH away: three quarters and one quarter at high frequency, and 0.75 nH for both
        let member = Member::Capacitor { farad: 10e-6, ohms: 1e-3, henry: 0.0 };
        let henry = vec![vec![0.0; 3], vec![0.0, 1e-9, 0.0], vec![0.0, 0.0, 3e-9]];
        let ohms = vec![vec![0.0; 3]; 3];
        let found = seen(&[Member::Source { ohms: 0.0, henry: 0.0 }, member, member], &ohms, &henry, 100e6).unwrap();
        assert!((found.amps[1].re - 0.75).abs() < 0.01 && (found.amps[2].re - 0.25).abs() < 0.01);
        assert!((found.ohms.im / (TAU * 100e6) - 0.75e-9).abs() < 0.01e-9);
        // the voltage at the first place is that over the capacitor and its way
        assert!((found.volts[0] - found.ohms).size() < 1e-12);
    }

    #[test]
    fn a_loop_rings_as_measured_ones_do() {
        // 2 nH with 200 pF ring at 252 MHz; without any resistance the swing is as high as the step
        let henry = Value::between(2e-9, 1.5e-9, 2.6e-9, Unit::Henry, Method::LoopInductance);
        let resistance = Value::between(0.0, 0.0, 0.0, Unit::Ohm, Method::LoopInductance);
        let fast = FastLoop { inductance: henry, resistance, shares: vec![], moment: 1e-6 };
        let sharp = Working { rise: 0.0, ..WORKING };
        let found = fast.ringing(&sharp, 200e-12, 0.0, 0.0);
        assert!((found.frequency.value / 251.6e6 - 1.0).abs() < 1e-3, "{:?}", found.frequency);
        assert!((found.overshoot.value - 12.0).abs() < 1e-9);
        // 1 Ω in it: damping of 0.158, 60 % of the step
        let damped = fast.ringing(&sharp, 200e-12, 1.0, 0.0);
        assert!((damped.overshoot.value / 12.0 - 0.605).abs() < 0.01, "{:?}", damped.overshoot);
        // on the axis of a loop of 1 mm² with 1 A, 10 mm away: 0.2 µT
        assert!((fast.near_field(1.0, 0.01) - 2e-7).abs() < 1e-9);
    }

    #[test]
    #[ignore = "reads the board file named by BOARD"]
    fn loops_of_a_real_board() {
        use crate::copper::Copper;
        use crate::line::Lines;
        let layout = kicad::layout::Layout::load(std::path::Path::new(&std::env::var("BOARD").unwrap())).unwrap();
        let copper = Copper::new(&layout);
        let lines = Lines::new(&copper);
        let ground =
            (0..copper.nets.len()).max_by_key(|net| copper.nets[*net].areas.len() + copper.nets[*net].pads.len()).unwrap();
        let supplies = Supplies::new(&lines, ground).unwrap();
        for (part, about) in layout.parts.iter().enumerate() {
            let pads = || about.pad_range().filter(|pad| layout.pads[*pad].net.is_some());
            let named = |names: &[&str]| {
                pads().find(|pad| names.iter().any(|name| layout.pads[*pad].function.to_uppercase().starts_with(name)))
            };
            let (Some(input), Some(_)) = (named(&["VIN", "IN", "PVIN", "VCC"]), named(&["SW", "LX"])) else { continue };
            let Some(back) = pads().find(|pad| layout.pads[*pad].net == Some(ground)) else { continue };
            let supply = layout.pads[input].net.unwrap();
            let mut capacitors = Vec::new();
            for other in layout.parts.iter().filter(|other| other.reference.starts_with("C") && other.pads == 2) {
                let (a, b) = (other.first_pad, other.first_pad + 1);
                let nets = (layout.pads[a].net, layout.pads[b].net);
                let member = Member::Capacitor { farad: 10e-6, ohms: 0.005, henry: 0.5e-9 };
                if nets == (Some(supply), Some(ground)) {
                    capacitors.push((other.reference.clone(), Placed { supply: a, ground: b, member }));
                } else if nets == (Some(ground), Some(supply)) {
                    capacitors.push((other.reference.clone(), Placed { supply: b, ground: a, member }));
                }
            }
            let names: Vec<&str> = capacitors.iter().map(|(name, _)| name.as_str()).collect();
            let switched = Switched {
                supply,
                pads: (input, back),
                capacitors: capacitors.iter().map(|(_, placed)| placed.clone()).collect(),
                between: None,
            };
            let found = supplies.fast_loop(&switched);
            println!("{} {} {}: {names:?}", part, about.reference, about.value);
            if let Some(found) = found {
                println!(
                    "  {} {:?} moment {:.2e} shares {:.2?}",
                    found.inductance,
                    (found.inductance.low, found.inductance.high),
                    found.moment,
                    found.shares
                );
                println!("  {:?}", found.ringing(&WORKING, 100e-12, 0.1, 0.5e-9).frequency);
            }
        }
    }
}
