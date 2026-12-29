//! State shared by the fabric and the part callbacks: everything except the part models themselves, so that a
//! model can be called while it holds `&mut Core`.
use crate::clock::{Clock, Running};
use crate::ears::Ear;
use crate::over::{Habit, Hand, Life};
use crate::paths::{Join, Paths};
use crate::play::Play;
use crate::probe::Probes;
use crate::solver::{Drive, Lists, Mover, NONE, Solver};
use crate::trace::{Trace, TraceEvent};
use crate::transfer::Timing;
use crate::wires::Wires;
use crate::{
    Finding, Kind, Level, NetId, Ns, PartId, PinEvent, PinId, SerialByte, Severity, Sound, Story, Stream, UsbPacket, VideoSignal,
    Wave,
};
use std::cmp::Reverse;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::rc::Rc;

pub(crate) enum Command {
    Drive { pin: PinId, volts: f64, ohms: f64 },
    Release { pin: PinId },
    Load { pin: PinId, amps: f64 },
    Inject { pin: PinId, amps: f64 },
    Branch { edge: u32, state: Option<(f64, f64)> },
    Serial { pin: PinId, byte: SerialByte },
    Wave { pin: PinId, wave: Rc<Wave> },
    Stream { pin: PinId, bits: Rc<Stream> },
    TakeStream { pin: PinId, on: bool },
    Clock { pin: PinId, volts: f64, clock: Clock },
    WantEdges { pin: PinId, on: bool },
    WantBits { pin: PinId, on: bool },
    Spi { part: PartId, wires: [Option<PinId>; 3], value: u8, hz: u32, mode: u8 },
    Video { pin: PinId, signal: Option<VideoSignal> },
    Sound { pin: PinId, sound: Sound },
    UsbPacket { lines: [PinId; 2], packet: UsbPacket },
    UsbReset { lines: [PinId; 2] },
}

pub(crate) struct Net {
    pub name: String,
    /// Last level written to the trace.
    pub traced: Level,
    /// Voltages every pin on the net survives.
    pub window: (f64, f64),
    /// An SPI or I2C chip has its clock here.
    pub clocks: bool,
    /// A pin on it is watched for its voltage.
    pub watched: bool,
    /// It never comes to rest, so nobody hears of its changes for a while.
    pub left_alone: bool,
    /// An oscilloscope has a probe on it.
    pub probed: bool,
    /// Whose edges arrive here as if the wire were ideal: a pin that lets go, and one that drives. See `wires.rs`.
    pub calm: [Mover; 2],
}

pub(crate) struct Pin {
    /// `NONE` when nothing is soldered to the pad.
    pub net: u32,
    pub part: PartId,
    pub last_level: Level,
    pub vil_max: f64,
    pub vih_min: f64,
    /// More current than this through the pin's own driver is a fault.
    pub amps_max: f64,
    /// Index into the fabric's SPI links when this is a chip select, else `NONE`.
    pub selects: u32,
    /// Index into the fabric's SPI or I2C links when this is a clock or data pin of one, else `NONE`.
    pub spi_clock: u32,
    pub i2c: u32,
    /// Index into `Core::ears` when a UART receives at this pin, else `NONE`.
    pub ear: u32,
    /// Index of the processor this pin belongs to, `NONE` for all other parts.
    pub processor: u32,
    /// The part wants to hear about the voltage, not only about the level.
    pub watched: bool,
    /// The voltage here is nothing for `settle`, though the part is an electrical one.
    pub logic_only: bool,
    /// The part accounts for the current of this output itself.
    pub own_source: bool,
    /// The last edge has not arrived yet: it still sees `last_level`.
    pub late: bool,
}

