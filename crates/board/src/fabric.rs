use crate::bus::{I2cLink, SpiLink};
use crate::charge::Charge;
use crate::checks::STRAY_TIMERS;
use crate::clock::{CLOCK_TIMERS, Clock};
use crate::ears::EAR_TIMERS;
use crate::part::{Ctx, Part};
use crate::paths::{Carries, Join, Paths, joins_by_itself};
use crate::play::PLAY_TIMERS;
use crate::rails::RAIL_TIMERS;
use crate::settle::Waiting;
use crate::solver::{Drive, Edge, Lists, Mover, NONE};
use crate::sound::{Ears, I2sLink, PdmLink};
use crate::state::{Command, Core, Net, PartInfo, Pin, PinInfo};
use crate::trace::TraceEvent;
use crate::transfer::Timing;
use crate::unrest::Unrest;
use crate::wires::WIRE_TIMERS;
use crate::{
    BoardSpec, Finding, Kind, Level, NetId, Ns, PartId, PartSpec, PinId, Screen, SerialByte, SerialPort, Setting, Severity,
    Sound, Story, Stream, UsbFunction, Wave,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::rc::Rc;

/// Builds the model for a part, or `None` when there is no such model. Supplied by the `parts` crate.
pub type ModelFactory = fn(&PartSpec) -> Option<Box<dyn Part>>;

/// What the board did to a pin of a processor. `at` may lie a little in the future of a processor that shares the board
/// with others and had its turn later than whoever caused this; see `Fabric::advance_to`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PinEvent {
    Level {
        at: Ns,
        pin: PinId,
        level: Level,
    },
    Serial {
        at: Ns,
        pin: PinId,
        byte: SerialByte,
    },
    /// A clock that runs by itself started, changed or ended. Ask for its edges with `want_edges`.
    Clock {
        at: Ns,
        pin: PinId,
        clock: Option<Clock>,
    },
}

impl PinEvent {
    pub fn at(&self) -> Ns {
        match self {
            Self::Level { at, .. } | Self::Serial { at, .. } | Self::Clock { at, .. } => *at,
        }
    }
}

/// The board. Processors call `drive`, `release`, `spi_*`, `i2c_*` and `send_*`; everything else is driven by time.
pub struct Fabric {
    pub(crate) core: Core,
    pub(crate) parts: Vec<Option<Box<dyn Part>>>,
    name: String,
    pub(crate) spi: Vec<SpiLink>,
    /// `spi` indices of the chips that hear a clock signal.
    pub(crate) spi_on: Lists,
    /// SPI bytes that no chip received, ever. Explains a chip that was selected but never clocked.
    pub(crate) spi_unheard: u32,
    pub(crate) spi_unheard_clock: Option<PinId>,
    pub(crate) spi_answered: bool,
    pub(crate) i2c: Vec<I2cLink>,
    /// The chip answering on each bus, by the master's SCL pin.
    pub(crate) i2c_active: Vec<(PinId, u32)>,
    pub(crate) i2s: Vec<I2sLink>,
    pub(crate) pdm: Vec<PdmLink>,
    /// Scratch for the samples of one chip.
    pub(crate) samples: Vec<[Option<i32>; 2]>,
    /// Who hears a pin that has made sounds before.
    pub(crate) ears: Vec<(PinId, Ears)>,
    /// The master's SDA pin by its SCL pin, for transactions that are played as edges.
    pub(crate) i2c_data: Vec<(PinId, PinId)>,
    /// Bits per second by the master's SCL pin.
    pub(crate) i2c_rates: Vec<(PinId, u32)>,
    /// Buses whose lines rise too slowly for their speed, by the master's SCL pin.
    pub(crate) i2c_slow: Vec<PinId>,
    /// Clock and data of the bus that was last asked for, and of those behind switches on it.
    pub(crate) i2c_buses: Vec<[u32; 2]>,
    /// Clock signal of the SPI byte that is being played as edges, `NONE` otherwise. The chips on it have heard the byte.
    pub(crate) expanding: u32,
    /// Storage of `pass_bits`: clock pins, and pins with the bits at them.
    pub(crate) shifting: Vec<PinId>,
    pub(crate) bits_known: Vec<(PinId, u8)>,
    pub(crate) bits_given: Vec<(PinId, u8)>,
    pub(crate) bits_moving: Vec<PinId>,
    /// Chips that sent SPI bytes which were played as edges, and when the last edge is due. See `after_spi`.
    pub(crate) spi_free: Vec<(PartId, Ns)>,
    /// Bursts on the wires, per signal, one per sending pin.
    pub(crate) waves: Vec<Vec<(PinId, Rc<Wave>)>>,
    /// Who sent the last character on each signal and when it ends.
    pub(crate) talking: Vec<(PinId, Ns)>,
    /// Scratch lists, kept to avoid allocating.
    pub(crate) moved: Vec<u32>,
    pub(crate) waiting: Waiting,
    /// Several pins are being moved at the same moment, see `together`.
    together: bool,
    /// Capacitors on signal wires that have to react before all others.
    pub(crate) charging: Vec<u32>,
    /// When the small changes are looked at, `Ns::MAX` if there are none. Not a timer: nobody has to stop for it.
    pub(crate) catch_up_at: Ns,
    pub(crate) unrest: Unrest,
    /// The earlier one of that and of the end of the rest that restless circuits are given.
    pub(crate) wake_at: Ns,
}

/// Current through a logic output that only a fight between outputs explains (most are rated for 20-25 mA).
pub(crate) const LOGIC_AMPS: f64 = 0.020;
/// Current through a supply that never says what it can deliver.
const SUPPLY_AMPS: f64 = 5.0;

