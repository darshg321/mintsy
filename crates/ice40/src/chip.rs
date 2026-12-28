//! An iCE40 on a board: supplies, reset, configuration, and then the design.
use crate::bitstream::{Bitstream, Fault};
use crate::chipdb::{self, Device};
use crate::clockwork::Clockwork;
use crate::config::{Config, Event, Failure};
use crate::design::Design;
use crate::figures::Figures;
use crate::pins::{self, BANK_2, PLL, Pins, Port, SPI_VCC, VCC, VPP, WEAK_OHMS};
use crate::user::User;
use board::{Fabric, Level, Ns, PartId, PartSpec, PinEvent, PinId, Processor, Severity};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::rc::Rc;

/// How often supplies are looked at that did not cross a logic threshold.
const HOUSEKEEPING: Ns = 500_000;
/// Inputs that nobody drives are looked for so long after the start of a design.
const SETTLED: Ns = 10_000_000;
/// The supplies that the power-on reset watches, in the order of `Figures::power_on`.
const POWER_ON: [usize; 4] = [VCC, SPI_VCC, VPP, BANK_2];

pub struct Ice40 {
    name: String,
    device: &'static Device,
    part: PartId,
    pins: Pins,
    config: Config,
    user: Option<User>,
    /// The design that waits for its pads.
    loaded: Option<User>,
    now: Ns,
    check_at: Ns,
    floats_at: Option<Ns>,
    powered: bool,
    figures: Figures,
    events: Vec<PinEvent>,
    /// Events whose time has not come, in the order of their time: another processor is ahead, or bytes that somebody handed
    /// over in one piece arrive bit by bit.
    later: VecDeque<PinEvent>,
    comment: String,
    failure: Option<String>,
}

impl Ice40 {
    /// The chip `part` on a board that has just got power. `spec` is the same part in the netlist: its params `die` and
    /// `package` are those of the chip database. `inside` is what its one-time programmable memory holds.
    pub fn new(board: &mut Box<Fabric>, part: PartId, spec: &PartSpec, inside: Option<Vec<u8>>) -> Result<Self, String> {
        let name = spec.reference.clone();
        let die = spec.param_str("die", "");
        let device = chipdb::device(die).ok_or_else(|| format!("{name}: BoardSim knows no iCE40 with the die {die:?}"))?;
        let figures = Figures::of(spec);
        let pins = Pins::new(board, part, device, spec.param_str("package", ""), figures.survives)
            .map_err(|error| format!("{name}: {error}"))?;
        if let Some(image) = &inside {
            Bitstream::parse(image).map_err(|fault| format!("the program of {name} is no bitstream it can use: {fault}"))?;
        }
        let mut chip = Self {
            name,
            device,
            part,
            pins,
            config: Config::new(inside.map(Rc::from), &figures),
            user: None,
            loaded: None,
            now: board.now(),
            check_at: 0,
            floats_at: None,
            powered: false,
            figures,
            events: Vec::new(),
            later: VecDeque::new(),
            comment: String::new(),
            failure: None,
        };
        for pad in &chip.pins.pads {
            board.want_edges(pad.pin, board.clock(pad.pin).is_none());
        }
        chip.look_after_supplies(board);
        Ok(chip)
    }

    /// The running design, for tests and debugging.
    pub fn design(&self) -> Option<&Design> {
        self.user.as_ref().map(|user| &user.design)
    }
    pub fn is_configured(&self) -> bool {
        self.user.is_some()
    }

