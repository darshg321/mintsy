//! Loops that ask a peripheral the same question again and again, skipped.
//!
//! Firmware waits a lot by reading a register until a bit changes. If one round of such a loop leaves everything as it was, the
//! next one does the same, until something outside the core happens: the bus deadline, a timer of the core, or the end of the turn.
//! So whole rounds of time and instructions can be added at once, and the result is what running them would have given.
//!
//! "Everything as it was" is checked, not guessed. From one arrival at the same load to the next
//! - all registers have to come back (`state`), and the load has to return the same value;
//! - every word in memory that was stored to has to hold its old value again. The core tells of stores only while
//!   a loop is being watched, so this costs nothing otherwise;
//! - every load from the bus has to be one the bus calls steady (`Bus::steady`);
//! - nothing else may have happened, which `spoilt` records: stores to the bus, reading the cycle counter, exceptions, registers
//!   that are not in `state`, and the hot loop being left or a run being cut, after which times are different.
//!
//! A loop may also give a command in every round, wait for its end and look at the answer: "are you still erasing?" Then the bus has
//! to know whether it was the same again (`Bus::again`); what the core has to leave as it was is the same (`round`). The time between
//! two commands is a round, and a round ends at the first load after a command from the place where the loop waits.
//!
//! All of it hangs on loads from the bus, which are slow anyway. The hot loop does not know about it.

use crate::{Bus, Cycles, Memory};

/// Loads from the bus at other places before a loop is given up.
const STRAY: u32 = 32;
/// Rounds before a loop is watched, at first and at most: a loop that turns out to make progress is left alone for longer.
const PATIENCE: (u32, u32) = (8, 4096);
/// Watched rounds without success before that.
const TRIES: u32 = 4;
/// Different words a round may store to.
const STORES: usize = 16;
/// Rounds with commands that are looked at in vain before many are left alone.
const MISSES: u32 = 16;
const REST: u32 = 4096;

/// A moment in the hot loop, right after a load from the bus.
#[derive(Debug, Clone, Copy)]
pub struct Arrival {
    /// Where: the address of the run and the number of the instruction in it.
    pub at: (u32, usize),
    pub value: u32,
    pub time: Cycles,
    /// Instructions since the hot loop was entered.
    pub count: u64,
}

#[derive(Debug)]
struct Watch<S> {
    state: S,
    arrival: Arrival,
    /// Address and old value of the words stored to since then.
    stores: Vec<(u32, u32)>,
}

#[derive(Debug)]
pub struct Poll<S> {
    at: (u32, usize),
    hits: u32,
    stray: u32,
    patience: u32,
    tries: u32,
    /// A loop is being watched, and `watch` says since when.
    pub active: bool,
    /// Something happened in this round that `Watch` does not cover.
    pub spoilt: bool,
    watch: Option<Box<Watch<S>>>,
    /// The bus has been given a command since the last arrival.
    commanded: bool,
    /// Something has happened since the last command that neither the core nor the bus accounts for.
    broken: bool,
    /// The loop as it was after the last command.
    round: Option<Box<Watch<S>>>,
    misses: u32,
    rest: u32,
    /// `round` has heard of this arrival, so it is no try in vain for the other kind of loop.
    heard: bool,
}

impl<S> Watch<S> {
    fn note(&mut self, mem: &Memory, word: u32) -> bool {
        if self.stores.iter().any(|(known, _)| *known == word) {
            return true;
        }
        match mem.read_u32(word) {
            Ok(old) if self.stores.len() < STORES => self.stores.push((word, old)),
            _ => return false,
        }
        true
    }
    fn stores_undone(&self, mem: &Memory) -> bool {
        self.stores.iter().all(|&(address, old)| mem.read_u32(address) == Ok(old))
    }
}

impl<S> Default for Poll<S> {
    fn default() -> Self {
        Self {
            at: (0, 0),
            hits: 0,
            stray: 0,
            patience: PATIENCE.0,
            tries: 0,
            active: false,
            spoilt: true,
            watch: None,
            commanded: false,
            broken: true,
            round: None,
            misses: 0,
            rest: 0,
            heard: false,
        }
    }
}

impl<S> Poll<S> {
    /// Count a load from the bus. True if it is time to look closer.
    #[inline]
    pub fn hit(&mut self, at: (u32, usize)) -> bool {
        if at == self.at {
            self.stray = 0;
            self.hits += 1;
            return self.hits >= self.patience;
        }
        self.stray += 1;
        if self.stray > STRAY || self.hits == 0 {
            (self.at, self.hits, self.stray) = (at, 1, 0);
            // whatever was watched is over; the caller sees that this place is a new one
            self.tries = TRIES;
            return self.active;
        }
        false
    }

    /// Before a store to plain memory: remember what the word held.
    pub fn store(&mut self, mem: &Memory, address: u32) {
        let word = address & !3;
        if let Some(watch) = self.watch.as_mut().filter(|_| !self.spoilt) {
            self.spoilt = !watch.note(mem, word);
        }
        if let Some(watch) = self.round.as_mut().filter(|_| !self.broken) {
            self.broken = !watch.note(mem, word);
        }
    }

