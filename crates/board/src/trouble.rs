//! What goes wrong on the wires between chips, told in general terms. Out of line, because the callers are hot.
use crate::bus::SpiLink;
use crate::finding::{Kind, Story};
use crate::solver::NONE;
use crate::state::{Core, Rail, finding_key};
use crate::{PartId, PinId, SerialByte, Severity};

/// Another output at least this strong on a wire drowns a UART.
const FIGHTING_SIEMENS: f64 = 1.0 / 200.0;

/// Goes with a chip whose bus pins are not where they should be. It may lack its supply too, and neither may hide the other.
const WIRING: &str = "wiring";

/// What holds a wire so that a UART cannot move it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Holder {
    Rail,
    Output(PinId),
}

fn megahertz(hz: u32) -> String {
    format!("{:.2} MHz", f64::from(hz) / 1e6)
}
fn speed(baud: u32, inverted: bool) -> String {
    format!("{baud} baud{}", if inverted { ", inverted" } else { "" })
}

impl Core {
    pub(crate) fn part_name(&self, part: PartId) -> String {
        self.part_info[part.0 as usize].reference.clone()
    }
    /// "on /MISO", "not connected"
    fn place(&self, pin: PinId) -> String {
        match self.net(pin) {
            NONE => "not connected".to_owned(),
            net => format!("on {}", self.net_name(net)),
        }
    }

    // ---- parts that do not take part ------------------------------------------------------------------------
    /// Somebody talks to a part that has no supply. `Info` for what is normal on the bench with only USB plugged in.
    #[cold]
    pub(crate) fn unpowered(&mut self, part: PartId, severity: Severity) {
        if self.part_info[part.0 as usize].loose {
            return; // it is not even there
        }
        let name = self.part_name(part);
        if self.known(severity, Kind::Silent, &[&name, "supply"]) {
            return;
        }
        let rail = self.part_info[part.0 as usize].rails.iter().find(|rail| !self.rail_ok(rail)).copied();
        let mut story = Story::new(format!("{name} gets signals but has no working supply, so it does not answer"));
        if let Some(Rail { supply, ground, min, max }) = rail {
            let needs = format!("{min:.2} V to {max:.2} V");
            story = story.volts(self.label(supply), self.volts(supply)).shows("needed there", needs);
            if self.volts(ground) != Some(0.0) {
                story = story.volts(self.label(ground), self.volts(ground));
            }
        }
        self.report(severity, Kind::Silent, &[&name, "supply"], || story);
    }
    /// The bus pins of a part and those of the port that addresses it are not on the same wires.
    #[cold]
    pub(crate) fn unreachable(&mut self, part: PartId, bus: &str, pins: &[PinId], port: &[Option<PinId>]) {
        // with every byte
        let key = finding_key(Kind::Silent, &[&self.part_info[part.0 as usize].reference, WIRING]);
        if self.known_by(Severity::Error, key) {
            return;
        }
        let name = self.part_name(part);
        let mut story =
            Story::new(format!("{name} is addressed over {bus}, but not all of its bus pins reach the port that addresses it"));
        for pin in pins.iter().copied().chain(port.iter().flatten().copied()) {
            story = story.shows(self.label(pin), self.place(pin));
        }
        self.report(Severity::Error, Kind::Silent, &[&name, WIRING], || story);
    }

    // ---- SPI ------------------------------------------------------------------------------------------------
    #[cold]
    pub(crate) fn spi_unreachable(&mut self, link: &SpiLink, port: [Option<PinId>; 3]) {
        let [_, clock, input, output] = link.pins;
        let pins = [clock, input, output];
        self.unreachable(PartId(link.part), "SPI", if input == output { &pins[..2] } else { &pins }, &port);
    }
    #[cold]
    pub(crate) fn select_floats(&mut self, part: PartId, select: PinId) {
        if self.part_info[part.0 as usize].powered {
            let (name, label) = (self.part_name(part), self.label(select));
            let story = Story::new(format!("{label} floats while its bus is in use, so {name} listens or not at random"))
                .shows(&label, self.place(select))
                .volts("voltage there", self.volts(select));
            self.report(Severity::Warning, Kind::Level, &[&name, &label], || story);
        }
    }
    #[cold]
    pub(crate) fn too_fast(&mut self, part: PartId, hz: u32, limit: u32) {
        let name = self.part_name(part);
        self.report(Severity::Warning, Kind::Limits, &[&name, "clock"], || {
            Story::new(format!("the clock of {name} is faster than it is rated for"))
                .shows("clock", megahertz(hz))
                .shows("rated for", megahertz(limit))
        });
    }
    /// Both ends disagree about the clock edges or the data lines of SPI. `how` tells what the port does and what the chip
    /// does.
    #[cold]
    pub(crate) fn spi_disagrees(&mut self, part: PartId, how: impl FnOnce() -> [String; 2]) {
        let name = self.part_name(part);
        self.report(Severity::Error, Kind::Signal, &[&name, "SPI"], || {
            let [port, chip] = how();
            Story::new(format!("{name} and the port that talks to it use SPI in different ways, so both read garbage"))
                .shows("the port", port)
                .shows(name.clone(), chip)
        });
    }

