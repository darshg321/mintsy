//! Edges as they arrive: late, more than once, or on a wire where nobody sent them. What a pin does to the pins around it is the same
//! for every edge, so it is worked out once from the copper and kept. A net where nothing of it can be seen costs one comparison for
//! each edge.
use crate::copper::{Copper, Curve, Input, Reply, Source};
use crate::finding::Story;
use crate::solver::{Mover, NONE};
use crate::state::Core;
use crate::transfer::Transfers;
use crate::{Fabric, Kind, Level, Ns, PartId, PinEvent, PinId, Severity};
use std::rc::Rc;

/// Owner of the timers that deliver late edges; the token is the pin.
pub(crate) const WIRE_TIMERS: PartId = PartId(u32::MAX - 4);
/// Edges that come later than this get a timer. The others are told at once and carry their time.
const SOON: Ns = 5;
/// Resistance of a pin that is taken to hold a wire when nothing better is known: a usual output.
pub(crate) const USUAL_OHMS: f64 = 30.0;
/// Weaker than any output: pull resistors.
const WEAK: f64 = 1.0 / 500.0;
/// An overshoot of a few nanoseconds does not destroy an input whose rating is for steady voltages: data sheets of memory chips allow
/// 2 V beyond the supply for less than 20 ns (W25Q128JV, section 9.1, "Transient Voltage on any Pin"). Taken for all.
const SHORT: f64 = 20e-9;
const SHORT_VOLTS: f64 = 2.0;

/// Different drivers and strengths that are looked at on one wire. A pin whose resistance changes all the time makes no edges.
const DRIVERS: usize = 32;

/// The circuit's knowledge of its copper.
#[derive(Default)]
pub(crate) struct Wires {
    copper: Option<Box<dyn Copper>>,
    ways: Vec<Way>,
    /// Indices of `ways` for each signal.
    of: Vec<Vec<u32>>,
    late: Vec<Late>,
    pub transfers: Transfers,
}

/// What the edges of one pin do, driven with a certain strength or let go.
struct Way {
    mover: Mover,
    /// When the wire goes up, and when it goes down.
    up: Course,
    down: Course,
    reply: Rc<Reply>,
    /// Volts of a high level.
    high: f64,
}

#[derive(Default)]
struct Course {
    bent: Vec<Bent>,
    hits: Vec<Hit>,
}

/// An edge that arrives late or more than once.
struct Bent {
    pin: u32,
    delay: Ns,
    /// Further changes after the edge.
    echoes: Vec<(Ns, bool)>,
    told: bool,
}

/// A neighbour that sees something.
struct Hit {
    pin: u32,
    /// What it sees while its wire rests low or high, and is held by an output (first) or only by a resistor.
    held: [Vec<(Ns, bool)>; 2],
    free: [Vec<(Ns, bool)>; 2],
    told: bool,
}

struct Late {
    pin: u32,
    due: Ns,
    level: Level,
}

/// Times in whole nanoseconds after the edge, as the ideal one happens in the middle of its rise.
fn after(changes: &[(f64, bool)], rise: f64) -> Vec<(Ns, bool)> {
    changes.iter().map(|(at, high)| (((at - rise / 2.0) * 1e9).round().max(0.0) as Ns, *high)).collect()
}

impl Wires {
    pub fn is_on(&self) -> bool {
        self.copper.is_some()
    }
}