    /// Something happened that rounds must not contain: an exception, a look at the clock, a turn of somebody else.
    #[inline]
    pub fn spoil(&mut self) {
        (self.spoilt, self.broken) = (true, true);
    }

    /// A store to the bus.
    #[inline]
    pub fn command(&mut self) {
        (self.spoilt, self.commanded) = (true, true);
    }

    /// The first arrival after a command, while the loop is being watched: `round` wants to hear of it.
    #[inline]
    pub fn takes_command(&mut self) -> bool {
        if !std::mem::take(&mut self.commanded) || !self.active {
            return false;
        }
        self.rest = self.rest.saturating_sub(1);
        self.heard = self.rest == 0;
        self.heard
    }

    /// So much was skipped after `round`.
    fn passed(&mut self, cycles: Cycles, instructions: u64) {
        if let Some(watch) = &mut self.round {
            watch.arrival.time += cycles;
            watch.arrival.count += instructions;
        }
        (self.misses, self.tries, self.spoilt) = (0, 0, true);
    }
}

impl<S: PartialEq + Clone> Poll<S> {
    /// See `takes_command`. The loop gives a command in every round. Skips those that would be the same, before `until`: returns their
    /// cycles and instructions, and the bus has been used. `count` in `arrival` has to go on from one entry to the hot loop to the next.
    pub fn commands<B: Bus>(
        &mut self,
        core: usize,
        state: &S,
        mem: &Memory,
        bus: &mut B,
        arrival: Arrival,
        until: Cycles,
    ) -> Option<(Cycles, u64)> {
        let round = self.round(state, mem, arrival);
        let limit = bus.again(core, arrival.time);
        let ((cycles, instructions), limit) = (round?, limit?.min(until));
        let rounds = limit.saturating_sub(arrival.time).checked_div(cycles).filter(|rounds| *rounds != 0)?;
        let (cycles, instructions) = (rounds * cycles, rounds * instructions);
        bus.pass(core, cycles);
        self.passed(cycles, instructions);
        Some((cycles, instructions))
    }

    /// Returns the cycles and instructions of the round since the last arrival after a command, if it left the core and the memory as
    /// they were.
    fn round(&mut self, state: &S, mem: &Memory, arrival: Arrival) -> Option<(Cycles, u64)> {
        let broken = std::mem::replace(&mut self.broken, false);
        let Some(watch) = &mut self.round else {
            self.round = Some(Box::new(Watch { state: state.clone(), arrival, stores: Vec::with_capacity(STORES) }));
            return None;
        };
        let before = std::mem::replace(&mut watch.arrival, arrival);
        let same = !broken
            && (before.at, before.value) == (arrival.at, arrival.value)
            && watch.state == *state
            && watch.stores_undone(mem);
        watch.stores.clear();
        self.misses += 1;
        if same {
            return Some((arrival.time - before.time, arrival.count - before.count));
        }
        watch.state.clone_from(state);
        if self.misses > MISSES {
            (self.round, self.misses, self.rest) = (None, 0, REST);
        }
        None
    }

    /// The loop being watched has come round, or watching starts or ends. `state` is every register that ordinary instructions
    /// write. Returns the cycles and instructions of the rounds to skip, which fit into `room` cycles.
    ///
    /// Afterwards `active` may have changed: while it is true, `store` has to hear of every store to plain memory.
    #[cold]
    #[inline(never)]
    pub fn arrive(&mut self, state: &S, mem: &Memory, arrival: Arrival, room: i64) -> Option<(i64, u64)> {
        let was_active = std::mem::replace(&mut self.active, true);
        let spoilt = std::mem::replace(&mut self.spoilt, false);
        let heard = std::mem::take(&mut self.heard);
        let watch = self
            .watch
            .get_or_insert_with(|| Box::new(Watch { state: state.clone(), arrival, stores: Vec::with_capacity(STORES) }));
        let before = std::mem::replace(&mut watch.arrival, arrival);
        let same = was_active
            && !spoilt
            && (before.at, before.value) == (arrival.at, arrival.value)
            && watch.state == *state
            && watch.stores_undone(mem);
        watch.stores.clear();
        if same {
            self.tries = 0;
            self.patience = PATIENCE.0;
            let cycles = (arrival.time - before.time) as i64;
            let rounds = room.checked_div(cycles).unwrap_or(0);
            if rounds <= 0 {
                return None;
            }
            let instructions = (arrival.count - before.count) * rounds as u64;
            watch.arrival.time += (cycles * rounds) as u64;
            watch.arrival.count += instructions;
            return Some((cycles * rounds, instructions));
        }
        watch.state.clone_from(state);
        self.tries += u32::from(was_active && !heard);
        if self.tries > TRIES {
            // it makes progress, or does something that cannot be skipped
            let patience = (self.patience * 2).min(PATIENCE.1);
            let watch = self.watch.take();
            *self = Self { patience, watch, rest: self.rest, ..Self::default() };
        }
        None
    }
}
