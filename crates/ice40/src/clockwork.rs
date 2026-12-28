//! What makes the clock edges: oscillators, PLLs and clocks that come in at a pad.
//!
//! All edge times are exact fractions of a second rounded down to nanoseconds, so that clocks keep their ratio for hours.
use crate::circuit::Oscillator;
use crate::design::Design;
use crate::netlist::Special;
use board::{Clock, Ns};

const SECOND: u64 = 1_000_000_000;
/// "After power up, output will be stable after 100 us" (Lattice FPGA-TN-02008, table 2.1).
const OSCILLATOR_START: Ns = 100_000;
/// tLOCK (FPGA-DS-02008 table 4.22).
const LOCK_TIME: Ns = 50_000;
/// Rising edges over which the frequency of a reference that has to be measured is averaged.
const MEASURED_EDGES: u64 = 256;

/// Hertz as a fraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    pub hertz: u64,
    pub divider: u64,
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Rate {
    pub fn new(hertz: u64, divider: u64) -> Self {
        let common = gcd(hertz, divider).max(1);
        Self { hertz: hertz / common, divider: (divider / common).max(1) }
    }
    pub fn hz(self) -> f64 {
        self.hertz as f64 / self.divider as f64
    }
    fn times(self, multiplier: u64, divider: u64) -> Self {
        Self::new(self.hertz.saturating_mul(multiplier), self.divider.saturating_mul(divider))
    }
}

/// A clock that runs: its edges by number, from `start` on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Beat {
    pub start: Ns,
    /// The first edge goes up.
    pub rising: bool,
    pub rate: Rate,
}

impl Beat {
    pub fn of(clock: Clock) -> Self {
        Self { start: clock.start, rising: clock.rising, rate: Rate::new(u64::from(clock.hertz), u64::from(clock.divider)) }
    }
    /// Half a period as a fraction of nanoseconds.
    fn half(&self) -> (u128, u128) {
        (u128::from(self.rate.divider) * u128::from(SECOND), 2 * u128::from(self.rate.hertz.max(1)))
    }
    pub fn edge(&self, index: u64) -> Ns {
        let (ns, parts) = self.half();
        self.start.saturating_add(Ns::try_from(u128::from(index) * ns / parts).unwrap_or(Ns::MAX))
    }
    /// How many edges there are before `time`, that one excluded.
    pub fn edges_before(&self, time: Ns) -> u64 {
        let Some(offset) = time.checked_sub(self.start).filter(|o| *o > 0) else { return 0 };
        let (ns, parts) = self.half();
        (u128::from(offset) * parts).div_ceil(ns) as u64
    }
    /// The first rising edge at or after `time`.
    pub fn rising_from(&self, time: Ns) -> Ns {
        let index = self.edges_before(time);
        self.edge(index + u64::from(index.is_multiple_of(2) != self.rising))
    }
}

/// Goes through the edges of a beat without a division per edge.
#[derive(Debug, Clone, Copy)]
struct Walker {
    beat: Beat,
    /// Time and number of the next edge.
    next: Ns,
    index: u64,
    /// The fraction of a nanosecond that `next` left out, in units of 1 / `parts`.
    rest: u64,
    step: Ns,
    step_rest: u64,
    parts: u64,
    /// Edges per step: 2 when nobody needs the falling ones.
    stride: u64,
}

impl Walker {
    fn new(beat: Beat, from: Ns, rising_only: bool) -> Self {
        let mut index = beat.edges_before(from);
        if rising_only && index.is_multiple_of(2) != beat.rising {
            index += 1;
        }
        let stride = 1 + u64::from(rising_only);
        let (ns, parts) = beat.half();
        let step = ns * u128::from(stride);
        Self {
            beat,
            next: beat.edge(index),
            index,
            rest: (u128::from(index) * ns % parts) as u64,
            step: (step / parts) as Ns,
            step_rest: (step % parts) as u64,
            parts: parts as u64,
            stride,
        }
    }
    fn goes_up(&self) -> bool {
        self.index.is_multiple_of(2) == self.beat.rising
    }
    #[inline]
    fn advance(&mut self) {
        self.index += self.stride;
        self.next += self.step;
        self.rest += self.step_rest;
        if self.rest >= self.parts {
            self.rest -= self.parts;
            self.next += 1;
        }
    }
}