    // ---- two at once ----------------------------------------------------------------------------------------
    /// Two parts answer on the same wire, because both are selected or have the same address.
    #[cold]
    pub(crate) fn both_answer(&mut self, first: PartId, second: PartId, how: String) {
        let names = [self.part_name(first), self.part_name(second)];
        self.report(Severity::Error, Kind::Conflict, &[&names[0], &names[1]], || {
            Story::new(format!("{} and {} answer at the same time on the same wire", names[0], names[1])).shows("both", how)
        });
    }
    /// `pin` sends on a wire that is tied to a supply or ground.
    #[cold]
    pub(crate) fn line_stuck(&mut self, pin: PinId, what: &str) {
        let net = self.net(pin);
        if net == NONE {
            return;
        }
        let (name, label, volts) = (self.reference(pin).to_owned(), self.label(pin), self.net_volts(net));
        let net = self.net_name(net).to_owned();
        self.report(Severity::Error, Kind::Conflict, &[&name, &net], || {
            Story::new(format!("{label} sends {what}, but {net} is held by a supply or ground: nothing gets through"))
                .volts(&net, volts)
        });
    }
    /// What keeps a wire from following `sender`.
    pub(crate) fn line_held(&self, sender: PinId, net: u32) -> Option<Holder> {
        if self.solver.is_stiff(net) {
            return Some(Holder::Rail);
        }
        let others = self.solver.net_pins.of(net).iter().filter(|p| **p != sender.0);
        let rival = others.copied().find(|p| self.solver.drives[*p as usize].siemens >= FIGHTING_SIEMENS)?;
        Some(Holder::Output(PinId(rival)))
    }
    #[cold]
    pub(crate) fn serial_blocked(&mut self, sender: PinId, rival: Holder, net: u32) {
        match rival {
            Holder::Rail => self.line_stuck(sender, "serial data"),
            Holder::Output(rival) => self.talk_at_once(sender, rival, net, Severity::Error),
        }
    }
    #[cold]
    pub(crate) fn talk_at_once(&mut self, first: PinId, second: PinId, net: u32, severity: Severity) {
        let names = [first, second].map(|pin| self.reference(pin).to_owned());
        let labels = [first, second].map(|pin| self.label(pin));
        let net = self.net_name(net).to_owned();
        self.report(severity, Kind::Conflict, &[&names[0], &names[1], &net], || {
            format!("{} and {} drive {net} at the same time, so nobody can read what they send", labels[0], labels[1])
        });
    }

    // ---- I2C ------------------------------------------------------------------------------------------------
    #[cold]
    pub(crate) fn i2c_not_idle(&mut self, scl: PinId, sda: PinId) {
        let names = [scl, sda].map(|pin| self.net_name(self.net(pin)).to_owned());
        let volts = [scl, sda].map(|pin| self.volts(pin));
        self.report(Severity::Error, Kind::Level, &[&names[0], &names[1]], || {
            Story::new(format!(
                "the I2C bus {} / {} is not high while nobody uses it, so no transfer can start",
                names[0], names[1]
            ))
            .volts(&names[0], volts[0])
            .volts(&names[1], volts[1])
        });
    }

    // ---- characters -----------------------------------------------------------------------------------------
    #[cold]
    pub(crate) fn serial_mismatch(&mut self, sender: PinId, listener: PinId, byte: SerialByte, baud: u32, inverted: bool) {
        self.garbled(sender, listener, speed(byte.baud, byte.inverted), speed(baud, inverted));
    }
    /// Characters made of single edges do not fit the speed of the receiver. `shortest` is the shortest pulse in them.
    #[cold]
    pub(crate) fn edge_mismatch(&mut self, listener: PinId, baud: u32, shortest: u32) {
        let pins = self.paths.signal_pins.of(self.signal(listener)).iter().map(|pin| PinId(*pin));
        let strongest = |pin: &PinId| self.solver.drives[pin.0 as usize].siemens;
        let sender = pins.filter(|pin| *pin != listener).max_by(|a, b| strongest(a).total_cmp(&strongest(b)));
        let theirs = 1e9 / f64::from(shortest.max(1));
        self.garbled(sender.unwrap_or(listener), listener, format!("about {theirs:.0} baud"), speed(baud, false));
    }
    fn garbled(&mut self, sender: PinId, listener: PinId, sent: String, heard: String) {
        let names = [sender, listener].map(|pin| self.reference(pin).to_owned());
        let labels = [sender, listener].map(|pin| self.label(pin));
        self.report(Severity::Warning, Kind::Signal, &[&names[0], &names[1], &labels[1]], || {
            Story::new(format!("{} cannot read what {} sends: they are set to different speeds", labels[1], labels[0]))
                .shows(&labels[0], sent)
                .shows(&labels[1], heard)
        });
    }
}