    // ---- supplies and reset ----------------------------------------------------------------------------------
    fn look_after_supplies(&mut self, board: &mut Fabric) {
        self.check_at = self.now + HOUSEKEEPING;
        self.pins.measure(board);
        let powered = self.weak_supply().is_none();
        if powered != self.powered {
            self.powered = powered;
            if powered {
                self.judge_supplies(board);
                self.forget(board);
                self.pins.refresh(board);
            } else {
                self.stop(board);
                self.pins.release(board);
                if let Some(cdone) = self.pins.cdone {
                    board.release(cdone);
                }
            }
        }
        if let Some(user) = &mut self.user {
            user.clocks.pll_power = !self.pins.has_supply(PLL) || self.pins.supply(PLL) >= self.figures.core[0];
        }
        if !powered && self.now >= HOUSEKEEPING {
            self.report_no_power(board);
        }
        let creset = self.pins.creset.map_or(Level::Floating, |pin| board.level(pin));
        self.look_at_reset(creset, board);
    }

    /// The supply that keeps the chip in its power-on reset.
    fn weak_supply(&self) -> Option<usize> {
        let watched = POWER_ON.iter().zip(&self.figures.power_on);
        watched.map(|(supply, volts)| (*supply, *volts)).find(|(supply, volts)| self.pins.supply(*supply) < *volts).map(|w| w.0)
    }

    fn report_no_power(&self, board: &mut Fabric) {
        let Some(supply) = self.weak_supply() else { return };
        let (supply, volts) = (pins::SUPPLIES[supply], self.pins.supply(supply));
        board.report(Severity::Error, "fpga-unpowered", &[&self.name, supply], || {
            format!("{} does not start: its supply {supply} is at {volts:.2} V", self.name)
        });
    }

    fn judge_supplies(&self, board: &mut Fabric) {
        let core = self.pins.supply(VCC);
        let [low, high] = self.figures.core;
        if !(low..=high).contains(&core) {
            board.report(Severity::Warning, "fpga-core-volts", &[&self.name], || {
                format!("the core supply VCC of {} is at {core:.2} V, it needs {low} to {high} V", self.name)
            });
        }
        let (vpp, least) = (self.pins.supply(VPP), self.figures.vpp_min);
        if vpp < least {
            board.report(Severity::Warning, "fpga-vpp-volts", &[&self.name], || {
                format!(
                    "VPP_2V5 of {} is at {vpp:.2} V. Below {least} V it cannot start from a flash, and its oscillators and \
                     LED drivers do not work",
                    self.name
                )
            });
        }
    }

    /// CRESET low, or no supply, holds the chip; when it is let go the select pin decides who is the master.
    fn look_at_reset(&mut self, level: Level, board: &mut Fabric) {
        if level == Level::Floating && self.powered {
            let label = self.pins.creset.map_or_else(|| self.name.clone(), |pin| board.pin_label(pin));
            board.report(Severity::Error, "fpga-reset-floats", &[&self.name], || {
                format!("{label} is left open. The chip has no pull-up there, so it may reset itself at any time; it needs 10 k to the supply")
            });
        }
        let runs = self.powered && level != Level::Low;
        if !runs && !self.config.is_held() {
            self.stop(board);
        } else if runs && self.config.is_held() {
            let slave = self.pins.port_level(Port::Select) == Level::Low;
            self.config.begin(self.now, slave);
            self.failure = None;
        }
    }

    /// Forgets the design: reset, no supply, or another image is wanted.
    fn stop(&mut self, board: &mut Fabric) {
        self.config.hold();
        self.forget(board);
    }
    fn forget(&mut self, board: &mut Fabric) {
        (self.user, self.loaded, self.floats_at) = (None, None, None);
        if let Some(cdone) = self.pins.cdone.filter(|_| self.powered) {
            board.drive(cdone, 0.0, 30.0);
        }
        if self.powered {
            self.pins.rest(board);
        }
    }

    // ---- configuration -----------------------------------------------------------------------------------------
    fn act(&mut self, event: Event, board: &mut Fabric) {
        match event {
            Event::Loaded(image) => self.load(&image, board),
            Event::Awake => {
                if let Some(mut user) = self.loaded.take() {
                    user.start(self.now, &mut self.pins, board);
                    self.user = Some(user);
                    self.floats_at = Some(self.now + SETTLED);
                    self.report_remarks(board);
                    self.report_dead_banks(board);
                }
            }
            Event::Failed(failure) => self.explain(&failure, board),
        }
    }

