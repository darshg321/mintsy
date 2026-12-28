//! Loops that ask a peripheral the same question again and again, skipped.
//!
//! Firmware waits a lot by reading a register until a bit changes. If one round of such a loop leaves everything as it was, the
//! next one does the same, until something outside the core happens: the bus deadline, a timer of the core, or the end of the turn.
//! So whole rounds of time and instructions can be added at once, and the result is what running them would have given.
//!
//! "Everything as it was" is checked, not guessed. From one arrival at the same load to the next
//! - all registers have to come back (`State`), and the load has to return the same value;
//! - every word in memory that was stored to has to hold its old value again. Stores are seen because the watchpoint guard is
//!   widened to all of memory while a loop is being watched, so this costs nothing otherwise;
//! - every load from the bus has to be one the bus calls steady (`Bus::steady`);
//! - nothing else may have happened, which `spoilt` records: stores to the bus, CCOUNT, exceptions, special registers that are not in
//!   `State`, vector instructions, and the hot loop being left or a run being cut, after which times are different.
//!
//! All of it hangs on loads from the bus, which are slow anyway. The hot loop does not know about it.

use crate::cpu::Cpu;
use crate::{Cycles, Memory};

/// Loads from the bus at other places before a loop is given up.
const STRAY: u32 = 32;
/// Rounds before a loop is watched, at first and at most: a loop that turns out to make progress is left alone for longer.
const PATIENCE: (u32, u32) = (8, 4096);
/// Watched rounds without success before that.
const TRIES: u32 = 4;
/// Different words a round may store to.
const STORES: usize = 16;

/// All registers that ordinary instructions write.
#[derive(Debug, Clone, PartialEq)]
struct State {
    ar: [u32; 64],
    f: [u32; 16],
    m: [u32; 4],
    acc: i64,
    window: usize,
    /// WINDOWSTART, PS, SAR, BR, LBEG, LEND, LCOUNT, the end of the active loop, SCOMPARE1, THREADPTR, FCR, FSR.
    others: [u32; 12],
}

impl State {
    fn of(cpu: &Cpu) -> Self {
        let loops = [cpu.lbeg, cpu.lend, cpu.lcount, cpu.loop_end];
        let others = [cpu.window_start, cpu.ps, cpu.sar, cpu.br, loops[0], loops[1], loops[2], loops[3]];
        let mut all = [cpu.scompare1; 12];
        all[..8].copy_from_slice(&others);
        all[9..].copy_from_slice(&[cpu.threadptr, cpu.fcr, cpu.fsr]);
        Self { ar: cpu.ar, f: cpu.f, m: cpu.m, acc: cpu.acc, window: cpu.window, others: all }
    }
}

/// A moment in the hot loop, right after a load from the bus.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Arrival {
    /// Where: the address of the run and the number of the instruction in it.
    pub at: (u32, usize),
    pub value: u32,
    pub time: Cycles,
    /// Instructions since the hot loop was entered.
    pub count: u64,
}

#[derive(Debug)]
struct Watch {
    state: State,
    arrival: Arrival,
    /// Address and old value of the words stored to since then.
    stores: Vec<(u32, u32)>,
}

#[derive(Debug)]
pub(crate) struct Poll {
    at: (u32, usize),
    hits: u32,
    stray: u32,
    patience: u32,
    tries: u32,
    /// A loop is being watched, and `watch` says since when.
    pub active: bool,
    /// Something happened in this round that `Watch` does not cover.
    pub spoilt: bool,
    watch: Option<Box<Watch>>,
}

impl Default for Poll {
    fn default() -> Self {
        Self { at: (0, 0), hits: 0, stray: 0, patience: PATIENCE.0, tries: 0, active: false, spoilt: true, watch: None }
    }
}

impl Poll {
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
        let Some(watch) = self.watch.as_mut().filter(|_| !self.spoilt) else { return };
        if watch.stores.iter().any(|(known, _)| *known == word) {
            return;
        }
        match mem.read_u32(word) {
            Ok(old) if watch.stores.len() < STORES => watch.stores.push((word, old)),
            _ => self.spoilt = true,
        }
    }
}

impl Cpu {
    /// The loop being watched has come round, or watching starts or ends. Returns the cycles and instructions of the
    /// rounds to skip, which fit into `room` cycles.
    #[cold]
    #[inline(never)]
    pub(crate) fn poll(&mut self, mem: &Memory, arrival: Arrival, room: i64) -> Option<(i64, u64)> {
        let state = State::of(self);
        let was_active = std::mem::replace(&mut self.poll.active, true);
        let spoilt = std::mem::replace(&mut self.poll.spoilt, false);
        let watch = self
            .poll
            .watch
            .get_or_insert_with(|| Box::new(Watch { state: state.clone(), arrival, stores: Vec::with_capacity(STORES) }));
        let before = std::mem::replace(&mut watch.arrival, arrival);
        let same = was_active
            && !spoilt
            && (before.at, before.value) == (arrival.at, arrival.value)
            && watch.state == state
            && watch.stores.iter().all(|&(address, old)| mem.read_u32(address) == Ok(old));
        watch.stores.clear();
        if same {
            self.poll.tries = 0;
            self.poll.patience = PATIENCE.0;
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
        watch.state = state;
        self.poll.tries += u32::from(was_active);
        if self.poll.tries > TRIES {
            // it makes progress, or does something that cannot be skipped
            let patience = (self.poll.patience * 2).min(PATIENCE.1);
            let watch = self.poll.watch.take();
            self.poll = Poll { patience, watch, ..Poll::default() };
        }
        self.update_debug(); // widens the guard, or takes it back
        None
    }
}