/// The parts of a pin that are only read on slow paths.
pub(crate) struct PinInfo {
    pub number: String,
    pub name: String,
    pub video: Option<VideoSignal>,
    /// Baud rate and polarity the receiver behind the pin is set to.
    pub listens: Option<(u32, bool)>,
    /// Everything on the wire arrives edge by edge: clocks, characters, bursts, SPI and I2C bytes.
    pub wants_edges: bool,
    /// SPI and I2C bytes do.
    pub wants_bits: bool,
    /// The bits of a fast link arrive in pieces.
    pub takes_stream: bool,
    /// Absolute maximum ratings, when known.
    pub survives: Option<(f64, f64)>,
    /// The net it belongs to, while the plug-in it is a contact of is pulled out.
    pub home: u32,
    /// Seconds its output needs from 0 to 100 %, 0 when nobody said.
    pub rise: f64,
}

impl PinInfo {
    pub fn hears_bits(&self) -> bool {
        self.wants_edges || self.wants_bits
    }
}

pub(crate) struct PartInfo {
    pub reference: String,
    pub model: String,
    pub external: bool,
    /// A plug-in that is pulled out. Its pins are on no net then.
    pub loose: bool,
    pub pins: Vec<PinId>,
    pub io_volts: f64,
    pub rails: Vec<Rail>,
    /// Where its signal pins get what they drive high, if it said so.
    pub io_supply: Option<PinId>,
    /// Supply current that its entry names, in amperes, for a chip that always takes about the same.
    pub draws: Vec<(PinId, f64)>,
    pub powered: bool,
    /// It has had its supply at some time, so somebody may have switched it off on purpose.
    pub ran: bool,
    /// And it has lost it again.
    pub lost: bool,
    /// Since when it is on.
    pub life: Life,
    /// Somebody has pulled this plug out.
    pub out: bool,
    /// A computer writes its program now, and how often one has done so.
    pub loads: bool,
    pub loaded: u32,
    pub electrical: bool,
    pub timing: Timing,
    /// The fastest I2C clock that its entry names, in hertz.
    pub i2c_max_hz: Option<f64>,
}

#[derive(Clone, Copy)]
pub(crate) struct Rail {
    pub supply: PinId,
    pub ground: PinId,
    pub min: f64,
    pub max: f64,
}

