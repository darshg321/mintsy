//! What the chip tells about itself: that something is wrong, and what it measured. The mistake behind it is left to the
//! reader.
use crate::chip::Ecp5;
use crate::config::{FLASH, Failure};
use crate::design::Design;
use crate::io::Pull;
use crate::pins::{AUX, BANK_8, Port, SUPPLIES, VCC};
use board::{Fabric, Kind, Severity, Story};
use fpga::reports;

/// Limits of a PLL in hertz: reference and oscillator (FPGA-DS-02012, "sysCLOCK PLL Timing").
const REFERENCE: [f64; 2] = [8e6, 400e6];
const OSCILLATOR: [f64; 2] = [400e6, 800e6];

impl Ecp5 {
    pub(crate) fn report_no_power(&self, board: &mut Fabric) {
        if let Some(supply) = self.weak_supply() {
            reports::no_power(board, &self.name, &self.pins.supplies, supply);
        }
    }
    pub(crate) fn judge_supplies(&self, board: &mut Fabric) {
        for (supply, [low, high]) in [(VCC, self.figures.core), (AUX, self.figures.aux)] {
            if !(low..=high).contains(&self.pins.supplies.volts(supply)) {
                board.report(Severity::Warning, Kind::Power, &[&self.name, SUPPLIES[supply]], || {
                    let story = Story::new(format!("the supply {} of {} is outside of its range", SUPPLIES[supply], self.name));
                    reports::with_supply(story, &self.pins.supplies, supply).shows("range", format!("{low} to {high} V"))
                });
            }
        }
    }
    /// The chip is there but never becomes usable.
    pub(crate) fn explain(&mut self, failure: &Failure, board: &mut Fabric) {
        let Failure { fault, bytes, from, first } = failure;
        let name = &self.name;
        let is_empty = *from == FLASH && reports::is_empty_flash(board, first);
        let sentence = if is_empty {
            format!("{name} stays unconfigured: it finds no bitstream in {from}, only FF, as in an empty one")
        } else {
            format!("{name} stays unconfigured: it gets no usable bitstream from {from}")
        };
        let mut story = reports::with_bytes(Story::new(sentence), first, *bytes, &fault.to_string());
        for port in [Port::Clock, Port::Select, Port::Output, Port::Input] {
            story = reports::with_pin(story, board, self.pins.port(port));
        }
        self.failure = Some(story.sentence.clone());
        let story = reports::with_supply(story, &self.pins.supplies, BANK_8);
        let kind = if is_empty { Kind::Program } else { Kind::Silent };
        board.report(Severity::Error, kind, &[name, "bitstream"], || story);
    }
    pub(crate) fn report_design(&self, design: &Design, board: &mut Fabric) {
        let name = &self.name;
        for trouble in &design.troubles {
            reports::trouble(board, name, trouble.kind, &trouble.about, &trouble.message);
        }
        if design.engine.oscillates() {
            reports::never_settles(board, name);
        }
    }
    /// When the pads have come alive, and once more a little later.
    pub(crate) fn report_remarks(&mut self, board: &mut Fabric) {
        let name = &self.name;
        let Some(user) = &mut self.user else { return };
        for (index, reference) in std::mem::take(&mut user.design.clocks.attempts) {
            let Some(pll) = user.design.plls.get(index) else { continue };
            let (multiplier, divider) = pll.oscillator();
            let oscillator = reference * multiplier as f64 / divider as f64;
            for (what, hertz, [low, high]) in
                [("its reference clock", reference, REFERENCE), ("its oscillator", oscillator, OSCILLATOR)]
            {
                // the figures are round, the frequencies seldom
                if hertz < low * 0.999 || hertz > high * 1.001 {
                    board.report(Severity::Warning, Kind::Limits, &[name, "PLL"], || {
                        Story::new(format!("a PLL of the design in {name} is outside of its limits"))
                            .shows(what, format!("{:.2} MHz", hertz / 1e6))
                            .shows("range", format!("{} to {} MHz", low / 1e6, high / 1e6))
                    });
                }
            }
        }
    }
    pub(crate) fn report_dead_banks(&self, board: &mut Fabric) {
        let Some(user) = &self.user else { return };
        for (place, _) in user.used().filter(|(place, _)| !self.pins.is_fed(*place)) {
            reports::dead_bank(board, &self.name, self.pins.pads[place].pin, self.pins.bank_name(place));
        }
    }
    /// What a real board leaves to chance: inputs that nobody drives, and a PLL without a clock.
    pub(crate) fn report_open_inputs(&self, board: &mut Fabric) {
        let Some(user) = &self.user else { return };
        for (place, _) in user.used().filter(|(_, pad)| pad.is_input && !pad.is_output && pad.pull == Pull::None) {
            reports::open_input(board, &self.name, self.pins.pads[place].pin);
        }
        if user.design.clocks.lacks_reference(&user.design.engine) {
            reports::no_reference(board, &self.name);
        }
    }
}
