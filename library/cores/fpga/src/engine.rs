//! Runs a circuit. Only what changes costs time.
//!
//! No values are stored per wire. A gate keeps the index into its table, and a wire that changes flips one bit in each
//! index that it feeds. A gate whose index changed is marked in a bit map ordered by depth, so that going through the map
//! once evaluates every gate at most once, after all its inputs. Flip-flops lie 64 to a unit that shares clock, enable and
//! reset; per unit there is a word with the outputs and a word with the bits where input and output differ. A clock edge
//! looks only at units that may change ("hot") and flips just those bits. When no unit of a clock is hot, all its further
//! edges are skipped at once.
use crate::circuit::HIGH;
use crate::model::{Access, Model};
use crate::streams::Streams;
use std::ops::Range;

/// Who listens to a wire: gates first, then everything else.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Span {
    pub start: u32,
    pub gates: u16,
    pub others: u32,
}

/// A listener that is no gate: kind in the upper three bits, then what the kind needs.
pub(crate) mod listener {
    pub const KIND: u32 = 29;
    /// Data input of a flip-flop: unit and bit.
    pub const DATA: u32 = 1;
    pub const ENABLE: u32 = 2;
    pub const RESET: u32 = 3;
    /// Bit of an input word of a port.
    pub const WORD: u32 = 4;
    pub const CLOCK: u32 = 5;
    /// A wire that somebody outside watches.
    pub const WATCH: u32 = 6;
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Node {
    /// The truth table, or the port that this node is.
    pub table: u64,
    pub span: Span,
    pub index: u8,
    pub out: u8,
    /// It is a port of a block that follows its inputs without a clock.
    pub is_port: bool,
}

/// Bits of `Unit::control`.
pub(crate) const ENABLED: u8 = 1;
pub(crate) const RESETTING: u8 = 2;

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Unit {
    /// Outputs.
    pub q: u64,
    /// Where data and output differ.
    pub pending: u64,
    /// What a reset leaves, and the bits in use.
    pub reset_to: u64,
    pub used: u64,
    pub control: u8,
    pub is_async: bool,
    /// It writes to a memory.
    pub is_write: bool,
    /// The port of a block plus one; 0 for flip-flops.
    pub port: u32,
}

/// A port of a memory or multiplier.
pub(crate) struct PortState {
    pub block: u32,
    /// Which port of the block.
    pub number: u32,
    pub out: u64,
    /// First of its outputs in `Wiring::port_spans`.
    pub spans: u32,
    /// Its input words in `Live::words`.
    pub words: Range<usize>,
    /// The node of the part that follows without a clock.
    pub node: Option<u32>,
    /// The unit of the part with one.
    pub unit: u32,
    /// It shows a place of a memory without a clock.
    pub looks: bool,
}

pub(crate) struct BlockState<M> {
    pub model: M,
    /// The units and nodes that have to look again after a write.
    pub units: Vec<u32>,
    pub nodes: Vec<u32>,
    /// Number of write ports.
    pub writers: usize,
}

/// The units clocked by the two edges of a wire, as words of the hot map.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClockNet {
    pub rising: Range<usize>,
    pub falling: Range<usize>,
    pub level: bool,
}

/// What does not change while running.
#[derive(Default)]
pub(crate) struct Wiring {
    pub listeners: Vec<u32>,
    /// One per bit of every unit.
    pub ff_spans: Vec<Span>,
    pub port_spans: Vec<Span>,
    /// Wires driven from outside: what they feed besides clocks, and the clock they are.
    pub inputs: Vec<(Span, Option<u32>)>,
    /// Unit and node behind each input word of a port (`u32::MAX`: none).
    pub word_unit: Vec<u32>,
    pub word_node: Vec<u32>,
}

