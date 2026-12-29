//! Bytes that an SPI master clocks into a shift register, in one piece instead of sixteen edges and more.
//!
//! A register often shares clock and data with something else, a display for example, and then every byte for that passes through it too: mostly the
//! same few bytes thousands of times. So what a byte did to the chip is kept, by the state before it.
use super::{Logic, STEPS_MAX};
use board::{Ctx, Level, PinId};

/// Data wires, and pins that move with the clock, up to which a byte is kept.
const WIRES: usize = 2;
const MOVING: usize = 8;
/// Bytes that are kept, a power of two.
const KEPT: usize = 4096;

#[derive(Default)]
pub(super) struct Bytes {
    /// The pins that this clock moves.
    moves_with: Option<(usize, Vec<PinId>)>,
    kept: Vec<Option<(Question, Answer)>>,
    /// Nodes that have moved within a step, and what the outputs drove before a byte.
    moved: Vec<usize>,
    was_driven: Vec<Option<bool>>,
}

/// Levels of all nodes and what the outputs drive, one bit for each node.
#[derive(Clone, Copy, PartialEq, Eq)]
struct State {
    now: u64,
    drives: u64,
    high: u64,
}

/// A chip at rest and the byte that comes: what the answer depends on. Nodes have small numbers here, so that thousands of these stay small.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Question {
    state: State,
    clock: u8,
    mode: u8,
    /// Node, byte and the level at rest after it.
    data: [Option<(u8, u8, bool)>; WIRES],
}

#[derive(Clone, Copy)]
struct Answer {
    state: State,
    out: [u8; MOVING],
}

impl Question {
    /// Where its answer is kept.
    fn place(&self) -> usize {
        let byte = self.data[0].map_or(0, |(_, byte, _)| u64::from(byte));
        let mixed = (self.state.now ^ self.state.high.rotate_left(23) ^ byte << 40).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (mixed >> 32) as usize % KEPT
    }
}

impl Logic {
    pub(super) fn takes_byte(&mut self, clock: PinId, mode: u8, moving: &mut Vec<PinId>) -> bool {
        // the first byte after a change of the mode goes edge by edge
        let rests = self.now == self.before && self.clocks_in.is_empty() && !self.users.is_empty();
        let clock = self.node_at(clock).filter(|node| self.nodes[*node].by_edge && self.now[*node] == (mode & 2 != 0));
        let Some(clock) = clock.filter(|_| rests) else { return false };
        if self.bytes.moves_with.as_ref().is_none_or(|(known, _)| *known != clock) {
            self.bytes.moves_with = Some((clock, self.moved_by(clock)));
        }
        moving.extend(self.bytes.moves_with.iter().flat_map(|(_, pins)| pins));
        true
    }

    pub(super) fn byte(&mut self, ctx: &mut Ctx, clock: PinId, data: &[(PinId, u8)], mode: u8, out: &mut Vec<(PinId, u8)>) {
        let Some(clock) = self.node_at(clock) else { return };
        self.bytes.was_driven.clone_from(&self.driven);
        let first = out.len();
        out.extend(self.bytes.moves_with.iter().flat_map(|(_, pins)| pins).map(|pin| (*pin, 0)));
        let out = &mut out[first..];

        let question = self.question(ctx, clock, data, mode).filter(|_| out.len() <= MOVING);
        let known = question.and_then(|question| self.bytes.kept.get(question.place()).copied().flatten());
        if let Some((_, answer)) = known.filter(|(asked, _)| Some(*asked) == question) {
            self.become_state(answer.state);
            out.iter_mut().zip(answer.out).for_each(|((_, bits), known)| *bits = known);
        } else if !self.shift(ctx, clock, data, mode, out) {
            self.fresh = true;
            self.run(ctx);
        } else if let Some(question) = question {
            let mut bytes = [0; MOVING];
            bytes.iter_mut().zip(out).for_each(|(byte, (_, bits))| *byte = *bits);
            self.bytes.kept.resize(KEPT, None);
            self.bytes.kept[question.place()] = Some((question, Answer { state: self.state(), out: bytes }));
        }
        for index in 0..self.nodes.len() {
            let (node, level) = (&self.nodes[index], self.driven[index]);
            if let (Some(pin), true) = (node.pin, level != self.bytes.was_driven[index]) {
                self.drive(ctx, pin, node.side, level);
            }
        }
    }

