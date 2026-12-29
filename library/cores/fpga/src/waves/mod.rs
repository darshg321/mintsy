//! Runs a circuit many clock edges at a time.
//!
//! The value of a wire is a word of 256 bits: bit `k` is its level at position `k` of a block, and step `k` is the clock edge
//! between the positions `k` and `k + 1`. A gate does its up to 255 steps at once with a few logical operations, and a
//! flip-flop is a shift by one. What depends on itself, a counter for example, is solved at once if it can be; the other loops are
//! computed again until nothing changes any more. That is exact: whatever is right up to position `k` makes everything right up
//! to `k + 1`, and there is only one solution. Gates and flip-flops are in an order in which everything comes after what it
//! depends on, except in loops, so that a loop has settled before anything that only listens to it is computed.
//!
//! There are two ways through a block. When little changes, only what has to be computed again is (`propagate`). When much does,
//! everything is, without asking (`dense`), which is ten times less work for each gate.
//!
//! A block looks into the future on the assumption that no input moves. The caller goes through its positions one
//! visible change after the other (`advance`). When it moves an input, what hangs on that is computed again for the rest of the block
//! (`turn`), or the rest is forgotten if that is most of the circuit.
mod blocks;
mod dense;
mod kernels;
mod layout;
mod loops;
mod plan;
mod wave;

use crate::circuit::Role;
use crate::edges::Walker;
use crate::model::Model;
use crate::streams::Streams;
use board::Ns;
use dense::Dense;
pub use layout::compile;
pub(crate) use layout::{compile_part, groups};
use loops::Loop;
use wave::{Gaps, POSITIONS, Wave};

/// Steps of the longest block.
pub const STEPS: usize = POSITIONS - 1;
/// A block of so many steps is a short one.
const SHORT: usize = 24;
/// Computing a gate and keeping track of what follows from it is so much more work than just computing it.
const TRACKING: u64 = 12;
/// Blocks without keeping track after which it is looked whether that is still better: at first, and at most.
const TRUST: [u32; 2] = [64, 4096];
/// With so few steps of a block used on average the other evaluator is faster.
const INTERRUPTED: usize = 24;

/// A gate of four inputs; those that it does not need are low.
#[derive(Debug, Clone, Copy, Default)]
struct Gate {
    inputs: [u32; 4],
    out: u32,
    table: u32,
}

/// What stands at a place of the evaluation order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Node {
    Gate(u32),
    /// Clock enable and reset of a unit.
    Control(u32),
    /// Unit and bit.
    Ff(u32),
    /// Port of a memory or multiplier.
    Port(u32),
}

/// Up to 64 flip-flops with the same clock edge, enable and reset.
#[derive(Debug, Clone, Default)]
struct Unit {
    domain: u32,
    enable: u32,
    reset: u32,
    is_async: bool,
    used: u64,
    /// What a reset leaves.
    reset_to: u64,
    /// Outputs at the start of the block, and where the input differs from them, unless nobody has looked yet: see `Waves::pending`.
    q: u64,
    pending: u64,
    is_pending_known: bool,
    /// Computed in this block.
    touched: u64,
    /// The waves that the masks below are made of.
    made_of: [Wave; 3],
    /// Steps at which it takes something in, and the reset as the flip-flops see it.
    takes: Wave,
    resets: Wave,
    /// Positions at which they keep what they have, see `Wave::fill`.
    gaps: Gaps,
}

/// One edge direction of one clock wire.
#[derive(Debug, Clone, Default)]
struct Domain {
    /// Steps of the present block that are edges of it.
    steps: Wave,
    /// Units, and ports of memories and multipliers, that it clocks. The units with something in loops that cannot be solved are
    /// the first ones, so many.
    units: Vec<u32>,
    tried: usize,
    ports: Vec<u32>,
    /// It runs, but was left out of the block because nothing waited for it.
    left_out: bool,
}

/// A clock wire that is an input.
#[derive(Debug, Clone, Copy, Default)]
struct ClockInput {
    rising: Option<u32>,
    falling: Option<u32>,
}

/// A clock wire that the circuit itself moves.
#[derive(Debug, Clone, Copy)]
struct Derived {
    signal: u32,
    edges: ClockInput,
    level: bool,
}

#[derive(Debug, Clone, Copy)]
struct Input {
    signal: u32,
    /// What the circuit calls it.
    name: u32,
    clock: ClockInput,
    /// It is more than a clock: a gate reads it, or somebody outside sees it.
    is_read: bool,
    /// It gets to a reset that does not wait for a clock.
    resets: bool,
}

/// A clock edge that the caller plans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tick {
    pub time: Ns,
    pub input: u32,
    pub up: bool,
}

const NONE: u32 = u32::MAX;

/// Up to so many steps of another evaluator are laid out one by one, see `Waves::take`.
const RUNS: usize = 64;

/// A port of a memory or multiplier.
struct PortState {
    block: u32,
    /// Which port of the block.
    number: u32,
    role: Role,
    inputs: Vec<u32>,
    enables: std::ops::Range<usize>,
    outputs: Vec<u32>,
    out: u64,
    /// `NONE` without a clock.
    domain: u32,
    rank: u32,
    /// Logic with registers that matter.
    is_registered: bool,
    /// Between two blocks: would the next clock change anything?
    waits: bool,
    /// It has been computed in this block, and the rows that a read port looked at.
    is_computed: bool,
    rows: blocks::Rows,
}

struct BlockState<M> {
    /// As it was at the start of the block.
    model: M,
    ports: std::ops::Range<u32>,
    /// Number of write ports.
    writers: usize,
    touched: bool,
    log: blocks::Log,
}