impl Core {
    /// What the last edge on this net does, `NONE` if nobody can tell it from an ideal one.
    pub fn way_of(&mut self, net: u32) -> u32 {
        let Some(mover) = self.solver.mover_of(net) else { return NONE };
        if self.nets[net as usize].calm[usize::from(mover.siemens > 0.0)] == mover {
            return NONE;
        }
        self.find_way(net, mover)
    }
    fn find_way(&mut self, net: u32, mover: Mover) -> u32 {
        let index = self.kept_way(net, mover);
        let way = index.and_then(|index| self.wires.ways.get(index as usize));
        if way.is_none_or(Way::is_calm) {
            self.nets[net as usize].calm[usize::from(mover.siemens > 0.0)] = mover;
            return NONE;
        }
        index.unwrap_or(NONE)
    }
    /// The answer to the edges of this pin, from the shelf or fresh.
    fn kept_way(&mut self, net: u32, mover: Mover) -> Option<u32> {
        let signal = self.paths.signal_of(net);
        let shelf = self.wires.of.get(signal as usize)?;
        if let Some(index) = shelf.iter().find(|index| self.wires.ways[**index as usize].mover == mover) {
            return Some(*index);
        }
        if shelf.len() >= DRIVERS {
            return None;
        }
        let way = self.work_out(signal, mover)?;
        let index = self.wires.ways.len() as u32;
        self.wires.ways.push(way);
        self.wires.of[signal as usize].push(index);
        self.check_overshoot(index);
        Some(index)
    }
    /// The answer to edges of an output, for somebody who knows that there are some.
    pub fn output_reply(&mut self, pin: PinId) -> Option<(Rc<Reply>, f64)> {
        let siemens = Some(self.solver.drives[pin.0 as usize].siemens).filter(|siemens| *siemens > 0.0);
        let mover = Mover { pin: pin.0, siemens: siemens.unwrap_or(1.0 / USUAL_OHMS) as f32 };
        let index = self.kept_way(self.net(pin), mover)?;
        let way = &self.wires.ways[index as usize];
        Some((way.reply.clone(), way.high))
    }
    /// The same after an open-drain output has let go of its wire.
    pub fn pull_reply(&mut self, pin: PinId) -> Option<(Rc<Reply>, f64)> {
        let index = self.kept_way(self.net(pin), Mover { pin: pin.0, siemens: 0.0 })?;
        let way = &self.wires.ways[index as usize];
        Some((way.reply.clone(), way.high))
    }

    /// Everything that holds a net now: pins, and resistors and other parts that lead somewhere else.
    fn holds(&self, signal: u32) -> Vec<(PinId, f64)> {
        let mut found = Vec::new();
        for net in (0..self.nets.len() as u32).filter(|net| self.paths.signal_of(*net) == signal) {
            let pins = self.solver.net_pins.of(net).iter().map(|pin| (PinId(*pin), self.solver.drives[*pin as usize].siemens));
            found.extend(pins.filter(|(_, siemens)| *siemens > 0.0));
            for edge in self.solver.net_edges.of(net) {
                let edge = self.solver.edges[*edge as usize];
                let far = if edge.a == net { edge.b } else { edge.a };
                if edge.siemens > 0.0 && self.paths.signal_of(far) != signal {
                    let pins = &self.part_info[edge.part.0 as usize].pins;
                    found.extend(pins.iter().find(|pin| self.net(**pin) == net).map(|pin| (*pin, edge.siemens)));
                }
            }
        }
        found.iter().map(|(pin, siemens)| (*pin, 1.0 / siemens)).collect()
    }

