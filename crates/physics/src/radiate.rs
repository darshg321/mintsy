//! What the edges of a board radiate: the current loops between traces and their return, and cables that the board drives against itself.
//! And the way back: what an outside field puts into the same loops.
//!
//! These are estimates. A chamber measures 6 to 10 dB differently for good reasons: how the cable lies, the case, neighbours that shield.
use crate::field::{Conductor, Section};
use crate::matter::{EPS_0, LIGHT};
use crate::method::Method;
use crate::value::{Unit, Value};
use crate::wiring::Answer;
use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, SQRT_2, TAU};

/// Wave impedance of free space, Ω.
const SPACE: f64 = 376.730_313;
/// Bandwidth of the measuring receiver from 30 MHz to 1 GHz (CISPR 16-1-1), and above.
const RECEIVER_LOW: f64 = 120e3;
const RECEIVER_HIGH: f64 = 1e6;

/// An edge of one volt over frequency: the integrals of what it does times a sine.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EdgeSpectrum {
    pub hertz: Vec<f64>,
    /// Of the magnetic moment, A·m²·s per volt.
    pub moment: Vec<f64>,
    /// Of the slope of the voltage at the driver, times 1/2πf: V·s per volt.
    pub volts: Vec<f64>,
}

/// Frequencies spaced evenly in the logarithm.
pub fn frequencies(from: f64, to: f64, per_decade: usize) -> Vec<f64> {
    let count = ((to / from).log10() * per_decade as f64).ceil().max(1.0) as usize;
    (0..=count).map(|at| from * (to / from).powf(at as f64 / count as f64)).collect()
}

impl Answer {
    pub fn spectrum(&self, driver: usize, hertz: &[f64]) -> EdgeSpectrum {
        let at_driver =
            self.pads.iter().find(|arrival| arrival.pad == driver).map(|arrival| arrival.volts.as_slice()).unwrap_or_default();
        let mut result = EdgeSpectrum { hertz: hertz.to_vec(), ..EdgeSpectrum::default() };
        for hertz in hertz {
            let turn = TAU * hertz * self.step;
            let (step_sin, step_cos) = turn.sin_cos();
            let (mut sin, mut cos) = (0.0, 1.0);
            let (mut x, mut y, mut slope) = ([0.0; 2], [0.0; 2], [0.0; 2]);
            let mut before = 0.0;
            for (at, moment) in self.moment.iter().enumerate() {
                let (mx, my) = (f64::from(moment[0]), f64::from(moment[1]));
                let volts = at_driver.get(at).copied().map_or(before, f64::from);
                let change = volts - before;
                before = volts;
                for (sum, value) in [(&mut x, mx * self.step), (&mut y, my * self.step), (&mut slope, change)] {
                    sum[0] += value * cos;
                    sum[1] -= value * sin;
                }
                (sin, cos) = (sin * step_cos + cos * step_sin, cos * step_cos - sin * step_sin);
            }
            let size = |sum: [f64; 2]| sum[0].hypot(sum[1]);
            // values taken every step hold for a whole step, which weakens what is faster: at a sixteenth of the rate by half a percent
            let held = if turn > 1e-6 { ((turn / 2.0).sin() / (turn / 2.0)).abs() } else { 1.0 };
            result.moment.push(size(x).hypot(size(y)) * held);
            result.volts.push(size(slope) * held / (TAU * hertz));
        }
        result
    }
}

impl EdgeSpectrum {
    /// Between the frequencies, on a line in the logarithms.
    fn between(&self, values: &[f64], hertz: f64) -> f64 {
        let after = self.hertz.partition_point(|known| *known < hertz);
        if after == 0 || after == self.hertz.len() {
            return if self.hertz.last() == Some(&hertz) { values[values.len() - 1] } else { 0.0 };
        }
        let part = (hertz / self.hertz[after - 1]).ln() / (self.hertz[after] / self.hertz[after - 1]).ln();
        let (one, other) = (values[after - 1].max(1e-60), values[after].max(1e-60));
        (one.ln() + (other / one).ln() * part).exp()
    }
}