pub(crate) struct Core {
    /// The board clock. Never goes back.
    pub now: Ns,
    /// Time of what is being done to the board. Earlier than `now` while a processor catches up with another one that
    /// had its turn first.
    pub at: Ns,
    pub part_info: Vec<PartInfo>,
    pub queue: VecDeque<Command>,
    pub nets: Vec<Net>,
    pub pins: Vec<Pin>,
    pub pin_info: Vec<PinInfo>,
    pub solver: Solver,
    pub paths: Paths,
    /// Parts that pass on power between a source and each net, as of the last look for causes.
    pub depths: Vec<u32>,
    /// Since when each net leaves parts without the supply they need.
    pub lacking: Vec<Option<Ns>>,
    /// Parts that do nothing here, though they do on the real board.
    pub unknown: Vec<crate::unknown::Unknown>,
    /// Capacitors that data sheets ask for, until they have been looked at.
    pub asked: Vec<crate::needs::Asked>,
    /// Who needs a supply without saying so, sorted by net.
    pub takers: Vec<crate::takers::Taker>,
    /// I2C buses whose pull-ups have been looked at: the lines, the speed, and what pulled each of them then.
    pub judged_pulls: Vec<([PinId; 2], u32, [Mover; 2])>,
    /// Collected until all parts have started, then built into `paths`.
    pub joins: Vec<Join>,
    /// Parts to call when a net moves: those with `settle`, and those supplied from it.
    pub electrical_on: Lists,
    pub supplied_by: Lists,
    /// Capacitors on signal wires (`charge.rs`), and where the wires that have one want to be without it (NaN: nowhere).
    pub charges_on: Lists,
    pub aims: BTreeMap<u32, f64>,
    /// Those that have just taken on the voltage of a strong driver.
    pub hasty: Vec<u32>,
    /// Crystals: the two electrode nets and the frequency.
    pub crystals: Vec<(u32, u32, f64)>,
    /// Capacitors: both nets and farads.
    pub capacitors: Vec<(u32, u32, f64)>,
    timers: BinaryHeap<Reverse<(Ns, u64, PartId, u32)>>,
    timer_sequence: u64,
    pub findings: Vec<Finding>,
    /// For each finding the nets of the single pins it is about.
    pub found_at: Vec<Vec<u32>>,
    /// And how it shows itself.
    pub habits: Vec<Habit>,
    pub hand: Hand,
    /// By `finding_key`, so that counting a repeat allocates nothing.
    finding_index: BTreeMap<u64, usize>,
    /// Nets to look at for electrical abuse once everything has settled.
    pub suspects: Vec<u32>,
    /// Electrical parts with a change of current that was too small to pass on at once.
    pub later: Vec<u32>,
    /// How often each has reacted since small changes count.
    pub reactions: Vec<u32>,
    /// Nets whose fight between outputs is looked at again before it is reported.
    pub fights: Vec<u32>,
    /// Nets that something weak has taken beyond a rating, and whether that has been looked at a second time.
    pub strays: Vec<(u32, bool)>,
    /// Which addresses have answered on each I2C bus.
    pub i2c_buses: Vec<crate::silence::Bus>,
    /// The chips that run programs, and what their pins have heard.
    pub processors: Vec<PartId>,
    pub events: Vec<Vec<PinEvent>>,
    /// Clocks that run right now, and the last timer token given to one.
    pub clocks: Vec<Running>,
    pub clock_token: u32,
    /// Pins that want edges or bits. And how many there are on each signal, and among them of parts that run no program.
    pub edge_pins: u32,
    pub edge_pins_on: Vec<[u32; 2]>,
    pub ears: Vec<Ear>,
    pub plays: Vec<Play>,
    pub trace: Trace,
    pub probes: Probes,
    pub wires: Wires,
}

pub(crate) fn level_at(volts: f64, vil_max: f64, vih_min: f64) -> Level {
    // NaN (floating) fails both comparisons
    if volts <= vil_max {
        Level::Low
    } else if volts >= vih_min {
        Level::High
    } else {
        Level::Floating
    }
}

/// "3.30 V" or "floating".
pub(crate) fn show_volts(volts: Option<f64>) -> String {
    volts.map_or_else(|| "floating".into(), |v| format!("{v:.2} V"))
}
pub(crate) fn show_amps(amps: f64) -> String {
    let amps = amps.abs();
    if amps >= 1.0 { format!("{amps:.1} A") } else { format!("{:.0} mA", amps * 1e3) }
}

/// What a finding is known by. Programs repeat a mistake with every byte, so this has to be quick (FNV-1a).
pub(crate) fn finding_key(kind: Kind, refs: &[&str]) -> u64 {
    let add = |sum: u64, byte: u8| (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3);
    let start = add(0xCBF2_9CE4_8422_2325, kind as u8);
    refs.iter().fold(start, |sum, name| name.bytes().fold(add(sum, 0xFF), add))
}

impl Core {
    pub fn new() -> Self {
        Self {
            now: 0,
            at: 0,
            part_info: Vec::new(),
            queue: VecDeque::new(),
            nets: Vec::new(),
            pins: Vec::new(),
            pin_info: Vec::new(),
            solver: Solver::default(),
            paths: Paths::default(),
            depths: Vec::new(),
            lacking: Vec::new(),
            unknown: Vec::new(),
            asked: Vec::new(),
            takers: Vec::new(),
            judged_pulls: Vec::new(),
            joins: Vec::new(),
            electrical_on: Lists::default(),
            supplied_by: Lists::default(),
            charges_on: Lists::default(),
            aims: BTreeMap::new(),
            hasty: Vec::new(),
            crystals: Vec::new(),
            capacitors: Vec::new(),
            timers: BinaryHeap::new(),
            timer_sequence: 0,
            findings: Vec::new(),
            found_at: Vec::new(),
            habits: Vec::new(),
            hand: Hand::default(),
            finding_index: BTreeMap::new(),
            suspects: Vec::new(),
            later: Vec::new(),
            reactions: Vec::new(),
            fights: Vec::new(),
            strays: Vec::new(),
            i2c_buses: Vec::new(),
            processors: Vec::new(),
            events: Vec::new(),
            clocks: Vec::new(),
            clock_token: 0,
            edge_pins: 0,
            edge_pins_on: Vec::new(),
            ears: Vec::new(),
            plays: Vec::new(),
            trace: Trace::default(),
            probes: Probes::default(),
            wires: Wires::default(),
        }
    }