impl Default for Fabric {
    fn default() -> Self {
        Self::bare(Core::new(), Vec::new(), String::new())
    }
}

impl Fabric {
    /// Parts that have yet to start. The default one, without any, holds the place of a board that is lent out: see
    /// `Processor::run_until`.
    fn bare(core: Core, parts: Vec<Option<Box<dyn Part>>>, name: String) -> Self {
        let nets = core.nets.len();
        Self {
            waiting: Waiting::new(parts.len()),
            together: false,
            charging: Vec::new(),
            core,
            parts,
            name,
            spi: Vec::new(),
            spi_on: Lists::default(),
            spi_unheard: 0,
            spi_unheard_clock: None,
            spi_answered: false,
            i2c: Vec::new(),
            i2c_active: Vec::new(),
            i2s: Vec::new(),
            pdm: Vec::new(),
            samples: Vec::new(),
            ears: Vec::new(),
            i2c_data: Vec::new(),
            i2c_rates: Vec::new(),
            i2c_slow: Vec::new(),
            i2c_buses: Vec::new(),
            expanding: NONE,
            shifting: Vec::new(),
            bits_known: Vec::new(),
            bits_given: Vec::new(),
            bits_moving: Vec::new(),
            spi_free: Vec::new(),
            waves: vec![Vec::new(); nets],
            talking: vec![(PinId(NONE), 0); nets],
            moved: Vec::new(),
            catch_up_at: Ns::MAX,
            unrest: Unrest::default(),
            wake_at: Ns::MAX,
        }
    }

    pub fn new(spec: &BoardSpec, models: ModelFactory) -> Result<Self, String> {
        let net_ids: HashMap<&str, u32> = spec.nets.iter().enumerate().map(|(i, n)| (n.as_str(), i as u32)).collect();
        let mut core = Core::new();
        core.asked = crate::needs::asked(spec);
        core.nets = spec
            .nets
            .iter()
            .map(|name| Net {
                name: name.clone(),
                traced: Level::Floating,
                window: (f64::NEG_INFINITY, f64::INFINITY),
                clocks: false,
                watched: false,
                left_alone: false,
                probed: false,
                calm: [Mover::default(); 2],
            })
            .collect();
        let mut parts = Vec::new();
        for (index, part) in spec.parts.iter().enumerate() {
            let id = PartId(index as u32);
            let mut pins = Vec::new();
            let mut processor = NONE;
            if spec.processors.contains(&part.reference) {
                processor = core.processors.len() as u32;
                core.processors.push(id);
                core.events.push(Vec::new());
            }
            for pin in &part.pins {
                let net = match &pin.net {
                    Some(name) => *net_ids.get(name.as_str()).ok_or_else(|| format!("{}: unknown net {name}", part.reference))?,
                    None => NONE,
                };
                pins.push(PinId(core.pins.len() as u32));
                core.pins.push(Pin {
                    net,
                    part: id,
                    last_level: Level::Floating,
                    vil_max: 0.8,
                    vih_min: 2.0,
                    amps_max: f64::NAN,
                    selects: NONE,
                    spi_clock: NONE,
                    i2c: NONE,
                    ear: NONE,
                    processor,
                    watched: false,
                    logic_only: false,
                    own_source: false,
                    late: false,
                });
                core.pin_info.push(PinInfo {
                    number: pin.number.clone(),
                    name: pin.name.clone(),
                    video: None,
                    listens: None,
                    wants_edges: false,
                    wants_bits: false,
                    takes_stream: false,
                    survives: None,
                    home: NONE,
                    rise: 0.0,
                });
            }
            let net_of =
                |name: &str| part.pins.iter().position(|p| p.name == name).map_or(NONE, |i| core.pins[pins[i].0 as usize].net);
            let ohms = part.param_f64("ohms", 0.0).max(0.01);
            let resistors: Vec<(u32, u32, f64)> = match (part.model.as_str(), &pins[..]) {
                ("Resistor" | "Ferrite", [a, b]) => vec![(core.net(*a), core.net(*b), ohms)],
                // a shunt has two pads at each end, one for the current and one to measure at
                ("Resistor", pins) => {
                    let ends = part.pins.iter().zip(pins).map(|(pad, pin)| (net_of(&pad.name), core.net(*pin), 0.01));
                    let sensing = ends.filter(|(end, net, _)| end != net && *end != NONE && *net != NONE);
                    sensing.chain([(net_of("1"), net_of("2"), ohms)]).collect()
                }
                ("ResistorPack", _) => pack_of(part).into_iter().map(|(a, b)| (net_of(a), net_of(b), ohms)).collect(),
                _ => Vec::new(),
            };
            for (a, b, ohms) in resistors {
                core.solver.edges.push(Edge::new(a, b, 1.0 / ohms, id));
                let carries = Carries::through_resistor(ohms);
                core.joins.extend(carries.map(|carries| Join { a, b, part: id, carries, ohms }));
            }
            if let [a, b] = pins[..] {
                let (a, b) = (core.net(a), core.net(b));
                if part.model == "Capacitor" {
                    let farads = part.param_f64("farads", 0.0);
                    core.capacitors.push((a, b, farads));
                    let carries = Carries::through_capacitor(farads);
                    core.joins.extend(carries.map(|carries| Join { a, b, part: id, carries, ohms: 0.0 }));
                }
            }
            if let Some((a, b)) = joins_by_itself(part)
                && (part.model != "NMosfet" || is_supply_name(core.net_name(net_of("G"))))
            {
                core.joins.push(Join { a: net_of(a), b: net_of(b), part: id, carries: Carries::Logic, ohms: 0.0 });
            }
            if part.model == "Crystal" {
                core.crystals.push((net_of("OSC1"), net_of("OSC2"), part.param_f64("hz", 0.0)));
            }
            core.note_takers(id.0, part, &pins);
            let model = models(part);
            core.part_info.push(PartInfo {
                reference: part.reference.clone(),
                model: part.model.clone(),
                external: part.external,
                loose: false,
                pins,
                io_volts: 3.3,
                rails: Vec::new(),
                io_supply: None,
                draws: Vec::new(),
                powered: false,
                ran: false,
                lost: false,
                life: crate::over::Life::default(),
                out: false,
                loads: false,
                loaded: 0,
                electrical: model.as_ref().is_some_and(|m| m.is_electrical()),
                timing: Timing::of(&part.params),
                i2c_max_hz: part.params.get("i2c_max_hz").and_then(serde_json::Value::as_f64),
            });
            if !part.gives.is_empty() {
                let pads = part.pins.iter().zip(&core.part_info[id.0 as usize].pins);
                let gives = pads.filter_map(|(pad, pin)| Some((*part.gives.get(&pad.number)?, core.net(*pin))));
                let gives = gives.filter(|(_, net)| *net != NONE).collect();
                core.unknown.push(crate::unknown::Unknown { part: id, gives });
            }
            if model.is_none() && processor == NONE && !NEED_NO_MODEL.contains(&part.model.as_str()) {
                core.report(Severity::Info, Kind::Library, &[&part.reference], || {
                    format!("{} ({}) is not in the library: it does nothing here and its pins float", part.reference, part.value)
                });
            }
            parts.push(model);
        }
        let mut fabric = Self::bare(core, parts, spec.name.clone());
        for index in 0..fabric.parts.len() {
            fabric.call(index, |part, ctx| part.start(ctx));
        }
        // now that all chips have said what supplies them
        let charges = Charge::all(&fabric.core, spec, &supply_nets(&fabric.core, find_ground(&fabric.core)));
        let on = charges.iter().flat_map(|(part, charge)| charge.nets(&fabric.core).map(|net| (net, part.0)));
        fabric.core.charges_on = Lists::new(fabric.core.nets.len(), on);
        for (part, charge) in charges {
            let index = part.0 as usize;
            fabric.parts[index] = Some(Box::new(charge));
            fabric.call(index, |part, ctx| part.start(ctx));
        }
        for (index, part) in spec.parts.iter().enumerate() {
            fabric.core.part_info[index].draws = fabric.core.constant_draws(PartId(index as u32), &part.params);
        }
        fabric.connect();
        for (index, _) in spec.parts.iter().enumerate().filter(|(_, part)| part.external && part.pulled_out) {
            fabric.move_plug(PartId(index as u32), false)?;
        }
        // everything gets one look at the board, also parts whose nets never move
        for index in 0..fabric.parts.len() {
            if fabric.core.part_info[index].electrical {
                fabric.waiting.add(index as u32);
            }
        }
        for index in 0..fabric.parts.len() {
            fabric.update_power(index);
        }
        fabric.settle();
        fabric.core.look_at_needs();
        fabric.core.lacking = vec![None; fabric.core.nets.len()];
        fabric.core.find_causes();
        Ok(fabric)
    }

