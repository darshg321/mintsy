//! What makes the clock edges of a chip: oscillators, PLLs and clocks that come in at a pad.
//!
//! The crate of the chip says what there is and what switches it (`Oscillator`, `Pll`); wires are numbers of inputs of the
//! evaluator, for what is driven here, and of its watched wires, for what the design drives. All edge times are exact fractions
//! of a second rounded down to nanoseconds, so that clocks keep their ratio for hours.
use crate::edges::{Beat, Rate, Sources};
use crate::model::Model;
use crate::runner::Runner;
use crate::streams::Streams;
use board::Ns;

const SECOND: u64 = 1_000_000_000;
/// Rising edges over which the frequency of a reference that has to be measured is averaged.
const MEASURED_EDGES: u64 = 256;

/// A watched wire and the level that it must have.
pub type Switch = (usize, bool);

#[derive(Debug, Clone)]
pub struct Oscillator {
    pub input: usize,
    pub rate: Rate,
    /// It starts so long after all of these agree.
    pub powered: Vec<Switch>,
    pub delay: Ns,
    /// It stands still without these.
    pub enabled: Vec<Switch>,
}

/// Where the reference of a PLL comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reference {
    /// The clock on this input of the evaluator.
    Input(usize),
    /// A wire that the design moves; its frequency is measured.
    Watched(usize),
    None,
}

/// When an output passes the reference on instead of its own clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bypass {
    Never,
    Always,
    While(Switch),
}

#[derive(Debug, Clone)]
pub struct PllOutput {
    pub input: usize,
    /// Its frequency as a ratio to the reference.
    pub ratio: (u64, u64),
    /// How much later than the reference it rises, as a fraction of its own period.
    pub delay: (u64, u64),
    pub bypass: Bypass,
    pub enabled: Vec<Switch>,
}

#[derive(Debug, Clone)]
pub struct Pll {
    pub reference: Reference,
    /// It runs while all of these agree.
    pub running: Vec<Switch>,
    /// How long it takes to lock, and the input that says so.
    pub lock_time: Ns,
    pub lock: Option<usize>,
    /// Its outputs run already while it locks. What they do then is not specified; they have their final frequency here.
    pub runs_while_locking: bool,
    pub outputs: Vec<PllOutput>,
}

/// Counts edges of a reference to find its frequency.
#[derive(Debug, Clone, Copy, Default)]
struct Meter {
    level: bool,
    first: Ns,
    last: Ns,
    edges: u64,
}

struct State {
    pll: Pll,
    meter: Meter,
    /// Beat of the reference it locks or is locked to, and when it is locked.
    locked_to: Option<(Beat, Ns)>,
    /// When it began to.
    since: Ns,
    is_locked: bool,
}

pub struct Clockwork {
    /// All inputs of the evaluator that may be clocked.
    sources: Sources,
    oscillators: Vec<(Oscillator, Option<Ns>)>,
    plls: Vec<State>,
    /// PLLs that began to lock, and the hertz of their reference: whoever knows the limits of the chip takes them from here.
    pub attempts: Vec<(usize, f64)>,
    /// The supply of the PLLs is in range.
    pub pll_power: bool,
}

impl Clockwork {
    /// `pads`: the other inputs of the evaluator, which may get a clock from outside.
    pub fn new<M: Model>(
        engine: &Runner<M>,
        oscillators: Vec<Oscillator>,
        plls: Vec<Pll>,
        pads: impl Iterator<Item = usize>,
    ) -> Self {
        let made = oscillators.iter().map(|o| o.input).chain(plls.iter().flat_map(|p| p.outputs.iter().map(|o| o.input)));
        let sources = Sources::new(made.chain(pads).map(|input| (input, !engine.needs_falling(input))));
        let state = |pll| State { pll, meter: Meter::default(), locked_to: None, since: 0, is_locked: false };
        Self {
            sources,
            oscillators: oscillators.into_iter().map(|oscillator| (oscillator, None)).collect(),
            plls: plls.into_iter().map(state).collect(),
            attempts: Vec::new(),
            pll_power: true,
        }
    }

