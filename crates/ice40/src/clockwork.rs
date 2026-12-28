//! What makes the clock edges: oscillators, PLLs and clocks that come in at a pad.
//!
//! All edge times are exact fractions of a second rounded down to nanoseconds, so that clocks keep their ratio for hours.
use crate::circuit::Oscillator;
use crate::design::{Design, Runner};
use crate::edges::{Beat, Rate, Sources};
use crate::netlist::Special;
use board::{Kind, Ns};

const SECOND: u64 = 1_000_000_000;
/// "After power up, output will be stable after 100 us" (Lattice FPGA-TN-02008, table 2.1).
const OSCILLATOR_START: Ns = 100_000;
/// tLOCK (FPGA-DS-02008 table 4.22).
const LOCK_TIME: Ns = 50_000;
/// Rising edges over which the frequency of a reference that has to be measured is averaged.
const MEASURED_EDGES: u64 = 256;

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

/// Something to tell the user.
pub type Remark = (Kind, String);

pub struct Clockwork {
    /// All inputs of the evaluator that may be clocked.
    sources: Sources,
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
                remarks.push((Kind::Library, text));
            }
            let moves = port.cell.is_set("DELAY_ADJMODE_FB") || port.cell.is_set("DELAY_ADJMODE_REL");
            if moves {
                let text =
                    "the PLL shifts its output by a delay that the design changes; that shift is not simulated".to_string();
                remarks.push((Kind::Program, text));
            }
        }
        let pads = design.pads.iter().map(|p| p.input);
        let inputs = design.clocks.iter().map(|c| c.input).chain(plls.iter().flat_map(|p| p.outputs.iter().map(|o| o.input)));
        let sources = Sources::new(inputs.chain(pads).map(|input| (input, !design.engine.needs_falling(input))));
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
        if self.beat(input) == beat {
            return;
        }
        if let Runner::Waves(waves) = &mut design.engine {
            self.sources.halt(waves);
        }
        // a clock that only a PLL uses makes no edges here
        self.sources.set(input, beat, now, !design.engine.is_unused(input));
        if beat.is_none() {
            design.engine.set(input, false);
        }
    }
    pub fn beat(&self, input: usize) -> Option<Beat> {
        self.sources.beat(input)
    }
    /// Frequencies of the PLL outputs that run, for the status.
    pub fn pll_hz(&self) -> Vec<f64> {
        let outputs = self.plls.iter().filter(|p| p.is_locked).flat_map(|p| &p.outputs);
        outputs.filter_map(|o| self.beat(o.input)).map(|b| b.rate.hz()).collect()
    }

    /// A PLL that is switched on has no clock at its reference input.
    pub fn lacks_reference(&self, design: &Design) -> bool {
        let is_on = |wire: Option<usize>| wire.is_some_and(|wire| design.engine.watched(wire));
        self.plls.iter().any(|pll| is_on(pll.controls[0]) && !pll.is_locked && pll.locked_to.is_none())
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
    /// (`Runner::take_changed` before the next call). Returns the time.
    #[inline]
    pub fn run(&mut self, design: &mut Design, until: Ns) -> Ns {
        let lock = self.next_lock().filter(|at| *at <= until);
        let until = lock.unwrap_or(until);
        let reached = match &mut design.engine {
            Runner::Waves(waves) => self.sources.run_waves(waves, until),
            Runner::Events(engine) => self.sources.run_events(engine, until),
        };
        if let Some(at) = lock.filter(|_| reached == until && !design.engine.has_changed()) {
            self.lock(design, at);
        }
        reached
    }

    fn update_pll(&mut self, design: &mut Design, index: usize, now: Ns) {
        let pll = &mut self.plls[index];
        let control = |wire: Option<usize>| wire.is_some_and(|wire| design.engine.watched(wire));
        let [running, bypassed, latched] = pll.controls.map(control);
        if let Reference::Watched(wire) = pll.reference {
            pll.meter.see(design.engine.watched(wire), now);
        }
        let reference = match pll.reference {
            Reference::Input(input) => self.sources.beat(input),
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
        Some((Kind::Limits, text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
