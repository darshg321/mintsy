//! Runs a circuit many clock edges at a time.
//!
//! The value of a wire is a word: bit `k` is its level at position `k` of a block, and step `k` is the clock edge between
//! the positions `k` and `k + 1`. A gate does its up to 63 steps at once with a few logical operations, and a flip-flop is
//! a shift by one. What depends on itself, a counter for example, is computed again until nothing changes any more. That is
//! exact: whatever is right up to position `k` makes everything right up to `k + 1`, and there is only one solution.
//! Gates and flip-flops are in an order in which everything comes after what it depends on, except in loops, so that a loop
//! has settled before anything that only listens to it is computed.
//!
//! A block looks into the future on the assumption that no input moves. The caller goes through its positions one
//! visible change after the other (`advance`), and when it moves an input the rest of the block is forgotten.
mod blocks;
mod layout;

use crate::blocks::Model;
use board::Ns;
pub use layout::compile;

/// Steps of the longest block.
pub const STEPS: usize = 63;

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
    /// Read and write port of a block RAM.
    Read(u32),
    Write(u32),
    /// Multiplier or SPRAM.
    Block(u32),
}

/// Neighbours in the order that can be computed in one go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    /// Gates that do not depend on each other, as a range of `Waves::gates`.
    Gates(u32, u32),
    /// Other nodes outside of loops.
    Others(u32, u32),
    Loop(u32, u32),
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
    /// Outputs at the start of the block, and where the input differs from them.
    q: u64,
    pending: u64,
    /// Computed in this block.
    touched: u64,
    /// The waves that the masks below are made of.
    made_of: [u64; 3],
    /// Steps at which it takes something in, and the reset as the flip-flops see it.
    takes: u64,
    resets: u64,
    /// Positions without a value of their own after spreading by 1, 2, 4 .. positions.
    open: [u64; 6],
}

/// One edge direction of one clock wire.
#[derive(Debug, Clone, Default)]
struct Domain {
    /// Steps of the present block that are edges of it.
    steps: u64,
    /// Units, and ports of memories and multipliers (block and port as one number), that it clocks.
    units: Vec<u32>,
    others: Vec<u32>,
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
    clock: ClockInput,
    /// It is more than a clock: a gate reads it, or somebody outside sees it.
    is_read: bool,
}

/// A clock edge that the caller plans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tick {
    pub time: Ns,
    pub input: u32,
    pub up: bool,
}

struct BlockState {
    /// As it was at the start of the block.
    model: Model,
    inputs: Vec<u32>,
    outputs: Vec<u32>,
    out: u64,
    domains: [u32; 2],
    ranks: [u32; 2],
    /// A multiplier with registers that matter.
    is_registered: bool,
    /// Between two blocks: would the next clock at each port change anything?
    waits: [bool; 2],
    touched: bool,
    log: blocks::Log,
}

pub struct Waves {
    // ---- what stays ----
    gates: Vec<Gate>,
    tables: Vec<[u64; 16]>,
    order: Vec<Node>,
    /// For every place in the order the end of the loop that it is in, or the next place.
    loop_end: Vec<u32>,
    runs: Vec<Run>,
    /// Places that are in a loop, as a bit map.
    in_loop: Vec<u64>,
    /// Listeners of each signal: range in `listeners`, which holds places in the order. Those in loops come first; the
    /// second list has only them.
    spans: [Vec<(u32, u32)>; 2],
    listeners: Vec<u32>,
    /// By unit and bit.
    ff_data: Vec<u32>,
    ff_out: Vec<u32>,
    ff_rank: Vec<u32>,
    inputs: Vec<Input>,
    watched_signals: Vec<u32>,
    // ---- what moves ----
    wave: Vec<u64>,
    /// Signals that are not the same at all positions, or were computed to be so at some time in this block.
    is_active: Vec<bool>,
    active: Vec<u32>,
    /// Any signal may be, as nobody kept a list.
    all_active: bool,
    dirty: Vec<u64>,
    summary: Vec<u64>,
    /// So much is going on that everything outside of loops is computed in this block, without keeping track. Then only the
    /// places in loops are marked.
    is_dense: bool,
    was_busy: bool,
    /// Signals that got another wave in this block.
    stored: usize,
    units: Vec<Unit>,
    touched_units: Vec<u32>,
    domains: Vec<Domain>,
    derived: Vec<Derived>,
    blocks: Vec<BlockState>,
    /// Times of the steps.
    times: [Ns; STEPS],
    steps: usize,
    /// Present position, and the last one that may be reached.
    here: usize,
    limit: usize,
    /// Steps that the next block should have.
    length: usize,
    /// Positions after which a watched signal is different, and those that ever are.
    changes: u64,
    changing: Vec<(u32, u64)>,
    levels: Vec<bool>,
    /// Inputs whose clock runs in this block and whose level matters.
    ticked: Vec<u32>,
    /// Kept to avoid allocating.
    started: Vec<u32>,
    /// Time of the last step of the planned block that is over, kept for the caller after the block is gone.
    is_planned: bool,
    last_step: Option<Ns>,
    watched: Vec<u64>,
    watched_changed: bool,
    pub oscillates: bool,
    pub evaluations: u64,
}

