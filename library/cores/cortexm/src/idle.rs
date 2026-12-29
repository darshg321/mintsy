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
//! - every word in memory that was stored to has to hold its old value again, and nobody else may have written (`Memory::writes`);
//! - every load from the bus has to be one the bus calls steady, and only until then (`Bus::steady`);
//! - the bus has to say that the stores to it have left it as it was, and until when they would do so again (`Bus::came_round`):
//!   a lock is taken and given back, a FIFO gets the same word and somebody takes it out;
//! - nothing else may have happened, which `spoilt` records: SEV, sleep, exceptions, the system control space.
//!
//! Other cores and the ends of turns may come between: a round is watched over several calls of `run`. A core that turns out to be busy
//! is left alone for longer and longer. The hot loop knows nothing about this: watching is a second copy of it.

use crate::cpu::Cpu;
use crate::exec::{Flow, Local};
use crate::op::{FLAG0, FLAG1, Kind, Op};
use crate::slow::is_private;
use crate::{Arch, Bus, Cycles, Memory, Width};

/// Instructions that are watched in vain before it is given up. Two rounds and the way to the first one have to fit.
const BUDGET: u32 = 1_500;
/// After that it is not looked at for so long, and for twice as long after each further failure, up to 2^n times.
const PAUSE: Cycles = 500;
const PATIENCE: u32 = 8;
/// If only the bus was in the middle of something, the round is tried again from so many instructions further on, and so many times.
const STRIDE: u32 = 5;
const PLACES: u32 = 60;
/// Instructions that a loop inside of the loop may take until another place is tried.
const INNER: u32 = 200;
/// Different words a round may store to.
const STORES: usize = 48;

#[derive(Debug, Clone, PartialEq, Default)]
struct State {
    r: [u32; 15],
    flags: u32,
    other_sp: u32,
    /// PRIMASK, FAULTMASK, CONTROL, the event register, the exclusive monitor, and whether the FPU is ready.
    modes: [bool; 8],
    basepri: u8,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Idle {
    /// It is being watched.
    active: bool,
    /// Nobody is to watch it.
    pub is_off: bool,
    /// The last round changed nothing.
    pub idling: bool,
    failures: u32,
    retry_at: Cycles,
    spoilt: bool,
    /// The bus was used in this round, and for stores.
    used_bus: bool,
    stored: bool,
    /// Bus loads of this round give the same until then.
    steady: Cycles,
    start: u32,
    /// Instructions since the start of the round, rounds without success, and all instructions that were watched since the last one.
    steps: u32,
    rounds: u32,
    spent: u32,
    /// The lowest and the highest instruction of the last round. For how many more a place outside is looked for to begin at.
    range: (u32, u32),
    seeks: u32,
    /// The core was as it had been, whatever the bus says to it, and how often that alone was so.
    alike: bool,
    places: u32,
    /// When the round started, and how many instructions there had been.
    since: Cycles,
    instructions: u64,
    state: State,
    /// The registers of the FPU and FPSCR, if the program uses them.
    fp: ([u32; 32], [u32; 2]),
    /// `Memory::writes`
    writes: u64,
    /// Address and old value of the words stored to in this round.
    stores: Vec<(u32, u32)>,
}

impl Idle {
    /// True if the core should be watched.
    pub fn is_due(&self, now: Cycles) -> bool {
        !self.is_off && (self.active || now >= self.retry_at)
    }

    /// The instruction that was announced last is not executed yet.
    pub fn unwatch(&mut self) {
        self.steps = self.steps.saturating_sub(1);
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
        let control = [self.use_psp, self.unprivileged, self.fp_context];
        let [use_psp, unprivileged, fp_context] = control;
        let modes = [
            self.primask,
            self.faultmask,
            use_psp,
            unprivileged,
            fp_context,
            self.event,
            self.exclusive,
            self.fp_ready,
        ];
        State { r, flags: self.apsr(), other_sp: self.other_sp, modes, basepri: self.basepri }
    }