    // ---- lookups -------------------------------------------------------------------------------------------
    pub fn find_pin(&self, part: PartId, name: &str) -> Option<PinId> {
        self.pins_named(part, name).next()
    }
    pub fn pins_named<'a>(&'a self, part: PartId, name: &'a str) -> impl Iterator<Item = PinId> + 'a {
        self.part_info[part.0 as usize].pins.iter().copied().filter(move |p| self.pin_info[p.0 as usize].name == name)
    }
    /// Index of the event queue of a processor.
    pub fn queue_of(&self, processor: PartId) -> Option<usize> {
        self.processors.iter().position(|p| *p == processor)
    }
    pub fn events_of(&mut self, processor: PartId) -> Option<&mut Vec<PinEvent>> {
        self.queue_of(processor).map(|queue| &mut self.events[queue])
    }
    /// The pin is part of a bus or has a UART behind it, so its edges mean something to the fabric.
    pub fn on_bus(pin: &Pin) -> bool {
        pin.selects & pin.spi_clock & pin.i2c & pin.ear != NONE
    }
    pub fn net(&self, pin: PinId) -> u32 {
        self.pins[pin.0 as usize].net
    }
    /// The signal a pin is part of: its net and those joined to it by small resistors. `NONE` if unconnected.
    pub fn signal(&self, pin: PinId) -> u32 {
        self.paths.signal_of(self.net(pin))
    }
    /// The net that a pin is soldered to, also while the plug that it is a contact of is pulled out.
    pub fn home(&self, pin: PinId) -> u32 {
        let net = self.net(pin);
        if net == NONE { self.pin_info[pin.0 as usize].home } else { net }
    }
    pub fn info(&self, pin: PinId) -> &PartInfo {
        &self.part_info[self.pins[pin.0 as usize].part.0 as usize]
    }
    pub fn volts(&self, pin: PinId) -> Option<f64> {
        self.net_volts(self.net(pin))
    }
    pub fn net_volts(&self, net: u32) -> Option<f64> {
        self.solver.volts.get(net as usize).copied().filter(|v| !v.is_nan())
    }
    pub fn level(&self, pin: PinId) -> Level {
        let pin = &self.pins[pin.0 as usize];
        if pin.late {
            return pin.last_level;
        }
        let volts = self.solver.volts.get(pin.net as usize).copied().unwrap_or(f64::NAN);
        level_at(volts, pin.vil_max, pin.vih_min)
    }
    /// New input thresholds. What the pin reads now becomes its old level, unless a change is still on its way to
    /// the part: that one is delivered as usual.
    pub fn set_thresholds(&mut self, pin: PinId, vil_max: f64, vih_min: f64) {
        let before = self.level(pin);
        let entry = &mut self.pins[pin.0 as usize];
        (entry.vil_max, entry.vih_min) = (vil_max, vih_min);
        if entry.last_level == before {
            self.pins[pin.0 as usize].last_level = self.level(pin);
        }
    }
    pub fn idle_byte(&self, pin: Option<PinId>) -> u8 {
        if pin.is_some_and(|p| self.level(p) == Level::Low) { 0x00 } else { 0xFF }
    }