/// What a net does in time.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Traffic {
    /// Up and down with this frequency: all of the energy is in lines at its odd multiples (and, by the asymmetry `skew`, 0 to 1, at the even ones).
    Clock { hertz: f64, skew: f64 },
    /// So many edges per second without order.
    Data { edges: f64 },
}

/// Effective value of what a receiver sees at a frequency when an edge has this integral, in the unit of the integral per second.
fn effective(edge: f64, swing: f64, traffic: Traffic, hertz: f64) -> f64 {
    let bandwidth = if hertz < 1e9 { RECEIVER_LOW } else { RECEIVER_HIGH };
    match traffic {
        Traffic::Clock { hertz: clock, skew } => {
            // two edges of opposite direction per period, half a period apart: they add up at odd multiples. Lines closer than the bandwidth of the
            // receiver add by their power.
            let multiple = (hertz / clock).round().max(1.0);
            let odd = if multiple as u64 % 2 == 1 { 2.0 } else { 2.0 * skew };
            let lines = (bandwidth / (2.0 * clock)).max(1.0);
            SQRT_2 * clock * swing * edge * odd * lines.sqrt()
        }
        Traffic::Data { edges } => swing * edge * (2.0 * edges * bandwidth).sqrt(),
    }
}

/// Field of current loops, much smaller than the wave, at their strongest direction, over a floor that reflects: E = 2·Z₀·k²·m/(4πr), which is
/// 263e-16·f²·A·I/r (Ott, Electromagnetic Compatibility Engineering, eq. 12-2). V/m for an effective moment in A·m².
pub fn loop_field(moment: f64, hertz: f64, metres: f64) -> f64 {
    let wave = TAU * hertz / LIGHT;
    2.0 * SPACE * wave * wave * moment / (4.0 * PI * metres)
}

/// Strength in dBµV/m with the range of the method.
pub(crate) fn strength(volts_per_metre: f64, method: Method) -> Value {
    let decibels = 20.0 * (volts_per_metre.max(1e-12) / 1e-6).log10();
    let (low, high) = method.error();
    Value::between(
        decibels,
        decibels + 20.0 * low.log10(),
        decibels + 20.0 * high.log10(),
        Unit::DecibelMicrovoltPerMetre,
        method,
    )
}

/// Field of the traces of a net at a frequency; for a clock the line nearest to it.
pub fn traces(edge: &EdgeSpectrum, swing: f64, traffic: Traffic, hertz: f64, metres: f64) -> Value {
    let moment = effective(edge.between(&edge.moment, hertz), swing, traffic, hertz);
    // a trace longer than a sixth of the wave no longer acts as one loop: its parts cancel, so this is then the upper end
    strength(loop_field(moment, hertz, metres), Method::LoopRadiation)
}

/// A cable that leaves the board, or the board itself, driven against the board's ground.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Antenna {
    pub cable_m: f64,
    /// Of the board, m².
    pub board_m2: f64,
}

/// How much of a trace's voltage appears between the two halves of the board when the line ends: the trace's share of the charge if trace and plane
/// together are charged against far away (Su and Hubing, Imbalance Difference Model for Common-Mode Radiation from Printed Circuit Boards, IEEE
/// Trans. EMC 53 (2011) 150). For a trace over the middle of a plane.
pub fn imbalance(width_mm: f64, height_mm: f64, plane_mm: f64) -> Option<f64> {
    if width_mm >= plane_mm {
        return None;
    }
    /// Far away, in widths of the plane; the share hardly depends on it.
    const FAR: f64 = 5.0;
    const FOIL_MM: f64 = 0.035;
    let far = FAR * plane_mm;
    let part = |width: f64, bottom: f64| Conductor {
        left: (plane_mm - width) / 2.0,
        right: f64::midpoint(plane_mm, width),
        bottom,
        thickness: FOIL_MM,
        slant: 0.0,
        ground: false,
    };
    let conductors = vec![part(width_mm, far + FOIL_MM + height_mm), part(plane_mm, far)];
    let solved = Section { plane: true, conductors, fineness: 1, ..Section::default() }.solve()?;
    let charge = |row: usize| solved.capacitance[row].iter().sum::<f64>();
    let share = charge(0) / (charge(0) + charge(1));
    (share > 0.0).then_some(share)
}

