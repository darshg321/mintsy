//! What the copper between the pins does to an edge. The fabric does not know the layout: somebody who does gives it a `Copper`
//! after it is made (`Fabric::lay`), and is asked once for every pin that ever sends an edge. The answers are kept in `wires.rs`.
use crate::{Air, Field, PinId, Rate, Supply};

/// A pin changes its net by one volt.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    pub pin: PinId,
    /// Its output resistance, or that of a pull resistor after somebody has let go of the wire.
    pub ohms: f64,
    /// Seconds from 0 to 100 %, `None` when the pin did not say: a usual one for its kind is taken then.
    pub rise: Option<f64>,
    /// Pins that hold their nets at the same time, and the resistance they do it with. Resistors to a supply are among them.
    pub held: &'a [(PinId, f64)],
    /// Those that are left when every output on the other nets has let go.
    pub loose: &'a [(PinId, f64)],
}

/// Volts at a pin after an edge of one volt, a value for each time step from its start.
#[derive(Debug, Clone, PartialEq)]
pub struct Arrival {
    pub pin: PinId,
    pub volts: Vec<f32>,
}

/// Everything an edge of one volt does.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reply {
    /// Seconds between the values.
    pub step: f64,
    /// Seconds the edge takes at the pin that makes it.
    pub rise: f64,
    /// Pins on the net and on those behind series resistors.
    pub pins: Vec<Arrival>,
    /// Pins on other nets that get something by coupling.
    pub neighbours: Vec<Arrival>,
    /// The same while only the pins of `Source::loose` hold those nets.
    pub loose: Vec<Arrival>,
}

/// The copper of a board, for a circuit that runs.
pub trait Copper {
    /// `None` if there is no copper for this pin: a plug-in, or a board without a layout.
    fn answer(&self, source: &Source) -> Option<Reply>;
    /// Field in dBµV/m at 3 m of a wire whose pin swings by so many volts at this rate, traces and cables together: for each frequency the
    /// least that is likely, the estimate, and the most.
    fn radiates(&self, _source: &Source, _swing: f64, _rate: Rate, _hertz: &[f64]) -> Option<Vec<Field>> {
        None
    }
    /// Volts at the peak that the wire of this pin picks up from a field.
    fn picks_up(&self, _pin: PinId, _air: Air) -> Option<f64> {
        None
    }
    /// How far the ground of each chip jumps for every output that switches at the same moment: a pin of the chip, and volts.
    fn bounces(&self) -> Vec<(PinId, f64)> {
        Vec::new()
    }
    /// The supply nets that are known. Asked for once.
    fn supplies(&self) -> Vec<Box<dyn Supply>> {
        Vec::new()
    }
}

/// A voltage over time, as evidence.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Curve {
    /// Where, as a person would point at it.
    pub at: String,
    /// Nanoseconds between the values.
    pub step_ns: f64,
    pub volts: Vec<f32>,
}

/// Values of a curve that is shown.
const POINTS: usize = 200;

impl Curve {
    /// With fewer points, but the peaks still in it.
    pub fn new(at: String, step_ns: f64, volts: &[f32]) -> Self {
        let each = volts.len().div_ceil(POINTS).max(1);
        let middle = |chunk: &[f32]| chunk.iter().sum::<f32>() / chunk.len() as f32;
        let farthest = |chunk: &[f32]| {
            let middle = middle(chunk);
            chunk.iter().copied().max_by(|a, b| (a - middle).abs().total_cmp(&(b - middle).abs())).unwrap_or(middle)
        };
        Self { at, step_ns: step_ns * each as f64, volts: volts.chunks(each).map(farthest).collect() }
    }
}

/// Volts between the two points at which an input switches. Data sheets of microcontrollers give 0.1 to 0.4 V (STM32F405: 10 % of the
/// supply), those of memory chips often nothing.
const HYSTERESIS: f64 = 0.2;
/// Seconds that a usual CMOS input needs to follow. Clocks of the fastest chips here are high for 3 ns; edges after less than a third
/// of that are taken to be lost.
const LEAST_PULSE: f64 = 1e-9;

/// Sees a voltage as an input does: it changes its mind only when the voltage has passed the middle by the hysteresis.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Input {
    pub falls_at: f64,
    pub rises_at: f64,
    /// Shorter pulses do not get through its first transistors, seconds.
    pub least: f64,
}

impl Input {
    /// The two limits of a data sheet hold for the worst chip; a usual one switches in the middle between them.
    pub fn new(vil_max: f64, vih_min: f64) -> Self {
        let middle = f64::midpoint(vil_max, vih_min);
        Self { falls_at: middle - HYSTERESIS / 2.0, rises_at: middle + HYSTERESIS / 2.0, least: LEAST_PULSE }
    }
    /// The changes it sees, as time and new level. `volts` has a value for each step.
    pub fn changes(&self, step: f64, volts: impl Iterator<Item = f64>) -> Vec<(f64, bool)> {
        let mut seen = Vec::new();
        let mut before: Option<(f64, bool)> = None;
        for (index, now) in volts.enumerate() {
            let Some((last, high)) = before else {
                before = Some((now, now > f64::midpoint(self.falls_at, self.rises_at)));
                continue;
            };
            let border = if high { self.falls_at } else { self.rises_at };
            let passed = if high { now < border } else { now > border };
            if passed {
                let part = if now == last { 1.0 } else { ((border - last) / (now - last)).clamp(0.0, 1.0) };
                seen.push(((index as f64 - 1.0 + part) * step, !high));
            }
            before = Some((now, high != passed));
        }
        // two changes that follow each other too closely are none
        let mut kept: Vec<(f64, bool)> = Vec::with_capacity(seen.len());
        for change in seen {
            if kept.last().is_some_and(|last| change.0 - last.0 < self.least) {
                kept.pop();
            } else {
                kept.push(change);
            }
        }
        kept
    }
}

