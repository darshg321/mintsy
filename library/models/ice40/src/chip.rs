//! An iCE40 on a board: supplies, reset, configuration, and then the design.
use crate::bitstream::Bitstream;
use crate::chipdb::{self, Device};
use crate::clockwork::Clockwork;
use crate::config::{Config, Event};
use crate::design::Design;
use crate::figures::Figures;
use crate::pins::{self, BANK_2, PLL, Pins, Port, SPI_VCC, VCC, VPP, WEAK_OHMS};
use crate::user::User;
use board::{Fabric, Level, Ns, PartId, PartSpec, PinEvent, PinId, Processor};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::rc::Rc;

/// How often supplies are looked at that did not cross a logic threshold.
const HOUSEKEEPING: Ns = 500_000;
/// A supply may take its time: a regulator is often held back by a capacitor at its enable pin.
const PATIENCE: Ns = 500_000_000;
/// Inputs that nobody drives are looked for so long after the start of a design.
const SETTLED: Ns = 10_000_000;
/// The supplies that the power-on reset watches, in the order of `Figures::power_on`.
const POWER_ON: [usize; 4] = [VCC, SPI_VCC, VPP, BANK_2];

pub struct Ice40 {
    pub(crate) name: String,
    pub(crate) device: &'static Device,
    part: PartId,
    pub(crate) pins: Pins,
    config: Config,
    pub(crate) user: Option<User>,
    /// The design that waits for its pads.
    loaded: Option<User>,
    /// What it was configured with at last.
    image: Option<Bitstream>,
    now: Ns,
    check_at: Ns,
    floats_at: Option<Ns>,
    powered: bool,
    /// Without its supplies since then.
    dark_since: Ns,
    pub(crate) figures: Figures,
    events: Vec<PinEvent>,
    /// Events whose time has not come, in the order of their time: another processor is ahead, or bytes that somebody handed
    /// over in one piece arrive bit by bit.
    later: VecDeque<PinEvent>,
    comment: String,
    pub(crate) failure: Option<String>,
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
            image: None,
            now: board.now(),
            check_at: 0,
            floats_at: None,
            powered: false,
            dark_since: 0,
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
            self.dark_since = self.now;
            if let Some(core) = self.pins.supply_pin(VCC) {
                board.load(core, if powered { self.figures.static_amps } else { 0.0 });
            }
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
        if !powered && self.now - self.dark_since >= PATIENCE {
            self.report_no_power(board);
        }
        let creset = self.pins.creset.map_or(Level::Floating, |pin| board.level(pin));
        self.look_at_reset(creset, board);
    }

    /// The supply that keeps the chip in its power-on reset.
    pub(crate) fn weak_supply(&self) -> Option<usize> {
        let watched = POWER_ON.iter().zip(&self.figures.power_on);
        watched.map(|(supply, volts)| (*supply, *volts)).find(|(supply, volts)| self.pins.supply(*supply) < *volts).map(|w| w.0)
    }

    /// CRESET low, or no supply, holds the chip; when it is let go the select pin decides who is the master.
    fn look_at_reset(&mut self, level: Level, board: &mut Fabric) {
        if level == Level::Floating && self.powered {
            self.report_open_reset(board);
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
        // somebody has written another design into its memory
        if self.image.as_ref().map_or(self.failure.is_some(), |before| before != image) {
            board.loads(self.part, true);
            board.loads(self.part, false);
        }
        self.image = Some(image.clone());
        if let Err(why) = self.fits(image) {
            self.report_wrong_die(&why, board);
            self.failure = Some(why);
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
        self.comment.clone_from(&image.comment);
        self.failure = None;
        self.report_design(&design, image, board);
        let clocks = Clockwork::new(&design, self.figures.oscillator_hz);
        self.loaded = Some(User::new(design, clocks, &self.pins, image.warm_boot));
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
                    let level = self.pins.decide(board, place, level);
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
                self.report_early_clock(board);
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
                self.report_open_inputs(board);
                self.report_remarks(board);
            }
            self.hear(board);
        }
    }
}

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
