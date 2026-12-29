//! What makes the clock edges, as `fpga::clockwork` runs it: the oscillators, the PLLs with their settings, and clocks that come in at a
//! pad.
use crate::circuit::Oscillator;
use crate::design::{Design, Port};
use crate::netlist::Special;
use board::{Kind, Ns};
use fpga::clockwork::{self, Bypass, Clockwork, Pll, PllOutput, Reference};
use fpga::edges::Rate;

/// "After power up, output will be stable after 100 us" (Lattice FPGA-TN-02008, table 2.1).
const OSCILLATOR_START: Ns = 100_000;
/// tLOCK (FPGA-DS-02008 table 4.22).
const LOCK_TIME: Ns = 50_000;

/// Something to tell the user.
pub type Remark = (Kind, String);

/// Everything in this design that makes clock edges. `oscillator_hz`: the fast oscillator before its divider, and the slow one, on this
/// very chip.
pub fn of(design: &Design, oscillator_hz: [u64; 2]) -> Clockwork {
    let oscillators = design.clocks.iter().map(|clock| clockwork::Oscillator {
        input: clock.input,
        rate: match clock.oscillator {
            Oscillator::High { divider } => Rate::new(oscillator_hz[0], u64::from(divider)),
            Oscillator::Low => Rate::new(oscillator_hz[1], 1),
        },
        powered: vec![(clock.on[0], true)],
        delay: OSCILLATOR_START,
        enabled: vec![(clock.on[1], true)],
    });
    let plls = design.plls().map(|port| pll(design, port)).collect();
    Clockwork::new(&design.engine, oscillators.collect(), plls, design.pads.iter().map(|pad| pad.input))
}

/// What is not simulated as it is.
pub fn remarks(design: &Design) -> Vec<Remark> {
    let mut remarks = Vec::new();
    for port in design.plls() {
        if Settings::new(&port.cell).external {
            let text = "the PLL takes its feedback from outside; it is simulated as if that path did not divide";
            remarks.push((Kind::Library, text.to_string()));
        }
        if port.cell.is_set("DELAY_ADJMODE_FB") || port.cell.is_set("DELAY_ADJMODE_REL") {
            let text = "the PLL shifts its output by a delay that the design changes; that shift is not simulated";
            remarks.push((Kind::Program, text.to_string()));
        }
    }
    remarks
}

fn pll(design: &Design, port: &Port) -> Pll {
    let cell = &port.cell;
    let settings = Settings::new(cell);
    let kind = cell.number("PLLTYPE");
    // 010, 100, 110: the pad next to it is the reference; 011, 111: REFERENCECLK (`icebox_vlog.py`)
    let reference = if kind & 1 == 0 {
        port.reference_pad.map(|pad| Reference::Input(design.pads[pad].input))
    } else {
        port.reference_clock.map(Reference::Input).or(port.input("REFERENCECLK").map(Reference::Watched))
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
        let bypass = port.input("BYPASS").map_or(Bypass::Never, |wire| Bypass::While((wire, true)));
        let latch = port.input("LATCHINPUTVALUE").filter(|_| cell.is_set(&format!("ENABLE_ICEGATE_PORT{letter}")));
        Some(PllOutput {
            input,
            ratio: (multiplier, divider * more),
            delay: (quarters, 4),
            // port A of `SB_PLL40_2_PAD` passes the reference on
            bypass: if name == "A" && kind == 4 { Bypass::Always } else { bypass },
            enabled: latch.map(|wire| (wire, false)).into_iter().collect(),
        })
    };
    let reset = port.input("RESETB");
    Pll {
        // without its reset input it never runs
        reference: reference.filter(|_| reset.is_some()).unwrap_or(Reference::None),
        running: reset.map(|wire| (wire, true)).into_iter().collect(),
        lock_time: LOCK_TIME,
        lock: port.output("LOCK"),
        runs_while_locking: false,
        outputs: [output("A", "A"), output("B", "B")].into_iter().flatten().collect(),
    }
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
    pub fn new(cell: &Special) -> Self {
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
    /// Limits of FPGA-DS-02008 table 4.22.
    pub fn judge(&self, reference: f64) -> Option<Remark> {
        let mega = |hz: f64| (hz / 1e4).round() / 100.0;
        let vco = self.vco(reference);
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
}