    pub(crate) fn run_watched<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) -> Flow {
        if !self.idle.active {
            (self.idle.active, self.idle.steps, self.idle.rounds) = (true, 0, 0);
            (self.idle.spent, self.idle.seeks, self.idle.places) = (0, 0, 0);
        }
        let flow = self.run_instructions::<B, true>(mem, bus);
        if !self.idle.active {
            self.idle.retry_at = self.cycles + (PAUSE << self.idle.failures.min(PATIENCE));
            self.idle.failures += 1;
        }
        flow
    }

    fn begin_round<B: Bus>(&mut self, mem: &Memory, bus: &mut B, local: Local) {
        if self.fp_context {
            self.idle.fp = (self.s, [self.fpscr, self.fp_flags]);
        }
        self.idle.writes = mem.writes();
        let (state, now) = (self.state(), self.now(local));
        let instructions = self.instructions + (now - self.cycles).wrapping_sub(self.extra_cycles);
        let idle = &mut self.idle;
        idle.state = state;
        (idle.start, idle.range, idle.steps, idle.steady) = (local.pc, (local.pc, local.pc), 0, Cycles::MAX);
        (idle.spoilt, idle.used_bus, idle.stored) = (false, false, false);
        (idle.since, idle.instructions) = (now, instructions);
        idle.stores.clear();
        bus.begin_round(now);
    }

    /// Before every instruction while watching. False when there is nothing to be gained by watching any longer.
    pub(crate) fn watch<B: Bus>(&mut self, mem: &Memory, bus: &mut B, local: &mut Local) -> bool {
        self.idle.spent += 1;
        if self.idle.spent > BUDGET {
            (self.idle.active, self.idle.idling) = (false, false);
            return false;
        }
        let (low, high) = self.idle.range;
        if self.idle.steps == 0 {
            if self.idle.seeks > 0 && (low..=high).contains(&local.pc) {
                self.idle.seeks -= 1;
                return true;
            }
            self.begin_round(mem, bus, *local);
        } else if local.pc == self.idle.start {
            self.idle.idling = self.is_the_same(mem, bus, self.now(*local));
            if self.idle.idling {
                self.skip_rounds(bus, local);
                (self.idle.rounds, self.idle.failures, self.idle.spent, self.idle.places) = (0, 0, 0, 0);
            } else if self.idle.alike && self.idle.places < PLACES {
                // this is a loop, and somewhere in it the bus rests
                self.idle.spent -= self.idle.steps.min(self.idle.spent);
                (self.idle.places, self.idle.seeks) = (self.idle.places + 1, STRIDE);
                (self.idle.range, self.idle.steps) = ((0, u32::MAX), 0);
                return true;
            } else {
                self.idle.rounds += 1;
                if self.idle.rounds.is_multiple_of(2) {
                    // Twice is no accident. This place lies in a loop inside of the loop, or in the middle of something on the bus: one
                    // behind the inner loop may do, or any other.
                    (self.idle.seeks, self.idle.steps) = (2 * self.idle.steps + INNER + self.idle.rounds, 0);
                    return true;
                }
            }
            self.begin_round(mem, bus, *local);
        }
        let (low, high) = self.idle.range;
        self.idle.range = (low.min(local.pc), high.max(local.pc));
        self.idle.steps += 1;
        true
    }

    /// The round that is over has left everything as it was, and the next one will find it so.
    fn is_the_same<B: Bus>(&mut self, mem: &Memory, bus: &mut B, now: Cycles) -> bool {
        let same = !self.idle.spoilt
            && self.idle.writes == mem.writes()
            && self.state() == self.idle.state
            && (!self.fp_context || self.idle.fp == (self.s, [self.fpscr, self.fp_flags]))
            && self.idle.stores.iter().all(|&(address, old)| mem.read_u32(address) == Ok(old));
        self.idle.alike = same;
        if same && self.idle.used_bus {
            self.idle.steady = self.idle.steady.min(bus.came_round(self.idle.stored, now));
        }
        same && self.idle.steady > now
    }