    /// Work out everything that stays fixed: who is on which net, signal, bus and supply.
    fn connect(&mut self) {
        let core = &mut self.core;
        let count = core.nets.len();
        let pin_net: Vec<u32> = core.pins.iter().map(|p| p.net).collect();
        let ground = find_ground(core);
        core.feed_from_rails();
        core.solver.build(count, pin_net.clone(), ground);

        let supply = supply_nets(core, ground);
        core.solver.set_supplies(supply.clone());
        let listening: Vec<bool> =
            core.pins.iter().map(|p| p.processor != NONE || is_listener(core, &self.parts, p.part)).collect();
        core.paths = Paths::new(std::mem::take(&mut core.joins), &pin_net, &listening, &supply);
        core.count_edge_pins();

        let electrical =
            core.pins.iter().filter(|p| p.net != NONE && !p.logic_only && core.part_info[p.part.0 as usize].electrical);
        core.electrical_on = Lists::new(count, electrical.map(|p| (p.net, p.part.0)));
        let rails = core
            .part_info
            .iter()
            .enumerate()
            .flat_map(|(part, info)| info.rails.iter().flat_map(move |r| [(r.supply, part as u32), (r.ground, part as u32)]));
        core.takers.sort_unstable_by_key(|taker| (taker.net, taker.part));
        let rails: Vec<_> = rails.map(|(pin, part)| (core.net(pin), part)).filter(|(net, _)| *net != NONE).collect();
        core.supplied_by = Lists::new(count, rails.iter().copied());
        for net in 0..count as u32 {
            if [&core.electrical_on, &core.charges_on, &core.supplied_by].iter().any(|list| !list.range(net).is_empty()) {
                core.solver.watch(net);
            }
        }
        core.set_windows();

        for (index, part) in self.parts.iter_mut().enumerate() {
            let Some(part) = part else { continue };
            if let Some(target) = part.spi() {
                let link = SpiLink::new(index as u32, target.pins(), target.quad_pins(), &self.core);
                self.core.pins[link.select.0 as usize].selects = self.spi.len() as u32;
                self.core.pins[link.pins[1].0 as usize].spi_clock = self.spi.len() as u32;
                self.spi.push(link);
            }
            if let Some(target) = part.i2c() {
                for pin in target.pins() {
                    self.core.pins[pin.0 as usize].i2c = self.i2c.len() as u32;
                }
                self.i2c.push(I2cLink::new(index as u32, target.pins(), &self.core));
            }
            if let Some(target) = part.i2s() {
                self.i2s.push(I2sLink::new(index as u32, target.pins(), &self.core));
            }
            if let Some(target) = part.pdm() {
                self.pdm.push(PdmLink::new(index as u32, target.pins(), &self.core));
            }
        }
        let clock_pins = self.spi.iter().map(|link| link.pins[1]).chain(self.i2c.iter().map(|link| link.pins[0]));
        for net in clock_pins.map(|pin| self.core.net(pin)).filter(|net| *net != NONE).collect::<Vec<_>>() {
            self.core.nets[net as usize].clocks = true;
        }
        let clocks = self.spi.iter().enumerate().filter(|(_, l)| l.clock != NONE).map(|(i, l)| (l.clock, i as u32));
        self.spi_on = Lists::new(count, clocks);
    }

