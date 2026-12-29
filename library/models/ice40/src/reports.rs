//! What the chip tells about itself: that something is wrong, and what it measured. The mistake behind it is left to the
//! reader.
use crate::bitstream::Bitstream;
use crate::chip::Ice40;
use crate::config::Failure;
use crate::design::Design;
use crate::pins::{PLL, Port, SPI_VCC, SUPPLIES, VCC, VPP};
use board::{Fabric, Kind, PinId, Severity, Story};

/// Special cells that work here.
const KNOWN_CELLS: [&str; 3] = ["PLL", "RGBA_DRV", "WARMBOOT"];

fn range([low, high]: [f64; 2]) -> String {
    format!("{low} to {high} V")
}

impl Ice40 {
    /// Volts at a supply, for the evidence.
    fn with_supply(&self, story: Story, supply: usize) -> Story {
        story.volts(SUPPLIES[supply], Some(self.pins.supply(supply)))
    }
    /// A pin and what it is wired to.
    fn with_pin(story: Story, board: &Fabric, pin: Option<PinId>) -> Story {
        let Some(pin) = pin else { return story };
        let net = board.net_of(pin).map_or_else(|| "not connected".to_string(), |net| format!("on {}", board.net_name(net)));
        story.shows(board.pin_label(pin), net)
    }

    // ---- supplies and reset ----------------------------------------------------------------------------------
    pub(crate) fn report_no_power(&self, board: &mut Fabric) {
        let Some(supply) = self.weak_supply() else { return };
        board.report(Severity::Error, Kind::Silent, &[&self.name], || {
            self.with_supply(Story::new(format!("{} does not start: a supply is missing or too low", self.name)), supply)
        });
    }
    pub(crate) fn judge_supplies(&self, board: &mut Fabric) {
        let core = self.pins.supply(VCC);
        let [low, high] = self.figures.core;
        if !(low..=high).contains(&core) {
            board.report(Severity::Warning, Kind::Power, &[&self.name, SUPPLIES[VCC]], || {
                let story = Story::new(format!("the core supply of {} is outside of its range", self.name));
                self.with_supply(story, VCC).shows("range", range([low, high]))
            });
        }
        if self.pins.supply(VPP) < self.figures.vpp_min {
            board.report(Severity::Warning, Kind::Power, &[&self.name, SUPPLIES[VPP]], || {
                let sentence =
                    format!("the supply {} of {} is too low for its flash port and oscillators", SUPPLIES[VPP], self.name);
                self.with_supply(Story::new(sentence), VPP).shows("needs", format!("{} V", self.figures.vpp_min))
            });
        }
    }
    pub(crate) fn report_open_reset(&self, board: &mut Fabric) {
        let pin = self.pins.creset;
        let story = Story::new(format!("the reset input of {} floats, so the chip may reset itself at any time", self.name));
        let story = Self::with_pin(story, board, pin);
        board.report(Severity::Error, Kind::Level, &[&self.name], || story);
    }

    // ---- configuration -----------------------------------------------------------------------------------------
    pub(crate) fn fits(&self, image: &Bitstream) -> Result<(), String> {
        match image.die() {
            Ok(die) if die == self.device.name => Ok(()),
            Ok(die) => Err(format!("made for the die {die}")),
            Err(fault) => Err(fault.to_string()),
        }
    }
    pub(crate) fn report_wrong_die(&self, why: &str, board: &mut Fabric) {
        board.report(Severity::Error, Kind::Program, &[&self.name, "die"], || {
            let story = Story::new(format!("{} got the bitstream of another chip and stays unconfigured", self.name));
            story.shows("bitstream", why).shows(self.name.as_str(), format!("die {}", self.device.name))
        });
    }
    /// The chip is there but never becomes usable.
    pub(crate) fn explain(&mut self, failure: &Failure, board: &mut Fabric) {
        let Failure { fault, bytes, master, first } = failure;
        let name = &self.name;
        // no fault of the board, if it is the flash that says so
        let is_empty = *master && board.spi_answered() && !first.is_empty() && first.iter().all(|byte| *byte == 0xFF);
        let sentence = if is_empty {
            format!("{name} stays unconfigured: it finds no bitstream in its flash, only FF, as in an empty one")
        } else if *master {
            format!("{name} stays unconfigured: it gets no usable bitstream from its flash, and tries again and again")
        } else {
            format!("{name} stays unconfigured: it cannot use the bitstream that it was sent")
        };
        let first: Vec<String> = first.iter().map(|byte| format!("{byte:02X}")).collect();
        let mut story = Story::new(sentence)
            .shows("first bytes", first.join(" "))
            .shows("bytes read", bytes.to_string())
            .shows("problem", fault.to_string());
        for port in [Port::Clock, Port::Select, Port::Output, Port::Input] {
            story = Self::with_pin(story, board, self.pins.port(port));
        }
        self.failure = Some(story.sentence.clone());
        let story = self.with_supply(story, SPI_VCC);
        let kind = if is_empty { Kind::Program } else { Kind::Silent };
        board.report(Severity::Error, kind, &[name, "bitstream"], || story);
    }
    pub(crate) fn report_early_clock(&self, board: &mut Fabric) {
        board.report(Severity::Warning, Kind::Signal, &[&self.name], || {
            let story =
                Story::new(format!("{} is sent data while it still clears its memory after a reset: they are lost", self.name));
            story.shows("needs after its reset", format!("{} us", self.figures.clear / 1_000))
        });
    }

