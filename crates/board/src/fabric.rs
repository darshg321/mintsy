use crate::bus::{I2cLink, SpiLink};
use crate::clock::{CLOCK_TIMERS, Clock};
use crate::ears::EAR_TIMERS;
use crate::part::{Ctx, Part};
use crate::paths::{Carries, Join, Paths, joins_by_itself};
use crate::play::PLAY_TIMERS;
use crate::solver::{Drive, Edge, Lists, NONE};
use crate::sound::{Ears, I2sLink, PdmLink};
use crate::state::{Command, Core, Net, PartInfo, Pin, PinInfo, level_at};
use crate::trace::TraceEvent;
use crate::{
    BoardSpec, Finding, Kind, Level, NetId, Ns, PartId, PartSpec, PinId, Screen, SerialByte, SerialPort, Setting, Severity,
    Sound, Story, Topic, UsbFunction, Wave,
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
    /// Clock signal of the SPI byte that is being played as edges, `NONE` otherwise. The chips on it have heard the byte.
    pub(crate) expanding: u32,
    /// Chips that sent SPI bytes which were played as edges, and when the last edge is due. See `after_spi`.
    pub(crate) spi_free: Vec<(PartId, Ns)>,
    /// Bursts on the wires, per signal, one per sending pin.
    pub(crate) waves: Vec<Vec<(PinId, Rc<Wave>)>>,
    /// Who sent the last character on each signal and when it ends.
    pub(crate) talking: Vec<(PinId, Ns)>,
    /// Scratch lists, kept to avoid allocating.
    moved: Vec<u32>,
    waiting: Waiting,
}

/// Electrical parts that have yet to react to a voltage change, served in turn.
#[derive(Default)]
struct Waiting {
    flags: Vec<bool>,
    count: usize,
    last: usize,
}

impl Waiting {
    fn add(&mut self, part: u32) {
        if !std::mem::replace(&mut self.flags[part as usize], true) {
            self.count += 1;
        }
    }
    /// The next one after the last served, so that nobody starves.
    fn next(&mut self) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        loop {
            self.last = (self.last + 1) % self.flags.len();
            if self.flags[self.last] {
                break;
            }
        }
        self.flags[self.last] = false;
        self.count -= 1;
        Some(self.last)
    }
}