    fn load(&mut self, image: &Bitstream, board: &mut Fabric) {
        let die = image.die();
        let fits = die.as_ref().is_ok_and(|die| *die == self.device.name);
        if !fits {
            let what = die.map_or_else(|fault| fault.to_string(), |die| format!("it is made for the die {die}"));
            self.failure = Some(what.clone());
            board.report(Severity::Error, "fpga-wrong-chip", &[&self.name], || {
                format!("the bitstream does not fit {}, which has the die {}: {what}", self.name, self.device.name)
            });
            return;
        }
        let design = match Design::new(image) {
            Ok(design) => design,
            Err(why) => {
                self.failure = Some(why);
                return;
            }
        };
        if let Some(cdone) = self.pins.cdone {
            board.drive(cdone, self.pins.supply(SPI_VCC), WEAK_OHMS);
        }
        if !image.warm_boot && design.specials.iter().any(|s| s.cell.kind == "WARMBOOT") {
            board.report(Severity::Warning, "fpga-warm-boot-off", &[&self.name], || {
                format!("the design in {} wants to boot another image, but its bitstream does not allow warm boot", self.name)
            });
        }
        self.comment.clone_from(&image.comment);
        self.failure = None;
        for trouble in &design.troubles {
            board.report(Severity::Warning, trouble.code, &[&self.name], || format!("{}: {}", self.name, trouble.message));
        }
        for port in design.specials.iter().filter(|s| !KNOWN_CELLS.contains(&s.cell.kind)) {
            let kind = port.cell.kind;
            board.report(Severity::Warning, "fpga-unsupported", &[&self.name, kind], || {
                format!("the design in {} uses the hard block SB_{kind}, which is not simulated: its outputs stay low", self.name)
            });
        }
        let clocks = Clockwork::new(&design, self.figures.oscillator_hz);
        self.loaded = Some(User::new(design, clocks, &self.pins, image.warm_boot));
    }

    fn explain(&mut self, failure: &Failure, board: &mut Fabric) {
        let Failure { fault, bytes, master, only } = failure;
        let name = &self.name;
        let label = |port: Port| self.pins.port(port).map_or_else(|| "a missing pin".to_string(), |pin| board.pin_label(pin));
        let (input, output) = (label(Port::Input), label(Port::Output));
        let silent = only.is_some();
        let text = match (master, only) {
            (true, Some(byte)) => {
                let crossed = board.findings().iter().any(|f| f.code == "spi-swapped");
                let why = if crossed {
                    format!(
                        "The two data lines are crossed: as master the chip sends on {output}, which has to go to the data input \
                         of the flash, and listens on {input}, which has to come from its data output"
                    )
                } else if *byte == 0xFF {
                    format!("The flash is empty, or its data output does not reach {input}")
                } else {
                    format!("Something holds {input} at the same level")
                };
                format!(
                    "{name} does not start from its flash: it reads nothing but {byte:02X} and finds no bitstream. {why}. It tries \
                     again and again, and CDONE stays low"
                )
            }
            (true, None) => format!(
                "{name} does not start from its flash: the contents are no bitstream it can use, because {fault}. It tries again \
                 and again, and CDONE stays low"
            ),
            (false, Some(byte)) if *fault == Fault::NoSync => format!(
                "{name} was clocked {bytes} bytes as SPI slave, but all of them read {byte:02X} at {input}: the data line does not \
                 reach it. CDONE stays low"
            ),
            (false, _) => format!("{name} refuses the bitstream it was sent ({bytes} bytes), because {fault}. CDONE stays low"),
        };
        self.failure = Some(text.clone());
        let code = if *master && silent { "fpga-no-boot" } else { "fpga-no-config" };
        board.report(Severity::Error, code, &[&self.name], || text);
    }

