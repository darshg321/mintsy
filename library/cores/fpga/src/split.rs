//! Takes a circuit apart into parts that have clocks of their own.
//!
//! What hangs on a slow clock has little to do while a fast one ticks hundreds of times, so the evaluators should not look at it in
//! the steps of the fast one. That works if the parts depend on each other in one direction only, and if what one part takes from
//! another goes into its registers, which look at it only when their own clock ticks. Clocks for which that is not so stay together.
use crate::circuit::{Block, Circuit, Ff, HIGH, LOW, Port, Role, Signal};
use crate::model::Model;
use crate::waves::groups;
use std::collections::{BTreeMap, BTreeSet};

/// More clocks than this are not looked into.
const CLOCKS_MAX: usize = 64;
const NONE: u32 = u32::MAX;

/// What a part takes from an earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Feed {
    pub from: usize,
    /// Its signal there and here.
    pub theirs: Signal,
    pub ours: Signal,
}

pub(crate) struct Piece<M> {
    pub circuit: Circuit<M>,
    /// Of the inputs and watched wires of the whole circuit: their signals here. Inputs that it does not have are all one signal that
    /// nobody reads, and watched wires that are not its own are low.
    pub inputs: Vec<Signal>,
    pub watched: Vec<Signal>,
    pub feeds: Vec<Feed>,
    /// Signals that later parts take.
    pub exports: Vec<Signal>,
    /// The signals of the whole circuit that it has, what they are here, and whether they are its own.
    pub names: Vec<(Signal, Signal, bool)>,
    /// Which of the blocks of the whole circuit it has, in its order.
    pub blocks: Vec<usize>,
}

/// Sets of clocks that stay together.
struct Union(Vec<usize>);
impl Union {
    fn find(&mut self, at: usize) -> usize {
        let above = self.0[at];
        if above == at {
            return at;
        }
        let root = self.find(above);
        self.0[at] = root;
        root
    }
    /// All clocks in this set stay together.
    fn join(&mut self, set: u64) {
        let mut members = bits(set);
        let Some(first) = members.next() else { return };
        for other in members {
            let (a, b) = (self.find(first), self.find(other));
            self.0[a.max(b)] = a.min(b);
        }
    }
}
fn bits(set: u64) -> impl Iterator<Item = usize> {
    (0..64).filter(move |bit| set >> bit & 1 == 1)
}

