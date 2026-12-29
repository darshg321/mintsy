//! Edges as they arrive: late, more than once, or on a wire where nobody sent them. What a pin does to the pins around it is the same
//! for every edge, so it is worked out once from the copper and kept. A net where nothing of it can be seen costs one comparison for
//! each edge.
use crate::bounce::WeakGround;
use crate::copper::{Arrival, Copper, Curve, Input, Reply, Source};
use crate::finding::Story;
use crate::rails::Rails;
use crate::solver::{Mover, NONE};
use crate::state::Core;
use crate::transfer::Transfers;
use crate::{Air, Disturbed, Fabric, Field, Kind, Level, NetId, Ns, PartId, PinEvent, PinId, Rate, Severity, Supply};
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

/// Less than this at a neighbour is not worth showing, volts.
const SEEN: f64 = 0.05;
/// Different drivers and strengths that are looked at on one wire. A pin whose resistance changes all the time makes no edges.
const DRIVERS: usize = 32;

/// The circuit's knowledge of its copper.
#[derive(Default)]
pub(crate) struct Wires {
    copper: Option<Box<dyn Copper>>,
    ways: Vec<Way>,
    /// Indices of `ways` for each signal.
    of: Vec<Vec<u32>>,
    /// The strongest part that leads from each signal to somewhere else, and the count of `Solver::rewired` for which that is so.
    leads: Vec<(u32, f32)>,
    late: Vec<Late>,
    pub transfers: Transfers,
    pub rails: Rails,
    /// Since when edges are counted.
    pub counted_from: Ns,
    /// The field around the board, and what wires are known to pick up from it.
    pub air: Option<Air>,
    pub picked_up: Vec<(NetId, f64)>,
    /// Chips whose ground gives way when many of their outputs switch.
    /// `None` until somebody has asked the copper for them.
    pub grounds: Option<Vec<WeakGround>>,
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
    /// Whether it swings beyond what the inputs survive has been looked at.
    judged: bool,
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
    /// What arrives late or twice is told once until somebody changes something.
    pub fn tell_again(&mut self) {
        for course in self.ways.iter_mut().flat_map(|way| [&mut way.up, &mut way.down]) {
            course.bent.iter_mut().for_each(|bent| bent.told = false);
            course.hits.iter_mut().for_each(|hit| hit.told = false);
        }
        self.ways.iter_mut().for_each(|way| way.judged = false);
        self.grounds.iter_mut().flatten().for_each(|ground| ground.told = false);
        self.transfers.tell_again();
    }
    pub fn is_on(&self) -> bool {
        self.copper.is_some()
    }
    pub fn radiates(&self, source: &Source, swing: f64, rate: Rate, hertz: &[f64]) -> Option<Vec<Field>> {
        self.copper.as_ref()?.radiates(source, swing, rate, hertz)
    }
    pub fn bounces(&self) -> Vec<(PinId, f64)> {
        self.copper.as_ref().map_or_else(Vec::new, |copper| copper.bounces())
    }
    pub fn ask(&self, source: &Source) -> Option<Reply> {
        self.copper.as_ref()?.answer(source)
    }
    pub fn picks_up(&self, pin: PinId, air: Air) -> Option<f64> {
        self.copper.as_ref()?.picks_up(pin, air)
    }
    pub fn supplies(&self) -> Vec<Box<dyn Supply>> {
        self.copper.as_ref().map_or_else(Vec::new, |copper| copper.supplies())
    }
}