    fn report_remarks(&mut self, board: &mut Fabric) {
        let Some(user) = &mut self.user else { return };
        if user.design.engine.oscillates() {
            board.report(Severity::Warning, "fpga-loop", &[&self.name], || {
                format!("gates of the design in {} drive each other in a circle and never settle", self.name)
            });
        }
        for (code, text) in user.clocks.remarks.drain(..) {
            board.report(Severity::Warning, code, &[&self.name], || format!("{}: {text}", self.name));
        }
        if user.clocks.has_pll() && !user.clocks.pll_power {
            let volts = self.pins.supply(PLL);
            board.report(Severity::Error, "fpga-pll-unpowered", &[&self.name], || {
                format!("the design in {} uses the PLL, whose supply is at {volts:.2} V: it never locks", self.name)
            });
        }
    }
    fn report_dead_banks(&self, board: &mut Fabric) {
        let Some(user) = &self.user else { return };
        for (place, pad) in user.used().filter(|(_, pad)| pad.is_output || pad.is_input) {
            if !self.pins.is_fed(place) {
                let (label, bank) = (board.pin_label(self.pins.pads[place].pin), self.pins.bank_name(place));
                let verb = if pad.is_output { "drives" } else { "reads" };
                board.report(Severity::Error, "fpga-bank-unpowered", &[&self.name, bank], || {
                    format!("the design in {} {verb} {label}, but the supply {bank} of that pin is missing", self.name)
                });
            }
        }
    }
    /// Inputs that nobody drives read as anything on a real board.
    fn report_floating(&self, board: &mut Fabric) {
        let Some(user) = &self.user else { return };
        for (place, _) in user.used().filter(|(_, pad)| pad.is_input && !pad.is_output && pad.pull_up.is_none()) {
            let pin = self.pins.pads[place].pin;
            if board.volts(pin).is_none() && board.clock(pin).is_none() {
                let label = board.pin_label(pin);
                board.report(Severity::Info, "fpga-input-floats", &[&self.name, self.pins.pads[place].name], || {
                    format!("the design reads {label}, which nothing drives and which has no pull-up: it may read as anything")
                });
            }
        }
    }

    // ---- running -------------------------------------------------------------------------------------------------
    /// Takes in what the board did.
    fn hear(&mut self, board: &mut Fabric) {
        while board.has_events(self.part) {
            let mut events = std::mem::take(&mut self.events);
            board.swap_events(self.part, &mut events);
            for event in &events {
                if event.at() > self.now {
                    let place = self.later.partition_point(|other| other.at() <= event.at());
                    self.later.insert(place, *event);
                } else {
                    self.take(event, board);
                }
            }
            self.events = events;
        }
    }

    fn take(&mut self, event: &PinEvent, board: &mut Fabric) {
        match *event {
            PinEvent::Level { pin, level, .. } => {
                if let Some(place) = self.pins.pad_at(pin) {
                    let before = std::mem::replace(&mut self.pins.pads[place].level, level);
                    if let Some(user) = &mut self.user {
                        user.hear(place, level);
                        self.show(board);
                    } else {
                        self.take_configuration(pin, before, level, board);
                    }
                } else if Some(pin) == self.pins.creset {
                    self.look_at_reset(level, board);
                } else if self.pins.is_supply(pin) {
                    self.look_after_supplies(board);
                }
            }
            PinEvent::Clock { pin, clock, .. } => {
                let Some(place) = self.pins.pad_at(pin) else { return };
                // everything arrives edge by edge except a clock that runs by itself, which would be millions of them
                board.want_edges(pin, clock.is_none());
                if let Some(user) = &mut self.user {
                    user.clock(self.now, place, clock, self.pins.pads[place].level);
                    self.show(board);
                } else if let Some(clock) = clock.filter(|_| self.pins.port(Port::Clock) == Some(pin)) {
                    self.config.free_clock(self.now, clock.hz());
                }
            }
            // characters also come as edges
            PinEvent::Serial { .. } => {}
        }
    }