fn splat(level: bool) -> u64 {
    0_u64.wrapping_sub(u64::from(level))
}
fn bit(wave: u64, position: usize) -> bool {
    wave >> position & 1 == 1
}
/// The first `count` bits, up to 64.
fn low(count: usize) -> u64 {
    if count >= 64 { u64::MAX } else { (1 << count) - 1 }
}
/// Bit `k` is set when the level changes between the positions `k` and `k + 1`.
fn moves(wave: u64) -> u64 {
    (wave ^ wave >> 1) & low(STEPS)
}

/// All 64 positions of a gate at once. The table is split into four functions of the first two inputs, each written as
/// `c ^ a&x ^ b&y ^ a&b&z`; the other two inputs choose among them.
#[inline]
fn look_up(table: &[u64; 16], a: u64, b: u64, c: u64, d: u64) -> u64 {
    let both = a & b;
    let mut parts = [0; 4];
    for (i, part) in parts.iter_mut().enumerate() {
        *part = table[i] ^ table[4 + i] & a ^ table[8 + i] & b ^ table[12 + i] & both;
    }
    let first = parts[0] ^ (parts[0] ^ parts[1]) & c;
    let second = parts[2] ^ (parts[2] ^ parts[3]) & c;
    first ^ (first ^ second) & d
}

impl Unit {
    /// Works out at which steps it takes what. `clock`, `enable` and `reset` are waves.
    fn prepare(&mut self, clock: u64, enable: u64, reset: u64) {
        self.made_of = [clock, enable, reset];
        if self.is_async {
            // a reset that is active at position k + 1 decides, whatever step k takes in; while it is active no clock counts
            self.resets = reset >> 1;
            self.takes = clock & enable & !reset | self.resets;
        } else {
            self.resets = reset;
            self.takes = clock & enable;
        }
        let mut known = self.takes << 1 | 1;
        for (stage, open) in self.open.iter_mut().enumerate() {
            *open = !known;
            known |= known << (1 << stage);
        }
    }
    /// The output wave of the flip-flop `index` with the input wave `data`.
    #[inline]
    fn wave(&self, index: u32, data: u64) -> u64 {
        let reset_to = splat(self.reset_to >> index & 1 == 1);
        let mut start = self.q >> index & 1;
        if self.is_async && self.made_of[2] & 1 == 1 {
            start = reset_to & 1;
        }
        let taken = (data & !self.resets | reset_to & self.resets) & self.takes;
        let mut wave = taken << 1 | start;
        // every position without a value of its own has that of the one before
        if self.open[0] != 0 {
            for (stage, open) in self.open.iter().enumerate() {
                wave |= wave << (1 << stage) & open;
            }
        }
        wave
    }
}

impl Waves {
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
    fn is_idle(&self, input: usize) -> bool {
        let clock = &self.inputs[input].clock;
        !self.inputs[input].is_read && [clock.rising, clock.falling].into_iter().flatten().all(|domain| self.is_cold(domain))
    }
    fn is_cold(&self, domain: u32) -> bool {
        let domain = &self.domains[domain as usize];
        domain.units.iter().all(|unit| self.seeds(&self.units[*unit as usize]) == 0)
            && domain.others.iter().all(|port| !self.block_waits(*port))
    }
    /// Flip-flops of a unit that would change at its next clock, between two blocks.
    fn seeds(&self, unit: &Unit) -> u64 {
        let [enabled, resetting] = [unit.enable, unit.reset].map(|signal| self.wave[signal as usize] & 1 == 1);
        match (enabled, resetting) {
            (true, false) => unit.pending,
            (true, true) if !unit.is_async => (unit.q ^ unit.reset_to) & unit.used,
            _ => 0,
        }
    }