/// The parts, each after those that it takes something from. `None` when there is only one.
pub(crate) fn split<M: Model>(circuit: &Circuit<M>, inputs: &[Signal], watched: &[Signal]) -> Option<Vec<Piece<M>>> {
    let clocks_of =
        |block: &Block<M>| -> Vec<Signal> { block.ports.iter().filter_map(|port| port.clock.map(|clock| clock.0)).collect() };
    let clocks: BTreeSet<Signal> =
        circuit.ffs.iter().map(|ff| ff.clock).chain(circuit.blocks.iter().flat_map(clocks_of)).collect();
    if !(2..=CLOCKS_MAX).contains(&clocks.len()) {
        return None;
    }
    let clocks: Vec<Signal> = clocks.into_iter().collect();
    let number = |clock: Signal| clocks.binary_search(&clock).unwrap_or(0);
    // which clocks the registers have that a signal comes from
    let mut reach = vec![0_u64; circuit.signals as usize];
    let mut own_of_block: Vec<u64> = Vec::new();
    for ff in &circuit.ffs {
        reach[ff.q as usize] = 1 << number(ff.clock);
    }
    for block in &circuit.blocks {
        own_of_block.push(clocks_of(block).into_iter().fold(0, |set, clock| set | 1 << number(clock)));
    }
    loop {
        let mut is_new = false;
        for gate in &circuit.gates {
            let set = gate.inputs.iter().fold(0, |set, input| set | reach[*input as usize]);
            is_new |= set & !reach[gate.out as usize] != 0;
            reach[gate.out as usize] |= set;
        }
        for (block, own) in circuit.blocks.iter().zip(&mut own_of_block) {
            for port in &block.ports {
                if matches!(port.role, Role::Look | Role::Logic) {
                    *own = port.inputs.iter().fold(*own, |set, input| set | reach[*input as usize]);
                }
            }
            // one that hangs on pins only goes with the first clock
            let set = if *own == 0 { 1 } else { *own };
            for output in block.ports.iter().flat_map(|port| &port.outputs).filter(|signal| **signal > HIGH) {
                is_new |= set & !reach[*output as usize] != 0;
                reach[*output as usize] |= set;
            }
        }
        if !is_new {
            break;
        }
    }
    let of = |signal: Signal| reach[signal as usize];
    let mut union = Union((0..clocks.len()).collect());
    own_of_block.iter().for_each(|own| union.join(*own));
    // a clock from inside ticks at the very moment at which its maker does
    for (index, clock) in clocks.iter().enumerate().filter(|(_, clock)| !inputs.contains(clock)) {
        union.join(of(*clock) | 1 << index);
    }
    for ff in circuit.ffs.iter().filter(|ff| ff.is_async) {
        union.join(of(ff.reset) | 1 << number(ff.clock));
    }
    watched.iter().for_each(|signal| union.join(of(*signal)));

    let roots: Vec<usize> = (0..clocks.len()).map(|clock| union.find(clock)).collect();
    let mut after: Vec<Vec<u32>> = vec![Vec::new(); clocks.len()];
    let mut lead = |signals: &[Signal], clock: usize| {
        for from in signals.iter().flat_map(|signal| bits(of(*signal))) {
            let (from, to) = (roots[from], roots[clock]);
            if from != to && !after[from].contains(&(to as u32)) {
                after[from].push(to as u32);
            }
        }
    };
    for ff in &circuit.ffs {
        lead(&[ff.d, ff.enable, ff.reset], number(ff.clock));
    }
    for port in circuit.ports() {
        if let Some((clock, _)) = port.clock {
            lead(&port.inputs, number(clock));
        }
    }
    let order: Vec<Vec<u32>> =
        groups(&after).into_iter().filter(|group| group.iter().any(|clock| roots[*clock as usize] == *clock as usize)).collect();
    if order.len() < 2 {
        return None;
    }
    let mut part_of = vec![0; clocks.len()];
    for clock in 0..clocks.len() {
        part_of[clock] = order.iter().position(|group| group.contains(&(roots[clock] as u32))).unwrap_or(0);
    }
    let parts_of: Vec<u64> = reach.iter().map(|set| bits(*set).fold(0, |parts, clock| parts | 1 << part_of[clock])).collect();
    let of_block: Vec<usize> =
        own_of_block.iter().map(|own| if *own == 0 { part_of[0] } else { part_of[own.trailing_zeros() as usize] }).collect();

    let mut gate_of = vec![None; circuit.signals as usize];
    circuit.gates.iter().enumerate().for_each(|(index, gate)| gate_of[gate.out as usize] = Some(index));
    // Wires that only pass on a pin, such as a clock that leaves the chip again, would make a part count edges that it does not need:
    // they are a part of their own, behind the others.
    let passes_pins = watched.iter().any(|signal| *signal > HIGH && parts_of[*signal as usize] == 0);
    let count = order.len() + usize::from(passes_pins);
    let whole = Whole { circuit, inputs, watched, gate_of, parts_of, of_block, last: count - 1 };
    // from the last one to the first, as each says what it wants from earlier ones
    let mut wanted: Vec<BTreeSet<Signal>> = vec![BTreeSet::new(); count];
    let mut pieces: Vec<Piece<M>> = Vec::new();
    for part in (0..count).rev() {
        let is_own = |clock: Signal| part_of[number(clock)] == part;
        let ffs: Vec<usize> = (0..circuit.ffs.len()).filter(|index| is_own(circuit.ffs[*index].clock)).collect();
        pieces.push(whole.piece(part, &ffs, &mut wanted));
    }
    pieces.reverse();
    // the signals of feeds are known by their numbers in the part that makes them only now
    let numbers: Vec<BTreeMap<Signal, Signal>> =
        pieces.iter().map(|piece| piece.names.iter().map(|(whole, here, _)| (*whole, *here)).collect()).collect();
    for piece in &mut pieces {
        for feed in &mut piece.feeds {
            feed.theirs = numbers[feed.from][&feed.theirs];
        }
    }
    Some(pieces)
}