    /// Looks at the wires that switch oscillators and PLLs. Call it at the start and whenever a watched wire changed.
    pub fn update<M: Model>(&mut self, engine: &mut Runner<M>, now: Ns) {
        for index in 0..self.oscillators.len() {
            let (oscillator, started) = &mut self.oscillators[index];
            *started = if agree(engine, &oscillator.powered) { started.or(Some(now)) } else { None };
            let runs = started.filter(|_| agree(engine, &oscillator.enabled));
            let beat = runs.map(|at| Beat { start: at + oscillator.delay, rising: true, rate: oscillator.rate });
            let input = oscillator.input;
            self.set_beat(engine, input, beat, now);
        }
        for index in 0..self.plls.len() {
            self.update_pll(engine, index, now);
        }
    }

    /// A clock came to an input, or went away.
    pub fn set_beat<M: Model>(&mut self, engine: &mut Runner<M>, input: usize, beat: Option<Beat>, now: Ns) {
        if self.beat(input) == beat {
            return;
        }
        engine.halt(&mut self.sources);
        // a clock that only a PLL uses makes no edges here
        self.sources.set(input, beat, now, !engine.is_unused(input));
        if beat.is_none() {
            engine.set(input, false);
        }
    }
    pub fn beat(&self, input: usize) -> Option<Beat> {
        self.sources.beat(input)
    }
    /// Frequencies of the PLL outputs that run, for the status.
    pub fn pll_hz(&self) -> Vec<f64> {
        let outputs = self.plls.iter().flat_map(|p| &p.pll.outputs);
        outputs.filter_map(|o| self.beat(o.input)).map(|b| b.rate.hz()).collect()
    }
    /// Frequencies of the oscillators that run.
    pub fn oscillators_hz(&self) -> Vec<f64> {
        self.oscillators.iter().filter_map(|(oscillator, _)| self.beat(oscillator.input)).map(|b| b.rate.hz()).collect()
    }
    /// A PLL that is switched on has no clock at its reference input.
    pub fn lacks_reference<M: Model>(&self, engine: &Runner<M>) -> bool {
        self.plls.iter().any(|state| agree(engine, &state.pll.running) && !state.is_locked && state.locked_to.is_none())
    }
    pub fn has_pll(&self) -> bool {
        !self.plls.is_empty()
    }

    /// Next time that a PLL locks.
    fn next_lock(&self) -> Option<Ns> {
        self.plls.iter().filter(|p| !p.is_locked).filter_map(|p| p.locked_to.map(|l| l.1)).min()
    }

    /// Lets the clocks run up to and including `until`, but stops as soon as a watched wire changed
    /// (`Runner::take_changed` before the next call). Returns the time.
    #[inline]
    pub fn run<M: Model>(&mut self, engine: &mut Runner<M>, until: Ns) -> Ns {
        let lock = self.next_lock().filter(|at| *at <= until);
        let until = lock.unwrap_or(until);
        let reached = engine.run(&mut self.sources, until);
        if let Some(at) = lock.filter(|_| reached == until && !engine.has_changed()) {
            self.lock(engine, at);
        }
        reached
    }

    /// Stops looking ahead, so that `Runner::take_bits` has everything up to now. Before the streams or their clock change.
    pub fn halt<M: Model>(&mut self, engine: &mut Runner<M>) {
        engine.halt(&mut self.sources);
    }
    /// See `Runner::stream`.
    pub fn stream<M: Model>(&mut self, engine: &mut Runner<M>, streams: Streams) {
        engine.stream(&mut self.sources, streams);
    }