    pub fn net_name(&self, net: u32) -> &str {
        self.nets.get(net as usize).map_or("unconnected", |n| &n.name)
    }
    pub fn reference(&self, pin: PinId) -> &str {
        &self.info(pin).reference
    }
    /// How a person would point at the pin: "U2 pin 13 (SCLK)", "J1 pin 2", "ESC1.M1" for a wire of a plug-in.
    pub fn label(&self, pin: PinId) -> String {
        let (part, pin) = (self.info(pin), &self.pin_info[pin.0 as usize]);
        if part.external {
            format!("{}.{}", part.reference, pin.name)
        } else if pin.name == pin.number || pin.name.is_empty() {
            format!("{} pin {}", part.reference, pin.number)
        } else {
            format!("{} pin {} ({})", part.reference, pin.number, pin.name)
        }
    }
    pub fn rail_ok(&self, rail: &Rail) -> bool {
        let (Some(supply), Some(ground)) = (self.volts(rail.supply), self.volts(rail.ground)) else { return false };
        (rail.min..=rail.max).contains(&(supply + self.dip(rail.supply) - ground))
    }

    // ---- actions -------------------------------------------------------------------------------------------
    pub fn drive(&mut self, pin: PinId, volts: f64, ohms: f64) -> bool {
        let index = pin.0 as usize;
        let Drive { volts, siemens, .. } = Self::source(volts, ohms);
        self.solver.set_drive(index, Drive { volts, siemens, ..self.solver.drives[index] })
    }
    pub fn source(volts: f64, ohms: f64) -> Drive {
        Drive { volts, siemens: 1.0 / ohms.max(1e-3), ..Drive::default() }
    }
    pub fn release(&mut self, pin: PinId) -> bool {
        self.solver.set_drive(pin.0 as usize, Drive::default())
    }
    pub fn load(&mut self, pin: PinId, amps: f64) {
        if self.wires.is_on() {
            self.rail_load(pin, amps.max(0.0));
        }
        let load = self.volts(pin).map_or(0.0, |v| amps.max(0.0) / v.abs().max(0.5));
        let drive = Drive { load, ..self.solver.drives[pin.0 as usize] };
        self.solver.set_drive(pin.0 as usize, drive);
    }
    pub fn inject(&mut self, pin: PinId, amps: f64) {
        self.solver.set_drive(pin.0 as usize, Drive { amps, ..Drive::default() });
    }

    // ---- timers --------------------------------------------------------------------------------------------
    pub fn next_timer(&self) -> Option<Ns> {
        self.timers.peek().map(|Reverse((at, ..))| *at)
    }
    pub fn pop_timer(&mut self, until: Ns) -> Option<(Ns, PartId, u32)> {
        if self.next_timer()? > until {
            return None;
        }
        self.timers.pop().map(|Reverse((at, _, part, token))| (at, part, token))
    }
    pub fn schedule(&mut self, at: Ns, part: PartId, token: u32) {
        self.timer_sequence += 1;
        self.timers.push(Reverse((at, self.timer_sequence, part, token)));
    }
    pub fn cancel(&mut self, part: PartId, token: u32) {
        self.timers.retain(|Reverse((_, _, p, t))| *p != part || *t != token);
    }