pub struct Waves<M> {
    // ---- what stays ----
    gates: Vec<Gate>,
    tables: Vec<[u64; 16]>,
    order: Vec<Node>,
    /// For every place in the order the end of the loop that it is in, or the next place.
    loop_end: Vec<u32>,
    loop_start: Vec<u32>,
    /// The same circuit for blocks in which nearly everything moves.
    dense: Dense,
    /// Loops that can be solved, and which of them each place in the order belongs to, or `u32::MAX`.
    loops: Vec<Loop>,
    loop_of: Vec<u32>,
    /// Places that are in a loop, and those in one that cannot be solved, as bit maps.
    in_loop: Vec<u64>,
    in_tried_loop: Vec<u64>,
    /// Listeners of each signal: range in `listeners`, which holds places in the order. Those in loops that cannot be solved come
    /// first; the second list has only them.
    spans: [Vec<(u32, u32)>; 2],
    listeners: Vec<u32>,
    /// By unit and bit.
    ff_data: Vec<u32>,
    ff_out: Vec<u32>,
    ff_rank: Vec<u32>,
    inputs: Vec<Input>,
    watched_signals: Vec<u32>,
    /// Those of them that are no constants, with their numbers.
    shown: Vec<(u32, u32)>,
    /// The number that each signal of the circuit has here: in the order in which a block computes them, so that neighbours in
    /// time are neighbours in memory.
    names: Vec<u32>,
    /// So many of them are there at all; the optimiser has left nothing of the others.
    used: usize,
    // ---- what moves ----
    /// By signal, and behind them the wires inside of gates that `dense` takes apart.
    wave: Vec<Wave>,
    /// Signals that are not the same at all positions, or were computed to be so at some time in this block.
    is_active: Vec<bool>,
    active: Vec<u32>,
    /// Empty, kept to avoid allocating.
    spare: Vec<u32>,
    /// Any signal may be, as nobody kept a list.
    all_active: bool,
    dirty: Vec<u64>,
    summary: Vec<u64>,
    /// So much is going on that everything is computed in this block, without keeping track. Then only the places in loops that
    /// cannot be solved are marked.
    is_dense: bool,
    /// Places computed in the last block that kept track, and its steps.
    tracked: (u64, usize),
    never_tracks: bool,
    evaluations_before: u64,
    /// Blocks without keeping track until the next one that does, and how many they were the last time.
    blocks_to_trust: u32,
    /// Signals from others may have another level at the start of this block than at the end of the last one.
    has_news: bool,
    trust: u32,
    /// Something was marked that may have been passed already.
    goes_back: bool,
    units: Vec<Unit>,
    touched_units: Vec<u32>,
    domains: Vec<Domain>,
    derived: Vec<Derived>,
    blocks: Vec<BlockState<M>>,
    ports: Vec<PortState>,
    /// Times of the steps.
    times: [Ns; STEPS],
    steps: usize,
    /// Present position, and the last one that may be reached.
    here: usize,
    limit: usize,
    /// Steps that the next block should have.
    length: usize,
    /// Eight times the steps of a block that were really used, on average over the last ones.
    used_steps: usize,
    /// Blocks since it took over.
    blocks_done: u64,
    /// Eight times the places that were computed again when an input moved, on average over the last times.
    turned: u64,
    /// By signal: somebody outside watches it, and other parts of the circuit take it. Whether the last input that moved has changed one
    /// that others take.
    goes_out: Vec<[bool; 2]>,
    is_taken: bool,
    /// Positions after which a watched signal is different, and those that ever are.
    changes: Wave,
    changing: Vec<(u32, Wave)>,
    levels: Vec<bool>,
    /// Inputs whose clock runs in this block and whose level matters.
    ticked: Vec<u32>,
    /// Kept to avoid allocating.
    started: Vec<u32>,
    moved: Vec<(u32, bool, Wave)>,
    locals: Vec<Wave>,
    /// Time of the last step of the planned block that is over, kept for the caller after the block is gone.
    is_planned: bool,
    last_step: Option<Ns>,
    watched: Vec<u64>,
    watched_changed: bool,
    pub(crate) streams: Streams,
    /// Steps of this block that count for the streams.
    stream_steps: Wave,
    /// Watched wires that are not told as they change, and the positions after which a follower does something else.
    is_quiet: Vec<bool>,
    follower_moves: Wave,
    pub oscillates: bool,
    pub evaluations: u64,
}

/// The numbers of the bits that are set.
fn bits(mut word: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let at = word.trailing_zeros() as usize;
        (word != 0).then(|| {
            word &= word - 1;
            at
        })
    })
}

/// All positions of a gate at once. The table is split into four functions of the first two inputs, each written as
/// `1 ^ a&x ^ b&y ^ a&b&z` with factors for each; the other two inputs choose among them.
#[inline(always)]
#[allow(clippy::inline_always, clippy::many_single_char_names)]
fn look_up(table: &[u64; 16], [a, b, c, d]: [&Wave; 4]) -> Wave {
    let mut wave = Wave::LOW;
    for (word, out) in wave.0.iter_mut().enumerate() {
        let (a, b) = (a.0[word], b.0[word]);
        let both = a & b;
        let part = |i: usize| table[i] ^ table[4 + i] & a ^ table[8 + i] & b ^ table[12 + i] & both;
        let choose = |low: u64, high: u64, by: u64| low ^ (low ^ high) & by;
        let c = c.0[word];
        *out = choose(choose(part(0), part(1), c), choose(part(2), part(3), c), d.0[word]);
    }
    wave
}

impl Unit {
    /// Works out at which steps it takes what. `clock`, `enable` and `reset` are waves.
    fn prepare(&mut self, clock: Wave, enable: Wave, reset: Wave) {
        self.made_of = [clock, enable, reset];
        if self.is_async {
            // a reset that is active at position k + 1 decides, whatever step k takes in; while it is active no clock counts
            self.resets = reset.earlier();
            self.takes = clock & enable & !reset | self.resets;
        } else {
            self.resets = reset;
            self.takes = clock & enable;
        }
        self.gaps = Wave::gaps(self.takes.later(1) | Wave::only(0));
    }
    /// The level of flip-flop `index` at the start of the block.
    #[inline]
    fn start(&self, index: u32) -> bool {
        let set = if self.is_async && self.made_of[2].bit(0) { self.reset_to } else { self.q };
        set >> index & 1 == 1
    }
    /// What flip-flop `index` takes in at each step, where it takes something in.
    #[inline]
    fn taken(&self, index: u32, data: Wave) -> Wave {
        let reset_to = Wave::splat(self.reset_to >> index & 1 == 1);
        (data & !self.resets | reset_to & self.resets) & self.takes
    }
    /// The output wave of the flip-flop `index` with the input wave `data`.
    #[inline]
    fn wave(&self, index: u32, data: Wave) -> Wave {
        let mut wave = self.taken(index, data).later(1);
        wave.0[0] |= u64::from(self.start(index));
        wave.fill(&self.gaps)
    }
}