    pub fn has_multiplier_or_spram(&self) -> bool {
        self.blocks.iter().any(|block| !matches!(block.model, Model::Ram(_)))
    }

    /// Moves an input and lets the circuit settle.
    pub fn set(&mut self, input: usize, level: bool) {
        if self.levels[input] == level {
            return;
        }
        self.levels[input] = level;
        let Input { signal, clock, is_read } = self.inputs[input];
        let domain = if level { clock.rising } else { clock.falling };
        if domain.is_none() && !is_read {
            self.wave[signal as usize] = splat(level);
            return;
        }
        self.finish();
        match domain {
            Some(domain) => {
                self.steps = 1;
                self.domains[domain as usize].steps = 1;
                // the step takes what was there before the input moved
                self.store(signal, splat(level) & !1 | u64::from(!level));
                self.start_domain(domain);
            }
            None => self.store(signal, splat(level)),
        }
        self.propagate();
        self.here = self.steps;
        self.settle_ticks();
        self.look_at_watched();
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
        let ahead = self.changes >> self.here;
        let next = if ahead == 0 { self.limit } else { (self.here + ahead.trailing_zeros() as usize + 1).min(self.limit) };
        if next > self.here && self.times[next - 1] <= until {
            let time = self.times[next - 1];
            self.move_to(next);
            if next == self.limit && !self.derived.is_empty() {
                for clock in &mut self.derived {
                    clock.level = bit(self.wave[clock.signal as usize], next - 1);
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
        if self.changes >> (position - 1) & 1 == 0 {
            return;
        }
        for (index, moves) in &self.changing {
            if moves >> (position - 1) & 1 == 1 {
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
        self.wave[self.inputs[input].signal as usize] = splat(level);
    }
    /// Which of these clocks would do anything? Call it after `finish`.
    pub fn is_waiting(&self, input: usize) -> bool {
        !self.is_idle(input)
    }

    /// Computes a new block with these edges, which are in the order of time. Edges at the same time are one step. Clocks
    /// that run but were found idle are named in `left_out`; the block ends when something begins to wait for one of them.
    pub fn plan(&mut self, ticks: &[Tick], left_out: &[u32]) {
        if self.here >= self.steps {
            self.length = (self.length * 2).min(STEPS);
        }
        self.commit();
        self.is_planned = true;
        self.last_step = None;
        let mut started = std::mem::take(&mut self.started);
        for tick in ticks {
            if self.steps == 0 || self.times[self.steps - 1] != tick.time {
                if self.steps == STEPS {
                    break;
                }
                self.times[self.steps] = tick.time;
                self.steps += 1;
            }
            let step = self.steps - 1;
            let Input { signal, clock, .. } = self.inputs[tick.input as usize];
            if self.needs_falling(tick.input as usize) {
                self.ticked.push(tick.input);
                let wave = self.wave[signal as usize] & low(self.steps) | splat(tick.up) & !low(self.steps);
                self.store(signal, wave);
            }
            if let Some(domain) = if tick.up { clock.rising } else { clock.falling } {
                self.domains[domain as usize].steps |= 1 << step;
                if !started.contains(&domain) {
                    started.push(domain);
                }
            }
        }
        for input in left_out {
            let clock = self.inputs[*input as usize].clock;
            for domain in [clock.rising, clock.falling].into_iter().flatten() {
                self.domains[domain as usize].left_out = true;
            }
        }
        self.limit = self.steps;
        self.is_dense = self.was_busy && self.steps == STEPS;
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
            // half of all signals moving is about where keeping track costs more than it saves
            self.was_busy = here == STEPS && self.stored > self.gates.len() / 2;
        }
        self.stored = 0;
        while let Some(index) = self.touched_units.pop() {
            let first = (index as usize) << 6;
            let unit = &mut self.units[index as usize];
            let mut touched = std::mem::take(&mut unit.touched);
            while touched != 0 {
                let at = touched.trailing_zeros() as usize;
                touched &= touched - 1;
                let [data, out] = [&self.ff_data, &self.ff_out].map(|list| self.wave[list[first + at] as usize] >> here & 1);
                unit.q = unit.q & !(1 << at) | out << at;
                unit.pending = unit.pending & !(1 << at) | (data ^ out) << at;
            }
        }
        for index in 0..self.blocks.len() {
            if self.blocks[index].touched {
                self.commit_block(index);
            }
        }
        while let Some(input) = self.ticked.pop() {
            self.levels[input as usize] = bit(self.wave[self.inputs[input as usize].signal as usize], here);
        }
        for clock in &mut self.derived {
            clock.level = bit(self.wave[clock.signal as usize], here);
        }
        if std::mem::take(&mut self.all_active) {
            self.wave.iter_mut().for_each(|wave| *wave = splat(bit(*wave, here)));
        }
        while let Some(signal) = self.active.pop() {
            let wave = &mut self.wave[signal as usize];
            *wave = splat(bit(*wave, here));
            self.is_active[signal as usize] = false;
        }
        for domain in &mut self.domains {
            (domain.steps, domain.left_out) = (0, false);
        }
        (self.here, self.steps, self.limit, self.changes) = (0, 0, 0, 0);
        self.changing.clear();
    }

    /// The clock of these units runs in this block: marks what will change.
    fn start_domain(&mut self, domain: u32) {
        for at in 0..self.domains[domain as usize].units.len() {
            let index = self.domains[domain as usize].units[at];
            self.prepare(index);
            let mut seeds = self.seeds(&self.units[index as usize]);
            while seeds != 0 {
                let rank = self.ff_rank[(index << 6 | seeds.trailing_zeros()) as usize];
                seeds &= seeds - 1;
                self.mark(rank);
            }
        }
        for at in 0..self.domains[domain as usize].others.len() {
            let port = self.domains[domain as usize].others[at];
            if self.block_waits(port) {
                self.mark_block(port);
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
    fn store(&mut self, signal: u32, wave: u64) {
        let index = signal as usize;
        if self.wave[index] == wave {
            return;
        }
        self.wave[index] = wave;
        self.stored += 1;
        if !self.is_active[index] {
            self.is_active[index] = true;
            self.active.push(signal);
        }
        let (start, count) = self.spans[usize::from(self.is_dense)][index];
        for at in start as usize..(start + count) as usize {
            self.mark(self.listeners[at]);
        }
    }

    /// Computes everything once in its order, loops until they have settled. Something may be left for `propagate`: a
    /// memory that has to be read again because of what was written.
    fn compute_all(&mut self) {
        self.all_active = true;
        for (word, in_loop) in self.in_loop.iter().enumerate() {
            self.dirty[word] &= in_loop;
            let bit = 1 << (word & 63);
            self.summary[word >> 6] = self.summary[word >> 6] & !bit | if self.dirty[word] == 0 { 0 } else { bit };
        }
        for index in 0..self.runs.len() {
            match self.runs[index] {
                Run::Gates(start, end) => {
                    self.evaluations += u64::from(end - start);
                    for index in start as usize..end as usize {
                        let gate = &self.gates[index];
                        let [a, b, c, d] = gate.inputs.map(|signal| self.wave[signal as usize]);
                        let wave = look_up(&self.tables[gate.table as usize], a, b, c, d);
                        let out = gate.out as usize;
                        if self.wave[out] != wave {
                            self.wave[out] = wave;
                            self.stored += 1;
                            let (start, count) = self.spans[1][out];
                            for at in start as usize..(start + count) as usize {
                                self.mark(self.listeners[at]);
                            }
                        }
                    }
                }
                Run::Others(start, end) => (start as usize..end as usize).for_each(|rank| self.evaluate(rank)),
                Run::Loop(start, end) => self.settle(start as usize, end as usize),
            }
        }
        self.is_dense = false;
    }

    /// Computes until all waves fit each other. It always goes on with the first place that has to look again, but a loop is
    /// gone through to its end before it starts over: otherwise every flip-flop in it would send it back to the beginning.
    fn propagate(&mut self) {
        while let Some(rank) = self.first_dirty(0) {
            self.settle(rank, self.loop_end[rank] as usize);
        }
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
            let word = rank >> 6;
            self.dirty[word] &= !(1 << (rank & 63));
            if self.dirty[word] == 0 {
                self.summary[word >> 6] &= !(1 << (word & 63));
            }
            self.evaluate(rank);
            next = rank + 1;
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
                let [a, b, c, d] = gate.inputs.map(|signal| self.wave[signal as usize]);
                let wave = look_up(&self.tables[gate.table as usize], a, b, c, d);
                self.store(gate.out, wave);
            }
            Node::Ff(place) => self.evaluate_ff(place),
            Node::Control(index) => {
                self.prepare(index);
                let unit = &self.units[index as usize];
                // the others keep their value, or are marked by their input
                let mut again = if unit.made_of[2] == 0 { unit.pending | unit.touched } else { unit.used };
                while again != 0 {
                    let rank = self.ff_rank[(index << 6 | again.trailing_zeros()) as usize];
                    again &= again - 1;
                    // the others come later in any case
                    if !self.is_dense || self.in_loop[(rank >> 6) as usize] >> (rank & 63) & 1 == 1 {
                        self.mark(rank);
                    }
                }
            }
            Node::Read(index) => self.read(index as usize),
            Node::Write(index) => self.write(index as usize),
            Node::Block(index) => self.evaluate_block(index as usize),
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

    /// Ends the block where a flip-flop or memory begins to wait for a clock that was left out.
    fn find_waits(&mut self) {
        let mut first = self.limit;
        for index in &self.touched_units {
            let unit = &self.units[*index as usize];
            if !self.domains[unit.domain as usize].left_out {
                continue;
            }
            let [enable, reset] = [unit.enable, unit.reset].map(|signal| self.wave[signal as usize]);
            let mut touched = unit.touched;
            while touched != 0 {
                let at = touched.trailing_zeros();
                touched &= touched - 1;
                let place = (index << 6 | at) as usize;
                let [data, out] = [self.ff_data[place], self.ff_out[place]].map(|signal| self.wave[signal as usize]);
                let reset_to = splat(unit.reset_to >> at & 1 == 1);
                let waits = if unit.is_async {
                    (data ^ out) & enable & !reset
                } else {
                    ((data & !reset | reset_to & reset) ^ out) & enable
                };
                first = first.min(waits.trailing_zeros() as usize);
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
        let data = self.wave[self.ff_data[place as usize] as usize];
        let unit = &mut self.units[index];
        if unit.touched == 0 {
            self.touched_units.push(index as u32);
        }
        unit.touched |= 1 << at;
        let wave = unit.wave(at, data);
        self.store(self.ff_out[place as usize], wave);
    }

    // ---- clocks from inside --------------------------------------------------------------------------------
    /// The block ends where a clock that the circuit makes itself has an edge.
    fn find_derived_edges(&mut self) {
        for clock in &self.derived {
            let wave = self.wave[clock.signal as usize];
            let mut edges = 0;
            if clock.edges.rising.is_some() {
                edges |= moves(wave) & !wave;
            }
            if clock.edges.falling.is_some() {
                edges |= moves(wave) & wave;
            }
            if edges != 0 {
                self.limit = self.limit.min(edges.trailing_zeros() as usize + 1);
            }
        }
    }
    /// Such clocks tick after everything has settled, one after the other if need be.
    fn settle_ticks(&mut self) {
        for _ in 0..1000 {
            let mut ticks = Vec::new();
            for clock in &mut self.derived {
                let level = bit(self.wave[clock.signal as usize], self.here);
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
                self.domains[*domain as usize].steps = 1;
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
        for (index, signal) in self.watched_signals.iter().enumerate() {
            if self.all_active || self.is_active[*signal as usize] {
                let moves = moves(self.wave[*signal as usize]) & low(self.steps);
                if moves != 0 {
                    self.changes |= moves;
                    self.changing.push((index as u32, moves));
                }
            }
        }
    }
    /// Compares them all at the present position, after a change that is no step of a planned block.
    fn look_at_watched(&mut self) {
        for (index, signal) in self.watched_signals.iter().enumerate() {
            let level = u64::from(bit(self.wave[*signal as usize], self.here));
            let word = &mut self.watched[index >> 6];
            if *word >> (index & 63) & 1 != level {
                *word ^= 1 << (index & 63);
                self.watched_changed = true;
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