    // ---- time ------------------------------------------------------------------------------------------
    pub fn now(&self) -> Ns {
        self.core.now
    }
    /// When the board next needs attention. A processor may run freely until then.
    pub fn next_event(&self) -> Option<Ns> {
        self.core.next_timer()
    }
    /// Move the board clock forward, firing part timers in order. A processor calls this with its own time before it does
    /// anything to the board.
    ///
    /// Processors that share a board take turns, so the clock may already be further on. It stays there, but what the
    /// processor does next is stamped with `time`: bits it sends keep their distance, and `PinEvent::at` tells the others.
    pub fn advance_to(&mut self, time: Ns) {
        loop {
            // at its own time, however long the steps of the caller are
            if self.wake_at <= time && self.core.next_timer().is_none_or(|at| self.wake_at < at) {
                self.core.now = self.core.now.max(self.wake_at);
                self.core.at = self.core.now;
                if self.unrest.until.is_some_and(|until| until <= self.core.now) {
                    self.wake();
                }
                if self.catch_up_at <= self.core.now {
                    self.catch_up();
                }
                self.wake_at = self.catch_up_at.min(self.unrest.until.unwrap_or(Ns::MAX));
                continue;
            }
            let Some((at, part, token)) = self.core.pop_timer(time) else { break };
            self.core.now = self.core.now.max(at);
            self.core.at = self.core.now;
            if part.0 == NONE {
                self.judge_fight(token);
                continue;
            }
            if self.hold_back(part, token) {
                continue;
            }
            match part {
                CLOCK_TIMERS => self.clock_edge(token),
                EAR_TIMERS => self.ear_due(token as usize),
                PLAY_TIMERS => self.play_due(PinId(token)),
                WIRE_TIMERS => self.late_due(PinId(token)),
                RAIL_TIMERS => self.rail_due(token),
                STRAY_TIMERS => self.core.judge_stray(token),
                _ => self.call(part.0 as usize, |p, ctx| p.on_timer(ctx, token)),
            }
            self.settle();
        }
        self.core.now = self.core.now.max(time);
        self.core.at = time;
    }

    // ---- for processors ----------------------------------------------------------------------------------
    /// The parts named in `BoardSpec::processors`, in the order of the board.
    pub fn processors(&self) -> &[PartId] {
        &self.core.processors
    }
    pub fn drive(&mut self, pin: PinId, volts: f64, ohms: f64) {
        if !self.is_sending(pin, Core::source(volts, ohms)) {
            self.move_pin(pin, |core| core.drive(pin, volts, ohms));
        }
    }
    /// Supply current that a processor draws at a pin, on top of what its other pins do.
    pub fn load(&mut self, pin: PinId, amps: f64) {
        self.core.load(pin, amps);
        self.settle();
    }
    pub fn release(&mut self, pin: PinId) {
        if !self.is_sending(pin, Drive::default()) {
            self.move_pin(pin, |core| core.release(pin));
        }
    }
    fn move_pin(&mut self, pin: PinId, change: impl FnOnce(&mut Core) -> bool) {
        let stamp = self.core.at;
        self.core.at = self.after_spi(pin).unwrap_or(stamp);
        // a clock that ended here may have set something going, although the pin itself stays as it was
        if change(&mut self.core) || !self.core.queue.is_empty() {
            if self.together { self.settle_later(pin) } else { self.settle_one() }
        }
        self.core.at = stamp;
    }
    /// Pins that a chip moves at the same moment, like the bits of a colour or of an address. Each plain wire is heard at once and in the
    /// order of the moves; whatever has to be solved, like a ladder of resistors, waits until all have moved and is solved once.
    /// Nobody may ask for a voltage in between.
    pub fn together(&mut self, moves: impl FnOnce(&mut Self)) {
        let is_inner = std::mem::replace(&mut self.together, true);
        moves(self);
        self.together = is_inner;
        if !is_inner {
            self.settle_one();
        }
    }
    /// The owner of a pin puts it into a steady state. That ends a clock, and a character or burst too, unless the pin is
    /// only told to do what it does between characters: then this returns true and nothing changes.
    fn is_sending(&mut self, pin: PinId, drive: Drive) -> bool {
        if self.core.clocks.is_empty() && self.core.plays.is_empty() {
            return false;
        }
        self.end_clock(pin);
        self.core.keeps_playing(pin, drive)
    }
    /// A character has left this pin. It is handed over in one piece at its end, so a pin that wants edges gets them one
    /// character late.
    pub fn send_serial(&mut self, pin: PinId, byte: SerialByte) {
        self.core.queue.push_back(Command::Serial { pin, byte });
        self.settle();
    }
    pub fn send_wave(&mut self, pin: PinId, wave: Wave) {
        self.core.queue.push_back(Command::Wave { pin, wave: Rc::new(wave) });
        self.settle();
    }
    /// Bits of a fast link, when they are over. Only for a pin of which `takes_stream` is true.
    pub fn send_stream(&mut self, pin: PinId, bits: Stream) {
        self.core.queue.push_back(Command::Stream { pin, bits: Rc::new(bits) });
        self.settle();
    }
    /// Somebody on the wire of this pin takes its bits in pieces, and nobody wants to see the edges.
    pub fn takes_stream(&self, pin: PinId) -> bool {
        self.core.takes_stream(pin)
    }
    /// What these pins drive high comes from the supply at `supply`, and so does its current: a dead supply gives nothing. For
    /// processors, which say so before they first run; every other part has `Ctx::feed`.
    pub fn feed(&mut self, pins: &[PinId], supply: PinId) {
        let driving = |pin: &usize| self.core.solver.drives[*pin] != Drive::default();
        let driving: Vec<usize> = pins.iter().map(|pin| pin.0 as usize).filter(driving).collect();
        let drives: Vec<(usize, Drive)> = driving.into_iter().map(|pin| (pin, self.core.solver.asked(pin))).collect();
        for (pin, _) in &drives {
            self.core.solver.set_drive(*pin, Drive::default());
        }
        for pin in pins {
            self.core.feed(*pin, supply);
        }
        self.core.solver.list_feeds();
        for (pin, drive) in drives {
            self.core.solver.set_drive(pin, drive);
        }
        self.settle();
    }
    /// Absolute maximum ratings of a pin against ground; exceeding them is reported. Processors declare them for every pin
    /// before they first run.
    pub fn limit_volts(&mut self, pin: PinId, min: f64, max: f64) {
        self.core.limit_volts(pin, min, max);
        self.settle();
    }
    /// Highest voltage that an input reads as low, and lowest that it reads as high. Without it they are those of 3.3 V logic.
    pub fn set_thresholds(&mut self, pin: PinId, vil_max: f64, vih_min: f64) {
        self.core.set_thresholds(pin, vil_max, vih_min);
    }
    /// What happened to the pins of a processor since it last asked, in the order it happened.
    pub fn take_events(&mut self, processor: PartId) -> Vec<PinEvent> {
        self.core.events_of(processor).map_or_default(std::mem::take)
    }
    pub fn has_events(&self, processor: PartId) -> bool {
        self.core.queue_of(processor).is_some_and(|queue| !self.core.events[queue].is_empty())
    }
    /// `take_events` without allocating: clears `buffer`, fills it and keeps its old storage for next time.
    pub fn swap_events(&mut self, processor: PartId, buffer: &mut Vec<PinEvent>) {
        buffer.clear();
        if let Some(events) = self.core.events_of(processor) {
            std::mem::swap(buffer, events);
        }
    }
    pub fn level(&self, pin: PinId) -> Level {
        self.core.level(pin)
    }
    /// With what the supply lacks at this pin for the moment.
    pub fn volts(&self, pin: PinId) -> Option<f64> {
        self.core.volts(pin).map(|volts| volts + self.core.dip(pin))
    }

