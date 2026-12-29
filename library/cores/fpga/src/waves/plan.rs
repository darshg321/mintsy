//! Lays out a circuit for `dense`: takes gates apart into those of `kernels`, finds a way through loops, and puts everything into an
//! order in which as much as possible of one kind comes in a row.
//!
//! What to do about a loop:
//! - One flip-flop that depends on itself, a bit of a counter for example, has a next level for each of its two present ones. Both
//!   are gates like any others (`Plan::follow`), and with them it can be solved for the whole block (`Wave::recur`).
//! - A few flip-flops are solved with a table, see `loops`.
//! - A larger loop often comes apart when one or a few wires are cut, for example the one that sets a counter back to zero. It is
//!   computed on the assumption that these wires stay as they are, and again with what came out, until that is the same.
//! - What is left, most of a processor for example, is tried place by place as in blocks with little to do.
use super::dense::{Dense, Ff, Recur, Step};
use super::kernels::{KERNELS, Op, Origin, Piece, split};
use super::layout::groups;
use super::{Gate, Loop, NONE, Node, PortState, Unit};
use crate::circuit::Role;
use std::collections::{BTreeMap, BTreeSet};

/// So many wires are cut at most, in loops of up to so many places.
const CUTS_MAX: usize = 8;
const LARGE_LOOP: usize = 1500;
/// So many wires are tried out before one is cut.
const CANDIDATES: usize = 6;

/// What of a circuit has to be put into an order. Places are those in the order of `Waves`.
pub(super) struct Plan<'a> {
    pub order: &'a [Node],
    /// Behind the loop that a place is in, or the next place.
    pub loop_end: &'a [u32],
    pub is_loop: &'a [bool],
    /// By place, for the first one of a loop with a table, its number.
    pub loop_of: &'a [u32],
    pub loops: &'a mut Vec<Loop>,
    /// The places that depend on each place, and those that listen to each signal.
    pub after: &'a [Vec<u32>],
    pub listeners: &'a [Vec<u32>],
    pub gates: &'a [Gate],
    /// Tables by the number that a gate has.
    pub tables: &'a [u16],
    pub units: &'a [Unit],
    pub ports: &'a [PortState],
    pub ff_data: &'a [u32],
    pub ff_out: &'a [u32],
    pub build: Build,
}

/// The order, the signals in the order in which they are made, and the loops that are left to try, by their first places.
pub(super) struct Planned {
    pub dense: Dense,
    pub made: Vec<u32>,
    pub tried: BTreeSet<u32>,
}

/// One thing to compute.
enum Work {
    Gate(u8, Op),
    /// Unit and bit.
    Ff(u32),
    Recur(Recur),
    /// Unit, its pair of wires, and its place if somebody has to be told.
    Control(u32, u32, u32),
    /// Place.
    Port(u32),
    Solve(u32),
    /// From place to place.
    Try(u32, u32, Vec<(u32, u32)>),
    /// Everything in it until the wires in the second list are what they were before.
    Again(Vec<Item>, Vec<u32>),
}
struct Item {
    work: Work,
    /// The wires that must be there first, and those that it makes.
    inputs: Vec<u32>,
    outputs: Vec<u32>,
}

/// What can follow each other without a new decision, in the order in which it is preferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Single,
    Toggle,
    Recur,
    Gates(u8),
    Ffs(u32),
    /// Reads of memories wait for everything else, because they are done twice if a write comes after them.
    Read,
}

/// A wire or its opposite. The constants are those of wire 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lit {
    signal: u32,
    inverted: bool,
}
impl Lit {
    fn constant(level: bool) -> Self {
        Self { signal: 0, inverted: level }
    }
    fn of(signal: u32) -> Self {
        if signal <= 1 { Self::constant(signal == 1) } else { Self { signal, inverted: false } }
    }
}

/// Makes gates and wires.
#[derive(Default)]
pub(super) struct Build {
    /// Number of the next wire, and of the first.
    next: u32,
    first: u32,
    pieces: BTreeMap<u16, Vec<Piece>>,
    /// Gates that are there already, by table and inputs.
    known: BTreeMap<(u16, [u32; 4]), u32>,
    /// Wires that are high at the steps of a clock, by its number, and the pairs of the units.
    clocks: BTreeMap<u32, u32>,
    controls: BTreeMap<u32, u32>,
}

