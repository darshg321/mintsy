//! An ECP5 on a board: supplies, reset, configuration, and then the design.
use crate::bitstream::Image;
use crate::config::{Config, Event};
use crate::database::{Device, database};
use crate::design::Design;
use crate::figures::Figures;
use crate::pins::{AUX, BANK_8, Drive, Pins, Port, SUPPLIES, VCC};
use crate::user::User;
use board::{Fabric, Level, Ns, PartId, PartSpec, PinEvent, Processor};
use serde_json::{Value, json};
use std::collections::VecDeque;

/// How often supplies are looked at that did not cross a logic threshold.
const HOUSEKEEPING: Ns = 500_000;
/// A supply may take its time: a regulator is often held back by a capacitor at its enable pin.
const PATIENCE: Ns = 500_000_000;
/// Inputs that nobody drives are looked for so long after the start of a design.
const SETTLED: Ns = 10_000_000;
/// The supplies that the power-on reset watches, in the order of `Figures::power_on`.
const POWER_ON: [usize; 3] = [VCC, AUX, BANK_8];

pub struct Ecp5 {
    pub(crate) name: String,
    pub(crate) device: &'static Device,
    part: PartId,
    pub(crate) pins: Pins,
    config: Config,
    pub(crate) user: Option<User>,
    /// The design that waits for its pads.
    loaded: Option<User>,
    /// What it was configured with at last.
    image: Option<Image>,
    now: Ns,
    check_at: Ns,
    floats_at: Option<Ns>,
    powered: bool,
    /// Without its supplies since then.
    dark_since: Ns,
    pub(crate) figures: Figures,
    events: Vec<PinEvent>,
    /// Events whose time has not come, in the order of their time.
    later: VecDeque<PinEvent>,
    pub(crate) failure: Option<String>,
}