/// Edges of one pin after each other, seen at another one: the answers to single edges add up.
pub(crate) fn train(reply: &Reply, volts: &[f32], (low, high): (f64, f64), rests_high: bool, edges: &[f64]) -> Vec<f64> {
    let last = f64::from(volts.last().copied().unwrap_or(1.0));
    let settled = if last.abs() < 0.2 { 1.0 } else { last };
    let end = edges.last().map_or(0.0, |last| last + volts.len() as f64 * reply.step);
    let count = ((end / reply.step).ceil() as usize).min(1 << 18);
    let start = if rests_high { high } else { low };
    let mut sum = vec![start; count];
    let mut rising = !rests_high;
    for edge in edges {
        let from = (edge / reply.step).round() as usize;
        let swing = if rising { high - low } else { low - high };
        for (index, sum) in sum.iter_mut().enumerate().skip(from) {
            *sum += swing * volts.get(index - from).map_or(1.0, |volts| f64::from(*volts) / settled);
        }
        rising = !rising;
    }
    sum
}

/// The changes that an input sees for such edges. When each edge has settled before the next one, every one looks the same.
pub(crate) fn changes(
    input: Input,
    reply: &Reply,
    volts: &[f32],
    (low, high): (f64, f64),
    rests_high: bool,
    edges: &[f64],
) -> Vec<(f64, bool)> {
    let settles = volts.len() as f64 * reply.step;
    if edges.windows(2).any(|pair| pair[1] - pair[0] < settles) {
        return input.changes(reply.step, train(reply, volts, (low, high), rests_high, edges).into_iter());
    }
    let single = |up: bool| input.changes(reply.step, train(reply, volts, (low, high), !up, &[0.0]).into_iter());
    let (up, down) = (single(true), single(false));
    let of = |(index, edge): (usize, &f64)| {
        let changes = if rests_high == (index % 2 == 0) { &down } else { &up };
        changes.iter().map(move |(at, level)| (at + edge, *level)).collect::<Vec<_>>()
    };
    edges.iter().enumerate().flat_map(of).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_curve_keeps_its_peaks() {
        let mut volts = vec![0.0_f32; 5000];
        volts[1234] = 4.5;
        let curve = Curve::new("U1".into(), 0.01, &volts);
        assert!(curve.volts.len() <= POINTS);
        assert_eq!(curve.volts.iter().copied().fold(0.0, f32::max), 4.5);
        assert!((curve.step_ns * curve.volts.len() as f64 - 50.0).abs() < 0.5);
    }

    #[test]
    fn an_input_sees_ringing_only_beyond_its_hysteresis() {
        let input = Input::new(0.8, 2.0); // switches at 1.3 and 1.5 V
        let seen = |step: f64, volts: &[f64]| input.changes(step, volts.iter().copied()).len();
        assert_eq!(seen(1e-9, &[0.0, 3.0, 1.35, 3.0]), 1);
        assert_eq!(seen(10e-9, &[0.0, 3.0, 1.2, 3.0]), 3);
        // too short to be seen
        assert_eq!(seen(0.2e-9, &[0.0, 3.0, 1.2, 3.0]), 1);
        let one = input.changes(1e-9, [0.0, 3.0].into_iter());
        assert!((one[0].0 - 0.5e-9).abs() < 1e-15 && one[0].1);
    }

    #[test]
    fn a_slow_wire_never_gets_to_the_threshold_at_a_fast_clock() {
        // an RC of 100 ns: a clock with 20 ns per half stays near its start, one with 400 ns arrives
        let step = 1e-9;
        let volts: Vec<f32> = (0..2000).map(|n| 1.0 - (-f64::from(n) * step / 100e-9).exp()).map(|v| v as f32).collect();
        let reply = Reply { step, ..Reply::default() };
        let input = Input::new(0.99, 2.31);
        let clocks = |half: f64| {
            let edges: Vec<f64> = (0..16).map(|n| f64::from(n) * half).collect();
            input.changes(step, train(&reply, &volts, (0.0, 3.3), false, &edges).into_iter()).len()
        };
        assert_eq!(clocks(400e-9), 16);
        assert!(clocks(5e-9) < 4);
        // slow enough to look at each edge alone
        let all = |half: f64| {
            let edges: Vec<f64> = (0..16).map(|n| f64::from(n) * half).collect();
            changes(input, &reply, &volts, (0.0, 3.3), false, &edges)
        };
        let (apart, together) = (all(2.1e-6), all(1.9e-6));
        assert_eq!((apart.len(), together.len()), (16, 16));
        for (index, (one, other)) in apart.iter().zip(&together).enumerate() {
            assert!((one.0 - other.0 - 0.2e-6 * index as f64).abs() < 2e-9 && one.1 == other.1);
        }
    }
}