impl Build {
    /// New wires get the numbers from here on.
    pub fn new(signals: u32) -> Self {
        Self { next: signals, first: signals, ..Self::default() }
    }
    fn wires(&mut self, count: u32) -> u32 {
        self.next += count;
        self.next - count
    }
    fn clock(&mut self, domain: u32) -> u32 {
        if let Some(wire) = self.clocks.get(&domain) {
            return *wire;
        }
        let wire = self.wires(1);
        self.clocks.insert(domain, wire);
        wire
    }
    /// The wires that say when the flip-flops of a unit take something in, and when they are reset.
    fn control(&mut self, unit: u32) -> u32 {
        if let Some(wires) = self.controls.get(&unit) {
            return *wires;
        }
        let wires = self.wires(2);
        self.controls.insert(unit, wires);
        wires
    }

    /// A gate of the circuit.
    fn plain(&mut self, table: u16, inputs: [u32; 4], out: u32, items: &mut Vec<Item>) {
        let pieces = self.pieces.entry(table).or_insert_with(|| split(table)).clone();
        let inner = self.wires(pieces.len() as u32 - 1);
        for (number, piece) in pieces.iter().enumerate() {
            let inputs = piece.inputs.map(|from| match from {
                Origin::Nothing => 0,
                Origin::Input(input) => inputs[input],
                Origin::Part(part) => inner + part as u32,
            });
            let out = if number + 1 == pieces.len() { out } else { inner + number as u32 };
            items.push(Item { work: Work::Gate(piece.table, Op { inputs, out }), inputs: inputs.to_vec(), outputs: vec![out] });
        }
    }
    /// A gate with these inputs, if it takes one.
    fn gate(&mut self, table: u16, inputs: &[Lit], items: &mut Vec<Item>) -> Lit {
        let mut signals: Vec<u32> = inputs.iter().map(|lit| lit.signal).filter(|signal| *signal != 0).collect();
        signals.sort_unstable();
        signals.dedup();
        // the table for these signals, as they are
        let level = |i: usize| {
            let at = inputs.iter().enumerate().fold(0, |at, (number, lit)| {
                let level = signals.iter().position(|signal| *signal == lit.signal).is_some_and(|place| i >> place & 1 == 1);
                at | usize::from(level ^ lit.inverted) << number
            });
            table >> at & 1 == 1
        };
        let is_used = |place: &usize| (0..16).any(|i| level(i) != level(i ^ 1 << place));
        let used: Vec<usize> = (0..signals.len()).filter(is_used).collect();
        let inverted = level(0);
        let small = (0..16_usize).fold(0_u16, |small, i| {
            let at = used.iter().enumerate().fold(0, |at, (number, place)| at | (i >> number & 1) << place);
            small | u16::from(level(at) ^ inverted) << i
        });
        let mut own = [0; 4];
        own.iter_mut().zip(&used).for_each(|(slot, place)| *slot = signals[*place]);
        match used.len() {
            0 => return Lit::constant(inverted),
            1 => return Lit { signal: own[0], inverted },
            _ => {}
        }
        let signal = if let Some(known) = self.known.get(&(small, own)) {
            *known
        } else {
            let out = self.wires(1);
            self.known.insert((small, own), out);
            self.plain(small, own, out, items);
            out
        };
        Lit { signal, inverted }
    }
}

/// What a loop, or a part of one, is made of.
enum Part {
    /// Places without a loop.
    Straight,
    /// One flip-flop that depends on itself.
    Bit(u32),
    /// A loop with a table.
    Table(Box<Loop>),
    /// It has to be cut.
    Tangle,
}

/// A walk through the gates in front of a flip-flop.
struct Walk {
    /// The output of the flip-flop and the level that is assumed for it.
    own: u32,
    level: bool,
    /// The gates that depend on it, by their outputs.
    makers: BTreeMap<u32, u32>,
    seen: BTreeMap<u32, Lit>,
}