    fn skip_rounds<B: Bus>(&mut self, bus: &mut B, local: &mut Local) {
        let now = self.now(*local);
        let period = now - self.idle.since;
        let instructions = self.instructions + (now - self.cycles).wrapping_sub(self.extra_cycles) - self.idle.instructions;
        let mut room = (local.left as u64).min(self.idle.steady - now);
        if self.idle.used_bus {
            room = room.min(bus.held_from().saturating_sub(now));
        }
        // A load at the very end of the last round still has to come before the bus changes its mind.
        let rounds = room.saturating_sub(1).checked_div(period).unwrap_or(0);
        if rounds > 0 {
            local.left -= (rounds * period) as i64;
            self.extra_cycles += rounds * (period - instructions);
            if self.idle.used_bus {
                bus.pass(rounds * period);
            }
        }
    }

    /// A load from the bus that would give the same until `steady`.
    pub(crate) fn watch_load(&mut self, steady: Cycles) {
        self.idle.used_bus = true;
        self.idle.steady = self.idle.steady.min(steady);
    }

    /// A store to the bus, which judges it itself.
    pub(crate) fn watch_bus_store(&mut self) {
        (self.idle.used_bus, self.idle.stored) = (true, true);
    }

    /// Before a store: remember what the word held.
    pub(crate) fn watch_store(&mut self, mem: &Memory, address: u32) {
        let word = address & !3;
        if self.idle.spoilt || self.idle.stores.iter().any(|(known, _)| *known == word) {
            return;
        }
        match mem.read_u32(word) {
            Ok(old) if self.idle.stores.len() < STORES => self.idle.stores.push((word, old)),
            Ok(_) => self.idle.spoilt = true,
            Err(_) => {} // it goes to the bus, see `watch_bus_store`
        }
    }

    /// The same for those that store several words, see `Cpu::multiple`.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub(crate) fn watch_multiple(&mut self, mem: &Memory, op: &Op) {
        let count = op.imm.count_ones();
        let base = self.r[usize::from(op.b & 15)];
        let before = op.b & FLAG1 != 0;
        let (bottom, count) = match op.kind {
            Kind::Push => (self.r[13].wrapping_sub(count * 4), count),
            Kind::Stm => (if before { base.wrapping_sub(count * 4) } else { base }, count),
            Kind::Strd => (if op.b & FLAG0 != 0 { base.wrapping_add(op.imm) } else { base }, 2),
            Kind::VfpBlock if op.b & FLAG0 == 0 => (base.wrapping_add(op.imm as i16 as u32), op.imm >> 16),
            _ => return,
        };
        for index in 0..count {
            self.watch_store(mem, bottom.wrapping_add(index * 4));
        }
    }

    /// ARMv7-M: a load that the fast path left to `read_slow`, after it.
    pub(crate) fn watch_slow_load<B: Bus>(&mut self, mem: &Memory, bus: &B, address: u32, now: Cycles) {
        // SysTick and the cycle counter; the rest of the private registers only changes when the program or an exception does it
        if matches!(address, 0xE000_E010..=0xE000_E01F | 0xE000_1000..=0xE000_1FFF) {
            self.idle.spoil();
        } else if !is_private(address) && mem.read_u8(address).is_err() {
            self.watch_load(bus.steady(address, now));
        }
    }

    /// ARMv7-M: a store that the fast path left to `write_slow`, before it.
    pub(crate) fn watch_slow_store(&mut self, mem: &Memory, address: u32, width: Width) {
        if is_private(address) {
            self.idle.spoil();
        } else if mem.is_writable(address) {
            self.watch_store(mem, address.wrapping_add(width.bytes() - 1)); // not aligned
        } else {
            self.watch_bus_store();
        }
    }
}