    fn work_out(&self, signal: u32, mover: Mover) -> Option<Way> {
        let copper = self.wires.copper.as_ref()?;
        let own = self.holds(signal);
        let (mut pin, mut ohms) = (PinId(mover.pin), 1.0 / f64::from(mover.siemens));
        if mover.siemens <= 0.0 {
            // the strongest of those that are left moves the wire
            (pin, ohms) = own.iter().copied().filter(|(other, _)| *other != pin).min_by(|a, b| a.1.total_cmp(&b.1))?;
        }
        let own: Vec<(PinId, f64)> = own.into_iter().filter(|(other, _)| *other != pin && other.0 != mover.pin).collect();
        let (mut held, mut free) = (own.clone(), own);
        for other in (0..self.nets.len() as u32).filter(|net| *net != signal && self.paths.signal_of(*net) == *net) {
            let holds = self.holds(other);
            free.extend(holds.iter().copied().filter(|(_, ohms)| *ohms > 1.0 / WEAK));
            if holds.iter().all(|(_, ohms)| *ohms > 1.0 / WEAK) {
                let last = self.solver.movers.get(other as usize).map(|mover| mover.pin).filter(|pin| *pin != NONE);
                held.extend(
                    last.or_else(|| self.paths.signal_pins.of(other).first().copied()).map(|pin| (PinId(pin), USUAL_OHMS)),
                );
            }
            held.extend(holds);
        }
        let rise = Some(self.pin_info[pin.0 as usize].rise).filter(|rise| mover.siemens > 0.0 && *rise > 0.0);
        let mut reply = copper.answer(&Source { pin, ohms, rise, held: &held })?;
        let loose = if reply.neighbours.is_empty() {
            Reply::default()
        } else {
            copper.answer(&Source { pin, ohms, rise, held: &free }).unwrap_or_default()
        };
        let volts =
            if mover.siemens > 0.0 { self.solver.drives[mover.pin as usize].volts } else { self.volts(pin).unwrap_or(0.0) };
        let high = if volts > 0.5 { volts } else { self.info(PinId(mover.pin)).io_volts };
        let listens = |pin: PinId| self.paths.signal_pins.of(self.signal(pin)).contains(&pin.0);
        reply.pins.retain(|arrival| listens(arrival.pin) || arrival.pin == pin);
        reply.neighbours.retain(|arrival| listens(arrival.pin));
        let course = |up: bool| Course {
            bent: reply
                .pins
                .iter()
                .filter(|arrival| arrival.pin.0 != mover.pin)
                .filter_map(|arrival| self.bend(&reply, arrival.pin, &arrival.volts, (0.0, high), up))
                .collect(),
            hits: self.hits(&reply, &loose, if up { high } else { -high }),
        };
        Some(Way { mover, up: course(true), down: course(false), high, reply: Rc::new(reply) })
    }
    pub fn input(&self, pin: PinId) -> Input {
        let pin = &self.pins[pin.0 as usize];
        Input::new(pin.vil_max, pin.vih_min)
    }
    fn bend(&self, reply: &Reply, pin: PinId, volts: &[f32], (low, high): (f64, f64), up: bool) -> Option<Bent> {
        let course = crate::copper::train(reply, volts, (low, high), !up, &[0.0]);
        let mut changes = after(&self.input(pin).changes(reply.step, course.into_iter()), reply.rise);
        if changes.len() % 2 == 0 {
            changes.pop();
        }
        let (delay, _) = *changes.first()?;
        changes.remove(0);
        (delay > 0 || !changes.is_empty()).then_some(Bent { pin: pin.0, delay, echoes: changes, told: false })
    }
    fn hits(&self, held: &Reply, free: &Reply, swing: f64) -> Vec<Hit> {
        let sees = |reply: &Reply, pin: PinId| {
            let entry = &self.pins[pin.0 as usize];
            let rail = entry.vil_max + entry.vih_min; // the middle between them is half of the supply
            let volts = reply.neighbours.iter().find(|arrival| arrival.pin == pin).map_or(&[][..], |arrival| &arrival.volts);
            [0.0, rail].map(|rest| {
                let course = volts.iter().map(|volts| rest + swing * f64::from(*volts));
                let mut changes = after(&self.input(pin).changes(reply.step, course), reply.rise);
                if changes.len() % 2 == 1 {
                    changes.push((((volts.len() as f64 * reply.step) * 1e9) as Ns, rest > 0.0));
                }
                changes
            })
        };
        let hits = held.neighbours.iter().map(|arrival| Hit {
            pin: arrival.pin.0,
            held: sees(held, arrival.pin),
            free: sees(free, arrival.pin),
            told: false,
        });
        hits.filter(|hit| hit.held.iter().chain(&hit.free).any(|changes| !changes.is_empty())).collect()
    }

    /// Voltages beyond what the inputs survive.
    fn check_overshoot(&mut self, index: u32) {
        let way = &self.wires.ways[index as usize];
        let (reply, sender, high) = (way.reply.clone(), PinId(way.mover.pin), way.high);
        for arrival in reply.pins.iter().filter(|arrival| arrival.pin != sender) {
            let Some((min, max)) = self.pin_info[arrival.pin.0 as usize].survives else { continue };
            for up in [true, false] {
                let course = crate::copper::train(&reply, &arrival.volts, (0.0, high), !up, &[0.0]);
                let beyond = |volts: f64| (volts - max).max(min - volts).max(0.0);
                let worst = course.iter().copied().max_by(|a, b| beyond(*a).total_cmp(&beyond(*b))).unwrap_or(0.0);
                // what the wire settles at is looked at everywhere else
                let settled = beyond(course.last().copied().unwrap_or(0.0));
                let long = course.iter().filter(|volts| beyond(**volts) > settled).count() as f64 * reply.step;
                if settled > 0.0 || (beyond(worst) <= SHORT_VOLTS && (long <= SHORT || beyond(worst) < 0.1)) {
                    continue;
                }
                let (from, at) = (self.label(sender), self.label(arrival.pin));
                let net = self.net_name(self.net(arrival.pin)).to_owned();
                let volts: Vec<f32> = course.iter().map(|volts| *volts as f32).collect();
                self.report(Severity::Warning, Kind::Limits, &[&at, &net], || {
                    Story::new(format!("the edges of {from} swing far beyond what {at} survives"))
                        .volts(at.clone(), Some(worst))
                        .shows("rating", format!("{min:.1} to {max:.1} V"))
                        .curve(Curve::new(at.clone(), reply.step * 1e9, &volts))
                });
            }
        }
    }

