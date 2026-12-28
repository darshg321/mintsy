//! Loops that wait for something, skipped.
//!
//! Firmware waits a lot: for a bit of a register, for a variable that an interrupt handler sets, or for nothing at all in an empty main
//! loop. If one round of such a loop leaves everything as it was, the next one does the same, until something outside the core
//! happens, which is `Bus::deadline`. So whole rounds can be added to the clock at once, and the result is what running them
//! would have given.
//!
//! "Everything as it was" is checked, not guessed: the working registers, all of the memory, SREG and SP are compared from one arrival
//! at an instruction to the next, and in between there may have been no store to the bus, no interrupt, and no load of a
//! register but those that keep their value (`Bus::steady_until`). A chip has so little memory that comparing it costs less than a
//! hundred instructions, and a loop that makes progress is asked less and less often.
use crate::cpu::{Cpu, Request};
use crate::{Bus, Cycles, Flash};

/// Instructions of a round, at most.
const LONGEST: u32 = 400;
/// Cycles until a loop is watched for the first time, and between tries at most.
const PATIENCE: (Cycles, Cycles) = (400, 1 << 20);

#[derive(Debug)]
pub(crate) struct Poll {
    /// When to try next.
    pub next: Cycles,
    patience: Cycles,
    /// A loop is being watched.
    pub active: bool,
    /// Until when the registers that were read keep their values. 0: something happened that cannot be skipped.
    pub until: Cycles,
    before: Vec<u8>,
}

impl Default for Poll {
    fn default() -> Self {
        Self { next: 0, patience: PATIENCE.0, active: false, until: 0, before: Vec::new() }
    }
}

impl Poll {
    #[inline]
    pub fn spoil(&mut self) {
        self.until = 0;
    }
}

impl Cpu {
    /// Runs a few hundred instructions one by one to see whether they are a loop that waits. True if time has passed.
    pub(crate) fn watch<B: Bus>(&mut self, flash: &mut Flash, bus: &mut B, limit: Cycles) -> bool {
        // not worth it before the next event
        if limit - self.cycles < 2 * PATIENCE.0 {
            return false;
        }
        let (start, end) =
            (usize::from(self.shape.ram_start), usize::from(self.shape.ram_start) + usize::from(self.shape.ram_bytes));
        let mut before = std::mem::take(&mut self.poll.before);
        before.clear();
        before.extend_from_slice(&self.data[..32]);
        before.extend_from_slice(&self.data[start..end]);
        let (pc, sp, sreg, since) = (self.pc, self.sp, self.sreg, self.cycles);
        (self.poll.active, self.poll.until) = (true, limit);
        let mut found = false;
        for _ in 0..LONGEST {
            self.hot(flash, bus, self.cycles + 1);
            if self.request != Request::None || self.shadow {
                break; // `run` goes on with it
            }
            if self.cycles >= self.poll.until || bus.deadline() < limit {
                break;
            }
            if self.pc == pc
                && (self.sp, self.sreg) == (sp, sreg)
                && self.data[..32] == before[..32]
                && self.data[start..end] == before[32..]
            {
                let round = self.cycles - since;
                self.cycles += (self.poll.until - self.cycles) / round * round;
                found = true;
                break;
            }
        }
        self.poll.active = false;
        self.poll.before = before;
        self.poll.patience = if found { PATIENCE.0 } else { (self.poll.patience * 2).min(PATIENCE.1) };
        self.poll.next = self.cycles + self.poll.patience;
        if self.request != Request::None {
            self.serve(flash, bus);
        }
        true
    }
}