struct Whole<'a, M> {
    circuit: &'a Circuit<M>,
    inputs: &'a [Signal],
    watched: &'a [Signal],
    /// The gate that makes each signal.
    gate_of: Vec<Option<usize>>,
    /// The parts whose registers each signal comes from.
    parts_of: Vec<u64>,
    of_block: Vec<usize>,
    last: usize,
}

impl<M: Model> Whole<'_, M> {
    /// The part that shows a watched wire.
    fn shows(&self, signal: Signal) -> usize {
        let parts = self.parts_of[signal as usize];
        if parts == 0 { self.last } else { parts.trailing_zeros() as usize }
    }

    fn piece(&self, part: usize, ffs: &[usize], wanted: &mut [BTreeSet<Signal>]) -> Piece<M> {
        let mut names = vec![NONE; self.circuit.signals as usize];
        (names[LOW as usize], names[HIGH as usize]) = (LOW, HIGH);
        // the wire of inputs that are not there
        let mut signals = 3;
        let mut feeds = Vec::new();
        let mut gates: BTreeSet<usize> = BTreeSet::new();
        let mut open: Vec<Signal> = wanted[part].iter().copied().collect();
        for ff in ffs {
            let ff = &self.circuit.ffs[*ff];
            open.extend([ff.q, ff.d, ff.clock, ff.enable, ff.reset]);
        }
        let blocks: Vec<usize> = (0..self.circuit.blocks.len()).filter(|block| self.of_block[*block] == part).collect();
        for port in blocks.iter().flat_map(|block| &self.circuit.blocks[*block].ports) {
            open.extend(port.inputs.iter().chain(&port.outputs).copied().chain(port.clock.map(|clock| clock.0)));
        }
        open.extend(self.watched.iter().filter(|signal| self.shows(**signal) == part));
        while let Some(signal) = open.pop() {
            if names[signal as usize] != NONE {
                continue;
            }
            names[signal as usize] = signals;
            signals += 1;
            let parts = self.parts_of[signal as usize];
            if parts.is_power_of_two() && parts != 1 << part {
                let from = parts.trailing_zeros() as usize;
                feeds.push(Feed { from, theirs: signal, ours: names[signal as usize] });
                wanted[from].insert(signal);
                continue;
            }
            if let Some(index) = self.gate_of[signal as usize] {
                gates.insert(index);
                open.extend(&self.circuit.gates[index].inputs);
            }
        }
        let name = |signal: &Signal| names[*signal as usize];
        let mut circuit = Circuit { signals, ..Circuit::default() };
        for index in gates {
            let mut gate = self.circuit.gates[index].clone();
            gate.inputs.iter_mut().chain([&mut gate.out]).for_each(|signal| *signal = name(signal));
            circuit.gates.push(gate);
        }
        for index in ffs {
            let ff = self.circuit.ffs[*index];
            let [d, q, clock, enable, reset] = [ff.d, ff.q, ff.clock, ff.enable, ff.reset].map(|signal| name(&signal));
            circuit.ffs.push(Ff { d, q, clock, enable, reset, ..ff });
        }
        for index in &blocks {
            let block = &self.circuit.blocks[*index];
            let port = |port: &Port| Port {
                role: port.role,
                clock: port.clock.map(|(clock, falling)| (name(&clock), falling)),
                inputs: port.inputs.iter().map(name).collect(),
                enables: port.enables.clone(),
                outputs: port.outputs.iter().map(name).collect(),
            };
            circuit.blocks.push(Block { model: block.model.clone(), ports: block.ports.iter().map(port).collect() });
        }
        let has = |signal: &Signal| if name(signal) == NONE { 2 } else { name(signal) };
        let is_owner = |signal: usize| self.parts_of[signal] == 0 || self.parts_of[signal] >> part & 1 == 1;
        Piece {
            inputs: self.inputs.iter().map(has).collect(),
            watched: self.watched.iter().map(|signal| if self.shows(*signal) == part { name(signal) } else { LOW }).collect(),
            exports: wanted[part].iter().map(name).collect(),
            names: (0..names.len())
                .filter(|signal| names[*signal] != NONE)
                .map(|signal| (signal as Signal, names[signal], is_owner(signal)))
                .collect(),
            circuit,
            feeds,
            blocks,
        }
    }
}