    fn take_configuration(&mut self, pin: PinId, before: Level, level: Level, board: &mut Fabric) {
        let port = |port: Port| self.pins.port(port);
        let event = if Some(pin) == port(Port::Clock) && before == Level::Low && level == Level::High {
            let [select, input] = [Port::Select, Port::Input].map(|port| self.pins.port_level(port));
            let selected = select == Level::Low;
            if selected && self.config.is_deaf() {
                board.report(Severity::Warning, "fpga-early-clock", &[&self.name], || {
                    format!(
                        "{} is sent data less than 1.2 ms after its reset, while it still clears its memory: what comes in now is \
                         lost",
                        self.name
                    )
                });
            }
            self.config.clock(selected, input == Level::High)
        } else if Some(pin) == port(Port::Select) && level == Level::High {
            self.config.deselected()
        } else {
            None
        };
        if let Some(event) = event {
            self.act(event, board);
        }
    }

    /// Brings the outputs of the design to the board.
    fn show(&mut self, board: &mut Fabric) {
        let Some(user) = &mut self.user else { return };
        if let Some(select) = user.show(self.now, &mut self.pins, board) {
            self.forget(board);
            self.config.warm_boot(self.now, select);
        }
    }

    fn run(&mut self, board: &mut Fabric, until: Ns) {
        self.hear(board);
        while self.now < until {
            let mut stop = until.min(self.check_at);
            for due in [board.next_event(), self.later.front().map(PinEvent::at), self.config.due(), self.floats_at] {
                stop = due.map_or(stop, |due| stop.min(due));
            }
            let reached = match &mut self.user {
                Some(user) => {
                    let stop = user.due().map_or(stop, |due| stop.min(due));
                    user.run(stop.max(self.now))
                }
                None => stop.max(self.now),
            };
            self.now = reached;
            board.advance_to(reached);
            self.show(board);
            while let Some(event) = self.later.pop_front_if(|event| event.at() <= reached) {
                self.take(&event, board);
            }
            self.hear(board);
            if let Some(user) = &mut self.user {
                user.step(reached, &mut self.pins, board);
            }
            if let Some(event) = self.config.step(reached, &mut self.pins, board) {
                self.act(event, board);
            }
            if self.check_at <= reached {
                self.look_after_supplies(board);
            }
            if self.floats_at.is_some_and(|at| at <= reached) {
                self.floats_at = None;
                self.report_floating(board);
                self.report_remarks(board);
            }
            self.hear(board);
        }
    }
}

/// Special cells that work here; the others get a finding.
const KNOWN_CELLS: [&str; 3] = ["PLL", "RGBA_DRV", "WARMBOOT"];

impl Processor for Ice40 {
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        self.run(board, until);
        Ok(())
    }

    fn status(&self) -> Value {
        let state = if self.powered { self.config.state() } else { "no power" };
        let design = self.user.as_ref().map(|user| {
            let [gates, ffs, blocks] = user.design.size;
            json!({
                "comment": self.comment, "gates": gates, "flip_flops": ffs, "blocks": blocks,
                "pll_hz": user.clocks.pll_hz(), "oscillators_hz": user.clocks.oscillators_hz(),
            })
        });
        json!({
            "name": format!("iCE40 {}", self.device.name), "state": state, "time_ns": self.now,
            "cdone": self.user.is_some() || self.loaded.is_some(), "attempts": self.config.attempts,
            "design": design, "trouble": self.failure, "supplies": self.supplies(),
        })
    }
}

impl Ice40 {
    fn supplies(&self) -> Value {
        let known = pins::SUPPLIES.iter().enumerate().filter(|(index, _)| self.pins.has_supply(*index));
        known.map(|(index, name)| ((*name).to_string(), json!((self.pins.supply(index) * 1e3).round() / 1e3))).collect()
    }
}
