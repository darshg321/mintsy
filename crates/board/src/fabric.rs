use crate::bus::{I2cLink, SpiLink};
use crate::clock::{CLOCK_TIMERS, Clock};
use crate::part::{Ctx, Part};
use crate::paths::{COUPLING_FARADS, Join, Paths, SERIES_OHMS, joins_by_itself};
use crate::solver::{Edge, Lists, NONE};
use crate::state::{Command, Core, Net, PartInfo, Pin, PinInfo, level_at};
use crate::trace::TraceEvent;
use crate::{BoardSpec, Finding, Level, NetId, Ns, PartId, PartSpec, PinId, SerialByte, SerialPort, Severity, UsbFunction, Wave};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::rc::Rc;

/// Builds the model for a part, or `None` when there is no such model. Supplied by the `parts` crate.
pub type ModelFactory = fn(&PartSpec) -> Option<Box<dyn Part>>;

/// What the board did to the microcontroller's pins since the last `take_mcu_events`.
#[derive(Debug, Clone)]
pub enum McuEvent {
    Level {
        pin: PinId,
        level: Level,
    },
    Serial {
        pin: PinId,
        byte: SerialByte,
    },
    /// A clock that runs by itself started, changed or ended. Ask for its edges with `mcu_want_edges`.
    Clock {
        pin: PinId,
        clock: Option<Clock>,
    },
}

/// The board. The CPU side calls the `mcu_*`, `spi_*` and `i2c_*` methods; everything else is driven by time.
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