impl Core {
    /// What the last edge on this net does, `NONE` if nobody can tell it from an ideal one.
    pub fn way_of(&mut self, net: u32) -> u32 {
        let Some(mover) = self.mover_of(net) else { return NONE };
        if self.nets[net as usize].calm[usize::from(mover.siemens > 0.0)] == mover {
            return NONE;
        }
        self.find_way(net, mover)
    }
    /// The pin that made the last edge on a net.
    fn mover_of(&mut self, net: u32) -> Option<Mover> {
        let mover = self.solver.mover_of(net)?;
        Some(if mover.siemens > 0.0 { mover } else { self.with_holder(mover.pin) })
    }
    /// A pin that has let go, and who holds the wire now. Pull-ups come and go with the settings of a processor.
    fn with_holder(&mut self, pin: u32) -> Mover {
        let signal = self.signal(PinId(pin));
        let rewired = self.solver.rewired;
        let mut held = match self.wires.leads.get(signal as usize) {
            Some((count, siemens)) if *count == rewired => *siemens,
            None => 0.0,
            Some(_) => {
                let is_lead = |pin: PinId| self.solver.drives[pin.0 as usize].siemens <= 0.0;
                let leads = self.holds(signal).into_iter().filter(|(pin, _)| is_lead(*pin)).map(|(_, ohms)| (1.0 / ohms) as f32);
                let strongest = leads.fold(0.0, f32::max);
                self.wires.leads[signal as usize] = (rewired, strongest);
                strongest
            }
        };
        if signal != NONE {
            for other in self.paths.signal_pins.of(signal).iter().filter(|other| **other != pin) {
                held = held.max(self.solver.drives[*other as usize].siemens as f32);
            }
        }
        Mover { pin, siemens: 0.0, held }
    }
    fn find_way(&mut self, net: u32, mover: Mover) -> u32 {
        if !self.charges_on.range(net).is_empty() {
            // a capacitor moves this wire, in its own time, and has done so before the levels are told
            self.nets[net as usize].calm[usize::from(mover.siemens > 0.0)] = mover;
            return NONE;
        }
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
        let known = shelf.iter().copied().find(|index| self.wires.ways[*index as usize].mover == mover);
        if known.is_none() && shelf.len() >= DRIVERS {
            return None;
        }
        let index = known.unwrap_or_else(|| {
            // without copper it counts as ideal, and nobody asks again
            let way = self.work_out(signal, mover).unwrap_or_else(|| Way::ideal(mover));
            self.wires.ways.push(way);
            let index = self.wires.ways.len() as u32 - 1;
            self.wires.of[signal as usize].push(index);
            index
        });
        if !std::mem::replace(&mut self.wires.ways[index as usize].judged, true) {
            self.check_overshoot(index);
        }
        Some(index)
    }
    /// What the last edge on a net does, and the pin that made it.
    pub fn last_reply(&mut self, net: u32) -> Option<(Rc<Reply>, PinId)> {
        let mover = self.mover_of(net)?;
        let index = self.kept_way(net, mover)?;
        Some((self.wires.ways[index as usize].reply.clone(), PinId(mover.pin)))
    }
    /// How strongly this pin drives as an output, zero if it is none at the moment. Many a pin has only its pull-up on its wire before
    /// and after its transfers.
    pub fn output_strength(&self, pin: PinId) -> f32 {
        let siemens = self.solver.drives[pin.0 as usize].siemens;
        if siemens < WEAK { 0.0 } else { siemens as f32 }
    }
    /// The answer to edges of an output, for somebody who knows that there are some.
    pub fn output_reply(&mut self, pin: PinId) -> Option<(Rc<Reply>, f64)> {
        let strength = self.output_strength(pin);
        let siemens = if strength > 0.0 { strength } else { (1.0 / USUAL_OHMS) as f32 };
        let mover = Mover { pin: pin.0, siemens, held: 0.0 };
        let index = self.kept_way(self.net(pin), mover)?;
        let way = &self.wires.ways[index as usize];
        Some((way.reply.clone(), way.high))
    }
    /// Who moves the wire when an open-drain output has let go of it: the pin's own pull-up, or somebody else.
    pub fn puller(&mut self, pin: PinId) -> Mover {
        let own = self.solver.drives[pin.0 as usize].siemens;
        if own > 0.0 && own < WEAK { Mover { pin: pin.0, siemens: own as f32, held: 0.0 } } else { self.with_holder(pin.0) }
    }
    /// The answer to that edge.
    pub fn pull_reply(&mut self, puller: Mover) -> Option<(Rc<Reply>, f64)> {
        let index = self.kept_way(self.net(PinId(puller.pin)), puller)?;
        let way = &self.wires.ways[index as usize];
        Some((way.reply.clone(), way.high))
    }