impl Ecp5 {
    /// The chip `part` on a board that has just got power. `spec` is the same part in the netlist: its params `device` and
    /// `package` are those of the chip database.
    pub fn new(board: &mut Box<Fabric>, part: PartId, spec: &PartSpec) -> Result<Self, String> {
        let name = spec.reference.clone();
        let wanted = spec.param_str("device", "");
        let device = database().by_name(wanted).ok_or_else(|| format!("{name}: BoardSim knows no ECP5 called {wanted:?}"))?;
        let figures = Figures::of(spec);
        let pins = Pins::new(board, part, device, spec.param_str("package", ""), figures.survives)
            .map_err(|error| format!("{name}: {error}"))?;
        let mut chip = Self {
            name,
            device,
            part,
            pins,
            config: Config::new(device, &figures),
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
            failure: None,
        };
        let ports = [Port::Clock, Port::Program, Port::Tck, Port::Tms, Port::Tdi].iter().filter_map(|port| chip.pins.port(*port));
        for pin in chip.pins.pads.iter().map(|pad| pad.pin).chain(ports) {
            board.want_edges(pin, board.clock(pin).is_none());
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
        // "VCCIO8 does not have a Power-On-Reset ramp down detection" (table 3.4)
        let powered = if self.powered {
            self.pins.supply(VCC) >= self.figures.power_off && self.pins.supply(AUX) >= self.figures.power_on[1] - 0.2
        } else {
            self.weak_supply().is_none()
        };
        if powered != self.powered {
            self.powered = powered;
            self.dark_since = self.now;
            if powered {
                self.judge_supplies(board);
                self.forget(board);
                self.pins.refresh(board);
            } else {
                self.config.hold();
                self.forget(board);
                self.pins.release(board);
            }
        }
        if !powered && self.now - self.dark_since >= PATIENCE {
            self.report_no_power(board);
        }
        self.look_at_reset(true, board);
        if let Some(user) = &mut self.user {
            user.choose_ways(&mut self.pins, board);
        }
    }
    /// The supply that keeps the chip in its power-on reset.
    pub(crate) fn weak_supply(&self) -> Option<usize> {
        let watched = POWER_ON.iter().zip(&self.figures.power_on);
        watched.map(|(supply, volts)| (*supply, *volts)).find(|(supply, volts)| self.pins.supply(*supply) < *volts).map(|w| w.0)
    }
    /// PROGRAMN low, or no supply, holds the chip.
    fn look_at_reset(&mut self, cold: bool, board: &mut Fabric) {
        let is_low = self.pins.port(Port::Program).is_some_and(|pin| board.level(pin) == Level::Low);
        let runs = self.powered && !is_low;
        if !runs && !self.config.is_held() {
            self.config.hold();
            self.forget(board);
        } else if runs && self.config.is_held() {
            self.config.begin(self.now, cold);
            self.failure = None;
        }
    }
    /// Forgets the design. The pads are as in an erased chip.
    fn forget(&mut self, board: &mut Fabric) {
        (self.user, self.loaded, self.floats_at) = (None, None, None);
        if self.powered {
            self.pins.rest(board);
            for port in [Port::Done, Port::Init] {
                self.pins.set_port(board, port, Drive::output(false, None));
            }
        }
    }

    // ---- configuration -----------------------------------------------------------------------------------------
    fn act(&mut self, event: Event, board: &mut Fabric) {
        match event {
            Event::Loaded(image) => self.load(&image, board),
            Event::Awake => {
                if let Some(mut user) = self.loaded.take() {
                    self.pins.set_port(board, Port::Done, Drive::UP);
                    self.pins.refresh(board);
                    user.start(self.now, &mut self.pins, board);
                    self.user = Some(user);
                    self.floats_at = Some(self.now + SETTLED);
                    self.report_remarks(board);
                    self.report_dead_banks(board);
                }
            }
            Event::Failed(failure) => self.explain(&failure, board),
            Event::Stop => {
                if self.user.is_some() || self.loaded.is_some() {
                    self.forget(board);
                }
                self.pins.set_port(board, Port::Done, Drive::output(false, None));
                self.pins.set_port(board, Port::Init, Drive::UP);
            }
        }
    }
    fn load(&mut self, image: &Image, board: &mut Fabric) {
        // somebody has written another design into its memory
        if self.image.as_ref().map_or(self.failure.is_some(), |before| before != image) {
            board.loads(self.part, true);
            board.loads(self.part, false);
        }
        self.image = Some(image.clone());
        match Design::new(image) {
            Ok(design) => {
                self.failure = None;
                self.report_design(&design, board);
                self.loaded = Some(User::new(design, &self.pins));
            }
            Err(why) => self.failure = Some(why),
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
                    let level = self.pins.decide(board, place, level);
                    self.pins.pads[place].level = level;
                    if let Some(user) = &mut self.user {
                        user.hear(place, level);
                        self.show(board);
                    } else if Some(pin) == self.pins.port(Port::SlaveSelect) && level == Level::High {
                        self.config.deselected(&mut self.pins, board);
                    }
                } else if let Some(port) = self.pins.port_at(pin) {
                    self.take_port(port, level, board);
                } else if self.pins.is_supply(pin) {
                    self.look_after_supplies(board);
                }
            }
            PinEvent::Clock { pin, clock, .. } => {
                let Some(place) = self.pins.pad_at(pin) else { return };
                // everything arrives edge by edge except a clock that runs by itself, which would be millions of them
                board.want_edges(pin, clock.is_none());
                if let Some(user) = &mut self.user {
                    let level = self.pins.pads[place].level;
                    user.clock(self.now, place, clock, level, &mut self.pins, board);
                    self.show(board);
                }
            }
            // characters also come as edges
            PinEvent::Serial { .. } => {}
        }
    }
    fn take_port(&mut self, port: Port, level: Level, board: &mut Fabric) {
        let event = match port {
            Port::Program => {
                self.look_at_reset(false, board);
                None
            }
            Port::Tck if self.powered && level != Level::Floating => {
                let up = level == Level::High;
                let answers = self.user.as_ref().map_or([true; 2], User::jtag_out);
                let event = self.config.tck(self.now, up, answers, &mut self.pins, board);
                if let Some(user) = &mut self.user {
                    let tdi = self.pins.port(Port::Tdi).is_none_or(|pin| board.level(pin) != Level::Low);
                    user.jtag(self.config.user_port(), up, tdi);
                    self.show(board);
                }
                event
            }
            Port::Clock if self.user.is_none() && level != Level::Floating => {
                self.config.cclk(self.now, level == Level::High, &mut self.pins, board)
            }
            _ => None,
        };
        if let Some(event) = event {
            self.act(event, board);
        }
    }
    /// Brings the outputs of the design to the board.
    fn show(&mut self, board: &mut Fabric) {
        if let Some(user) = &mut self.user {
            user.show(self.now, &mut self.pins, board);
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
                Some(user) => user.run(stop.max(self.now)),
                None => stop.max(self.now),
            };
            self.now = reached;
            board.advance_to(reached);
            self.show(board);
            while let Some(event) = self.later.pop_front_if(|event| event.at() <= reached) {
                self.take(&event, board);
            }
            self.hear(board);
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

impl Processor for Ecp5 {
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        self.run(board, until);
        Ok(())
    }
    fn status(&self) -> Value {
        let state = if self.powered { self.config.state() } else { "no power" };
        let design = self.user.as_ref().map(|user| {
            let [gates, ffs, blocks] = user.design.size;
            json!({
                "gates": gates, "flip_flops": ffs, "blocks": blocks,
                "pll_hz": user.design.clocks.pll_hz(), "oscillators_hz": user.design.clocks.oscillators_hz(),
            })
        });
        let known = SUPPLIES.iter().enumerate().filter(|(index, _)| self.pins.has_supply(*index));
        let supplies: Value =
            known.map(|(index, name)| ((*name).to_string(), json!((self.pins.supply(index) * 1e3).round() / 1e3))).collect();
        json!({
            "name": self.device.name, "state": state, "time_ns": self.now, "done": self.config.is_done(),
            "attempts": self.config.attempts, "design": design, "trouble": self.failure, "supplies": supplies,
        })
    }
}
