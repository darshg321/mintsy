//! Loops that wait for something, skipped.
//!
//! Firmware waits a lot by asking the same question again and again: a register, a variable that an interrupt sets, or nothing
//! at all (`while (1);`). If one round of such a loop leaves everything as it was, the next one does the same until something
//! outside the core happens: the bus deadline, SysTick, or the end of the turn. So whole rounds of time and instructions can be
//! added at once, and the result is what running them would have given.
//!
//! "Everything as it was" is checked, not guessed. The outer loop now and then watches the core for a few hundred instructions
//! from wherever it happens to be. When it comes back to the same place
//! - all registers have to hold what they held (`State`);
//! - every word in memory that was stored to has to hold its old value again;
//! - every load from the bus has to be one the bus calls steady, and only until then (`Bus::steady`);
//! - nothing else may have happened, which `spoilt` records: stores to the bus, SEV, the system control space.
//!
//! A core that turns out to be busy is left alone for longer and longer. The hot loop knows nothing about this: watching is a
//! second copy of it.

use crate::cpu::Cpu;
use crate::exec::{Flow, Local};
use crate::op::{FLAG1, Kind, Op};
use crate::{Arch, Bus, Cycles, Memory};

/// Instructions of the longest loop that is recognised.
const LONGEST: u32 = 400;
/// A stretch of time shorter than this is not worth looking at.
const WORTH_IT: Cycles = 48;
/// After so many failures in a row, only every 2^n-th stretch is tried.
const PATIENCE: u32 = 6;
/// Different words a round may store to.
const STORES: usize = 24;

#[derive(Debug, Clone, PartialEq, Default)]
struct State {
    r: [u32; 15],
    flags: u32,
    other_sp: u32,
    /// PRIMASK, CONTROL, the event register.
    modes: [bool; 4],
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Idle {
    failures: u32,
    waited: u32,
    spoilt: bool,
    /// Bus loads of this round give the same until then.
    steady: Cycles,
    start: u32,
    /// Instructions since the start of the round, and rounds without success.
    steps: u32,
    rounds: u32,
    /// `Local::left` and `Cpu::target` when the round started, as a time.
    since: Cycles,
    extra: u64,
    state: State,
    /// Address and old value of the words stored to in this round.
    stores: Vec<(u32, u32)>,
    succeeded: bool,
}

impl Idle {
    /// The core is about to run for `room` cycles. True if it should be watched.
    pub fn is_due(&mut self, room: Cycles) -> bool {
        if room < WORTH_IT {
            return false;
        }
        self.waited += 1;
        if self.waited < 1 << self.failures.min(PATIENCE) {
            return false;
        }
        self.waited = 0;
        true
    }

    /// Something happened that `State` does not cover.
    #[inline(always)]
    pub fn spoil(&mut self) {
        self.spoilt = true;
    }
}

impl<A: Arch> Cpu<A> {
    fn state(&self) -> State {
        let mut r = [0; 15];
        r.copy_from_slice(&self.r[..15]);
        let modes = [self.primask, self.use_psp, self.unprivileged, self.event];
        State { r, flags: self.apsr(), other_sp: self.other_sp, modes }
    }

    pub(crate) fn run_watched<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) -> Flow {
        self.idle.steps = 0;
        self.idle.rounds = 0;
        self.idle.succeeded = false;
        self.idle.start = self.pc;
        let flow = self.run_instructions::<B, true>(mem, bus);
        self.idle.failures = if self.idle.succeeded { 0 } else { self.idle.failures + 1 };
        flow
    }

    fn begin_round(&mut self, local: Local) {
        let state = self.state();
        let idle = &mut self.idle;
        idle.state = state;
        (idle.start, idle.steps, idle.spoilt, idle.steady) = (local.pc, 0, false, Cycles::MAX);
        (idle.since, idle.extra) = (self.target.wrapping_sub(local.left as u64), self.extra_cycles);
        idle.stores.clear();
    }

    /// Before every instruction while watching. False when there is nothing to be gained by watching any longer.
    pub(crate) fn watch(&mut self, mem: &Memory, local: &mut Local) -> bool {
        if self.idle.steps == 0 {
            self.begin_round(*local);
        } else if local.pc == self.idle.start {
            let same = !self.idle.spoilt
                && self.state() == self.idle.state
                && self.idle.stores.iter().all(|&(address, old)| mem.read_u32(address) == Ok(old));
            if same {
                self.skip_rounds(local);
                self.idle.rounds = 0;
            } else {
                self.idle.rounds += 1;
                if self.idle.rounds > 2 {
                    return false;
                }
            }
            self.begin_round(*local);
        } else if self.idle.steps > LONGEST {
            return false;
        }
        self.idle.steps += 1;
        true
    }

    fn skip_rounds(&mut self, local: &mut Local) {
        let now = self.now(*local);
        let period = now.wrapping_sub(self.idle.since);
        let extra = self.extra_cycles - self.idle.extra;
        // A load at the very end of the last round still has to come before the bus changes its mind.
        let room = (local.left as u64).min(self.idle.steady.saturating_sub(now)).saturating_sub(1);
        let rounds = room.checked_div(period).unwrap_or(0);
        local.left -= (rounds * period) as i64;
        self.extra_cycles += rounds * extra;
        self.idle.succeeded = true;
    }

    /// A load from the bus that would give the same until `steady`.
    pub(crate) fn watch_load(&mut self, steady: Cycles) {
        self.idle.steady = self.idle.steady.min(steady);
    }

    /// Before a store: remember what the word held.
    pub(crate) fn watch_store(&mut self, mem: &Memory, address: u32) {
        let word = address & !3;
        if self.idle.spoilt || self.idle.stores.iter().any(|(known, _)| *known == word) {
            return;
        }
        match mem.read_u32(word) {
            Ok(old) if self.idle.stores.len() < STORES => self.idle.stores.push((word, old)),
            _ => self.idle.spoilt = true,
        }
    }

    /// The same for PUSH and STM.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub(crate) fn watch_multiple(&mut self, mem: &Memory, op: &Op) {
        let count = op.imm.count_ones();
        let base = self.r[usize::from(op.b & 15)];
        let bottom = match op.kind {
            Kind::Push => self.r[13].wrapping_sub(count * 4),
            Kind::Stm if op.b & FLAG1 == 0 => base,
            _ => return self.idle.spoil(),
        };
        for index in 0..count {
            self.watch_store(mem, bottom.wrapping_add(index * 4));
        }
    }
}