    // ---- lookups -----------------------------------------------------------------------------------------
    pub fn net_name(&self, net: NetId) -> &str {
        self.core.net_name(net.0)
    }
    pub fn part_name(&self, part: PartId) -> &str {
        self.core.part_info.get(part.0 as usize).map_or("?", |p| &p.reference)
    }
    /// The part with this reference.
    pub fn part(&self, reference: &str) -> Option<PartId> {
        self.core.part_info.iter().position(|p| p.reference == reference).map(|index| PartId(index as u32))
    }
    /// First pin of a part with this role ("PA5", "BOOT0", "CS").
    pub fn pin_of(&self, part: PartId, role: &str) -> Option<PinId> {
        self.core.find_pin(part, role)
    }
    /// All pins of a part with this role, for supplies with several pads.
    pub fn pins_of(&self, part: PartId, role: &str) -> Vec<PinId> {
        self.core.pins_named(part, role).collect()
    }
    /// Every pin of a part, in the order of the board, with its role.
    pub fn pins(&self, part: PartId) -> impl Iterator<Item = (PinId, &str)> {
        let pins = self.core.part_info.get(part.0 as usize).map_or(&[][..], |info| &info.pins);
        pins.iter().map(|pin| (*pin, self.core.pin_info[pin.0 as usize].name.as_str()))
    }
    /// The net a pin is soldered to.
    pub fn net_of(&self, pin: PinId) -> Option<NetId> {
        let net = self.core.net(pin);
        (net != NONE).then_some(NetId(net))
    }
    /// A processor or a part with a model is on the signal of this pin, so that something can move it or hear it.
    pub fn is_used(&self, pin: PinId) -> bool {
        !self.core.paths.signal_pins.range(self.core.signal(pin)).is_empty()
    }
    /// The signal a pin is part of: one net for all that are joined by small resistors. `None` for supplies and open pins.
    pub fn signal_of(&self, pin: PinId) -> Option<NetId> {
        let signal = self.core.signal(pin);
        (signal != NONE).then_some(NetId(signal))
    }
    /// How a person would point at a pin: "U2 pin 13 (SCLK)".
    pub fn pin_label(&self, pin: PinId) -> String {
        self.core.label(pin)
    }
    /// How a finding about this pin names its place: the net, or the pin if it is open.
    pub fn place_of(&self, pin: PinId) -> String {
        self.core.place_of(pin)
    }
    /// Sum of the capacitors directly between this pin's net and ground, in farads. 0 if there are none, e.g. at an
    /// STM32 `VCAP` pin whose capacitor is missing.
    pub fn capacitance_to_ground(&self, pin: PinId) -> f64 {
        self.core.capacitance_to_ground(pin)
    }
    /// Frequency of the crystal between this pin and another pin of the same chip, or of a clock that arrives there; `None` if there is
    /// neither.
    pub fn crystal_hz(&self, pin: PinId) -> Option<f64> {
        self.core.crystal_hz(pin)
    }
    /// Another processor has a pin on the wire of this one.
    pub fn meets_processor(&self, pin: PinId) -> bool {
        let own = self.core.pins[pin.0 as usize].processor;
        let pins = self.core.paths.signal_pins.of(self.core.signal(pin));
        pins.iter().map(|p| self.core.pins[*p as usize].processor).any(|other| other != NONE && other != own)
    }
    /// The other parts on the wire at this pin, also behind series resistors.
    pub fn parts_at(&self, pin: PinId) -> Vec<PartId> {
        let own = self.core.pins[pin.0 as usize].part;
        let mut parts = Vec::new();
        for other in self.core.paths.signal_pins.of(self.core.signal(pin)) {
            let part = self.core.pins[*other as usize].part;
            if part != own && !parts.contains(&part) {
                parts.push(part);
            }
        }
        parts
    }
    /// First pin with this role on a part of this model that shares a signal with `pin`, e.g. does PA12 reach
    /// the `DP` of a `UsbHost`.
    pub fn linked_pin(&self, pin: PinId, model: &str, role: &str) -> Option<PinId> {
        let pins = self.core.paths.signal_pins.of(self.core.signal(pin));
        pins.iter()
            .map(|p| PinId(*p))
            .find(|p| self.core.pin_info[p.0 as usize].name == role && self.core.info(*p).model == model)
    }