    fn update_pll<M: Model>(&mut self, engine: &mut Runner<M>, index: usize, now: Ns) {
        let state = &mut self.plls[index];
        if let Reference::Watched(wire) = state.pll.reference {
            state.meter.see(engine.watched(wire), now);
        }
        let reference = match state.pll.reference {
            Reference::Input(input) => self.sources.beat(input),
            Reference::Watched(_) => state.meter.beat(),
            Reference::None => None,
        };
        let target = reference.filter(|_| self.pll_power && agree(engine, &state.pll.running));
        // a measured frequency is never twice the same
        let is_measured = matches!(state.pll.reference, Reference::Watched(_));
        let same = |a: Beat, b: Beat| (a.rate.hz() / b.rate.hz() - 1.0).abs() < 1e-3;
        let keeps = match (state.locked_to, target) {
            (Some((old, _)), Some(new)) => old == new || is_measured && same(old, new),
            _ => false,
        };
        if !keeps {
            (state.is_locked, state.since) = (false, now);
            state.locked_to = target.map(|beat| (beat, beat.rising_from(now + state.pll.lock_time)));
            self.attempts.extend(target.map(|beat| (index, beat.rate.hz())));
        }
        let state = &self.plls[index];
        let (is_locked, lock) = (state.is_locked, state.pll.lock);
        let beats: Vec<(usize, Option<Beat>)> = state
            .pll
            .outputs
            .iter()
            .map(|output| {
                let passes = match output.bypass {
                    Bypass::Never => false,
                    Bypass::Always => true,
                    Bypass::While(switch) => agree(engine, &[switch]),
                };
                let beat = if passes { reference } else { state.output(output) };
                (output.input, beat.filter(|_| agree(engine, &output.enabled)))
            })
            .collect();
        for (input, beat) in beats {
            self.set_beat(engine, input, beat, now);
        }
        if let Some(lock) = lock {
            engine.set(lock, is_locked);
        }
    }

    fn lock<M: Model>(&mut self, engine: &mut Runner<M>, now: Ns) {
        for index in 0..self.plls.len() {
            let state = &mut self.plls[index];
            if state.locked_to.is_some_and(|l| l.1 <= now) && !state.is_locked {
                state.is_locked = true;
                self.update_pll(engine, index, now);
            }
        }
    }
}

fn agree<M: Model>(engine: &Runner<M>, switches: &[Switch]) -> bool {
    switches.iter().all(|(wire, level)| engine.watched(*wire) == *level)
}

impl State {
    fn output(&self, output: &PllOutput) -> Option<Beat> {
        let (reference, start) = match self.locked_to? {
            (reference, _) if self.pll.runs_while_locking => (reference, reference.rising_from(self.since)),
            locked_to if self.is_locked => locked_to,
            _ => return None,
        };
        let rate = reference.rate.times(output.ratio.0, output.ratio.1);
        let (part, parts) = output.delay;
        let period = u128::from(SECOND) * u128::from(rate.divider);
        let delay = (period * u128::from(part)).checked_div(u128::from(rate.hertz) * u128::from(parts)).unwrap_or(0);
        Some(Beat { start: start + Ns::try_from(delay).unwrap_or(0), rising: true, rate })
    }
}

impl Meter {
    fn see(&mut self, level: bool, now: Ns) {
        if level && !self.level {
            // a pause means that the reference stopped
            let expected = (self.last - self.first) / self.edges.saturating_sub(1).max(1);
            if self.edges == 0 || self.edges > 2 && now - self.last > 4 * expected {
                (self.first, self.edges) = (now, 0);
            }
            self.last = now;
            self.edges += 1;
        }
        self.level = level;
    }
    fn beat(&self) -> Option<Beat> {
        let periods = self.edges.checked_sub(1).filter(|p| *p >= MEASURED_EDGES)?;
        let rate = Rate::new(periods.checked_mul(SECOND)?, self.last - self.first);
        Some(Beat { start: self.first, rising: true, rate })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_measured_reference_gives_its_frequency_and_notices_a_stop() {
        let mut meter = Meter::default();
        let mut now = 5_000;
        for _ in 0..=MEASURED_EDGES {
            meter.see(true, now);
            meter.see(false, now + 40);
            now += 80;
        }
        assert_eq!(meter.beat().map(|b| b.rate), Some(Rate::new(12_500_000, 1)));
        meter.see(true, now + 1_000);
        assert_eq!(meter.beat(), None);
    }
}