    // ---- the design --------------------------------------------------------------------------------------------
    pub(crate) fn report_design(&self, design: &Design, image: &Bitstream, board: &mut Fabric) {
        let name = &self.name;
        for trouble in &design.troubles {
            board.report(Severity::Warning, trouble.kind, &[name, trouble.about], || format!("{name}: {}", trouble.message));
        }
        for port in design.specials.iter().filter(|port| !KNOWN_CELLS.contains(&port.cell.kind)) {
            let block = format!("SB_{}", port.cell.kind);
            board.report(Severity::Info, Kind::Library, &[name, &block], || {
                format!("the design in {name} uses the hard block {block}, which is not simulated: its outputs stay low")
            });
        }
        if !image.warm_boot && design.specials.iter().any(|port| port.cell.kind == "WARMBOOT") {
            board.report(Severity::Warning, Kind::Program, &[name, "WARMBOOT"], || {
                format!("the design in {name} starts other images, but its bitstream does not allow that")
            });
        }
        if design.engine.oscillates() {
            board.report(Severity::Warning, Kind::Program, &[name, "gates"], || {
                format!("gates of the design in {name} drive each other in a circle and never settle")
            });
        }
    }
    /// When the pads have come alive, and once more a little later.
    pub(crate) fn report_remarks(&mut self, board: &mut Fabric) {
        let name = &self.name;
        let Some(user) = &mut self.user else { return };
        for (kind, text) in user.clocks.remarks.drain(..) {
            board.report(Severity::Warning, kind, &[name, "PLL"], || format!("{name}: {text}"));
        }
        if user.clocks.has_pll() && !user.clocks.pll_power {
            let volts = self.pins.supply(PLL);
            board.report(Severity::Error, Kind::Power, &[name, SUPPLIES[PLL]], || {
                Story::new(format!("the PLL that the design in {name} uses has no supply")).volts(SUPPLIES[PLL], Some(volts))
            });
        }
    }
    pub(crate) fn report_dead_banks(&self, board: &mut Fabric) {
        let Some(user) = &self.user else { return };
        for (place, _) in user.used().filter(|(place, pad)| (pad.is_output || pad.is_input) && !self.pins.is_fed(*place)) {
            let (label, bank) = (board.pin_label(self.pins.pads[place].pin), self.pins.bank_name(place));
            board.report(Severity::Error, Kind::Power, &[&self.name, bank], || {
                let sentence = format!("the design in {} uses pins whose supply {bank} is missing", self.name);
                Story::new(sentence).shows("pin", label)
            });
        }
    }
    /// What a real board leaves to chance: inputs that nobody drives, and a PLL without a clock.
    pub(crate) fn report_open_inputs(&self, board: &mut Fabric) {
        let Some(user) = &self.user else { return };
        for (place, _) in user.used().filter(|(_, pad)| pad.is_input && !pad.is_output && pad.pull_up.is_none()) {
            let pin = self.pins.pads[place].pin;
            if board.volts(pin).is_none() && board.clock(pin).is_none() {
                let label = board.pin_label(pin);
                let net = board.net_of(pin).map_or_else(|| label.clone(), |net| board.net_name(net).to_owned());
                board.report(Severity::Info, Kind::Level, &[&self.name, &net], || {
                    format!("the design in {} reads {label}, which floats: it may read as anything", self.name)
                });
            }
        }
        if user.clocks.lacks_reference(&user.design) {
            // the clock may come later
            board.report(Severity::Warning, Kind::Silent, &[&self.name, "PLL"], || {
                format!("the PLL in {} does not run: no clock arrives at its reference input", self.name)
            });
        }
    }
}