    // ---- trace -------------------------------------------------------------------------------------------
    pub fn set_trace(&mut self, on: bool) {
        self.core.trace.set(on);
        if on {
            for net in 0..self.core.nets.len() as u32 {
                self.core.trace_net(net);
            }
            self.core.trace_clocks();
        }
    }
    pub fn take_trace(&mut self) -> Vec<TraceEvent> {
        self.core.trace.take()
    }
    /// Events lost since the trace was switched on because nobody called `take_trace` in time.
    pub fn trace_dropped(&self) -> u64 {
        self.core.trace.dropped
    }

    // ---- outside world -----------------------------------------------------------------------------------
    pub fn set(&mut self, reference: &str, key: &str, value: &Value) -> Result<(), String> {
        let index = self.part(reference).ok_or_else(|| format!("no part {reference}"))?.0 as usize;
        let part = self.parts[index].as_mut().ok_or_else(|| format!("{reference} has no model"))?;
        if !self.core.part_info[index].external {
            let result = part.set(&mut Ctx { core: &mut self.core, part: PartId(index as u32) }, key, value);
            self.settle();
            return result;
        }
        self.before_change();
        let part = self.parts[index].as_mut().ok_or_else(|| format!("{reference} has no model"))?;
        let result = part.set(&mut Ctx { core: &mut self.core, part: PartId(index as u32) }, key, value);
        if let ("connected", Some(plugged), true) = (key, value.as_bool(), result.is_ok()) {
            self.core.part_info[index].out = !plugged;
        }
        self.changed(PartId(index as u32));
        result
    }
    /// Pulls a plug-in out while everything runs, or puts it in. A model that knows how that is has a setting `connected`;
    /// any other one just loses its contacts, and with them its supply.
    pub fn plug(&mut self, reference: &str, plugged: bool) -> Result<(), String> {
        let part = self.part(reference).ok_or_else(|| format!("no part {reference}"))?;
        let index = part.0 as usize;
        if !self.core.part_info[index].external {
            return Err(format!("{reference} is soldered on"));
        }
        self.before_change();
        self.move_plug(part, plugged)?;
        self.core.part_info[index].out = !plugged;
        self.changed(part);
        Ok(())
    }
    fn move_plug(&mut self, part: PartId, plugged: bool) -> Result<(), String> {
        let index = part.0 as usize;
        if let Some(model) = self.parts[index].as_mut().filter(|model| model.settings().iter().any(|s| s.key == "connected")) {
            return model.set(&mut Ctx { core: &mut self.core, part }, "connected", &json!(plugged));
        }
        if self.core.part_info[index].loose != plugged {
            return Ok(());
        }
        self.core.part_info[index].loose = !plugged;
        let pins = self.core.part_info[index].pins.clone();
        for pin in &pins {
            let (at, home) = (pin.0 as usize, &mut self.core.pin_info[pin.0 as usize].home);
            if plugged {
                self.core.pins[at].net = *home;
            } else {
                *home = std::mem::replace(&mut self.core.pins[at].net, NONE);
            }
        }
        self.core.solver.plug(&pins, part, plugged);
        self.update_power(index);
        if !plugged {
            for pin in pins {
                let was = std::mem::replace(&mut self.core.pins[pin.0 as usize].last_level, Level::Floating);
                if was != Level::Floating && self.core.part_info[index].powered {
                    self.call(index, |part, ctx| part.on_level(ctx, pin, Level::Floating));
                }
            }
        }
        Ok(())
    }
    /// Whether a plug-in is in. Parts that are soldered on always are.
    pub fn is_plugged(&self, reference: &str) -> bool {
        let Some(part) = self.part(reference) else { return false };
        self.state(reference)["connected"].as_bool().unwrap_or(true) && !self.core.part_info[part.0 as usize].loose
    }
    /// What `set` offers for a part, in a form a page can make controls of.
    pub fn settings(&self, reference: &str) -> Vec<Setting> {
        let part = self.part(reference).and_then(|part| self.parts[part.0 as usize].as_ref());
        part.map_or_else(Vec::new, |part| part.settings())
    }
    /// Uses the USB device port of a part as the computer at the other end of its cable would; the part then gets to work
    /// on it. `None` when it has none.
    pub fn usb<R>(&mut self, reference: &str, action: impl FnOnce(&mut dyn UsbFunction) -> R) -> Option<R> {
        self.with_port(reference, |part| part.usb().map(action))
    }
    /// The same for a serial port that a computer gets from a part, counted from 0.
    pub fn serial<R>(&mut self, reference: &str, index: usize, action: impl FnOnce(&mut dyn SerialPort) -> R) -> Option<R> {
        self.with_port(reference, |part| part.serial(index).map(action))
    }
    fn with_port<R>(&mut self, reference: &str, action: impl FnOnce(&mut dyn Part) -> Option<R>) -> Option<R> {
        let index = self.part(reference)?.0 as usize;
        let result = action(self.parts[index].as_mut()?.as_mut())?;
        self.call(index, |part, ctx| part.on_usb(ctx));
        self.settle();
        Some(result)
    }
    /// What a display or monitor shows.
    pub fn screen(&mut self, reference: &str) -> Option<&Screen> {
        let part = self.part(reference)?.0 as usize;
        self.parts[part].as_mut()?.screen()
    }
    /// How the displays of the board lie on their modules, by part, as far as that is known.
    pub fn mounts(&self) -> std::collections::BTreeMap<String, crate::Mount> {
        let named = self.core.part_info.iter().zip(&self.parts);
        named.filter_map(|(info, part)| Some((info.reference.clone(), part.as_ref()?.mount()?))).collect()
    }
    /// The sound a part made since the last call.
    pub fn take_sound(&mut self, reference: &str) -> Vec<Sound> {
        let part = self.part(reference).and_then(|part| self.parts[part.0 as usize].as_mut());
        part.map_or_else(Vec::new, |part| part.take_sound())
    }
    /// Contents of a memory chip or card. `None` when the part has no memory, or is not there.
    pub fn contents(&mut self, reference: &str) -> Option<&mut Vec<u8>> {
        let part = self.part(reference)?.0 as usize;
        self.parts[part].as_mut()?.contents()
    }
    /// See `Ctx::report`.
    pub fn report<S: Into<Story>>(&mut self, severity: Severity, kind: Kind, refs: &[&str], story: impl FnOnce() -> S) {
        self.core.report(severity, kind, refs, story);
    }
    /// Something that a model has reported with these `refs` is not so any more.
    pub fn settled(&mut self, kind: Kind, refs: &[&str]) {
        self.core.settled(kind, refs);
    }
    pub fn findings(&self) -> &[Finding] {
        &self.core.findings
    }
    /// `{name, time_ns, nets: {name: {volts}}, parts: {ref: {model, powered, state}}, findings: [...]}`. A plug also has `plugged`.
    pub fn describe(&self) -> Value {
        let core = &self.core;
        let volts = |net: usize| core.net_volts(net as u32).map(|v| (v * 1e4).round() / 1e4);
        let nets: serde_json::Map<_, _> =
            core.nets.iter().enumerate().map(|(i, n)| (n.name.clone(), json!({ "volts": volts(i) }))).collect();
        let parts: serde_json::Map<_, _> = core
            .part_info
            .iter()
            .zip(&self.parts)
            .map(|(info, part)| {
                let state = part.as_ref().map(|p| p.describe());
                let plugged = state.as_ref().and_then(|state| state["connected"].as_bool()).unwrap_or(true) && !info.loose;
                let mut entry =
                    json!({ "model": info.model, "external": info.external, "powered": info.powered, "state": state });
                if info.external {
                    entry["plugged"] = json!(plugged);
                }
                (info.reference.clone(), entry)
            })
            .collect();
        json!({ "name": self.name, "time_ns": core.now, "nets": nets, "parts": parts, "findings": core.findings })
    }