/// Where the reference of a PLL comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reference {
    /// The clock on this input of the evaluator.
    Input(usize),
    /// A wire that the design moves; its frequency is measured.
    Watched(usize),
    None,
}

/// Counts edges of a reference to find its frequency.
#[derive(Debug, Clone, Copy, Default)]
struct Meter {
    level: bool,
    first: Ns,
    last: Ns,
    edges: u64,
}

struct Pll {
    settings: Settings,
    reference: Reference,
    meter: Meter,
    /// Watched wires: RESETB, BYPASS, LATCHINPUTVALUE.
    controls: [Option<usize>; 3],
    lock: Option<usize>,
    /// Outputs A and B with their ratio to the reference.
    outputs: Vec<Output>,
    /// Beat of the reference it locks or is locked to, and when it is locked.
    locked_to: Option<(Beat, Ns)>,
    is_locked: bool,
}

struct Output {
    input: usize,
    multiplier: u64,
    divider: u64,
    /// Quarter periods that it comes later.
    quarters: u64,
    /// Passes the reference on (`SB_PLL40_2_PAD`, port A).
    is_reference: bool,
    gated: bool,
}

/// Numbers of the configuration that decide the frequency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub reference_divider: u64,
    pub feedback: u64,
    pub output_divider: u64,
    /// The feedback is taken before the output divider.
    pub simple: bool,
    pub external: bool,
    /// Division of the shift register when it is part of the feedback, else 1.
    pub shift: u64,
}

impl Settings {
    fn new(cell: &Special) -> Self {
        // FEEDBACK_PATH: 000 DELAY, 001 SIMPLE, 010 PHASE_AND_DELAY, 110 EXTERNAL (`icebox_vlog.py`)
        let path = cell.number("FEEDBACK_PATH");
        let shift = match cell.number("SHIFTREG_DIV_MODE") {
            _ if path != 2 => 1,
            0 => 4,
            1 => 7,
            _ => 5,
        };
        Self {
            reference_divider: u64::from(cell.number("DIVR")) + 1,
            feedback: u64::from(cell.number("DIVF")) + 1,
            output_divider: 1 << cell.number("DIVQ"),
            simple: path == 1,
            external: path == 6,
            shift,
        }
    }
    /// GENCLK as a ratio to the reference (FPGA-TN-02052, section 3.5).
    pub fn ratio(&self) -> (u64, u64) {
        if self.simple {
            (self.feedback, self.reference_divider * self.output_divider)
        } else {
            (self.feedback * self.shift, self.reference_divider)
        }
    }
    fn vco(&self, reference: f64) -> f64 {
        let (multiplier, divider) = self.ratio();
        reference * multiplier as f64 / divider as f64 * self.output_divider as f64
    }
}