/// Reactions of electrical parts before giving up. A flight controller takes a few hundred to power up.
const PASSES_MAX: u32 = 5000;
/// The parts named as the culprits are those still busy in the last passes.
const PASSES_WATCHED: u32 = 200;
/// Current through a logic output that only a fight between outputs explains (most are rated for 20-25 mA).
const LOGIC_AMPS: f64 = 0.020;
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
            waiting: Waiting { flags: vec![false; parts.len()], ..Waiting::default() },
            core,
            parts,
            name,
            spi: Vec::new(),
            spi_on: Lists::default(),
            spi_unheard: 0,
            spi_unheard_clock: None,
            i2c: Vec::new(),
            i2c_active: Vec::new(),
            i2s: Vec::new(),
            pdm: Vec::new(),
            samples: Vec::new(),
            ears: Vec::new(),
            i2c_data: Vec::new(),
            i2c_rates: Vec::new(),
            expanding: NONE,
            spi_free: Vec::new(),
            waves: vec![Vec::new(); nets],
            talking: vec![(PinId(NONE), 0); nets],
            moved: Vec::new(),
        }
    }

    pub fn new(spec: &BoardSpec, models: ModelFactory) -> Result<Self, String> {
        let net_ids: HashMap<&str, u32> = spec.nets.iter().enumerate().map(|(i, n)| (n.as_str(), i as u32)).collect();
        let mut core = Core::new();
        core.nets = spec
            .nets
            .iter()
            .map(|name| Net {
                name: name.clone(),
                traced: Level::Floating,
                window: (f64::NEG_INFINITY, f64::INFINITY),
                clocks: false,
                watched: false,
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
                });
                core.pin_info.push(PinInfo {
                    number: pin.number.clone(),
                    name: pin.name.clone(),
                    video: None,
                    listens: None,
                    wants_edges: false,
                    wants_bits: false,
                    survives: None,
                    home: NONE,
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
            let model = models(part);
            core.part_info.push(PartInfo {
                reference: part.reference.clone(),
                model: part.model.clone(),
                external: part.external,
                loose: false,
                pins,
                io_volts: 3.3,
                rails: Vec::new(),
                powered: false,
                ran: false,
                electrical: model.as_ref().is_some_and(|m| m.is_electrical()),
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
        core.solver.build(count, pin_net.clone(), ground);

        let mut supply: Vec<bool> = (0..count as u32).map(|n| Some(n) == ground || is_supply_name(core.net_name(n))).collect();
        for rail in core.part_info.iter().flat_map(|p| &p.rails) {
            for pin in [rail.supply, rail.ground] {
                if let Some(flag) = supply.get_mut(core.net(pin) as usize) {
                    *flag = true;
                }
            }
        }
        let listening: Vec<bool> =
            core.pins.iter().map(|p| p.processor != NONE || self.parts[p.part.0 as usize].is_some()).collect();
        core.paths = Paths::new(std::mem::take(&mut core.joins), &pin_net, &listening, &supply);

        let electrical = core.pins.iter().filter(|p| p.net != NONE && core.part_info[p.part.0 as usize].electrical);
        core.electrical_on = Lists::new(count, electrical.map(|p| (p.net, p.part.0)));
        let rails = core
            .part_info
            .iter()
            .enumerate()
            .flat_map(|(part, info)| info.rails.iter().flat_map(move |r| [(r.supply, part as u32), (r.ground, part as u32)]));
        let rails: Vec<_> = rails.map(|(pin, part)| (core.net(pin), part)).filter(|(net, _)| *net != NONE).collect();
        core.supplied_by = Lists::new(count, rails.iter().copied());
        for net in 0..count as u32 {
            if !core.electrical_on.range(net).is_empty() || !core.supplied_by.range(net).is_empty() {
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
        while let Some((at, part, token)) = self.core.pop_timer(time) {
            self.core.now = self.core.now.max(at);
            self.core.at = self.core.now;
            if part.0 == NONE {
                self.judge_fight(token);
                continue;
            }
            match part {
                CLOCK_TIMERS => self.clock_edge(token),
                EAR_TIMERS => self.ear_due(token as usize),
                PLAY_TIMERS => self.play_due(PinId(token)),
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
            self.settle_one();
        }
        self.core.at = stamp;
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
    /// Absolute maximum ratings of a pin against ground; exceeding them is reported. Processors declare them for every pin
    /// before they first run.
    pub fn limit_volts(&mut self, pin: PinId, min: f64, max: f64) {
        self.core.limit_volts(pin, min, max);
        self.settle();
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
    pub fn volts(&self, pin: PinId) -> Option<f64> {
        self.core.volts(pin)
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
    /// How a person would point at a pin: "U2 pin 13 (SCLK)".
    pub fn pin_label(&self, pin: PinId) -> String {
        self.core.label(pin)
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
        let result = part.set(&mut Ctx { core: &mut self.core, part: PartId(index as u32) }, key, value);
        self.settle();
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
        self.move_plug(part, plugged)?;
        self.settle();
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
    pub fn report<S: Into<Story>>(
        &mut self,
        severity: Severity,
        topic: impl Into<Topic>,
        refs: &[&str],
        story: impl FnOnce() -> S,
    ) {
        self.core.report(severity, topic, refs, story);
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

    /// `settle` after the change of one pin, which seldom moves more than its own wire.
    fn settle_one(&mut self) {
        if self.core.queue.is_empty()
            && let Some(net) = self.core.solver.take_single()
        {
            self.raise_levels(net);
        }
        self.settle();
    }

    /// Carry out queued actions, solve voltages and deliver level changes until the board is quiet.
    pub(crate) fn settle(&mut self) {
        if self.core.queue.is_empty() && !self.core.solver.needs_solving() && self.core.suspects.is_empty() {
            return;
        }
        let mut passes = 0;
        let mut restless: Vec<u32> = Vec::new();
        loop {
            while let Some(command) = self.core.queue.pop_front() {
                self.execute(command);
            }
            if self.core.solver.needs_solving() {
                self.core.solver.solve();
                while let Some(net) = self.core.solver.next_changed() {
                    self.moved.push(net);
                    for part in self.core.electrical_on.of(net) {
                        self.waiting.add(*part);
                    }
                }
            }
            // One at a time, with the voltages brought up to date in between: a diode and a regulator that react to
            // the same outdated voltage would chase each other forever.
            if let Some(part) = self.waiting.next() {
                self.call(part, |part, ctx| part.settle(ctx));
                passes += 1;
                if passes > PASSES_MAX - PASSES_WATCHED && !self.core.queue.is_empty() && !restless.contains(&(part as u32)) {
                    restless.push(part as u32);
                }
                if passes > PASSES_MAX {
                    self.give_up(&restless);
                    return;
                }
                continue;
            }
            // only now: chips must not see half-settled voltages
            if self.moved.is_empty() {
                break;
            }
            self.deliver_moves();
        }
        if !self.core.suspects.is_empty() {
            self.check_suspects();
        }
    }

    fn give_up(&mut self, restless: &[u32]) {
        let names: Vec<String> = restless.iter().map(|p| self.core.part_info[*p as usize].reference.clone()).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        self.core.report(Severity::Error, Kind::Power, &refs, || {
            format!("the supplies do not settle: {} keep switching each other on and off", names.join(", "))
        });
        self.core.queue.clear();
        self.core.solver.abandon();
        while self.waiting.next().is_some() {}
        self.moved.clear();
        self.core.suspects.clear();
    }

    /// Voltages are final for this pass: switch chips on and off, then tell pins about new logic levels.
    fn deliver_moves(&mut self) {
        if self.moved.len() > 1 {
            // Clocks first: data that changes together with its clock is what the next clock takes, not this one.
            self.moved.sort_unstable_by_key(|net| (!self.core.nets[*net as usize].clocks, *net));
            self.moved.dedup();
        }
        for at in 0..self.moved.len() {
            for index in self.core.supplied_by.range(self.moved[at]) {
                self.update_power(self.core.supplied_by.at(index) as usize);
            }
        }
        for at in 0..self.moved.len() {
            self.raise_levels(self.moved[at]);
        }
        self.moved.clear();
    }

    fn update_power(&mut self, index: usize) {
        let info = &self.core.part_info[index];
        let on = info.rails.iter().all(|rail| self.core.rail_ok(rail));
        if on == info.powered {
            return;
        }
        self.core.part_info[index].powered = on;
        self.core.part_info[index].ran |= on;
        self.reset_bits(index);
        if !on {
            for at in 0..self.core.part_info[index].pins.len() {
                let pin = self.core.part_info[index].pins[at];
                self.core.queue.push_back(Command::Release { pin });
            }
        }
        self.call(index, |part, ctx| part.on_power(ctx, on));
        if on && !self.core.clocks.is_empty() {
            self.tell_clocks(index);
        }
    }

    fn raise_levels(&mut self, net: u32) {
        if self.core.trace.on {
            self.core.trace_net(net);
        }
        let volts = self.core.solver.volts[net as usize];
        let (low, high) = self.core.nets[net as usize].window;
        let mut suspect =
            volts < low || volts > high || !self.core.electrical_on.range(net).is_empty() || self.core.solver.is_fought_over(net);
        for index in self.core.solver.net_pins.range(net) {
            let id = self.core.solver.net_pins.at(index);
            let drive = &self.core.solver.drives[id as usize];
            let pin = &mut self.core.pins[id as usize];
            if pin.net != net {
                continue; // of a plug-in that is pulled out
            }
            suspect |= drive.siemens > 0.0 && ((drive.volts - volts) * drive.siemens).abs() > pin.amps_max.min(LOGIC_AMPS);
            let level = level_at(volts, pin.vil_max, pin.vih_min);
            if level == pin.last_level {
                continue;
            }
            pin.last_level = level;
            let (part, processor, on_bus, pin) = (pin.part, pin.processor, Core::on_bus(pin), PinId(id));
            if on_bus {
                self.bus_edge(pin, level);
            }
            if processor != NONE {
                self.core.events[processor as usize].push(PinEvent::Level { at: self.core.at, pin, level });
            } else if self.core.part_info[part.0 as usize].powered {
                self.call(part.0 as usize, |part, ctx| part.on_level(ctx, pin, level));
            }
        }
        if self.core.nets[net as usize].watched {
            self.raise_volts(net);
        }
        if suspect {
            self.core.suspect(net);
        }
    }

    /// The voltage of a net with watched pins moved. Those of the other nets are final too, whether told already or not.
    fn raise_volts(&mut self, net: u32) {
        let volts = self.core.net_volts(net);
        for index in self.core.solver.net_pins.range(net) {
            let id = self.core.solver.net_pins.at(index);
            let Pin { watched, part, net: own, .. } = self.core.pins[id as usize];
            if watched && own == net && self.core.part_info[part.0 as usize].powered {
                self.call(part.0 as usize, |part, ctx| part.on_volts(ctx, PinId(id), volts));
            }
        }
    }

    fn execute(&mut self, command: Command) {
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

/// Parts the fabric handles itself or that have nothing to simulate.
/// Names of the two ends of each resistor in an array.
fn pack_of(part: &PartSpec) -> Vec<(&str, &str)> {
    let end = |name: &str| part.pins.iter().map(|pin| pin.name.as_str()).find(|own| *own == name);
    let far = |first: &str| end(&format!("{}2", first.strip_suffix('1')?)).or_else(|| end("COM"));
    let firsts = part.pins.iter().map(|pin| pin.name.as_str()).filter(|name| name.ends_with(".1"));
    firsts.filter_map(|first| Some((first, far(first)?))).collect()
}

const NEED_NO_MODEL: [&str; 7] = ["Resistor", "ResistorPack", "Ferrite", "Capacitor", "Crystal", "Connector", "TestPoint"];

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