    /// The voltage at a pin during such an edge, for a finding or an oscilloscope.
    fn curve_of(&self, way: u32, pin: PinId, up: bool) -> Option<Curve> {
        let way = self.wires.ways.get(way as usize)?;
        let own = way.reply.pins.iter().find(|arrival| arrival.pin == pin);
        let volts: Vec<f32> = if let Some(arrival) = own {
            crate::copper::train(&way.reply, &arrival.volts, (0.0, way.high), !up, &[0.0]).iter().map(|v| *v as f32).collect()
        } else {
            let rest = self.volts(pin).unwrap_or(0.0);
            let swing = if up { way.high } else { -way.high };
            let arrival = way.reply.neighbours.iter().find(|arrival| arrival.pin == pin)?;
            arrival.volts.iter().map(|volts| (rest + swing * f64::from(*volts)) as f32).collect()
        };
        Some(Curve::new(self.label(pin), way.reply.step * 1e9, &volts))
    }
}

impl Way {
    fn is_calm(&self) -> bool {
        [&self.up, &self.down].iter().all(|course| course.bent.is_empty() && course.hits.is_empty())
    }
    fn course(&mut self, up: bool) -> &mut Course {
        if up { &mut self.up } else { &mut self.down }
    }
}

impl Fabric {
    /// From now on edges, supplies and transfers go through this copper; without one, wires are ideal. Before anything runs.
    pub fn lay(&mut self, copper: Option<Box<dyn Copper>>) {
        let nets = self.core.nets.len();
        let on = copper.is_some();
        self.core.wires = Wires { copper, of: vec![Vec::new(); if on { nets } else { 0 }], ..Wires::default() };
        let signals = if on { (0..nets as u32).map(|net| self.core.paths.signal_of(net)).collect() } else { Vec::new() };
        self.core.solver.follow_movers(signals);
        for pin in &mut self.core.pins {
            pin.late = false;
        }
        for net in &mut self.core.nets {
            net.calm = [Mover::default(); 2];
        }
        for link in &mut self.spi {
            link.way = NONE;
        }
    }
    /// How long an output of a processor needs for an edge from 0 to 100 %, for one that knows: its speed setting decides.
    pub fn set_rise(&mut self, pin: PinId, seconds: f64) {
        let old = std::mem::replace(&mut self.core.pin_info[pin.0 as usize].rise, seconds);
        let signal = self.core.signal(pin);
        if old != seconds
            && let Some(shelf) = self.core.wires.of.get_mut(signal as usize)
        {
            shelf.clear();
            let nets = 0..self.core.nets.len();
            for net in nets.filter(|net| self.core.paths.signal_of(*net as u32) == signal) {
                self.core.nets[net].calm = [Mover::default(); 2];
            }
            self.core.wires.transfers = Transfers::default();
            self.spi.iter_mut().for_each(|link| link.way = NONE);
        }
    }
    /// The board runs with the copper of its layout.
    pub fn is_laid(&self) -> bool {
        self.core.wires.copper.is_some()
    }