impl Fabric {
    pub fn new(spec: &BoardSpec, models: ModelFactory) -> Result<Self, String> {
        let net_ids: HashMap<&str, u32> = spec.nets.iter().enumerate().map(|(i, n)| (n.as_str(), i as u32)).collect();
        let mut core = Core::new();
        core.nets = spec
            .nets
            .iter()
            .map(|name| Net { name: name.clone(), traced: Level::Floating, window: (f64::NEG_INFINITY, f64::INFINITY) })
            .collect();
        let mut parts = Vec::new();
        for (index, part) in spec.parts.iter().enumerate() {
            let id = PartId(index as u32);
            let mut pins = Vec::new();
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
                });
                core.pin_info.push(PinInfo {
                    number: pin.number.clone(),
                    name: pin.name.clone(),
                    video: None,
                    listens: None,
                    wants_edges: false,
                    survives: None,
                });
            }
            let net_of =
                |name: &str| part.pins.iter().position(|p| p.name == name).map_or(NONE, |i| core.pins[pins[i].0 as usize].net);
            if let [a, b] = pins[..] {
                let (a, b) = (core.net(a), core.net(b));
                if part.model == "Capacitor" {
                    core.capacitors.push((a, b, part.param_f64("farads", 0.0)));
                }
                match part.model.as_str() {
                    "Resistor" | "Ferrite" => {
                        let ohms = part.param_f64("ohms", 0.0).max(0.01);
                        core.solver.edges.push(Edge { a, b, siemens: 1.0 / ohms, emf: 0.0, part: id, switched: false });
                        if ohms <= SERIES_OHMS {
                            core.joins.push(Join { a, b, part: id, video_only: false });
                        }
                    }
                    "Capacitor" if part.param_f64("farads", 0.0) >= COUPLING_FARADS => {
                        core.joins.push(Join { a, b, part: id, video_only: true });
                    }
                    _ => {}
                }
            }
            if let Some((a, b)) = joins_by_itself(part)
                && (part.model != "NMosfet" || is_supply_name(core.net_name(net_of("G"))))
            {
                core.joins.push(Join { a: net_of(a), b: net_of(b), part: id, video_only: false });
            }
            if part.model == "Crystal" {
                core.crystals.push((net_of("OSC1"), net_of("OSC2"), part.param_f64("hz", 0.0)));
            }
            let is_mcu = spec.mcu.as_deref() == Some(part.reference.as_str());
            if is_mcu {
                core.mcu = Some(id);
            }
            let model = models(part);
            if model.is_none() && !is_mcu && !NEED_NO_MODEL.contains(&part.model.as_str()) {
                core.report(Severity::Info, "no-model", &[&part.reference], || {
                    format!("{} ({}) has no simulation model; its pins float", part.reference, part.value)
                });
            }
            core.part_info.push(PartInfo {
                reference: part.reference.clone(),
                model: part.model.clone(),
                external: part.external,
                pins,
                io_volts: 3.3,
                rails: Vec::new(),
                powered: false,
                electrical: model.as_ref().is_some_and(|m| m.is_electrical()),
            });
            parts.push(model);
        }
        let mut fabric = Self {
            core,
            parts,
            name: spec.name.clone(),
            spi: Vec::new(),
            spi_on: Lists::default(),
            spi_unheard: 0,
            spi_unheard_clock: None,
            i2c: Vec::new(),
            i2c_active: Vec::new(),
            waves: vec![Vec::new(); spec.nets.len()],
            talking: vec![(PinId(NONE), 0); spec.nets.len()],
            moved: Vec::new(),
            waiting: Waiting { flags: vec![false; spec.parts.len()], ..Waiting::default() },
        };
        for index in 0..fabric.parts.len() {
            fabric.call(index, |part, ctx| part.start(ctx));
        }
        fabric.connect();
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
            core.pins.iter().map(|p| Some(p.part) == core.mcu || self.parts[p.part.0 as usize].is_some()).collect();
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
        core.set_windows();

        for (index, part) in self.parts.iter_mut().enumerate() {
            let Some(part) = part else { continue };
            if let Some(target) = part.spi() {
                let link = SpiLink::new(index as u32, target.pins(), &self.core);
                self.core.pins[link.select.0 as usize].selects = self.spi.len() as u32;
                self.spi.push(link);
            }
            if let Some(target) = part.i2c() {
                self.i2c.push(I2cLink::new(index as u32, target.pins(), &self.core));
            }
        }
        let clocks = self.spi.iter().enumerate().filter(|(_, l)| l.clock != NONE).map(|(i, l)| (l.clock, i as u32));
        self.spi_on = Lists::new(count, clocks);
    }

    // ---- time ------------------------------------------------------------------------------------------
    pub fn now(&self) -> Ns {
        self.core.now
    }
    /// When the board next needs attention. The CPU may run freely until then.
    pub fn next_event(&self) -> Option<Ns> {
        self.core.next_timer()
    }
    /// Move the board clock forward, firing part timers in order.
    pub fn advance_to(&mut self, time: Ns) {
        while let Some((at, part, token)) = self.core.pop_timer(time) {
            self.core.now = self.core.now.max(at);
            if part.0 == NONE {
                self.judge_fight(token);
                continue;
            }
            if part == CLOCK_TIMERS {
                self.clock_edge(token);
                self.settle();
                continue;
            }
            self.call(part.0 as usize, |p, ctx| p.on_timer(ctx, token));
            self.settle();
        }
        self.core.now = self.core.now.max(time);
    }

    // ---- microcontroller side ----------------------------------------------------------------------------
    /// First MCU pin with this name ("PA5", "BOOT0", "NRST").
    pub fn mcu_pin(&self, name: &str) -> Option<PinId> {
        self.core.find_pin(self.core.mcu?, name)
    }
    pub fn mcu_drive(&mut self, pin: PinId, volts: f64, ohms: f64) {
        self.end_clock(pin);
        if self.core.drive(pin, volts, ohms) {
            self.settle();
        }
    }
    pub fn mcu_release(&mut self, pin: PinId) {
        self.end_clock(pin);
        if self.core.release(pin) {
            self.settle();
        }
    }
    pub fn mcu_send_serial(&mut self, pin: PinId, byte: SerialByte) {
        self.core.queue.push_back(Command::Serial { pin, byte });
        self.settle();
    }
    pub fn mcu_send_wave(&mut self, pin: PinId, wave: Wave) {
        self.core.queue.push_back(Command::Wave { pin, wave: Rc::new(wave) });
        self.settle();
    }
    /// Absolute maximum ratings of an MCU pin. Without this, supply pins take 4 V and the rest 5.5 V.
    pub fn mcu_limit_volts(&mut self, pin: PinId, min: f64, max: f64) {
        self.core.limit_volts(pin, min, max);
        self.settle();
    }
    pub fn take_mcu_events(&mut self) -> Vec<McuEvent> {
        std::mem::take(&mut self.core.mcu_events)
    }
    pub fn has_mcu_events(&self) -> bool {
        !self.core.mcu_events.is_empty()
    }
    /// `take_mcu_events` without allocating: clears `buffer`, fills it and keeps its old storage for next time.
    pub fn swap_mcu_events(&mut self, buffer: &mut Vec<McuEvent>) {
        buffer.clear();
        std::mem::swap(buffer, &mut self.core.mcu_events);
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
    /// Frequency of the crystal between this pin and another pin of the same chip, `None` if it cannot start.
    pub fn crystal_hz(&self, pin: PinId) -> Option<f64> {
        self.core.crystal_hz(pin)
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
        let index =
            self.core.part_info.iter().position(|p| p.reference == reference).ok_or_else(|| format!("no part {reference}"))?;
        let part = self.parts[index].as_mut().ok_or_else(|| format!("{reference} has no model"))?;
        let result = part.set(&mut Ctx { core: &mut self.core, part: PartId(index as u32) }, key, value);
        self.settle();
        result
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
        let index = self.core.part_info.iter().position(|p| p.reference == reference)?;
        let result = action(self.parts[index].as_mut()?.as_mut())?;
        self.call(index, |part, ctx| part.on_usb(ctx));
        self.settle();
        Some(result)
    }
    pub fn report(&mut self, severity: Severity, code: &'static str, refs: &[&str], message: impl FnOnce() -> String) {
        self.core.report(severity, code, refs, message);
    }
    pub fn findings(&self) -> &[Finding] {
        &self.core.findings
    }
    /// `{name, time_ns, nets: {name: {volts}}, parts: {ref: {model, powered, state}}, findings: [...]}`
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
                (
                    info.reference.clone(),
                    json!({ "model": info.model, "external": info.external, "powered": info.powered, "state": state }),
                )
            })
            .collect();
        json!({ "name": self.name, "time_ns": core.now, "nets": nets, "parts": parts, "findings": core.findings })
    }

    // ---- internals -----------------------------------------------------------------------------------------
    pub(crate) fn call(&mut self, index: usize, action: impl FnOnce(&mut dyn Part, &mut Ctx)) {
        if let Some(part) = self.parts[index].as_mut() {
            action(part.as_mut(), &mut Ctx { core: &mut self.core, part: PartId(index as u32) });
        }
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
        self.core.report(Severity::Error, "unstable", &refs, || {
            format!("the board does not settle: {} keep switching each other on and off", names.join(", "))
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
            self.moved.sort_unstable();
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
        if !on {
            for at in 0..self.core.part_info[index].pins.len() {
                let pin = self.core.part_info[index].pins[at];
                self.core.queue.push_back(Command::Release { pin });
            }
        }
        self.call(index, |part, ctx| part.on_power(ctx, on));
    }

    fn raise_levels(&mut self, net: u32) {
        if self.core.trace.on {
            self.core.trace_net(net);
        }
        let volts = self.core.solver.volts[net as usize];
        let (low, high) = self.core.nets[net as usize].window;
        let mut suspect = volts < low || volts > high || !self.core.electrical_on.range(net).is_empty();
        for index in self.core.solver.net_pins.range(net) {
            let id = self.core.solver.net_pins.at(index);
            let drive = &self.core.solver.drives[id as usize];
            let pin = &mut self.core.pins[id as usize];
            suspect |= drive.siemens > 0.0 && ((drive.volts - volts) * drive.siemens).abs() > pin.amps_max.min(LOGIC_AMPS);
            let level = level_at(volts, pin.vil_max, pin.vih_min);
            if level == pin.last_level {
                continue;
            }
            pin.last_level = level;
            let (part, selects, pin) = (pin.part, pin.selects, PinId(id));
            if Some(part) == self.core.mcu {
                self.core.mcu_events.push(McuEvent::Level { pin, level });
            } else if self.core.part_info[part.0 as usize].powered {
                if selects != NONE {
                    self.select_spi(selects as usize, level);
                }
                self.call(part.0 as usize, |part, ctx| part.on_level(ctx, pin, level));
            }
        }
        if suspect {
            self.core.suspect(net);
        }
    }

    fn execute(&mut self, command: Command) {
        match command {
            Command::Drive { pin, volts, ohms } => {
                self.core.drive(pin, volts, ohms);
                self.end_clock(pin);
            }
            Command::Release { pin } => {
                self.core.release(pin);
                self.end_clock(pin);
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
            Command::WantEdges { pin, on } => self.want_edges(pin, on),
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
const NEED_NO_MODEL: [&str; 6] = ["Resistor", "Ferrite", "Capacitor", "Crystal", "Connector", "TestPoint"];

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