    // ---- findings and trace ----------------------------------------------------------------------------------
    /// One finding for each kind and `refs`. Names of parts, nets and pins among them say where it is; any other word only tells apart what is
    /// wrong there, and keeps two troubles of one part from hiding each other.
    pub fn report<S: Into<Story>>(&mut self, severity: Severity, kind: Kind, refs: &[&str], story: impl FnOnce() -> S) {
        // right before a change only what is known already is asked for: two outputs that meet for a moment are no finding
        if self.known(severity, kind, refs) || self.hand.before && self.index_of(kind, refs).is_none() {
            return;
        }
        let finding = self.finding(severity, kind, refs, story().into());
        let pins = self.nets_at_pins(refs);
        match self.finding_index.entry(finding_key(kind, refs)) {
            // it got worse, or is told anew
            Entry::Occupied(entry) => {
                let index = *entry.get();
                self.note_again(index);
                let old = &mut self.findings[index];
                *old = Finding { first_ns: old.first_ns, count: old.count, ..finding };
            }
            Entry::Vacant(entry) => {
                entry.insert(self.findings.len());
                self.note_first(&finding, self.now == 0 && !self.hand.asking);
                self.findings.push(finding);
                self.found_at.push(pins);
            }
        }
        self.find_causes();
    }
    /// The same was reported before and only has to be counted. Spares making a long story.
    pub fn known(&mut self, severity: Severity, kind: Kind, refs: &[&str]) -> bool {
        self.known_by(severity, finding_key(kind, refs))
    }
    pub(crate) fn known_by(&mut self, severity: Severity, key: u64) -> bool {
        let is_same = |index: &usize| {
            let old = &self.findings[*index];
            old.severity >= severity && old.is_open() && !self.is_from_before(*index)
        };
        match self.finding_index.get(&key).copied().filter(is_same) {
            Some(index) => self.note_again(index),
            // after a change it is told anew: what stands in it may be another thing now
            None => return false,
        }
        true
    }
    pub(crate) fn index_of(&self, kind: Kind, refs: &[&str]) -> Option<usize> {
        self.finding_index.get(&finding_key(kind, refs)).copied()
    }
    pub fn trace_net(&mut self, net: u32) {
        let Some(entry) = self.nets.get_mut(net as usize) else { return };
        let level = level_at(self.solver.volts[net as usize], 0.8, 2.0);
        if std::mem::replace(&mut entry.traced, level) != level {
            self.trace.push(TraceEvent::Level { ns: self.now, net: NetId(net), level });
        }
    }

    /// Goes through all pins, because `start` runs before the lists per net are made.
    pub fn behind(&self, pin: PinId, model: &str, from: &str, to: &str) -> Option<PinId> {
        let net = self.net(pin);
        let near = self.pins.iter().zip(&self.pin_info).filter(|(p, info)| p.net == net && net != NONE && info.name == from);
        let mut parts = near.map(|(p, _)| p.part).filter(|part| self.part_info[part.0 as usize].model == model);
        parts.find_map(|part| self.find_pin(part, to)).filter(|pin| self.net(*pin) != NONE)
    }

    pub fn capacitance_to_ground(&self, pin: PinId) -> f64 {
        let net = self.net(pin);
        if net == NONE || self.solver.is_ground(net) {
            return 0.0;
        }
        let to_ground =
            |(a, b, _): &&(u32, u32, f64)| (*a == net && self.solver.is_ground(*b)) || (*b == net && self.solver.is_ground(*a));
        self.capacitors.iter().filter(to_ground).map(|(.., farads)| farads).sum()
    }
    /// Also behind the resistor that many designs have at the output of the amplifier, to spare the crystal.
    pub fn crystal_hz(&self, pin: PinId) -> Option<f64> {
        self.own_crystal_hz(pin).or_else(|| self.clock_at(pin).map(crate::Clock::hz))
    }
    fn own_crystal_hz(&self, pin: PinId) -> Option<f64> {
        let wire = self.signal(pin);
        let part = self.pins[pin.0 as usize].part;
        self.crystals.iter().find_map(|(a, b, hz)| {
            let far = match wire {
                NONE => return None,
                n if n == self.paths.signal_of(*a) => self.paths.signal_of(*b),
                n if n == self.paths.signal_of(*b) => self.paths.signal_of(*a),
                _ => return None,
            };
            // it only oscillates if the chip's amplifier sees both electrodes
            let returns = self.paths.signal_pins.of(far).iter().any(|p| *p != pin.0 && self.pins[*p as usize].part == part);
            (far != wire && returns && *hz > 0.0).then_some(*hz)
        })
    }
}