/// What a changing wire touches.
#[derive(Default)]
pub(crate) struct Live {
    pub nodes: Vec<Node>,
    pub dirty: Vec<u64>,
    /// One bit per word of `dirty`.
    pub summary: Vec<u64>,
    pub units: Vec<Unit>,
    pub hot: Vec<u64>,
    pub words: Vec<u64>,
    pub clocks: Vec<ClockNet>,
    /// Clock wires that moved while the gates settled.
    pub ticks: Vec<u32>,
    /// Units whose asynchronous reset became active.
    pub resets: Vec<u32>,
    pub watched: Vec<u64>,
    pub watched_changed: bool,
    /// Watched wires that nobody hears about at once, see `streams`.
    pub quiet: Vec<u64>,
}

/// The signals of the circuit behind everything here, for handing over.
#[derive(Default)]
pub(crate) struct Signals {
    /// Inputs and output of every node that is a gate.
    pub gates: Vec<(Vec<u32>, u32)>,
    /// Data and output of the flip-flops, by unit and bit.
    pub ffs: Vec<[u32; 2]>,
    /// Enable and reset of the units.
    pub controls: Vec<[u32; 2]>,
    pub clocks: Vec<u32>,
    pub ports: Vec<PortSignals>,
    pub inputs: Vec<u32>,
    pub watched: Vec<u32>,
}

pub(crate) struct PortSignals {
    pub inputs: Vec<u32>,
    pub outputs: Vec<u32>,
}

pub struct Engine<M> {
    pub(crate) signals: Signals,
    pub(crate) wiring: Wiring,
    pub(crate) live: Live,
    pub(crate) blocks: Vec<BlockState<M>>,
    pub(crate) ports: Vec<PortState>,
    /// Units and the bits that flip, collected before anything moves.
    flips: Vec<(u32, u64)>,
    /// Write ports that were clocked. They wait until all others have read.
    writes: Vec<u32>,
    /// Levels of the inputs.
    pub(crate) levels: Vec<bool>,
    pub(crate) streams: Streams,
    /// What was last seen of each follower.
    follows: Vec<bool>,
    /// The gates kept changing and were stopped.
    pub oscillates: bool,
    pub evaluations: u64,
}

const NONE: u32 = u32::MAX;
/// Evaluations of the average gate in one go before a loop counts as oscillating.
const ROUNDS_MAX: usize = 64;

impl Live {
    #[inline]
    fn mark(&mut self, node: usize) {
        self.dirty[node >> 6] |= 1 << (node & 63);
        self.summary[node >> 12] |= 1 << (node >> 6 & 63);
    }
    #[inline]
    fn heat(&mut self, unit: usize) {
        self.hot[unit >> 6] |= 1 << (unit & 63);
    }

    /// The wire with these listeners changed.
    #[inline]
    fn spread(&mut self, wiring: &Wiring, span: Span) {
        let start = span.start as usize;
        let middle = start + usize::from(span.gates);
        for listener in &wiring.listeners[start..middle] {
            let node = (listener >> 3) as usize;
            self.nodes[node].index ^= 1 << (listener & 7);
            self.mark(node);
        }
        for listener in &wiring.listeners[middle..middle + span.others as usize] {
            self.tell(wiring, *listener);
        }
    }

    #[inline]
    fn tell(&mut self, wiring: &Wiring, listener: u32) {
        let rest = (listener & ((1 << listener::KIND) - 1)) as usize;
        match listener >> listener::KIND {
            listener::DATA => {
                self.units[rest >> 6].pending ^= 1 << (rest & 63);
                self.heat(rest >> 6);
            }
            listener::ENABLE => {
                self.units[rest].control ^= ENABLED;
                self.heat(rest);
            }
            listener::RESET => {
                let unit = &mut self.units[rest];
                unit.control ^= RESETTING;
                if unit.is_async && unit.control & RESETTING != 0 {
                    self.resets.push(rest as u32);
                }
                self.heat(rest);
            }
            listener::WORD => {
                self.words[rest >> 6] ^= 1 << (rest & 63);
                let (unit, node) = (wiring.word_unit[rest >> 6], wiring.word_node[rest >> 6]);
                if unit != NONE {
                    self.heat(unit as usize);
                }
                if node != NONE {
                    self.mark(node as usize);
                }
            }
            listener::CLOCK => {
                self.clocks[rest].level ^= true;
                self.ticks.push(rest as u32);
            }
            _ => {
                self.watched[rest >> 6] ^= 1 << (rest & 63);
                self.watched_changed |= self.quiet[rest >> 6] >> (rest & 63) & 1 == 0;
            }
        }
    }
}