/// Field of a cable that the board drives. The board is the other half of the antenna; as long as it is small, its capacitance
/// limits the current. `imbalance` from the function above, for the trace whose edge this is.
pub fn cable(
    edge: &EdgeSpectrum,
    swing: f64,
    traffic: Traffic,
    imbalance: f64,
    antenna: Antenna,
    hertz: f64,
    metres: f64,
) -> Value {
    /// Of a half-wave dipole.
    const RADIATION_OHMS: f64 = 73.1;
    let volts = effective(edge.between(&edge.volts, hertz), swing, traffic, hertz) * imbalance;
    // a disc of the same area, alone in space: 8·ε₀·a (Smythe)
    let farad = 8.0 * EPS_0 * (antenna.board_m2 / PI).sqrt();
    let quarter = LIGHT / (4.0 * hertz);
    // both halves of the antenna: from a quarter of a wave on, cable and board can be in resonance
    let board = if antenna.board_m2.sqrt() >= quarter { 0.0 } else { 1.0 / (TAU * hertz * farad) };
    let amps = volts / RADIATION_OHMS.hypot(board);
    // short: µ₀·f·I·l/r (Ott, eq. 12-7); in resonance 60·I/r. The floor doubles both at worst
    let short = 4e-7 * PI * hertz * amps * antenna.cable_m;
    strength(2.0 * short.min(60.0 * amps) / metres, Method::CableRadiation)
}