impl<M: Model> Waves<M> {
    // ---- the caller's side ---------------------------------------------------------------------------------
    pub fn watched(&self, index: usize) -> bool {
        self.watched[index >> 6] >> (index & 63) & 1 == 1
    }
    pub fn watched_words(&self) -> &[u64] {
        &self.watched
    }
    pub fn has_changed(&self) -> bool {
        self.watched_changed
    }
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.watched_changed)
    }
    pub fn level(&self, input: usize) -> bool {
        self.levels[input]
    }
    /// Nothing in the circuit reads this input.
    pub fn is_unused(&self, input: usize) -> bool {
        let clock = &self.inputs[input].clock;
        clock.rising.is_none() && clock.falling.is_none() && !self.inputs[input].is_read
    }
    /// Does anything listen to the falling edges of this input?
    pub fn needs_falling(&self, input: usize) -> bool {
        self.inputs[input].is_read || self.inputs[input].clock.falling.is_some()
    }
    /// Would edges of this input change nothing? Only between two blocks.
    fn is_idle(&mut self, input: usize) -> bool {
        let clock = self.inputs[input].clock;
        !self.inputs[input].is_read && [clock.rising, clock.falling].into_iter().flatten().all(|domain| self.is_cold(domain))
    }
    fn is_cold(&mut self, domain: u32) -> bool {
        let domain = domain as usize;
        (0..self.domains[domain].units.len()).all(|at| self.seeds(self.domains[domain].units[at]) == 0)
            && self.domains[domain].ports.iter().all(|port| !self.ports[*port as usize].waits)
    }
    /// Where the inputs of the flip-flops of a unit differ from their outputs at the start of the block.
    fn pending(&mut self, index: u32) -> u64 {
        let (first, unit) = ((index as usize) << 6, &mut self.units[index as usize]);
        if !std::mem::replace(&mut unit.is_pending_known, true) {
            let level = |signal: u32| self.wave[signal as usize].0[0] & 1;
            let data = bits(unit.used).fold(0, |data, at| data | level(self.ff_data[first + at]) << at);
            unit.pending = data ^ unit.q;
        }
        unit.pending
    }
    /// Flip-flops of a unit that would change at its next clock, between two blocks.
    fn seeds(&mut self, index: u32) -> u64 {
        let unit = &self.units[index as usize];
        let [enabled, resetting] = [unit.enable, unit.reset].map(|signal| self.wave[signal as usize].bit(0));
        match (enabled, resetting) {
            (true, false) => self.pending(index),
            (true, true) if !unit.is_async => (unit.q ^ unit.reset_to) & unit.used,
            _ => 0,
        }
    }

    /// Every block is computed without keeping track of what changes, however little there is to do. For tests.
    pub fn never_track(&mut self) {
        self.never_tracks = true;
    }
    /// How many loops can only be tried, step by step, which is slow.
    pub fn tried_loops(&self) -> usize {
        self.dense.tried_loops()
    }

    // ---- together with others, see `fleet` -----------------------------------------------------------------
    /// What a signal of the circuit is called here.
    pub(crate) fn name(&self, signal: u32) -> u32 {
        self.names[signal as usize]
    }
    /// About how much work it is to compute everything.
    pub(crate) fn size(&self) -> usize {
        self.dense.size()
    }
    /// The present level of a signal by its name.
    pub(crate) fn now(&self, name: u32) -> bool {
        self.wave[name as usize].bit(self.here)
    }
    /// Has any of these signals another level somewhere in what is left of the block than the one that `ours` took from it has now?
    /// `pairs`: names here and there.
    pub(crate) fn has_news_for(&self, ours: &Self, pairs: &[(u32, u32)]) -> bool {
        let ahead = Wave::first(self.limit + 1) & !Wave::first(self.here);
        pairs.iter().any(|(here, there)| {
            let known = Wave::splat(ours.now(*there));
            !((self.wave[*here as usize] ^ known) & ahead).is_low()
        })
    }
    /// The next step at which `advance` has to stop: with a change, or the last one. `None` when the block is used up.
    #[inline]
    pub(crate) fn next_event(&self) -> Option<Ns> {
        let next = self.changes.next(self.here).map_or(self.limit, |change| (change + 1).min(self.limit));
        (next > self.here).then(|| self.times[next - 1])
    }
    /// Time of the last step that may be reached.
    pub(crate) fn last_time(&self) -> Option<Ns> {
        self.limit.checked_sub(1).map(|last| self.times[last])
    }
    /// These signals, which come from others, have these levels now. After `finish`.
    pub(crate) fn refresh(&mut self, levels: impl Iterator<Item = (u32, bool)>) {
        let mut is_new = false;
        for (name, level) in levels {
            if self.wave[name as usize].bit(0) != level {
                self.store(name, Wave::splat(level));
                is_new = true;
            }
        }
        if is_new {
            self.propagate();
            self.settle_ticks();
            self.look_at_watched();
        }
    }
    /// Gives signals the waves that others have computed for theirs, laid out for the steps of this block: a step sees what was
    /// there just before it. `pairs`: names there and here. Between `lay` and `compute`.
    pub(crate) fn take(&mut self, theirs: &Self, pairs: &[(u32, u32)]) {
        self.has_news = true;
        let first = theirs.here;
        // where each of their steps begins to show here, the present position there first
        let (mut shows, mut count) = ([0_u16; POSITIONS], 1);
        let mut from = 0;
        for time in &theirs.times[first..theirs.limit] {
            // after the last step of a block there is one more position
            if *time > self.times[self.steps - 1] {
                break;
            }
            from += self.times[from..self.steps].partition_point(|step| step <= time);
            shows[count] = from as u16;
            count += 1;
        }
        let shows = &shows[..count];
        if count <= RUNS {
            // few steps there: for four of them at a time the positions here at which they show, for each of their 16 values
            let mut tables = std::mem::take(&mut self.locals);
            tables.clear();
            let after = |step: usize| shows.get(step).map_or(Wave::LOW, |from| !Wave::first(usize::from(*from)));
            for step in (0..count).step_by(4) {
                let mut table = [Wave::LOW; 16];
                for value in 1..16_usize {
                    let lowest = value.trailing_zeros() as usize;
                    table[value] = if value.is_power_of_two() {
                        after(step + lowest) & !after(step + lowest + 1)
                    } else {
                        table[value & (value - 1)] | table[1 << lowest]
                    };
                }
                tables.extend(table);
            }
            for (there, here) in pairs {
                let mut bits = theirs.wave[*there as usize].from(first);
                let mut wave = Wave::LOW;
                for table in tables.as_chunks::<16>().0 {
                    wave |= table[(bits & 15) as usize];
                    bits >>= 4;
                }
                self.store(*here, wave);
            }
            self.locals = tables;
            return;
        }
        let mut places = [0_u8; POSITIONS];
        for (step, from) in shows.iter().enumerate() {
            places[usize::from(*from)..].fill((first + step) as u8);
        }
        for pairs in pairs.chunks(64) {
            let theirs = blocks::numbers(pairs.iter().map(|(there, _)| theirs.wave[*there as usize]), POSITIONS);
            let ours = places.map(|place| theirs[usize::from(place)]);
            blocks::waves_of(&ours, pairs.len(), POSITIONS, |index, wave| self.store(pairs[index].1, wave));
        }
    }

    // ---- handing over ----------------------------------------------------------------------------------------
    /// Inputs move so often that most of what is computed in advance is thrown away.
    pub(crate) fn is_interrupted(&self) -> bool {
        self.used_steps < 8 * INTERRUPTED
    }
    /// Did it get through more than a few blocks since it took over?
    pub(crate) fn was_worth_it(&self) -> bool {
        self.blocks_done > 100
    }
    pub(crate) fn signals(&self) -> usize {
        self.names.len()
    }
    /// Writes down the levels of all signals. Between two blocks.
    pub(crate) fn export(&self, levels: &mut Vec<bool>) {
        levels.clear();
        levels.extend(self.names.iter().map(|name| self.wave[*name as usize].bit(0)));
        // a wire that is nothing but a clock has no wave
        for (input, level) in self.inputs.iter().zip(&self.levels) {
            levels[input.name as usize] = *level;
        }
    }
    /// Goes on from these levels, which must be settled.
    pub(crate) fn adopt(&mut self, levels: &[bool]) {
        self.commit();
        for (name, level) in self.names.iter().zip(levels) {
            self.wave[*name as usize] = Wave::splat(*level);
        }
        let level_of = |waves: &[Wave], signal: u32| waves[signal as usize].bit(0);
        for (index, unit) in self.units.iter_mut().enumerate() {
            unit.q = bits(unit.used).fold(0, |q, at| q | u64::from(level_of(&self.wave, self.ff_out[index << 6 | at])) << at);
            unit.is_pending_known = false;
        }
        for index in 0..self.blocks.len() {
            self.commit_block(index);
        }
        for clock in &mut self.derived {
            clock.level = level_of(&self.wave, clock.signal);
        }
        for (input, level) in self.inputs.iter().zip(&mut self.levels) {
            *level = level_of(&self.wave, input.signal);
        }
        self.look_at_watched();
        self.watched_changed = false;
        (self.used_steps, self.blocks_done, self.turned, self.last_step) = (8 * STEPS, 0, 0, None);
    }
    pub(crate) fn models(&mut self) -> impl Iterator<Item = &mut M> {
        self.blocks.iter_mut().map(|block| &mut block.model)
    }
    pub(crate) fn blocks(&self) -> impl Iterator<Item = &M> {
        self.blocks.iter().map(|block| &block.model)
    }
    /// Between two blocks.
    pub(crate) fn stream(&mut self, streams: Streams) {
        self.is_quiet.fill(false);
        streams.quiet().for_each(|wire| self.is_quiet[wire as usize] = true);
        self.streams = streams;
        self.look_at_watched();
    }
    /// Does this follower have the other level than its clock?
    pub(crate) fn is_opposite(&self, follower: usize) -> bool {
        let (wire, clock) = self.streams.followers[follower];
        let clock = self.inputs[clock].signal;
        let [wire, clock] = [self.watched_signals[wire as usize], clock].map(|signal| self.wave[signal as usize]);
        wire.bit(self.here) != clock.bit(self.here)
    }
    pub(crate) fn note_change(&mut self) {
        self.watched_changed = true;
    }

    /// Moves an input and lets the circuit settle.
    pub fn set(&mut self, input: usize, level: bool) {
        if self.levels[input] == level {
            return;
        }
        self.levels[input] = level;
        let Input { signal, clock, is_read, .. } = self.inputs[input];
        let domain = if level { clock.rising } else { clock.falling };
        if domain.is_none() && !is_read {
            self.wave[signal as usize] = Wave::splat(level);
            return;
        }
        if domain.is_none() && self.can_turn(input) {
            self.turn(signal, level);
            return;
        }
        self.is_taken = true;
        // it is worth another try some time
        self.turned -= self.turned / 64;
        self.finish();
        match domain {
            Some(domain) => {
                self.steps = 1;
                self.domains[domain as usize].steps = Wave::only(0);
                // the step takes what was there before the input moved
                self.store(signal, Wave::splat(level) ^ Wave::only(0));
                self.start_domain(domain);
            }
            None => self.store(signal, Wave::splat(level)),
        }
        self.propagate();
        self.here = self.steps;
        self.settle_ticks();
        self.look_at_watched();
    }

    /// Is there something left of the block, and is it less work to compute again what hangs on an input than all of it? Bits of streams
    /// and edges of clocks from inside would come too late, and a reset that comes and goes between two steps would not be seen.
    pub(crate) fn can_turn(&self, input: usize) -> bool {
        let is_simple = self.derived.is_empty() && self.streams.clock.is_none() && !self.inputs[input].resets;
        is_simple && self.is_planned && self.here < self.limit && self.turned * TRACKING < 8 * self.dense.size() as u64
    }
    /// An input has another level from the present position on. What does not hang on it stays as it was planned.
    fn turn(&mut self, signal: u32, level: bool) {
        let before = self.evaluations;
        let past = Wave::first(self.here);
        // from here on the list has the signals that change now
        let mut active = std::mem::replace(&mut self.active, std::mem::take(&mut self.spare));
        active.iter().for_each(|signal| self.is_active[*signal as usize] = false);
        self.store(signal, self.wave[signal as usize] & past | Wave::splat(level) & !past);
        self.propagate();
        let [mut is_shown, mut is_taken] = [false; 2];
        for signal in &self.active {
            let [shown, taken] = self.goes_out[*signal as usize];
            (is_shown, is_taken) = (is_shown | shown, is_taken | taken);
        }
        self.is_taken = is_taken;
        for signal in active.drain(..) {
            if !std::mem::replace(&mut self.is_active[signal as usize], true) {
                self.active.push(signal);
            }
        }
        self.spare = active;
        let evaluations = self.evaluations - before;
        self.turned = self.turned - self.turned / 8 + evaluations;
        // they say nothing about how much goes on in a block by itself
        self.evaluations_before += evaluations;
        if self.domains.iter().any(|domain| domain.left_out) {
            self.limit = self.steps;
            self.find_waits();
            self.limit = self.limit.max(self.here);
        }
        if is_shown {
            self.changing.clear();
            self.changes = Wave::LOW;
            self.find_changes();
            self.look_at_watched();
        }
    }
    /// Has the last input that moved changed something that other parts of the circuit take?
    pub(crate) fn is_taken(&self) -> bool {
        self.is_taken
    }
    /// Does it count its edges?
    pub(crate) fn is_clock(&self, input: usize) -> bool {
        let clock = &self.inputs[input].clock;
        clock.rising.is_some() || clock.falling.is_some()
    }

    /// Forgets what was computed for the time after the present position, because clocks or inputs are going to change.
    pub fn finish(&mut self) {
        if self.here < self.steps {
            // half of a block was for nothing: be more careful
            self.length = (self.here * 2).clamp(4, STEPS);
        }
        self.commit();
    }

    /// Goes to the next position at which a watched wire differs, or to the last step up to `until`.
    #[inline]
    pub fn advance(&mut self, until: Ns) -> Progress {
        let next = self.changes.next(self.here).map_or(self.limit, |change| (change + 1).min(self.limit));
        if next > self.here && self.times[next - 1] <= until {
            let time = self.times[next - 1];
            self.move_to(next);
            if next == self.limit && !self.derived.is_empty() {
                for clock in &mut self.derived {
                    clock.level = self.wave[clock.signal as usize].bit(next - 1);
                }
                self.settle_ticks();
                self.look_at_watched();
            }
            return if self.watched_changed { Progress::Changed(time) } else { Progress::Exhausted };
        }
        // no change before `until`, but some steps
        while self.here < self.limit && self.times[self.here] <= until {
            self.here += 1;
        }
        if self.here < self.limit { Progress::Waiting } else { Progress::Exhausted }
    }

    /// The watched wires that differ at `position` from the one before.
    fn move_to(&mut self, position: usize) {
        self.here = position;
        if !self.changes.bit(position - 1) {
            return;
        }
        self.watched_changed |= self.follower_moves.bit(position - 1);
        for (index, moves) in &self.changing {
            if moves.bit(position - 1) {
                self.watched[(*index >> 6) as usize] ^= 1 << (index & 63);
                self.watched_changed = true;
            }
        }
    }

    /// Steps that a new block should have.
    pub fn length(&self) -> usize {
        self.length
    }
    /// Time of the last step of the block that `finish` ended, if it got that far.
    pub fn take_last_step(&mut self) -> Option<Ns> {
        self.last_step.take()
    }
    /// The level of a clock input whose edges were left out because nothing waits for them.
    pub fn skip_to(&mut self, input: usize, level: bool) {
        self.levels[input] = level;
        self.wave[self.inputs[input].signal as usize] = Wave::splat(level);
    }
    /// Which of these clocks would do anything? Call it after `finish`.
    pub fn is_waiting(&mut self, input: usize) -> bool {
        !self.is_idle(input)
    }

    /// Is keeping track more work than it saves, as far as one can tell from the last block in which that was done?
    fn is_busy(&mut self) -> bool {
        if self.never_tracks {
            return true;
        }
        let (evaluations, steps) = self.tracked;
        let longer = (self.steps / steps.max(1)).clamp(1, 4) as u64;
        if evaluations * longer * TRACKING <= self.dense.size() as u64 {
            (self.trust, self.blocks_to_trust) = (TRUST[0], TRUST[0]);
            return false;
        }
        if self.blocks_to_trust == 0 {
            self.trust = (2 * self.trust).min(TRUST[1]);
            self.blocks_to_trust = self.trust;
            return false;
        }
        self.blocks_to_trust -= 1;
        true
    }

    /// Computes a new block with these edges, which are in the order of time. Edges at the same time are one step. Clocks
    /// that run but were found idle are named in `left_out`; the block ends when something begins to wait for one of them.
    pub fn plan(&mut self, ticks: &[Tick], left_out: &[u32]) {
        self.lay(ticks);
        self.compute(left_out);
    }
    /// Can `lay_one` do this clock? Its level has to be the one before its next edge.
    pub(crate) fn can_lay_one(&self, input: usize, clock: &Walker) -> bool {
        let Input { signal, clock: edges, is_read, .. } = self.inputs[input];
        let is_heard = is_read || edges.falling.is_some();
        !is_heard || (clock.is_double() && self.wave[signal as usize].bit(self.here) != clock.goes_up())
    }
    /// The same as `lay` for one clock alone, up to this time, without a look at each of its edges. False without any.
    pub(crate) fn lay_one(&mut self, input: usize, clock: &mut Walker, until: Ns) -> bool {
        if self.here >= self.steps {
            self.length = (self.length * 2).min(STEPS);
        }
        self.commit();
        let (first_up, is_double) = (clock.goes_up(), clock.is_double());
        self.steps = clock.fill(&mut self.times[..self.length], until);
        if self.steps == 0 {
            return false;
        }
        self.is_planned = true;
        self.last_step = None;
        let steps = Wave::first(self.steps);
        // every second one from the first or from the second on
        let ups = match (is_double, first_up) {
            (false, _) => steps,
            (true, true) => steps & Wave::HIGH.flipped(0xAAAA_AAAA_AAAA_AAAA),
            (true, false) => steps & Wave::HIGH.flipped(0x5555_5555_5555_5555),
        };
        if self.streams.clock == Some(input) {
            self.stream_steps = steps;
        }
        let Input { signal, clock, is_read, .. } = self.inputs[input];
        if is_read || clock.falling.is_some() {
            self.ticked.push(input as u32);
            self.store(signal, Wave::toggle(!first_up, steps));
        }
        for (domain, own) in [(clock.rising, ups), (clock.falling, steps & !ups)] {
            if let Some(domain) = domain.filter(|_| !own.is_low()) {
                self.domains[domain as usize].steps = own;
                self.started.push(domain);
            }
        }
        true
    }
    /// The first half of `plan`: the steps and the clocks.
    pub(crate) fn lay(&mut self, ticks: &[Tick]) {
        if self.here >= self.steps {
            self.length = (self.length * 2).min(STEPS);
        }
        self.commit();
        self.is_planned = true;
        self.last_step = None;
        let mut started = std::mem::take(&mut self.started);
        let mut moved = std::mem::take(&mut self.moved);
        for tick in ticks {
            if self.steps == 0 || self.times[self.steps - 1] != tick.time {
                if self.steps == STEPS {
                    break;
                }
                self.times[self.steps] = tick.time;
                self.steps += 1;
            }
            let step = self.steps - 1;
            if self.streams.clock == Some(tick.input as usize) {
                self.stream_steps.set(step);
            }
            let Input { clock, is_read, .. } = self.inputs[tick.input as usize];
            if is_read || clock.falling.is_some() {
                let at = moved.iter().position(|(input, ..)| *input == tick.input).unwrap_or_else(|| {
                    let level = self.wave[self.inputs[tick.input as usize].signal as usize].bit(0);
                    moved.push((tick.input, level, Wave::LOW));
                    moved.len() - 1
                });
                let (_, level, moves) = &mut moved[at];
                if *level != tick.up {
                    *level = tick.up;
                    moves.set(step);
                }
            }
            if let Some(domain) = if tick.up { clock.rising } else { clock.falling } {
                self.domains[domain as usize].steps.set(step);
                if !started.contains(&domain) {
                    started.push(domain);
                }
            }
        }
        for (input, _, moves) in moved.drain(..) {
            let signal = self.inputs[input as usize].signal;
            self.ticked.push(input);
            self.store(signal, Wave::toggle(self.wave[signal as usize].bit(0), moves));
        }
        (self.started, self.moved) = (started, moved);
    }
    /// The second half.
    pub(crate) fn compute(&mut self, left_out: &[u32]) {
        let mut started = std::mem::take(&mut self.started);
        for input in left_out {
            let clock = self.inputs[*input as usize].clock;
            for domain in [clock.rising, clock.falling].into_iter().flatten() {
                self.domains[domain as usize].left_out = true;
            }
        }
        self.limit = self.steps;
        self.evaluations_before = self.evaluations;
        self.is_dense = self.is_busy();
        for domain in started.drain(..) {
            self.start_domain(domain);
        }
        self.started = started;
        if self.is_dense {
            self.compute_all();
        }
        self.propagate();
        if !left_out.is_empty() {
            self.find_waits();
        }
        self.find_derived_edges();
        self.find_changes();
    }

    // ---- blocks --------------------------------------------------------------------------------------------
    /// Whatever is at the present position becomes the state from which the next block starts.
    fn commit(&mut self) {
        let here = self.here;
        if std::mem::take(&mut self.is_planned) {
            if here > 0 {
                self.last_step = Some(self.times[here - 1]);
            }
            if !self.stream_steps.is_low() {
                self.collect_streams();
            }
            self.used_steps = self.used_steps - self.used_steps / 8 + here;
            self.blocks_done += 1;
            if !self.all_active {
                self.tracked = (self.evaluations - self.evaluations_before, self.steps);
            }
        }
        self.has_news = false;
        while let Some(index) = self.touched_units.pop() {
            let first = (index as usize) << 6;
            let unit = &mut self.units[index as usize];
            let touched = std::mem::take(&mut unit.touched);
            let level = |list: &[u32], at: usize| (self.wave[list[first + at] as usize].0[here >> 6] >> (here & 63) & 1) << at;
            unit.q = bits(touched).fold(unit.q & !touched, |q, at| q | level(&self.ff_out, at));
            if !self.all_active {
                let data = bits(touched).fold(0, |data, at| data | level(&self.ff_data, at));
                unit.pending = unit.pending & !touched | (data ^ unit.q) & touched;
            }
        }
        for index in 0..self.blocks.len() {
            if self.blocks[index].touched {
                self.commit_block(index);
            }
        }
        while let Some(input) = self.ticked.pop() {
            self.levels[input as usize] = self.wave[self.inputs[input as usize].signal as usize].bit(here);
        }
        for clock in &mut self.derived {
            clock.level = self.wave[clock.signal as usize].bit(here);
        }
        if std::mem::take(&mut self.all_active) {
            // so many inputs have moved that it is not worth it to look at them all before somebody asks
            self.units.iter_mut().for_each(|unit| unit.is_pending_known = false);
            // the wires inside of gates are computed anew before anybody looks at them
            self.wave[..self.used].iter_mut().for_each(|wave| *wave = Wave::splat(wave.bit(here)));
        }
        while let Some(signal) = self.active.pop() {
            let wave = &mut self.wave[signal as usize];
            *wave = Wave::splat(wave.bit(here));
            self.is_active[signal as usize] = false;
        }
        for domain in &mut self.domains {
            (domain.steps, domain.left_out) = (Wave::LOW, false);
        }
        (self.here, self.steps, self.limit, self.changes) = (0, 0, 0, Wave::LOW);
        self.changing.clear();
    }

    /// The bits that the streams had after each step of their clock up to the present position.
    fn collect_streams(&mut self) {
        let steps = std::mem::take(&mut self.stream_steps) & Wave::first(self.here);
        let Some(first) = steps.next(0) else { return };
        self.streams.begin(self.times[first]);
        let count = steps.0.iter().map(|word| word.count_ones()).sum::<u32>();
        // as a rule every step is one of them
        let is_dense = steps == Wave::first(count as usize);
        for index in 0..self.streams.wires.len() {
            let signal = self.watched_signals[self.streams.wires[index] as usize];
            let after = self.wave[signal as usize].earlier();
            if is_dense {
                for (number, word) in after.0.iter().enumerate().take(count.div_ceil(64) as usize) {
                    let already = number as u32 * 64;
                    let part = (count - already).min(64);
                    self.streams.push(index, word & (u64::MAX >> (64 - part)), part, already);
                }
            } else {
                for (already, step) in steps.positions().enumerate() {
                    self.streams.push(index, u64::from(after.bit(step)), 1, already as u32);
                }
            }
        }
        self.streams.count += count;
    }

    /// The clock of these units runs in this block: marks what will change, as far as somebody looks at the marks.
    fn start_domain(&mut self, domain: u32) {
        let Domain { units, tried, .. } = &self.domains[domain as usize];
        for at in 0..if self.is_dense { *tried } else { units.len() } {
            let index = self.domains[domain as usize].units[at];
            for at in bits(self.seeds(index)) {
                self.mark(self.ff_rank[(index as usize) << 6 | at]);
            }
        }
        for at in 0..self.domains[domain as usize].ports.len() {
            let port = &self.ports[self.domains[domain as usize].ports[at] as usize];
            if port.waits {
                self.mark(port.rank);
            }
        }
    }

    #[inline]
    fn mark(&mut self, rank: u32) {
        let word = (rank >> 6) as usize;
        self.dirty[word] |= 1 << (rank & 63);
        self.summary[word >> 6] |= 1 << (word & 63);
    }

    /// A new wave for a signal; those who listen to it have to look again.
    #[inline]
    fn store(&mut self, signal: u32, wave: Wave) {
        let index = signal as usize;
        if self.wave[index] == wave {
            return;
        }
        self.wave[index] = wave;
        if !self.is_active[index] {
            self.is_active[index] = true;
            self.active.push(signal);
        }
        let (start, count) = self.spans[usize::from(self.is_dense)][index];
        for at in start as usize..(start + count) as usize {
            self.mark(self.listeners[at]);
        }
    }

    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn inputs_of(&self, gate: &Gate) -> [&Wave; 4] {
        // `map` on an array is a call for each of them unless the whole program is optimised at once
        let [a, b, c, d] = gate.inputs;
        [&self.wave[a as usize], &self.wave[b as usize], &self.wave[c as usize], &self.wave[d as usize]]
    }
    /// Computes until all waves fit each other. It always goes on with the first place that has to look again, but a loop is
    /// gone through to its end before it starts over: otherwise every flip-flop in it would send it back to the beginning.
    fn propagate(&mut self) {
        let mut from = 0;
        while let Some(rank) = self.first_dirty(from) {
            if self.in_loop[rank >> 6] >> (rank & 63) & 1 == 1 {
                self.settle_loop(self.loop_start[rank] as usize, self.loop_end[rank] as usize);
            } else {
                self.clean(rank);
                self.evaluate(rank);
            }
            // everything comes after what it depends on, except that a memory may have to be read again
            from = if std::mem::take(&mut self.goes_back) { 0 } else { rank };
        }
    }
    /// The same for a loop, or for a single place.
    fn settle_loop(&mut self, start: usize, end: usize) {
        // in a short block it is faster to go around a few times
        if self.steps > SHORT && self.loop_of[start] != u32::MAX && self.first_dirty(start).is_some_and(|rank| rank < end) {
            self.solve(self.loop_of[start] as usize);
        }
        self.settle(start, end);
    }
    /// The same for a part of the order.
    #[inline]
    fn settle(&mut self, start: usize, end: usize) {
        let mut next = start;
        loop {
            let ahead = self.first_dirty(next).filter(|rank| *rank < end);
            let rank = match ahead {
                Some(rank) => rank,
                None if next == start => return,
                None => {
                    next = start;
                    continue;
                }
            };
            self.clean(rank);
            self.evaluate(rank);
            next = rank + 1;
        }
    }
    #[inline]
    fn clean(&mut self, rank: usize) {
        let word = rank >> 6;
        self.dirty[word] &= !(1 << (rank & 63));
        if self.dirty[word] == 0 {
            self.summary[word >> 6] &= !(1 << (word & 63));
        }
    }
    /// The first place from this one on that has to look again.
    #[inline]
    fn first_dirty(&self, from: usize) -> Option<usize> {
        let word = from >> 6;
        let here = self.dirty.get(word)? & (u64::MAX << (from & 63));
        if here != 0 {
            return Some(word << 6 | here.trailing_zeros() as usize);
        }
        let mut mask = (u64::MAX << (word & 63)) << 1;
        for group in word >> 6..self.summary.len() {
            let words = self.summary[group] & mask;
            if words != 0 {
                let word = group << 6 | words.trailing_zeros() as usize;
                return Some(word << 6 | self.dirty[word].trailing_zeros() as usize);
            }
            mask = u64::MAX;
        }
        None
    }

    #[inline]
    fn evaluate(&mut self, rank: usize) {
        self.evaluations += 1;
        match self.order[rank] {
            Node::Gate(index) => {
                let gate = &self.gates[index as usize];
                let wave = look_up(&self.tables[gate.table as usize], self.inputs_of(gate));
                self.store(gate.out, wave);
            }
            Node::Ff(place) => self.evaluate_ff(place),
            Node::Control(index) => {
                self.prepare(index);
                let pending = self.pending(index);
                let unit = &self.units[index as usize];
                // The others keep their value, or are marked by their input. That is not so when everything has been computed without
                // marks and a memory was read again behind it.
                let is_marked = self.is_dense || !self.all_active;
                let again = if unit.made_of[2].is_low() && is_marked { pending | unit.touched } else { unit.used };
                for at in bits(again) {
                    let rank = self.ff_rank[(index as usize) << 6 | at];
                    // the others come later in any case
                    if !self.is_dense || self.in_tried_loop[(rank >> 6) as usize] >> (rank & 63) & 1 == 1 {
                        self.mark(rank);
                    }
                }
            }
            Node::Port(index) => self.evaluate_port(index as usize),
        }
    }

    fn prepare(&mut self, index: u32) {
        let unit = &mut self.units[index as usize];
        let clock = self.domains[unit.domain as usize].steps;
        let [enable, reset] = [unit.enable, unit.reset].map(|signal| self.wave[signal as usize]);
        if unit.made_of != [clock, enable, reset] {
            unit.prepare(clock, enable, reset);
        }
    }

    /// This flip-flop has been computed in this block.
    #[inline]
    fn touch(&mut self, place: u32) {
        let unit = &mut self.units[(place >> 6) as usize];
        if unit.touched == 0 {
            self.touched_units.push(place >> 6);
        }
        unit.touched |= 1 << (place & 63);
    }

    /// Ends the block where a flip-flop or memory begins to wait for a clock that was left out.
    fn find_waits(&mut self) {
        let mut first = self.limit;
        for index in &self.touched_units {
            let unit = &self.units[*index as usize];
            if !self.domains[unit.domain as usize].left_out {
                continue;
            }
            let [enable, reset] = [unit.enable, unit.reset].map(|signal| self.wave[signal as usize]);
            for at in bits(if enable.is_low() { 0 } else { unit.touched }) {
                let place = (*index as usize) << 6 | at;
                let [data, out] = [self.ff_data[place], self.ff_out[place]].map(|signal| self.wave[signal as usize]);
                let reset_to = Wave::splat(unit.reset_to >> at & 1 == 1);
                let waits = if unit.is_async {
                    (data ^ out) & enable & !reset
                } else {
                    ((data & !reset | reset_to & reset) ^ out) & enable
                };
                first = first.min(waits.next(0).unwrap_or(usize::MAX));
            }
        }
        for index in (0..self.blocks.len()).filter(|index| self.blocks[*index].touched) {
            first = first.min(self.first_wait(index));
        }
        self.limit = first;
    }

    #[inline]
    fn evaluate_ff(&mut self, place: u32) {
        let (index, at) = ((place >> 6) as usize, place & 63);
        self.prepare(index as u32);
        self.touch(place);
        let data = self.wave[self.ff_data[place as usize] as usize];
        let wave = self.units[index].wave(at, data);
        self.store(self.ff_out[place as usize], wave);
    }

    // ---- clocks from inside --------------------------------------------------------------------------------
    /// The block ends where a clock that the circuit makes itself has an edge.
    fn find_derived_edges(&mut self) {
        for clock in &self.derived {
            let wave = self.wave[clock.signal as usize];
            let mut edges = Wave::LOW;
            if clock.edges.rising.is_some() {
                edges |= wave.moves() & !wave;
            }
            if clock.edges.falling.is_some() {
                edges |= wave.moves() & wave;
            }
            if let Some(edge) = edges.next(0) {
                self.limit = self.limit.min(edge + 1);
            }
        }
    }
    /// Such clocks tick after everything has settled, one after the other if need be.
    fn settle_ticks(&mut self) {
        for _ in 0..1000 {
            let mut ticks = Vec::new();
            for clock in &mut self.derived {
                let level = self.wave[clock.signal as usize].bit(self.here);
                if level != std::mem::replace(&mut clock.level, level) {
                    ticks.extend(if level { clock.edges.rising } else { clock.edges.falling });
                }
            }
            if ticks.is_empty() {
                return;
            }
            self.commit();
            self.steps = 1;
            for domain in &ticks {
                self.domains[*domain as usize].steps = Wave::only(0);
            }
            for domain in ticks {
                self.start_domain(domain);
            }
            self.propagate();
            (self.here, self.limit) = (1, 1);
        }
        self.oscillates = true;
    }

    // ---- watched wires -------------------------------------------------------------------------------------
    /// Where watched wires change in this block.
    fn find_changes(&mut self) {
        let steps = Wave::first(self.steps);
        for (index, signal) in &self.shown {
            if (self.all_active || self.is_active[*signal as usize]) && !self.is_quiet[*index as usize] {
                let moves = self.wave[*signal as usize].moves() & steps;
                if !moves.is_low() {
                    self.changes |= moves;
                    self.changing.push((*index, moves));
                }
            }
        }
        self.follower_moves = Wave::LOW;
        for (wire, clock) in &self.streams.followers {
            let [wire, clock] = [self.watched_signals[*wire as usize], self.inputs[*clock].signal];
            let opposite = self.wave[wire as usize] ^ self.wave[clock as usize];
            self.follower_moves |= opposite.moves() & steps;
        }
        self.changes |= self.follower_moves;
    }
    /// Compares them all at the present position, after a change that is no step of a planned block.
    fn look_at_watched(&mut self) {
        for (index, signal) in &self.shown {
            let index = *index as usize;
            let level = u64::from(self.wave[*signal as usize].bit(self.here));
            let word = &mut self.watched[index >> 6];
            if *word >> (index & 63) & 1 != level {
                *word ^= 1 << (index & 63);
                self.watched_changed |= !self.is_quiet[index];
            }
        }
    }
}

/// How far `advance` got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// A watched wire changed at this time.
    Changed(Ns),
    /// The next step of the block lies after the time asked for.
    Waiting,
    /// The block is used up.
    Exhausted,
}