    /// `None` when there are too many nodes or wires.
    fn question(&self, ctx: &Ctx, clock: usize, data: &[(PinId, u8)], mode: u8) -> Option<Question> {
        if self.nodes.len() > 64 || data.len() > WIRES {
            return None;
        }
        let wire = |(pin, bits): &(PinId, u8)| Some((self.node_at(*pin)? as u8, *bits, ctx.level(*pin) == Level::High));
        let data = std::array::from_fn(|at| data.get(at).and_then(wire));
        Some(Question { state: self.state(), clock: clock as u8, mode, data })
    }
    fn state(&self) -> State {
        let bit = |on: bool, at: usize| u64::from(on) << at;
        let now = self.now.iter().enumerate().fold(0, |all, (at, level)| all | bit(*level, at));
        let outputs = self.driven.iter().enumerate();
        let (drives, high) = outputs.fold((0, 0), |(drives, high), (at, level)| {
            (drives | bit(level.is_some(), at), high | bit(*level == Some(true), at))
        });
        State { now, drives, high }
    }
    fn become_state(&mut self, state: State) {
        for at in 0..self.nodes.len() {
            let is = |bits: u64| bits >> at & 1 != 0;
            (self.now[at], self.before[at]) = (is(state.now), is(state.now));
            self.driven[at] = is(state.drives).then(|| is(state.high));
        }
    }

    /// Edge by edge, but only inside the chip. False when it does not come to rest.
    fn shift(&mut self, ctx: &Ctx, clock: usize, data: &[(PinId, u8)], mode: u8, out: &mut [(PinId, u8)]) -> bool {
        let (idle, late) = (mode & 2 != 0, mode & 1 != 0);
        let mut is_quiet = true;
        for bit in 0..8 {
            if late {
                is_quiet &= self.step(clock, !idle);
            }
            for (pin, bits) in data {
                if let Some(node) = self.node_at(*pin) {
                    is_quiet &= self.step(node, bits << bit & 0x80 != 0);
                }
            }
            for (pin, bits) in &mut *out {
                let level = self.node_at(*pin).and_then(|node| self.driven[node]);
                *bits = *bits << 1 | u8::from(level != Some(false));
            }
            is_quiet &= self.step(clock, late == idle);
            if !late {
                is_quiet &= self.step(clock, idle);
            }
        }
        // the wires are at rest between the bytes
        for (pin, _) in data {
            if let Some(node) = self.node_at(*pin) {
                is_quiet &= self.step(node, ctx.level(*pin) == Level::High);
            }
        }
        is_quiet
    }

    /// The same for a change of one input within a byte: only the cells that it reaches, and the pins stay as they are until the end.
    /// `false` when it does not come to rest.
    fn step(&mut self, input: usize, level: bool) -> bool {
        if self.now[input] == level {
            return true;
        }
        self.now[input] = level;
        self.bytes.moved.clear();
        self.bytes.moved.push(input);
        for _ in 0..STEPS_MAX {
            let mut look = self.bytes.moved.iter().fold(0, |all, node| all | self.users[*node]);
            while look != 0 {
                let cell = &self.cells[look.trailing_zeros() as usize];
                look &= look - 1;
                let (now, before) = (Self::bits(&self.now, &cell.inputs), Self::bits(&self.before, &cell.inputs));
                let Some(row) = cell.table.row(now, before) else { continue };
                for (out, node) in row.outputs.iter().zip(&cell.outputs) {
                    let level = Self::level(*out, self.driven[*node], now & row.data != 0);
                    if level != self.driven[*node] {
                        self.next.push((*node, level));
                    }
                }
            }
            for node in self.bytes.moved.drain(..) {
                self.before[node] = self.now[node];
            }
            for (node, level) in self.next.drain(..) {
                self.driven[node] = level;
                if self.nodes[node].pin.is_none() && self.now[node] != (level == Some(true)) {
                    self.now[node] = level == Some(true);
                    self.bytes.moved.push(node);
                }
            }
            if self.bytes.moved.is_empty() {
                return true;
            }
        }
        false
    }

    /// Outputs that a clock can change: through flip-flops that it clocks itself and through everything without a clock.
    fn moved_by(&self, clock: usize) -> Vec<PinId> {
        let mut reached = vec![clock];
        let mut at = 0;
        while let Some(node) = reached.get(at).copied() {
            at += 1;
            for cell in &self.cells {
                let Some(place) = cell.inputs.iter().position(|input| *input == node) else { continue };
                if cell.clocks == 0 || cell.clocks & (1 << place) != 0 {
                    let new = cell.outputs.iter().filter(|output| !reached.contains(output));
                    let new: Vec<usize> = new.copied().collect();
                    reached.extend(new);
                }
            }
        }
        reached[1..].iter().filter_map(|node| self.nodes[*node].pin).collect()
    }
}