impl<M: Model> Engine<M> {
    /// `start`: the units and those of their flip-flops that start high.
    pub(crate) fn new(
        signals: Signals,
        wiring: Wiring,
        live: Live,
        blocks: Vec<BlockState<M>>,
        ports: Vec<PortState>,
        start: Vec<(u32, u64)>,
    ) -> Self {
        let levels = vec![false; wiring.inputs.len()];
        let mut engine = Self {
            signals,
            wiring,
            live,
            blocks,
            ports,
            flips: start,
            writes: Vec::new(),
            levels,
            streams: Streams::default(),
            follows: Vec::new(),
            oscillates: false,
            evaluations: 0,
        };
        // everything is low; one look at everything makes it true
        for node in 0..engine.live.nodes.len() {
            engine.live.mark(node);
        }
        for unit in 0..engine.live.units.len() {
            let state = engine.live.units[unit];
            engine.live.heat(unit);
            if state.is_async && state.control & RESETTING != 0 {
                engine.live.resets.push(unit as u32);
            }
        }
        engine.apply();
        engine.settle();
        engine.live.watched_changed = true;
        engine
    }

    // ---- handing over ----------------------------------------------------------------------------------------
    /// Writes down the levels of all signals.
    pub(crate) fn export(&self, levels: &mut [bool]) {
        levels[HIGH as usize] = true;
        for ((_, out), node) in self.signals.gates.iter().zip(&self.live.nodes).filter(|(_, node)| !node.is_port) {
            levels[*out as usize] = node.out == 1;
        }
        for (index, unit) in self.live.units.iter().enumerate().filter(|(_, unit)| unit.used != 0) {
            for bit in (0..64).filter(|bit| unit.used >> bit & 1 == 1) {
                levels[self.signals.ffs[index << 6 | bit][1] as usize] = unit.q >> bit & 1 == 1;
            }
        }
        for (signals, port) in self.signals.ports.iter().zip(&self.ports) {
            for (bit, signal) in signals.outputs.iter().enumerate().filter(|(_, signal)| **signal > HIGH) {
                levels[*signal as usize] = port.out >> bit & 1 == 1;
            }
        }
        for (signal, level) in self.signals.inputs.iter().zip(&self.levels) {
            levels[*signal as usize] = *level;
        }
    }
    /// Goes on from these levels, which must be settled.
    pub(crate) fn adopt(&mut self, levels: &[bool]) {
        let at = |signal: u32| levels[signal as usize];
        let live = &mut self.live;
        for ((inputs, out), node) in self.signals.gates.iter().zip(&mut live.nodes).filter(|(_, node)| !node.is_port) {
            node.index = inputs.iter().enumerate().fold(0, |index, (pin, signal)| index | u8::from(at(*signal)) << pin);
            node.out = u8::from(at(*out));
        }
        for (index, unit) in live.units.iter_mut().enumerate().filter(|(_, unit)| unit.used != 0) {
            (unit.q, unit.pending) = (0, 0);
            for bit in (0..64).filter(|bit| unit.used >> bit & 1 == 1) {
                let [data, out] = self.signals.ffs[index << 6 | bit].map(at);
                unit.q |= u64::from(out) << bit;
                unit.pending |= u64::from(data != out) << bit;
            }
            let [enable, reset] = self.signals.controls[index].map(at);
            unit.control = if enable { ENABLED } else { 0 } | if reset { RESETTING } else { 0 };
        }
        live.words.fill(0);
        for (signals, port) in self.signals.ports.iter().zip(&mut self.ports) {
            for (index, signal) in signals.inputs.iter().enumerate() {
                live.words[port.words.start + (index >> 6)] |= u64::from(at(*signal)) << (index & 63);
            }
            let outputs = signals.outputs.iter().enumerate();
            port.out = outputs.fold(0, |out, (bit, signal)| out | u64::from(*signal > HIGH && at(*signal)) << bit);
        }
        for (signal, clock) in self.signals.clocks.iter().zip(&mut live.clocks) {
            clock.level = at(*signal);
        }
        for (signal, level) in self.signals.inputs.iter().zip(&mut self.levels) {
            *level = at(*signal);
        }
        live.watched.fill(0);
        for (index, signal) in self.signals.watched.iter().enumerate() {
            live.watched[index >> 6] |= u64::from(at(*signal)) << (index & 63);
        }
        // any unit may have something to do; the first clock edge finds out
        for (index, unit) in live.units.iter().enumerate() {
            let is_used = unit.used != 0 || unit.port != 0;
            live.hot[index >> 6] = live.hot[index >> 6] & !(1 << (index & 63)) | u64::from(is_used) << (index & 63);
        }
    }
    pub(crate) fn models(&mut self) -> impl Iterator<Item = &mut M> {
        self.blocks.iter_mut().map(|block| &mut block.model)
    }
    pub(crate) fn stream(&mut self, streams: Streams) {
        self.live.quiet.fill(0);
        for wire in streams.quiet() {
            self.live.quiet[(wire >> 6) as usize] |= 1 << (wire & 63);
        }
        self.streams = streams;
        self.follows = (0..self.streams.followers.len()).map(|index| self.is_opposite(index)).collect();
    }
    /// Does this follower have the other level than its clock?
    pub(crate) fn is_opposite(&self, follower: usize) -> bool {
        let (wire, clock) = self.streams.followers[follower];
        self.watched(wire as usize) != self.levels[clock]
    }
    #[inline]
    fn look_at_followers(&mut self) {
        for index in 0..self.follows.len() {
            let now = self.is_opposite(index);
            self.live.watched_changed |= std::mem::replace(&mut self.follows[index], now) != now;
        }
    }
    pub(crate) fn note_change(&mut self) {
        self.live.watched_changed = true;
    }