    /// Everything that holds a net now: pins, and resistors and other parts that lead somewhere else.
    fn holds(&self, signal: u32) -> Vec<(PinId, f64)> {
        let nets = self.paths.signal_nets.of(signal).iter();
        nets.flat_map(|net| self.holds_net(*net, |far| self.paths.signal_of(far) != signal)).collect()
    }
    /// What holds all the other signals.
    pub fn holds_beside(&self, signal: u32) -> Vec<(PinId, f64)> {
        let others = (0..self.nets.len() as u32).filter(|net| *net != signal && self.paths.signal_of(*net) == *net);
        others.flat_map(|other| self.holds(other)).collect()
    }
    /// What holds the wire that this net is a part of.
    pub fn holds_of(&self, net: u32) -> Vec<(PinId, f64)> {
        self.holds(self.paths.signal_of(net))
    }
    /// The same for one net, with the parts that lead to certain others.
    fn holds_net(&self, net: u32, leads: impl Fn(u32) -> bool) -> Vec<(PinId, f64)> {
        let pins = self.solver.net_pins.of(net).iter().map(|pin| (PinId(*pin), self.solver.drives[*pin as usize].siemens));
        let mut found: Vec<(PinId, f64)> = pins.filter(|(_, siemens)| *siemens > 0.0).collect();
        for edge in self.solver.net_edges.of(net) {
            let edge = self.solver.edges[*edge as usize];
            let far = if edge.a == net { edge.b } else { edge.a };
            if edge.siemens > 0.0 && leads(far) {
                let pins = &self.part_info[edge.part.0 as usize].pins;
                found.extend(pins.iter().find(|pin| self.net(**pin) == net).map(|pin| (*pin, edge.siemens)));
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
            // outputs may let go, resistors and other parts stay
            let stays = |pin: PinId| self.solver.drives[pin.0 as usize].siemens <= 0.0;
            free.extend(holds.iter().copied().filter(|(pin, ohms)| *ohms > 1.0 / WEAK || stays(*pin)));
            if holds.iter().all(|(_, ohms)| *ohms > 1.0 / WEAK) {
                let last = self.solver.movers.get(other as usize).map(|mover| mover.pin).filter(|pin| *pin != NONE);
                held.extend(
                    last.or_else(|| self.paths.signal_pins.of(other).first().copied()).map(|pin| (PinId(pin), USUAL_OHMS)),
                );
            }
            held.extend(holds);
        }
        let rise = Some(self.pin_info[pin.0 as usize].rise).filter(|rise| mover.siemens > 0.0 && *rise > 0.0);
        let mut reply = copper.answer(&Source { pin, ohms, rise, held: &held, loose: &free })?;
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
            hits: self.hits(&reply, if up { high } else { -high }),
        };
        Some(Way { mover, up: course(true), down: course(false), high, reply: Rc::new(reply), judged: false })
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
    fn hits(&self, reply: &Reply, swing: f64) -> Vec<Hit> {
        let sees = |neighbours: &[Arrival], pin: PinId| {
            let entry = &self.pins[pin.0 as usize];
            let rail = entry.vil_max + entry.vih_min; // the middle between them is half of the supply
            let volts = neighbours.iter().find(|arrival| arrival.pin == pin).map_or(&[][..], |arrival| &arrival.volts);
            [0.0, rail].map(|rest| {
                let course = volts.iter().map(|volts| rest + swing * f64::from(*volts));
                let mut changes = after(&self.input(pin).changes(reply.step, course), reply.rise);
                if changes.len() % 2 == 1 {
                    changes.push((((volts.len() as f64 * reply.step) * 1e9) as Ns, rest > 0.0));
                }
                changes
            })
        };
        let hits = reply.neighbours.iter().map(|arrival| Hit {
            pin: arrival.pin.0,
            held: sees(&reply.neighbours, arrival.pin),
            free: sees(&reply.loose, arrival.pin),
            told: false,
        });
        hits.filter(|hit| hit.held.iter().chain(&hit.free).any(|changes| !changes.is_empty())).collect()
    }

    /// What every edge that was ever looked at does beside its purpose.
    pub fn disturbances(&self) -> Vec<Disturbed> {
        let mut found = Vec::new();
        for way in &self.wires.ways {
            let by = PinId(way.mover.pin);
            let is_told = |pin: PinId, hits: bool| {
                [&way.up, &way.down].iter().any(|course| {
                    course.hits.iter().any(|hit| hits && hit.pin == pin.0 && hit.told)
                        || course.bent.iter().any(|bent| !hits && bent.pin == pin.0 && bent.told)
                })
            };
            let mut add = |pin: PinId, coupled: bool, volts: f64| {
                let net = NetId(self.net(pin));
                found.push(Disturbed { pin, net, by, coupled, volts, crossed: is_told(pin, coupled) });
            };
            for arrival in &way.reply.neighbours {
                add(arrival.pin, true, way.high * arrival.volts.iter().fold(0.0_f64, |most, v| most.max(f64::from(*v).abs())));
            }
            for arrival in way.reply.pins.iter().filter(|arrival| arrival.pin != by) {
                let end = f64::from(arrival.volts.last().copied().unwrap_or(1.0));
                let most = arrival.volts.iter().fold(0.0_f64, |most, v| most.max(f64::from(*v)));
                if end > 0.2 {
                    add(arrival.pin, false, way.high * (most / end - 1.0).max(0.0));
                }
            }
        }
        found
    }

    /// A supply with the capacitors of a supply: nothing makes edges there, though a chip may have its enable pin on it.
    fn is_buffered(&self, net: u32) -> bool {
        const FARADS: f64 = 1e-6;
        let to_ground = |a: u32, b: u32| a == net && self.solver.is_ground(b);
        self.capacitors.iter().any(|(a, b, farads)| *farads >= FARADS && (to_ground(*a, *b) || to_ground(*b, *a)))
    }

    /// Voltages beyond what the inputs survive.
    fn check_overshoot(&mut self, index: u32) {
        let way = &self.wires.ways[index as usize];
        let (reply, sender, high) = (way.reply.clone(), PinId(way.mover.pin), way.high);
        if self.is_buffered(self.net(sender)) {
            return;
        }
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
    fn ideal(mover: Mover) -> Self {
        Self { mover, up: Course::default(), down: Course::default(), reply: Rc::default(), high: 0.0, judged: true }
    }
    fn is_calm(&self) -> bool {
        [&self.up, &self.down].iter().all(|course| course.bent.is_empty() && course.hits.is_empty())
    }
    fn course(&mut self, up: bool) -> &mut Course {
        if up { &mut self.up } else { &mut self.down }
    }
}

/// How one edge looks at a pin.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeAt {
    pub pin: PinId,
    /// What an input there takes for changes: nanoseconds after the edge, and the new level.
    pub changes: Vec<(f64, bool)>,
    pub lowest: f64,
    pub highest: f64,
    pub curve: Curve,
}

/// What an edge of a net does.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeLook {
    pub from: PinId,
    pub ohms: f64,
    pub rise_ns: f64,
    /// Volts of the high level.
    pub high: f64,
    pub pins: Vec<EdgeAt>,
    /// Pins on other nets that get something of it, as they see it while they rest low.
    pub neighbours: Vec<EdgeAt>,
}