    /// What one part says about itself: `describe` without the rest.
    pub fn state(&self, reference: &str) -> Value {
        let part = self.part(reference).and_then(|part| self.parts[part.0 as usize].as_ref());
        part.map_or(Value::Null, |part| part.describe())
    }

    // ---- internals -----------------------------------------------------------------------------------------
    pub(crate) fn call(&mut self, index: usize, action: impl FnOnce(&mut dyn Part, &mut Ctx)) {
        if let Some(part) = self.parts[index].as_mut() {
            action(part.as_mut(), &mut Ctx { core: &mut self.core, part: PartId(index as u32) });
        }
    }

    /// The voltage of a net with watched pins moved. Those of the other nets are final too, whether told already or not.
    pub(crate) fn raise_volts(&mut self, net: u32) {
        let volts = self.core.net_volts(net);
        for index in self.core.solver.net_pins.range(net) {
            let id = self.core.solver.net_pins.at(index);
            let Pin { watched, part, net: own, .. } = self.core.pins[id as usize];
            let part_info = &self.core.part_info[part.0 as usize];
            // a capacitor has no supply that it could lack
            if watched && own == net && (part_info.powered || part_info.rails.is_empty()) {
                self.call(part.0 as usize, |part, ctx| part.on_volts(ctx, PinId(id), volts));
            }
        }
    }