/// Something to tell the user: finding code and text.
pub type Remark = (&'static str, String);

struct Source {
    input: usize,
    walker: Option<Walker>,
    rising_only: bool,
    /// It starts at this time.
    beat: Option<Beat>,
}

pub struct Clockwork {
    /// All inputs of the evaluator that may be clocked.
    sources: Vec<Source>,
    oscillators: Vec<(crate::design::Clock, Option<Ns>)>,
    /// Hertz of the fast and the slow one on this very chip.
    oscillator_hz: [u64; 2],
    plls: Vec<Pll>,
    pub remarks: Vec<Remark>,
    /// VCCPLL is in range.
    pub pll_power: bool,
}

impl Clockwork {
    /// `oscillator_hz`: the fast oscillator before its divider, and the slow one.
    pub fn new(design: &Design, oscillator_hz: [u64; 2]) -> Self {
        let mut plls = Vec::new();
        let mut remarks = Vec::new();
        for port in design.specials.iter().filter(|s| s.cell.kind == "PLL") {
            plls.push(Pll::new(design, port));
            let settings = plls.last().map(|p: &Pll| p.settings);
            if settings.is_some_and(|s| s.external) {
                let text = "the PLL takes its feedback from outside; it is simulated as if that path did not divide".to_string();
                remarks.push(("fpga-pll-external", text));
            }
            let moves = port.cell.is_set("DELAY_ADJMODE_FB") || port.cell.is_set("DELAY_ADJMODE_REL");
            if moves {
                let text =
                    "the PLL shifts its output by a delay that the design changes; that shift is not simulated".to_string();
                remarks.push(("fpga-pll-delay", text));
            }
        }
        let pads = design.pads.iter().map(|p| p.input);
        let inputs = design.clocks.iter().map(|c| c.input).chain(plls.iter().flat_map(|p| p.outputs.iter().map(|o| o.input)));
        let sources = inputs
            .chain(pads)
            .map(|input| {
                let rising_only = !design.engine.needs_falling(input);
                Source { input, walker: None, rising_only, beat: None }
            })
            .collect();
        let oscillators = design.clocks.iter().map(|c| (c.clone(), None)).collect();
        Self { sources, oscillators, oscillator_hz, plls, remarks, pll_power: true }
    }

    /// Looks at the wires that switch oscillators and PLLs. Call it at the start and whenever a watched wire changed.
    pub fn update(&mut self, design: &mut Design, now: Ns) {
        for index in 0..self.oscillators.len() {
            let (clock, started) = &mut self.oscillators[index];
            let [powered, enabled] = clock.on.map(|on| design.engine.watched(on));
            *started = if powered { started.or(Some(now)) } else { None };
            let rate = match clock.oscillator {
                Oscillator::High { divider } => Rate::new(self.oscillator_hz[0], u64::from(divider)),
                Oscillator::Low => Rate::new(self.oscillator_hz[1], 1),
            };
            let beat = started.filter(|_| enabled).map(|at| Beat { start: at + OSCILLATOR_START, rising: true, rate });
            let input = clock.input;
            self.set_beat(design, input, beat, now);
        }
        for index in 0..self.plls.len() {
            self.update_pll(design, index, now);
        }
    }

    /// A clock came to an input, or went away.
    pub fn set_beat(&mut self, design: &mut Design, input: usize, beat: Option<Beat>, now: Ns) {
        let Some(source) = self.sources.iter_mut().find(|s| s.input == input) else { return };
        if source.beat == beat || design.engine.is_unused(input) && !self.plls.iter().any(|p| p.reads(input)) {
            source.beat = beat;
            return;
        }
        source.beat = beat;
        source.walker = beat.map(|beat| Walker::new(beat, now, source.rising_only));
        if beat.is_none() {
            design.engine.set(input, false);
        }
    }
    pub fn beat(&self, input: usize) -> Option<Beat> {
        self.sources.iter().find(|s| s.input == input)?.beat
    }
    /// Frequencies of the PLL outputs that run, for the status.
    pub fn pll_hz(&self) -> Vec<f64> {
        let outputs = self.plls.iter().filter(|p| p.is_locked).flat_map(|p| &p.outputs);
        outputs.filter_map(|o| self.beat(o.input)).map(|b| b.rate.hz()).collect()
    }

    pub fn has_pll(&self) -> bool {
        !self.plls.is_empty()
    }
    /// Frequencies of the oscillators that run.
    pub fn oscillators_hz(&self) -> Vec<f64> {
        self.oscillators.iter().filter_map(|(clock, _)| self.beat(clock.input)).map(|b| b.rate.hz()).collect()
    }

    /// Next time that a PLL locks.
    fn next_lock(&self) -> Option<Ns> {
        self.plls.iter().filter(|p| !p.is_locked).filter_map(|p| p.locked_to.map(|l| l.1)).min()
    }

    /// Lets the clocks run up to and including `until`, but stops as soon as a watched wire changed
    /// (`Engine::take_changed` before the next call). Returns the time.
    #[inline]
    pub fn run(&mut self, design: &mut Design, until: Ns) -> Ns {
        let lock = self.next_lock().filter(|at| *at <= until);
        let until = lock.unwrap_or(until);
        loop {
            let mut first = None;
            let mut time = Ns::MAX;
            for (index, source) in self.sources.iter_mut().enumerate() {
                let Some(walker) = &mut source.walker else { continue };
                if walker.next < time {
                    (first, time) = (Some(index), walker.next);
                }
            }
            let Some(index) = first.filter(|_| time <= until) else {
                if let Some(at) = lock {
                    self.lock(design, at);
                }
                return until;
            };
            let source = &mut self.sources[index];
            let Some(walker) = &mut source.walker else { return until };
            if design.engine.is_idle(source.input) {
                // nothing moves until something else does, and nothing else does before `until` or the next clock
                let others = self.sources.iter().enumerate().filter(|(i, _)| *i != index);
                let busy = others.filter(|(_, s)| !design.engine.is_idle(s.input));
                let next = busy.filter_map(|(_, s)| s.walker.map(|w| w.next)).min().unwrap_or(Ns::MAX);
                self.skip(design, index, next.min(until.saturating_add(1)));
                continue;
            }
            if source.rising_only {
                design.engine.pulse(source.input);
            } else {
                design.engine.set(source.input, walker.goes_up());
            }
            walker.advance();
            if design.engine.has_changed() {
                return time;
            }
        }
    }

    /// Moves an idle clock on to its first edge at or after `time`.
    fn skip(&mut self, design: &mut Design, index: usize, time: Ns) {
        let source = &mut self.sources[index];
        let Some(walker) = &mut source.walker else { return };
        *walker = Walker::new(walker.beat, time.max(walker.next + 1), source.rising_only);
        if !source.rising_only {
            let up = !walker.goes_up();
            design.engine.set(source.input, up);
        }
    }

    fn update_pll(&mut self, design: &mut Design, index: usize, now: Ns) {
        let pll = &mut self.plls[index];
        let control = |wire: Option<usize>| wire.is_some_and(|wire| design.engine.watched(wire));
        let [running, bypassed, latched] = pll.controls.map(control);
        if let Reference::Watched(wire) = pll.reference {
            pll.meter.see(design.engine.watched(wire), now);
        }
        let reference = match pll.reference {
            Reference::Input(input) => self.sources.iter().find(|s| s.input == input).and_then(|s| s.beat),
            Reference::Watched(_) => pll.meter.beat(),
            Reference::None => None,
        };
        let pll = &mut self.plls[index];
        let target = reference.filter(|_| running && self.pll_power);
        // a measured frequency is never twice the same
        let same = |a: Beat, b: Beat| (a.rate.hz() / b.rate.hz() - 1.0).abs() < 1e-3;
        let keeps =
            matches!((pll.locked_to, target), (Some((old, _)), Some(new)) if old == new || same(old, new) && pll.is_measured());
        if !keeps {
            pll.is_locked = false;
            pll.locked_to = target.map(|beat| (beat, beat.rising_from(now + LOCK_TIME)));
            if let Some(remark) = target.and_then(|beat| pll.judge(beat.rate.hz())) {
                self.remarks.push(remark);
            }
        }
        let pll = &self.plls[index];
        let (is_locked, lock) = (pll.is_locked, pll.lock);
        let beats: Vec<(usize, Option<Beat>)> = pll
            .outputs
            .iter()
            .map(|o| {
                let beat = if bypassed || o.is_reference { reference } else { pll.output(o) };
                (o.input, beat.filter(|_| !(o.gated && latched)))
            })
            .collect();
        for (input, beat) in beats {
            self.set_beat(design, input, beat, now);
        }
        if let Some(lock) = lock {
            design.engine.set(lock, is_locked);
        }
    }

    fn lock(&mut self, design: &mut Design, now: Ns) {
        for index in 0..self.plls.len() {
            let pll = &mut self.plls[index];
            if pll.locked_to.is_some_and(|l| l.1 <= now) && !pll.is_locked {
                pll.is_locked = true;
                self.update_pll(design, index, now);
            }
        }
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

impl Pll {
    fn new(design: &Design, port: &crate::design::Port) -> Self {
        let cell = &port.cell;
        let settings = Settings::new(cell);
        let kind = cell.number("PLLTYPE");
        // 010, 100, 110: the pad next to it is the reference; 011, 111: REFERENCECLK (`icebox_vlog.py`)
        let reference = if kind & 1 == 0 {
            port.reference_pad.map_or(Reference::None, |pad| Reference::Input(design.pads[pad].input))
        } else {
            port.reference_clock
                .map(Reference::Input)
                .or(port.input("REFERENCECLK").map(Reference::Watched))
                .unwrap_or(Reference::None)
        };
        let (multiplier, divider) = settings.ratio();
        let output = |name: &str, letter: &str| {
            let input = port.output(&format!("GLOBAL_{name}")).or_else(|| port.output(&format!("CORE_{name}")))?;
            // GENCLK, GENCLK_HALF, SHIFTREG_90deg, SHIFTREG_0deg
            let (more, quarters) = match cell.number(&format!("PLLOUT_SELECT_{letter}")) {
                0 => (1, 0),
                1 => (2, 0),
                2 => (settings.shift, 1),
                _ => (settings.shift, 0),
            };
            let gated = cell.is_set(&format!("ENABLE_ICEGATE_PORT{letter}"));
            let is_reference = name == "A" && kind == 4;
            Some(Output { input, multiplier, divider: divider * more, quarters, is_reference, gated })
        };
        Self {
            settings,
            reference,
            meter: Meter::default(),
            controls: ["RESETB", "BYPASS", "LATCHINPUTVALUE"].map(|name| port.input(name)),
            lock: port.output("LOCK"),
            outputs: [output("A", "A"), output("B", "B")].into_iter().flatten().collect(),
            locked_to: None,
            is_locked: false,
        }
    }
    fn reads(&self, input: usize) -> bool {
        self.reference == Reference::Input(input)
    }
    fn is_measured(&self) -> bool {
        matches!(self.reference, Reference::Watched(_))
    }
    fn output(&self, output: &Output) -> Option<Beat> {
        let (reference, start) = self.locked_to.filter(|_| self.is_locked)?;
        let rate = reference.rate.times(output.multiplier, output.divider);
        let quarter = (output.quarters * SECOND * rate.divider).checked_div(4 * rate.hertz).unwrap_or(0);
        Some(Beat { start: start + quarter, rising: true, rate })
    }
    /// Limits of FPGA-DS-02008 table 4.22.
    fn judge(&self, reference: f64) -> Option<Remark> {
        let mega = |hz: f64| (hz / 1e4).round() / 100.0;
        let vco = self.settings.vco(reference);
        let (what, value, low, high) = if !(10e6..=133e6).contains(&reference) {
            ("its reference clock", reference, 10.0, 133.0)
        } else if !(533e6..=1066e6).contains(&vco) {
            ("its oscillator", vco, 533.0, 1066.0)
        } else {
            return None;
        };
        let text = format!("the PLL is outside its limits: {what} has {} MHz, allowed are {low} to {high} MHz", mega(value));
        Some(("fpga-pll-range", text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beat(hertz: u64, divider: u64) -> Beat {
        Beat { start: 1_234, rising: true, rate: Rate::new(hertz, divider) }
    }

    /// 25.125 MHz has a period of 39.8 ns: after a million periods the walk must still be on the exact time.
    #[test]
    fn walking_never_drifts() {
        for (hertz, divider) in [(48_000_000, 1), (25_125_000, 1), (10_000, 1), (12_000_000 * 67, 8 * 4), (1_000_000_007, 13)] {
            let beat = beat(hertz, divider);
            for rising_only in [false, true] {
                let mut walker = Walker::new(beat, 0, rising_only);
                for _ in 0..1_000_000 {
                    walker.advance();
                }
                let edges = 1_000_000 * (1 + u128::from(rising_only));
                let exact = 1_234 + edges * u128::from(divider) * 1_000_000_000 / (2 * u128::from(hertz));
                assert_eq!(u128::from(walker.next), exact, "{hertz}/{divider}, rising only: {rising_only}");
                // starting in the middle comes to the same place
                let late = Walker::new(beat, walker.next, rising_only);
                assert_eq!((late.next, late.index, late.rest), (walker.next, walker.index, walker.rest));
            }
        }
    }

    #[test]
    fn rising_edges_are_found_for_both_polarities() {
        // 10 MHz: edges every 50 ns
        for (rising, expected) in [(true, [1_234, 1_334, 1_334, 1_334]), (false, [1_284, 1_284, 1_284, 1_384])] {
            let beat = Beat { rising, ..beat(10_000_000, 1) };
            assert_eq!([1_234, 1_235, 1_284, 1_334].map(|time| beat.rising_from(time)), expected);
            assert_eq!(beat.edges_before(1_234), 0);
            assert_eq!(beat.edges_before(1_235), 1);
            assert_eq!(beat.edges_before(1_284), 1);
        }
    }

    /// The figures of `icepll -i 12 -o 25.125`: DIVR 0, DIVF 66, DIVQ 5, VCO 804 MHz.
    #[test]
    fn pll_figures_equal_icepll() {
        let settings =
            Settings { reference_divider: 1, feedback: 67, output_divider: 32, simple: true, external: false, shift: 1 };
        let (multiplier, divider) = settings.ratio();
        assert!((Rate::new(12_000_000, 1).times(multiplier, divider).hz() - 25.125e6).abs() < 1e-3);
        assert!((settings.vco(12e6) - 804e6).abs() < 1.0);
    }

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