/// Where a supply net gets its voltage from at the moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Feeder {
    pub net: NetId,
    /// The output of a regulator, a contact of a plug, or the pin of a part that leads to another supply.
    pub pin: PinId,
    pub ohms: f64,
    pub volts: f64,
}

impl Fabric {
    /// The net that everything is measured from.
    pub fn ground(&self) -> Option<NetId> {
        (0..self.core.nets.len() as u32).find(|net| self.core.solver.is_ground(*net)).map(NetId)
    }
    /// What feeds each supply that is on.
    pub fn feeders(&self) -> Vec<Feeder> {
        const LEAST: f64 = 0.5;
        const WEAKEST: f64 = 5.0;
        let supplies = (0..self.core.nets.len() as u32)
            .filter(|net| self.core.paths.signal_of(*net) == NONE && !self.core.solver.is_ground(*net));
        let feeder = |net: u32| {
            let volts = self.core.net_volts(net).filter(|volts| *volts > LEAST)?;
            // from a supply that is as high or higher, and not one that this net feeds itself
            let leads = |far: u32| self.core.net_volts(far).is_some_and(|far| far >= volts - 0.01);
            let holds = self.core.holds_net(net, leads).into_iter().filter(|(_, ohms)| *ohms < WEAKEST);
            // a source of its own comes before what only leads somewhere else
            let leads = |pin: PinId| self.core.solver.drives[pin.0 as usize].siemens <= 0.0;
            let (pin, ohms) = holds.min_by(|a, b| leads(a.0).cmp(&leads(b.0)).then(a.1.total_cmp(&b.1)))?;
            Some(Feeder { net: NetId(net), pin, ohms, volts })
        };
        supplies.filter_map(feeder).collect()
    }
    /// From now on edges, supplies and transfers go through this copper; without one, wires are ideal. Before anything runs.
    pub fn lay(&mut self, copper: Option<Box<dyn Copper>>) {
        let nets = self.core.nets.len();
        let on = copper.is_some();
        let of = vec![Vec::new(); if on { nets } else { 0 }];
        let leads = vec![(self.core.solver.rewired.wrapping_sub(1), 0.0); of.len()];
        self.core.wires = Wires { copper, of, leads, counted_from: self.core.now, ..Wires::default() };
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
            for net in self.core.paths.signal_nets.of(signal) {
                self.core.nets[*net as usize].calm = [Mover::default(); 2];
            }
            self.core.wires.transfers = Transfers::default();
            self.spi.iter_mut().for_each(|link| link.way = NONE);
        }
    }
    /// An edge on a net as its last driver sends it. `None` when nobody has moved it, or nothing is known about its copper.
    pub fn edge(&mut self, net: NetId, up: bool) -> Option<EdgeLook> {
        let mover = self.core.mover_of(net.0)?;
        let index = self.core.kept_way(net.0, mover)? as usize;
        let way = &self.core.wires.ways[index];
        let (reply, high) = (way.reply.clone(), way.high);
        let look = |pin: PinId, volts: Vec<f64>| {
            let changes = self.core.input(pin).changes(reply.step, volts.iter().copied());
            let changes = changes.into_iter().map(|(at, high)| ((at - reply.rise / 2.0) * 1e9, high)).collect();
            let (lowest, highest) = volts.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| (l.min(*v), h.max(*v)));
            let volts: Vec<f32> = volts.iter().map(|volts| *volts as f32).collect();
            EdgeAt { pin, changes, lowest, highest, curve: Curve::new(self.core.label(pin), reply.step * 1e9, &volts) }
        };
        let pins = reply
            .pins
            .iter()
            .map(|arrival| look(arrival.pin, crate::copper::train(&reply, &arrival.volts, (0.0, high), !up, &[0.0])));
        let swing = if up { high } else { -high };
        let beside = reply
            .neighbours
            .iter()
            .map(|arrival| look(arrival.pin, arrival.volts.iter().map(|volts| swing * f64::from(*volts)).collect()));
        let siemens = f64::from(mover.siemens);
        let (from, ohms) = (PinId(mover.pin), if siemens > 0.0 { 1.0 / siemens } else { f64::INFINITY });
        let neighbours = beside.filter(|at| at.highest.max(-at.lowest) > SEEN).collect();
        Some(EdgeLook { from, ohms, rise_ns: reply.rise * 1e9, high, pins: pins.collect(), neighbours })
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
    pub(crate) fn hear_all(&mut self, pin: PinId, changes: impl Iterator<Item = (Ns, bool)>) {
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