    pub(crate) fn execute(&mut self, command: Command) {
        match command {
            Command::Drive { pin, volts, ohms } => {
                if self.is_sending(pin, Core::source(volts, ohms)) {
                    return;
                }
                if self.spi_free.is_empty() {
                    self.core.drive(pin, volts, ohms);
                } else {
                    self.move_pin(pin, |core| core.drive(pin, volts, ohms));
                }
            }
            Command::Release { pin } => {
                if self.is_sending(pin, Drive::default()) {
                    return;
                }
                if self.spi_free.is_empty() {
                    self.core.release(pin);
                } else {
                    self.move_pin(pin, |core| core.release(pin));
                }
            }
            Command::Load { pin, amps } => self.core.load(pin, amps),
            Command::Inject { pin, amps } => self.core.inject(pin, amps),
            Command::Branch { edge, state } => {
                let (siemens, emf) = state.map_or((0.0, 0.0), |(ohms, emf)| (1.0 / ohms.max(1e-3), emf));
                self.core.solver.set_edge(edge as usize, siemens, emf);
            }
            Command::Serial { pin, byte } => self.carry_serial(pin, byte),
            Command::Wave { pin, wave } => self.carry_wave(pin, &wave),
            Command::Stream { pin, bits } => self.carry_stream(pin, &bits),
            Command::TakeStream { pin, on } => self.core.pin_info[pin.0 as usize].takes_stream = on,
            Command::Clock { pin, volts, clock } => self.carry_clock(pin, volts, clock),
            Command::UsbPacket { lines, packet } => {
                let reply = self.usb_transaction(lines, &packet);
                let (took, host) = (packet.duration(&reply), self.core.pins[lines[0].0 as usize].part);
                self.call(host.0 as usize, |part, ctx| part.on_usb_reply(ctx, took, reply));
            }
            Command::UsbReset { lines } => self.usb_reset(lines),
            Command::Sound { pin, sound } => self.carry_sound(pin, &sound),
            Command::WantEdges { pin, on } => self.set_wants_edges(pin, on),
            Command::WantBits { pin, on } => self.want_bits(pin, on),
            Command::Spi { part, wires: [sck, mosi, miso], value, hz, mode } => {
                let answer = self.spi_transfer(sck, mosi, miso, value, hz, mode);
                self.call(part.0 as usize, |part, ctx| part.on_spi(ctx, answer));
            }
            Command::Video { pin, signal } => {
                if self.core.pin_info[pin.0 as usize].video == signal {
                    return;
                }
                self.core.pin_info[pin.0 as usize].video = signal;
                for index in self.core.paths.video_pins.range(self.core.paths.video_of(self.core.net(pin))) {
                    let listener = PinId(self.core.paths.video_pins.at(index));
                    if listener != pin {
                        let part = self.core.pins[listener.0 as usize].part;
                        self.call(part.0 as usize, |part, ctx| part.on_video(ctx, listener));
                    }
                }
            }
        }
    }

    pub(crate) fn amps_limit(&self, pin: PinId) -> f64 {
        let limit = self.core.pins[pin.0 as usize].amps_max;
        match self.core.solver.drives[pin.0 as usize].siemens {
            _ if !limit.is_nan() => limit,
            supply if supply >= 1.0 => SUPPLY_AMPS,
            _ => LOGIC_AMPS,
        }
    }
}

/// Names of the two ends of each resistor in an array.
fn pack_of(part: &PartSpec) -> Vec<(&str, &str)> {
    let end = |name: &str| part.pins.iter().map(|pin| pin.name.as_str()).find(|own| *own == name);
    let far = |first: &str| end(&format!("{}2", first.strip_suffix('1')?)).or_else(|| end("COM"));
    let firsts = part.pins.iter().map(|pin| pin.name.as_str()).filter(|name| name.ends_with(".1"));
    firsts.filter_map(|first| Some((first, far(first)?))).collect()
}

/// Parts the fabric handles itself or that have nothing to simulate.
const NEED_NO_MODEL: [&str; 8] =
    ["Resistor", "ResistorPack", "Ferrite", "Capacitor", "Crystal", "Connector", "TestPoint", "Module"];

/// Ground, and what feeds a chip or is called like a supply.
fn supply_nets(core: &Core, ground: Option<u32>) -> Vec<bool> {
    let mut supply: Vec<bool> =
        (0..core.nets.len() as u32).map(|n| Some(n) == ground || is_supply_name(core.net_name(n))).collect();
    for rail in core.part_info.iter().flat_map(|p| &p.rails) {
        for pin in [rail.supply, rail.ground] {
            if let Some(flag) = supply.get_mut(core.net(pin) as usize) {
                *flag = true;
            }
        }
    }
    supply
}

/// Whether somebody cares for signals there. A capacitor only for voltages.
fn is_listener<T>(core: &Core, parts: &[Option<T>], part: PartId) -> bool {
    parts[part.0 as usize].is_some() && core.part_info[part.0 as usize].model != "Capacitor"
}

/// Signals do not pass through a resistor into a rail.
fn is_supply_name(name: &str) -> bool {
    let name = name.trim_start_matches('/');
    // VCC, VDD3V3, VDD_1.8 but not VCC_EN
    let rail =
        ["VCC", "VDD"].iter().filter_map(|p| name.strip_prefix(p)).any(|rest| rest.chars().all(|c| "0123456789V_.".contains(c)));
    is_ground_name(name) || name == "VBUS" || name.starts_with('+') || rail
}
fn is_ground_name(name: &str) -> bool {
    matches!(name.trim_start_matches('/'), "GND" | "VSS" | "GNDD" | "DGND" | "0V")
}

/// The net all voltages are measured from. Without one, only parts that drive absolute voltages work.
fn find_ground(core: &Core) -> Option<u32> {
    let named = |wanted: &str| core.nets.iter().position(|n| n.name.trim_start_matches('/') == wanted);
    let by_name = named("GND").or_else(|| core.nets.iter().position(|n| is_ground_name(&n.name)));
    let by_use = || {
        let mut uses = vec![0_u32; core.nets.len()];
        for (pin, info) in core.pins.iter().zip(&core.pin_info) {
            if pin.net != NONE && (info.name.ends_with("GND") || info.name.starts_with("VSS") || info.name == "NEG") {
                uses[pin.net as usize] += 1;
            }
        }
        let most = uses.iter().copied().max().filter(|m| *m > 0)?;
        uses.iter().position(|u| *u == most)
    };
    by_name.or_else(by_use).map(|n| n as u32)
}