    /// A pin sees a new level. True if it was, or will be, told of it in another way than at once and once.
    pub(crate) fn raise_bent(&mut self, way: u32, pin: PinId, level: Level) -> bool {
        let up = level == Level::High;
        let course = self.core.wires.ways[way as usize].course(up);
        let Some(bent) = course.bent.iter_mut().find(|bent| bent.pin == pin.0) else { return false };
        let (delay, tells) = (bent.delay, !bent.echoes.is_empty() && !std::mem::replace(&mut bent.told, true));
        if delay >= SOON && self.core.at == self.core.now && bent.echoes.is_empty() {
            let due = self.core.at + delay;
            self.core.wires.late.retain(|late| late.pin != pin.0);
            self.core.wires.late.push(Late { pin: pin.0, due, level });
            self.core.pins[pin.0 as usize].late = true;
            self.core.schedule(due, WIRE_TIMERS, pin.0);
            return true;
        }
        let echoes = bent.echoes.clone();
        if tells {
            self.tell_of_echoes(way, pin, up, echoes.len() + 1);
        }
        self.hear_all(pin, std::iter::once((delay, up)).chain(echoes));
        true
    }
    /// Changes at a pin, by their time after now.
    fn hear_all(&mut self, pin: PinId, changes: impl Iterator<Item = (Ns, bool)>) {
        let stamp = self.core.at;
        for (after, high) in changes {
            self.core.at = stamp + after;
            self.hear(pin, if high { Level::High } else { Level::Low });
        }
        self.core.at = stamp;
    }
    /// The wire has gone back before the pin saw anything.
    pub(crate) fn forget_late(&mut self, pin: PinId) {
        self.core.pins[pin.0 as usize].late = false;
        self.core.wires.late.retain(|late| late.pin != pin.0);
    }
    pub(crate) fn late_due(&mut self, pin: PinId) {
        let late = &mut self.core.wires.late;
        let Some(index) = late.iter().position(|late| late.pin == pin.0 && late.due <= self.core.now) else { return };
        let Late { due, level, .. } = late.swap_remove(index);
        self.core.pins[pin.0 as usize].late = false;
        let stamp = std::mem::replace(&mut self.core.at, due);
        self.hear(pin, level);
        self.core.at = stamp;
    }

    /// The edge has gone out: what do the wires beside this one see?
    pub(crate) fn raise_neighbours(&mut self, way: u32, up: bool) {
        for index in 0..self.core.wires.ways[way as usize].course(up).hits.len() {
            let hit = &self.core.wires.ways[way as usize].course(up).hits[index];
            let pin = PinId(hit.pin);
            let resting = match self.core.level(pin) {
                Level::Low => 0,
                Level::High => 1,
                Level::Floating => continue,
            };
            let mover = self.core.solver.mover_of(self.core.net(pin));
            let hit = &mut self.core.wires.ways[way as usize].course(up).hits[index];
            let changes = if mover.is_some_and(|m| m.siemens > 0.0) { &hit.held[resting] } else { &hit.free[resting] };
            if changes.is_empty() {
                continue;
            }
            let changes = changes.clone();
            if !std::mem::replace(&mut hit.told, true) {
                self.tell_of_hit(way, pin, up);
            }
            self.hear_all(pin, changes.into_iter());
        }
    }
    fn tell_of_echoes(&mut self, way: u32, pin: PinId, up: bool, count: usize) {
        let severity = if Core::on_bus(&self.core.pins[pin.0 as usize]) { Severity::Error } else { Severity::Info };
        let sender = self.core.label(PinId(self.core.wires.ways[way as usize].mover.pin));
        let (at, net) = (self.core.label(pin), self.core.net_name(self.core.net(pin)).to_owned());
        let curve = self.core.curve_of(way, pin, up);
        self.core.report(severity, Kind::Signal, &[&at, &net], || {
            Story::new(format!("one edge that {sender} sends rings so much that {at} sees {count}")).curves(curve)
        });
    }
    fn tell_of_hit(&mut self, way: u32, pin: PinId, up: bool) {
        let severity = if Core::on_bus(&self.core.pins[pin.0 as usize]) { Severity::Error } else { Severity::Warning };
        let sender = PinId(self.core.wires.ways[way as usize].mover.pin);
        let (at, net) = (self.core.label(pin), self.core.net_name(self.core.net(pin)).to_owned());
        let (from, by) = (self.core.label(sender), self.core.net_name(self.core.net(sender)).to_owned());
        let curve = self.core.curve_of(way, pin, up);
        self.core.report(severity, Kind::Signal, &[&at, &net, &by], || {
            Story::new(format!("{at} sees pulses that nobody sent: edges of {from} on {by} get over to {net}")).curves(curve)
        });
    }

    /// A pin has a new level: its bus, its processor or its part hears of it.
    pub(crate) fn hear(&mut self, pin: PinId, level: Level) {
        let entry = &mut self.core.pins[pin.0 as usize];
        if std::mem::replace(&mut entry.last_level, level) == level {
            return;
        }
        let (part, processor, on_bus, net) = (entry.part, entry.processor, Core::on_bus(entry), entry.net);
        if on_bus {
            self.bus_edge(pin, level);
        }
        if processor != NONE {
            self.core.events[processor as usize].push(PinEvent::Level { at: self.core.at, pin, level });
            self.count_heard(net);
        } else if self.core.part_info[part.0 as usize].powered {
            self.call(part.0 as usize, |part, ctx| part.on_level(ctx, pin, level));
        }
    }
}