/// Powers add up: levels in dBµV/m of sources that have nothing to do with each other.
pub fn together(levels: &[Value]) -> Option<Value> {
    let sum = |pick: fn(&Value) -> f64| 10.0 * levels.iter().map(|level| 10_f64.powf(pick(level) / 10.0)).sum::<f64>().log10();
    let strongest = levels.iter().max_by(|a, b| a.value.total_cmp(&b.value))?;
    Some(Value::between(sum(|v| v.value), sum(|v| v.low), sum(|v| v.high), Unit::DecibelMicrovoltPerMetre, strongest.method))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Standard {
    /// CISPR 32 (EN 55032), class B: homes. Quasi-peak below 1 GHz, average above.
    Cispr32B,
    /// FCC 47 CFR 15.109, class B.
    FccB,
}

/// Limit in dBµV/m at 3 m. `None` outside of the range the standard covers.
pub fn limit(standard: Standard, hertz: f64) -> Option<f64> {
    let megahertz = hertz / 1e6;
    let table: &[(f64, f64)] = match standard {
        // CISPR 32:2015, tables A.4 and A.5
        Standard::Cispr32B => &[(230.0, 40.0), (1000.0, 47.0), (3000.0, 50.0), (6000.0, 54.0)],
        // 100, 150, 200 and 500 µV/m
        Standard::FccB => &[(88.0, 40.0), (216.0, 43.5), (960.0, 46.0), (40_000.0, 54.0)],
    };
    if megahertz < 30.0 {
        return None;
    }
    table.iter().find(|(to, _)| megahertz <= *to).map(|(_, limit)| *limit)
}

/// Effective voltage that an outside field puts into a loop: the field's magnetic part through the area, 2πf·E·A/c (Faraday). It holds
/// while the loop is much shorter than the wave.
pub fn received(volts_per_metre: f64, hertz: f64, area_m2: f64) -> Value {
    Value::new(TAU * hertz / LIGHT * volts_per_metre * area_m2, Unit::Volt, Method::LoopRadiation)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[track_caller]
    fn near(found: f64, expected: f64, tolerance: f64) {
        assert!((found / expected - 1.0).abs() <= tolerance, "{found:.4e} instead of {expected:.4e}");
    }

    #[test]
    fn a_loop_radiates_the_power_its_resistance_takes() {
        // R = 320 π⁴ (A/λ²)² and a gain of 1.5 (Balanis, Antenna Theory, 5.2): E = √(30·P·G)/r, and twice that over a floor
        let (area, amps, hertz) = (1e-4, 0.01, 100e6);
        let wave = LIGHT / hertz;
        let power = 320.0 * PI.powi(4) * (area / (wave * wave)).powi(2) * amps * amps;
        near(loop_field(area * amps, hertz, 3.0), 2.0 * (30.0 * power * 1.5).sqrt() / 3.0, 2e-3);
        // Ott, eq. 12-2
        near(loop_field(area * amps, hertz, 3.0), 263e-16 * hertz * hertz * area * amps / 3.0, 2e-3);
    }

    /// A triangle of current in a loop, as an edge into a small capacitor makes it.
    fn pulse(step: f64, width: usize) -> Answer {
        let moment = (0..400).map(|at| if at < width { [1e-6, 0.0] } else { [0.0; 2] }).collect();
        Answer { step, moment, ..Answer::default() }
    }

    #[test]
    fn the_spectrum_of_a_block_is_a_sinc() {
        let (step, width) = (10e-12, 100);
        let hertz = [100e6, 700e6, 1.5e9];
        let edge = pulse(step, width).spectrum(0, &hertz);
        let long = step * width as f64;
        for (hertz, moment) in hertz.iter().zip(&edge.moment) {
            let half = PI * hertz * long;
            near(*moment, 1e-6 * long * (half.sin() / half).abs(), 2e-3);
        }
    }

    #[test]
    fn a_clock_has_lines_at_odd_multiples() {
        // a line of the Fourier series: twice the clock times the integral over a period, two edges, effective value
        let edge = EdgeSpectrum { hertz: vec![1e7, 1e9], moment: vec![1e-15; 2], volts: vec![0.0; 2] };
        let clock = Traffic::Clock { hertz: 25e6, skew: 0.0 };
        let line = traces(&edge, 3.3, clock, 125e6, 3.0);
        let expected = loop_field(2.0 * 25e6 * 2.0 * 3.3 * 1e-15 / SQRT_2, 125e6, 3.0);
        assert!((line.value - 20.0 * (expected / 1e-6).log10()).abs() < 0.01, "{}", line.value);
        assert!(traces(&edge, 3.3, clock, 100e6, 3.0).value < line.value - 60.0);
        // ten decibels either way, as promised
        assert!(line.high - line.low > 15.0);
    }

    #[test]
    fn the_share_of_a_thin_trace_is_small() {
        // on the scale of Su and Hubing: a trace of a millimetre or less over a board of some centimetres has a few thousandths to hundredths
        let share = imbalance(0.3, 0.2, 50.0).unwrap();
        assert!(share > 5e-4 && share < 2e-2, "{share}");
        // it grows with height and width
        assert!(imbalance(0.3, 1.5, 50.0).unwrap() > 2.0 * share);
        assert!(imbalance(3.0, 0.2, 50.0).unwrap() > share);
    }

    #[test]
    fn limits_of_the_standards() {
        assert_eq!(limit(Standard::Cispr32B, 100e6), Some(40.0));
        assert_eq!(limit(Standard::Cispr32B, 300e6), Some(47.0));
        assert_eq!(limit(Standard::FccB, 100e6), Some(43.5));
        assert_eq!(limit(Standard::FccB, 1e6), None);
        // 10 levels of 30 dBµV/m are 40
        let one = strength(1e-6 * 10_f64.powf(1.5), Method::LoopRadiation);
        near(together(&[one; 10]).unwrap().value, 40.0, 1e-9);
    }
}