impl Plan<'_> {
    pub fn lay_out(mut self) -> Planned {
        let mut items = Vec::new();
        let mut tried = BTreeSet::new();
        // units whose enable and reset a tried loop has to be told
        let mut told = BTreeSet::new();
        let mut start = 0;
        let mut waiting = Vec::new();
        while start < self.order.len() {
            let end = self.loop_end[start] as usize;
            let places: Vec<u32> = (start as u32..end as u32).collect();
            if !self.is_loop[start] {
                self.straight(&places, &mut items);
            } else if self.loop_of[start] != NONE {
                self.build.known.clear();
                match self.ffs(&places)[..] {
                    [ff] => self.bit(ff, &places, &mut items),
                    _ => self.table(self.loop_of[start], &places, &mut items),
                }
            } else if !self.untangle(&places, &mut items) {
                tried.insert(start as u32);
                told.extend(self.ffs(&places).into_iter().map(|ff| ff >> 6));
                waiting.push(places);
            }
            start = end;
        }
        // the places of tried loops by their first one
        let home: BTreeMap<u32, u32> = waiting.iter().flat_map(|places| places.iter().map(|place| (*place, places[0]))).collect();
        forget_places(&mut items, &told);
        for places in &waiting {
            let item = self.on_trial(places, &home);
            items.push(item);
            // the units themselves are looked after by the loop, but others may need their wires
            for place in places {
                if let Node::Control(unit) = self.order[*place as usize] {
                    let item = self.control(unit, NONE);
                    items.push(item);
                }
            }
        }
        let mut dense = Dense::default();
        let mut made = Vec::new();
        self.schedule(items, &[], &mut dense, &mut made);
        dense.inner = self.build.next - self.build.first;
        dense.clocks = self.build.clocks.iter().map(|(domain, wire)| (*domain, *wire)).collect();
        Planned { dense, made, tried }
    }

    fn control(&mut self, unit: u32, rank: u32) -> Item {
        let wires = self.build.control(unit);
        let Unit { enable, reset, .. } = self.units[unit as usize];
        Item { work: Work::Control(unit, wires, rank), inputs: vec![enable, reset], outputs: vec![wires, wires + 1] }
    }

    /// Places that are in no loop, or no longer.
    fn straight(&mut self, places: &[u32], items: &mut Vec<Item>) {
        for place in places {
            match self.order[*place as usize] {
                Node::Gate(index) => {
                    let gate = &self.gates[index as usize];
                    self.build.plain(self.tables[gate.table as usize], gate.inputs, gate.out, items);
                }
                Node::Control(unit) => {
                    let item = self.control(unit, *place);
                    items.push(item);
                }
                Node::Ff(ff) => {
                    let inputs = vec![self.ff_data[ff as usize], self.build.control(ff >> 6)];
                    items.push(Item { work: Work::Ff(ff), inputs, outputs: vec![self.ff_out[ff as usize]] });
                }
                Node::Port(port) => {
                    let port = &self.ports[port as usize];
                    let outputs = port.outputs.iter().copied().filter(|signal| *signal > 1).collect();
                    items.push(Item { work: Work::Port(*place), inputs: port.inputs.clone(), outputs });
                }
            }
        }
    }

    fn ffs(&self, places: &[u32]) -> Vec<u32> {
        let ff = |place: &u32| if let Node::Ff(ff) = self.order[*place as usize] { Some(ff) } else { None };
        places.iter().filter_map(ff).collect()
    }

    /// A way through a loop, if there is one.
    fn untangle(&mut self, places: &[u32], items: &mut Vec<Item>) -> bool {
        let is_port = |place: &u32| matches!(self.order[*place as usize], Node::Port(_));
        if places.len() > LARGE_LOOP || places.iter().any(is_port) {
            return false;
        }
        // a gate from another loop may come only after this one
        self.build.known.clear();
        let mut cuts: Vec<u32> = Vec::new();
        let mut parts = self.parts(places, &cuts);
        while let Some((tangle, _)) = parts.iter().find(|(_, part)| matches!(part, Part::Tangle)) {
            if cuts.len() == CUTS_MAX {
                return false;
            }
            let Some(cut) = self.best_cut(tangle) else { return false };
            cuts.push(cut);
            parts = self.parts(places, &cuts);
        }
        // Registers that only keep a copy of another one for later are cut as well, however many there are. They move so seldom that it
        // takes no more rounds, and what is left is gates and flip-flops instead of a table for each of them.
        let count = cuts.len();
        if count > 0 {
            cuts.extend(
                parts.iter().filter(|(_, part)| matches!(part, Part::Table(_))).filter_map(|(places, _)| self.copy(places)),
            );
        }
        if cuts.len() > count {
            parts = self.parts(places, &cuts);
        }
        let mut own = Vec::new();
        for (places, part) in parts {
            match part {
                Part::Straight => self.straight(&places, &mut own),
                Part::Bit(ff) => self.bit(ff, &places, &mut own),
                Part::Table(table) => {
                    self.loops.push(*table);
                    self.table(self.loops.len() as u32 - 1, &places, &mut own);
                }
                Part::Tangle => return false,
            }
        }
        if cuts.is_empty() {
            items.extend(own);
            return true;
        }
        let made: BTreeSet<u32> = own.iter().flat_map(|item| item.outputs.iter().copied()).collect();
        let needed: BTreeSet<u32> = own.iter().flat_map(|item| item.inputs.iter().copied()).collect();
        let cuts: Vec<u32> = cuts.iter().flat_map(|cut| self.outputs(*cut)).collect();
        items.push(Item {
            work: Work::Again(own, cuts),
            inputs: needed.difference(&made).copied().collect(),
            outputs: made.into_iter().collect(),
        });
        true
    }
    /// Those of `places` that depend on one of them.
    fn after_in<'b>(&'b self, places: &'b [u32], place: u32) -> impl Iterator<Item = u32> + 'b {
        self.after[place as usize].iter().copied().filter(|next| places.binary_search(next).is_ok())
    }
    /// The loops that are left of these places when the outputs of some are cut, and everything in between.
    fn parts(&self, places: &[u32], cuts: &[u32]) -> Vec<(Vec<u32>, Part)> {
        // The gate with which a flip-flop keeps what it has is not cut off from it: that is still solved at once. Otherwise every change of
        // it would take another round.
        let keeps = |place: u32, next: u32| {
            matches!(self.order[place as usize], Node::Ff(_))
                && matches!(self.order[next as usize], Node::Gate(_))
                && self.after_in(places, next).eq([place])
        };
        let after: Vec<Vec<u32>> = places
            .iter()
            .map(|place| {
                let is_cut = cuts.contains(place);
                let next = self.after_in(places, *place).filter(|next| !is_cut || keeps(*place, *next));
                next.filter_map(|next| places.binary_search(&next).ok().map(|at| at as u32)).collect()
            })
            .collect();
        let parts = groups(&after).into_iter().map(|group| {
            let is_loop = group.len() > 1 || after[group[0] as usize].contains(&group[0]);
            let mut group: Vec<u32> = group.iter().map(|at| places[*at as usize]).collect();
            group.sort_unstable();
            let part = if is_loop { self.part(&group) } else { Part::Straight };
            (group, part)
        });
        parts.collect()
    }
    fn part(&self, places: &[u32]) -> Part {
        let nodes: Vec<Node> = places.iter().map(|place| self.order[*place as usize]).collect();
        let has_control = nodes.iter().any(|node| matches!(node, Node::Control(_)));
        match self.ffs(places)[..] {
            // an asynchronous reset that comes from the flip-flop itself
            [ff] if has_control && self.units[(ff >> 6) as usize].is_async => Part::Tangle,
            [ff] => Part::Bit(ff),
            _ => Loop::new(&nodes, self.gates, self.units, self.ff_data, self.ff_out)
                .map_or(Part::Tangle, |table| Part::Table(Box::new(table))),
        }
    }
    /// In a loop of two flip-flops the one that takes over the other when it is told to.
    fn copy(&self, places: &[u32]) -> Option<u32> {
        let ffs = self.ffs(places);
        let [first, second] = ffs[..] else { return None };
        let is_copy = |ff: u32, of: u32| {
            let is_told = self.units[(ff >> 6) as usize].enable > 1;
            is_told && self.ff_data[ff as usize] == self.ff_out[of as usize]
        };
        let copy = [(first, second), (second, first)].into_iter().find(|(ff, of)| is_copy(*ff, *of))?.0;
        places.iter().copied().find(|place| self.order[*place as usize] == Node::Ff(copy))
    }
    /// The place whose cut leaves the least of a loop.
    fn best_cut(&self, places: &[u32]) -> Option<u32> {
        // What enables or resets a unit reaches all of its flip-flops: a counter that starts over when it gets to zero does that with
        // one gate that nobody else listens to.
        let is_control = |place: u32| matches!(self.order[place as usize], Node::Control(_));
        let reach = |next: u32| if is_control(next) { self.after_in(places, next).count() } else { 1 };
        let inside = |place: u32| self.after_in(places, place).map(reach).sum::<usize>();
        let mut candidates: Vec<(usize, u32)> =
            places.iter().filter(|place| !is_control(**place)).map(|place| (inside(*place), *place)).collect();
        candidates.sort_unstable_by_key(|(count, place)| (std::cmp::Reverse(*count), *place));
        let left = |cut: u32| -> usize {
            let parts = self.parts(places, &[cut]);
            parts.iter().filter(|(_, part)| matches!(part, Part::Tangle)).map(|(places, _)| places.len()).sum()
        };
        candidates.iter().take(CANDIDATES).map(|(_, place)| *place).min_by_key(|place| left(*place))
    }

    /// A flip-flop that depends on itself, and the gates that make it so.
    fn bit(&mut self, ff: u32, places: &[u32], items: &mut Vec<Item>) {
        let unit = &self.units[(ff >> 6) as usize];
        let (domain, enable, reset) = (unit.domain, unit.enable, unit.reset);
        let reset_to = unit.reset_to >> (ff & 63) & 1 == 1;
        let has_control = places.iter().any(|place| matches!(self.order[*place as usize], Node::Control(_)));
        let mut makers = BTreeMap::new();
        for place in places {
            if let Node::Gate(index) = self.order[*place as usize] {
                makers.insert(self.gates[index as usize].out, index);
            }
        }
        let own = self.ff_out[ff as usize];
        let [low, high] = [false, true].map(|level| {
            let mut walk = Walk { own, level, makers: makers.clone(), seen: BTreeMap::new() };
            let data = self.follow(&mut walk, self.ff_data[ff as usize], items);
            let (takes, resets) = if has_control {
                let enable = self.follow(&mut walk, enable, items);
                let clock = Lit::of(self.build.clock(domain));
                (self.build.gate(0b1000, &[clock, enable], items), self.follow(&mut walk, reset, items))
            } else {
                let wires = self.build.control(ff >> 6);
                (Lit::of(wires), if reset == 0 { Lit::constant(false) } else { Lit::of(wires + 1) })
            };
            // by takes, resets and data
            let table = (0..8_u16).fold(0, |table, i| {
                let [takes, resets, data] = [0, 1, 2].map(|bit| i >> bit & 1 == 1);
                table
                    | u16::from(if !takes {
                        level
                    } else if resets {
                        reset_to
                    } else {
                        data
                    }) << i
            });
            self.build.gate(table, &[takes, resets, data], items)
        });
        let flip = [low, high].map(|lit| if lit.inverted { u64::MAX } else { 0 });
        let recur = Recur { place: ff, low: low.signal, high: high.signal, out: own, flip };
        items.push(Item { work: Work::Recur(recur), inputs: vec![low.signal, high.signal], outputs: vec![own] });
        // with that they are gates like any others
        let rest: Vec<u32> = places.iter().copied().filter(|place| !matches!(self.order[*place as usize], Node::Ff(_))).collect();
        self.straight(&rest, items);
    }
    /// A signal as it is when the flip-flop has the assumed level.
    fn follow(&mut self, walk: &mut Walk, signal: u32, items: &mut Vec<Item>) -> Lit {
        if signal == walk.own {
            return Lit::constant(walk.level);
        }
        let Some(index) = walk.makers.get(&signal).copied() else { return Lit::of(signal) };
        if let Some(lit) = walk.seen.get(&signal) {
            return *lit;
        }
        let gate = self.gates[index as usize];
        let inputs = gate.inputs.map(|input| self.follow(walk, input, items));
        let lit = self.build.gate(self.tables[gate.table as usize], &inputs, items);
        walk.seen.insert(signal, lit);
        lit
    }
    /// Flip-flops that are solved with a table, and their gates.
    fn table(&mut self, number: u32, places: &[u32], items: &mut Vec<Item>) {
        let table = &self.loops[number as usize];
        items.push(Item { work: Work::Solve(number), inputs: table.inputs().collect(), outputs: table.outputs().collect() });
        let rest: Vec<u32> = places.iter().copied().filter(|place| !matches!(self.order[*place as usize], Node::Ff(_))).collect();
        self.straight(&rest, items);
    }

    /// A loop that is tried place by place.
    fn on_trial(&mut self, places: &[u32], home: &BTreeMap<u32, u32>) -> Item {
        let outputs: Vec<u32> = places.iter().flat_map(|place| self.outputs(*place)).collect();
        let own: BTreeSet<u32> = outputs.iter().copied().collect();
        let mut ears = Vec::new();
        for (signal, listeners) in self.listeners.iter().enumerate().filter(|(signal, _)| !own.contains(&(*signal as u32))) {
            let inside = listeners.iter().filter(|rank| home.get(*rank) == Some(&places[0]));
            ears.extend(inside.map(|rank| (signal as u32, *rank)));
        }
        let mut inputs: Vec<u32> = ears.iter().map(|(signal, _)| *signal).collect();
        // units that are not part of it have to be ready
        let mut units: BTreeSet<u32> = self.ffs(places).into_iter().map(|ff| ff >> 6).collect();
        for place in places {
            if let Node::Control(unit) = self.order[*place as usize] {
                units.remove(&unit);
            }
        }
        inputs.extend(units.into_iter().map(|unit| self.build.control(unit)));
        inputs.sort_unstable();
        inputs.dedup();
        Item { work: Work::Try(places[0], places[places.len() - 1] + 1, ears), inputs, outputs }
    }
    fn outputs(&self, place: u32) -> Vec<u32> {
        match self.order[place as usize] {
            Node::Gate(index) => vec![self.gates[index as usize].out],
            Node::Ff(ff) => vec![self.ff_out[ff as usize]],
            Node::Port(port) => self.ports[port as usize].outputs.iter().copied().filter(|signal| *signal > 1).collect(),
            Node::Control(_) => Vec::new(),
        }
    }

    fn kind(&self, work: &Work) -> Kind {
        match work {
            Work::Gate(table, _) => Kind::Gates(*table),
            Work::Ff(ff) => Kind::Ffs(ff >> 6),
            Work::Recur(recur) if recur.low == recur.high && recur.flip[0] != recur.flip[1] => Kind::Toggle,
            Work::Recur(_) => Kind::Recur,
            Work::Port(place) => match self.order[*place as usize] {
                Node::Port(port) if matches!(self.ports[port as usize].role, Role::Read | Role::Look) => Kind::Read,
                _ => Kind::Single,
            },
            _ => Kind::Single,
        }
    }
    /// Puts the steps for these items in an order. `given` are wires that some of them make, but that are not waited for.
    fn schedule(&mut self, items: Vec<Item>, given: &[u32], dense: &mut Dense, made: &mut Vec<u32>) {
        let mut makers: BTreeSet<u32> = items.iter().flat_map(|item| item.outputs.iter().copied()).collect();
        given.iter().for_each(|signal| {
            makers.remove(signal);
        });
        let mut waiting: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        let mut open = vec![0_u32; items.len()];
        let mut ready: BTreeMap<Kind, Vec<usize>> = BTreeMap::new();
        for (index, item) in items.iter().enumerate() {
            for signal in item.inputs.iter().filter(|signal| makers.contains(signal)) {
                waiting.entry(*signal).or_default().push(index);
                open[index] += 1;
            }
            if open[index] == 0 {
                ready.entry(self.kind(&item.work)).or_default().push(index);
            }
        }
        let mut left = items.len();
        let mut items: Vec<Option<Item>> = items.into_iter().map(Some).collect();
        while let Some(kind) = choose(&ready) {
            let first = [dense.ops.len() as u32, dense.ffs.len() as u32, dense.recurs.len() as u32];
            // what becomes ready on the way joins in
            while let Some(index) = ready.get_mut(&kind).and_then(Vec::pop) {
                let Some(item) = items[index].take() else { continue };
                left -= 1;
                let outputs = item.outputs.clone();
                self.put(item, dense, made);
                for signal in outputs {
                    for next in waiting.remove(&signal).unwrap_or_default() {
                        open[next] -= 1;
                        if open[next] == 0
                            && let Some(item) = &items[next]
                        {
                            ready.entry(self.kind(&item.work)).or_default().push(next);
                        }
                    }
                }
            }
            match kind {
                Kind::Gates(table) => {
                    dense.steps.push(Step::Gates(KERNELS[table as usize], first[0], dense.ops.len() as u32));
                }
                Kind::Ffs(unit) => dense.steps.push(Step::Ffs(unit, first[1], dense.ffs.len() as u32)),
                Kind::Recur => dense.steps.push(Step::Recurs(first[2], dense.recurs.len() as u32)),
                Kind::Toggle => dense.steps.push(Step::Toggles(first[2], dense.recurs.len() as u32)),
                Kind::Single | Kind::Read => {}
            }
        }
        debug_assert!(left == 0, "{left} things wait for each other");
    }
    fn put(&mut self, item: Item, dense: &mut Dense, made: &mut Vec<u32>) {
        match item.work {
            Work::Gate(_, op) => dense.ops.push(op),
            Work::Ff(ff) => {
                dense.ffs.push(Ff { at: ff & 63, data: self.ff_data[ff as usize], out: self.ff_out[ff as usize] });
            }
            Work::Recur(recur) => dense.recurs.push(recur),
            Work::Control(unit, wires, rank) => dense.steps.push(Step::Control(unit, wires, rank)),
            Work::Port(place) => dense.steps.push(Step::Port(place)),
            Work::Solve(number) => dense.steps.push(Step::Solve(number)),
            Work::Try(start, end, ears) => {
                let first = dense.ears.len() as u32;
                dense.ears.extend(ears);
                dense.steps.push(Step::Try(start, end, first, dense.ears.len() as u32));
            }
            Work::Again(items, cuts) => {
                let first = dense.cuts.len() as u32;
                for cut in &cuts {
                    let kept = self.build.wires(1);
                    dense.cuts.push((*cut, kept));
                }
                let last = dense.cuts.len() as u32;
                dense.steps.push(Step::Keep(first, last));
                let back = dense.steps.len() as u32;
                self.schedule(items, &cuts, dense, made);
                dense.steps.push(Step::Again(first, last, back));
                return; // those in it have noted what they make
            }
        }
        made.extend(item.outputs);
    }
}

/// Units of which no loop has to be told need not be looked after place by place.
fn forget_places(items: &mut [Item], told: &BTreeSet<u32>) {
    for item in items {
        match &mut item.work {
            Work::Control(unit, _, rank) if !told.contains(unit) => *rank = NONE,
            Work::Again(items, _) => forget_places(items, told),
            _ => {}
        }
    }
}

/// Single things first, as others wait for them; then what there is most of.
fn choose(ready: &BTreeMap<Kind, Vec<usize>>) -> Option<Kind> {
    let some = |kind: Kind| ready.get(&kind).filter(|list| !list.is_empty()).map(|_| kind);
    let many = || {
        let many = ready.iter().filter(|(kind, list)| !list.is_empty() && **kind != Kind::Read);
        many.max_by_key(|(_, list)| list.len()).map(|(kind, _)| *kind)
    };
    [Kind::Single, Kind::Toggle, Kind::Recur].into_iter().find_map(some).or_else(many).or_else(|| some(Kind::Read))
}