    /// Level of watched wire `index`, in the order given when the circuit was compiled.
    pub fn watched(&self, index: usize) -> bool {
        self.live.watched[index >> 6] >> (index & 63) & 1 == 1
    }
    /// Watched wires as a bit map.
    pub fn watched_words(&self) -> &[u64] {
        &self.live.watched
    }
    /// Did a watched wire change since `take_changed`?
    pub fn has_changed(&self) -> bool {
        self.live.watched_changed
    }
    /// The same, and forgets it.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.live.watched_changed)
    }

    /// Sets an input and lets the circuit settle.
    pub fn set(&mut self, input: usize, level: bool) {
        if self.levels[input] == level {
            return;
        }
        self.levels[input] = level;
        let (span, clock) = self.wiring.inputs[input];
        if let Some(clock) = clock {
            let clock = &mut self.live.clocks[clock as usize];
            clock.level = level;
            let units = if level { clock.rising.clone() } else { clock.falling.clone() };
            self.collect(units);
            self.write();
        }
        self.live.spread(&self.wiring, span);
        self.apply();
        self.settle();
        self.look_at_followers();
    }

    pub fn level(&self, input: usize) -> bool {
        self.levels[input]
    }
    /// Nothing in the circuit reads this input.
    pub fn is_unused(&self, input: usize) -> bool {
        let (span, clock) = &self.wiring.inputs[input];
        clock.is_none() && span.gates == 0 && span.others == 0
    }
    /// Would edges of this input change nothing?
    pub fn is_idle(&self, input: usize) -> bool {
        let (span, clock) = &self.wiring.inputs[input];
        let is_cold = |units: &Range<usize>| self.live.hot[units.clone()].iter().all(|w| *w == 0);
        let clock_is_cold = clock.is_none_or(|clock| {
            let clock = &self.live.clocks[clock as usize];
            is_cold(&clock.rising) && is_cold(&clock.falling)
        });
        clock_is_cold && span.gates == 0 && span.others == 0
    }
    /// Does anything listen to the falling edges of this input?
    pub fn needs_falling(&self, input: usize) -> bool {
        let (span, clock) = &self.wiring.inputs[input];
        span.gates > 0 || span.others > 0 || clock.is_some_and(|c| !self.live.clocks[c as usize].falling.is_empty())
    }
    /// Edges of several inputs at the same moment: every flip-flop takes what was there before all of them. The flag says
    /// that nobody hears the falling edges, so that the level does not count.
    pub fn tick(&mut self, edges: &[(usize, bool, bool)]) {
        for (input, up, _) in edges {
            if let Some(clock) = self.wiring.inputs[*input].1 {
                let clock = &self.live.clocks[clock as usize];
                let units = if *up { clock.rising.clone() } else { clock.falling.clone() };
                self.collect(units);
            }
        }
        self.write();
        for (input, up, _) in edges.iter().filter(|(_, _, rising_only)| !rising_only) {
            if std::mem::replace(&mut self.levels[*input], *up) != *up {
                let (span, clock) = self.wiring.inputs[*input];
                if let Some(clock) = clock {
                    self.live.clocks[clock as usize].level = *up;
                }
                self.live.spread(&self.wiring, span);
            }
        }
        self.apply();
        self.settle();
        self.look_at_followers();
    }

    /// Finds what changes at a clock edge, from the values before the edge.
    #[inline]
    fn collect(&mut self, words: Range<usize>) {
        for word in words {
            let mut hot = std::mem::take(&mut self.live.hot[word]);
            while hot != 0 {
                let index = word << 6 | hot.trailing_zeros() as usize;
                hot &= hot - 1;
                let unit = &self.live.units[index];
                if unit.is_write {
                    self.writes.push(unit.port - 1);
                    continue;
                }
                if unit.port != 0 {
                    self.clock_port(index);
                    continue;
                }
                let flips = match unit.control {
                    ENABLED => unit.pending,
                    // the reset of a flip-flop without asynchronous reset waits for clock and enable
                    c if c & RESETTING != 0 && !unit.is_async && c & ENABLED != 0 => (unit.q ^ unit.reset_to) & unit.used,
                    _ => 0,
                };
                if flips != 0 {
                    self.flips.push((index as u32, flips));
                }
            }
        }
    }

    fn clock_port(&mut self, index: usize) {
        let port = &self.ports[self.live.units[index].port as usize - 1];
        let model = &mut self.blocks[port.block as usize].model;
        let (number, words) = (port.number as usize, &self.live.words[port.words.clone()]);
        if port.node.is_some() {
            if model.clock(words) {
                self.live.heat(index);
                // its outputs follow with the gates
                self.flips.push((index as u32, 0));
            }
        } else {
            let new = match model.access(number, words[0]) {
                Access::Keep => return,
                Access::Row(row) => model.select(number, words[0], model.word(row)),
                Access::Fixed(value) => value,
            };
            if new != port.out {
                self.flips.push((index as u32, port.out ^ new));
            }
        }
    }

    /// Carries out the writes, of several at the same moment in the order of the ports.
    #[inline]
    fn write(&mut self) {
        if self.writes.is_empty() {
            return;
        }
        self.writes.sort_unstable();
        for port in self.writes.drain(..) {
            let port = &self.ports[port as usize];
            let BlockState { model, units, nodes, writers } = &mut self.blocks[port.block as usize];
            let Some(write) = model.change(port.number as usize, self.live.words[port.words.start]) else { continue };
            // a write that makes no difference now may do so when another port writes at the same moment
            if *writers > 1 {
                self.live.heat(port.unit as usize);
            }
            if model.store(&write) {
                for unit in units {
                    self.live.heat(*unit as usize);
                }
                for node in nodes {
                    self.live.mark(*node as usize);
                }
            }
        }
    }

    /// Makes the collected changes.
    #[inline]
    fn apply(&mut self) {
        for at in 0..self.flips.len() {
            let (index, mut flips) = self.flips[at];
            let unit = &mut self.live.units[index as usize];
            let (spans, base) = if unit.port == 0 {
                unit.q ^= flips;
                unit.pending ^= flips;
                (&self.wiring.ff_spans, (index as usize) << 6)
            } else {
                let port = &mut self.ports[unit.port as usize - 1];
                port.out ^= flips;
                if let Some(node) = port.node {
                    self.live.mark(node as usize);
                }
                (&self.wiring.port_spans, port.spans as usize)
            };
            while flips != 0 {
                let span = spans[base + flips.trailing_zeros() as usize];
                flips &= flips - 1;
                self.live.spread(&self.wiring, span);
            }
        }
        self.flips.clear();
    }

    /// Evaluates gates, then the clocks and resets that they moved, until all is quiet.
    #[inline]
    fn settle(&mut self) {
        loop {
            self.settle_gates();
            if !self.live.resets.is_empty() {
                let resets = std::mem::take(&mut self.live.resets);
                for index in &resets {
                    let unit = &self.live.units[*index as usize];
                    // it may have ended again
                    let active = unit.control & RESETTING != 0;
                    let flips = if active { (unit.q ^ unit.reset_to) & unit.used } else { 0 };
                    if flips != 0 {
                        self.flips.push((*index, flips));
                    }
                }
                self.live.resets = resets;
                self.live.resets.clear();
            } else if !self.live.ticks.is_empty() {
                let ticks = std::mem::take(&mut self.live.ticks);
                for tick in &ticks {
                    let clock = &self.live.clocks[*tick as usize];
                    let units = if clock.level { clock.rising.clone() } else { clock.falling.clone() };
                    self.collect(units);
                }
                self.write();
                self.live.ticks = ticks;
                self.live.ticks.clear();
            } else {
                return;
            }
            self.apply();
        }
    }

    #[inline]
    fn settle_gates(&mut self) {
        let mut budget = self.live.nodes.len() * ROUNDS_MAX;
        // a loop may mark an earlier gate again, so go on until a whole pass finds nothing
        while let Some(top) = self.live.summary.iter().position(|s| *s != 0) {
            for group in top..self.live.summary.len() {
                while self.live.summary[group] != 0 {
                    let word = group << 6 | self.live.summary[group].trailing_zeros() as usize;
                    self.live.summary[group] &= self.live.summary[group] - 1;
                    while self.live.dirty[word] != 0 {
                        let node = word << 6 | self.live.dirty[word].trailing_zeros() as usize;
                        self.live.dirty[word] &= self.live.dirty[word] - 1;
                        self.evaluate(node);
                        budget = budget.saturating_sub(1);
                        if budget == 0 {
                            self.give_up();
                            return;
                        }
                    }
                }
            }
        }
    }

    #[inline]
    fn evaluate(&mut self, index: usize) {
        self.evaluations += 1;
        let node = &mut self.live.nodes[index];
        if node.is_port {
            let port = node.table as usize;
            self.evaluate_port(port);
            return;
        }
        let out = (node.table >> (node.index & 63) & 1) as u8;
        if out != node.out {
            node.out = out;
            let span = node.span;
            self.live.spread(&self.wiring, span);
        }
    }

    fn evaluate_port(&mut self, index: usize) {
        let port = &mut self.ports[index];
        let model = &mut self.blocks[port.block as usize].model;
        let (number, words) = (port.number as usize, &self.live.words[port.words.clone()]);
        let new = if port.looks {
            match model.access(number, words[0]) {
                Access::Keep => return,
                Access::Row(row) => model.select(number, words[0], model.word(row)),
                Access::Fixed(value) => value,
            }
        } else {
            model.outputs(words)
        };
        let mut flips = port.out ^ new;
        port.out = new;
        let base = port.spans as usize;
        while flips != 0 {
            let span = self.wiring.port_spans[base + flips.trailing_zeros() as usize];
            flips &= flips - 1;
            self.live.spread(&self.wiring, span);
        }
    }

    fn give_up(&mut self) {
        self.oscillates = true;
        self.live.dirty.fill(0);
        self.live.summary.fill(0);
    }
}
