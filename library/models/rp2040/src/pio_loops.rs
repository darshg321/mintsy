//! Loops of a state machine that change nothing: found, left alone, and left again when something happens.
use super::{MACHINES, Machine, NEVER, Pio, Stall};
use cortexm::Cycles;

/// Until something happens that it can notice, or a counter runs out, this machine goes round and round without an effect. Its registers
/// are those at the start of the first of these rounds; `Pio::rouse` works out where it really is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Parked {
    /// Length of a round.
    ticks: u64,
    /// What X and Y lose in each.
    counts: [u32; 2],
    rounds: u64,
}
/// Rounds until another one is taken to compare with, at most.
const PATIENCE: u32 = 64;

/// A machine that has just jumped back. If it comes there again and nothing but its counters has moved, it goes on like
/// that until one of them runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Round {
    /// Its first cycle. The inputs were at rest from there on, or it does not count.
    at: Cycles,
    pc: u32,
    isr: (u32, u32),
    osr: (u32, u32),
    x: u32,
    y: u32,
    ticks: u64,
}

impl Round {
    pub(super) fn of(machine: &Machine) -> Self {
        let Machine { pc, x, y, ticks, next: at, .. } = *machine;
        Self { at, pc, isr: (machine.isr, machine.isr_count), osr: (machine.osr, machine.osr_count), x, y, ticks }
    }
    /// How many rounds in a row do the same as the one from `self` to `now`: every jump goes the same way.
    fn repeats(&self, now: &Self) -> u64 {
        let (dx, dy) = (self.x.wrapping_sub(now.x), self.y.wrapping_sub(now.y));
        if (self.pc, self.isr, self.osr) != (now.pc, now.isr, now.osr) || dx > 1 || dy > 1 {
            return 0;
        }
        // Zero must not have been among the values of a counter in this round, nor may it come up in those that follow.
        let left = |counts: u32, before: u32, value: u32| match counts {
            0 => u64::MAX,
            _ if before == 0 => 0,
            _ => u64::from(value).saturating_sub(2),
        };
        // The same for a moment in which X and Y are equal, if one of them stands still.
        let apart = |moving: u32, fixed: u32| {
            if moving >= fixed {
                u64::from(moving - fixed).saturating_sub(2)
            } else if moving + 1 < fixed {
                u64::MAX
            } else {
                0
            }
        };
        let meet = match (dx, dy) {
            (0, 1) => apart(now.y, now.x),
            (1, 0) => apart(now.x, now.y),
            _ => u64::MAX,
        };
        left(dx, self.x, now.x).min(left(dy, self.y, now.y)).min(meet)
    }
}

impl Machine {
    /// Whatever it does from now on may differ from the rounds before.
    pub(super) fn forget_rounds(&mut self) {
        (self.round, self.laps, self.patience) = (None, 0, 1);
        (self.written, self.looked, self.exposed) = (0, 0, false);
    }
    /// It has just jumped back. If the round behind it was like one before, all that follow are too, and nobody has to look at them.
    /// `settled`: from there on its inputs were at rest.
    pub(super) fn came_round(&mut self, settled: Cycles) {
        let now = Round::of(self);
        let settled = if self.looked == 0 { 0 } else { settled };
        let before = self.round.filter(|round| round.pc == now.pc && round.at >= settled);
        let counts = |before: &Round| (before.x, before.y) != (now.x, now.y);
        let rounds = before.filter(|before| !self.exposed || !counts(before)).map_or(0, |before| before.repeats(&now));
        if let Some(before) = before.filter(|_| rounds > 1) {
            let ticks = now.ticks - before.ticks;
            // further ahead than anybody looks, and no numbers that are too big
            let rounds = rounds.min((1 << 56) / (ticks * self.divisor()));
            self.parked = Some(Parked { ticks, counts: [before.x.wrapping_sub(now.x), before.y.wrapping_sub(now.y)], rounds });
            self.next = if now.x == before.x && now.y == before.y { NEVER } else { self.tick_after(rounds * ticks) };
            return;
        }
        self.laps += 1;
        if before.is_none() || self.laps >= self.patience {
            // a loop with others inside comes back to the same state less often than it jumps back
            (self.round, self.laps, self.patience) = (Some(now), 0, (self.patience * 2).min(PATIENCE));
            (self.written, self.looked, self.exposed) = (0, 0, false);
        }
    }
    /// The cycle in which the clock has ticked so many times more.
    fn tick_after(&self, ticks: u64) -> Cycles {
        self.tick + ((u64::from(self.fraction) + ticks * self.divisor()) >> 8)
    }
    /// All rounds that are over, or have begun, by the end of this cycle become true. What is left of the last one has to be run.
    pub(super) fn leave_loop(&mut self, now: Cycles) {
        let Some(Parked { ticks, counts, rounds }) = self.parked.take() else { return };
        let passed = (((now + 1).saturating_sub(self.tick)) << 8).saturating_sub(1 + u64::from(self.fraction)) / self.divisor();
        let done = (passed / ticks).min(rounds);
        self.x = self.x.wrapping_sub(counts[0].wrapping_mul(done as u32));
        self.y = self.y.wrapping_sub(counts[1].wrapping_mul(done as u32));
        self.advance(done * ticks);
        self.next = self.tick;
        self.forget_rounds();
    }
}

/// Where a machine is, counted from a certain cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Beat {
    parked: Option<Parked>,
    registers: [u32; 7],
    forced: Option<u16>,
    stall: Option<Stall>,
    /// Its clock as it is, and since the last tick in 1/256 of a cycle; that only counts within a tick.
    clock: (Cycles, u32),
    phase: u64,
    /// Until its next instruction.
    next: Cycles,
    transmit: ([u32; 8], usize),
    received: usize,
}
impl Beat {
    fn of(machine: &Machine, now: Cycles) -> Self {
        let mut transmit = [0; 8];
        for (place, word) in transmit.iter_mut().zip(&machine.tx) {
            *place = *word;
        }
        let Machine { pc, x, y, isr, osr, isr_count, osr_count, forced, stall, parked, tick, fraction, next, .. } = *machine;
        // the clock may be ahead of the core that asks
        let since = (now + (1 << 40)).wrapping_sub(tick).wrapping_mul(256).wrapping_sub(fraction.into());
        Self {
            parked,
            registers: [pc, x, y, isr, osr, isr_count, osr_count],
            forced,
            stall,
            clock: (tick, fraction),
            phase: since % machine.divisor(),
            next: if next == NEVER { NEVER } else { next.wrapping_sub(now) },
            transmit: (transmit, machine.tx.len()),
            received: machine.rx.len(),
        }
    }
    fn is_like(&self, now: &Self) -> bool {
        if self.next == NEVER && self.clock == now.clock {
            // nothing has happened to it: it stands or goes round where it was
            Self { phase: now.phase, ..*self } == *now
        } else {
            // for all others the time counts from the beginning of the round
            self.parked.is_none() && Self { clock: now.clock, ..*self } == *now
        }
    }
}
/// A block at one moment, to find out whether it does the same again and again.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rhythm {
    machines: [Beat; MACHINES],
    pins: (u32, u32),
    flags: u8,
    debug: u32,
}

impl Pio {
    pub fn rhythm(&self, now: Cycles) -> Rhythm {
        let machines = self.machines.each_ref().map(|machine| Beat::of(machine, now));
        Rhythm { machines, pins: (self.out, self.oe), flags: self.flags, debug: self.debug }
    }
    /// Everything is as it was then, but later.
    pub fn goes_on_like(&self, before: &Rhythm, now: Cycles) -> bool {
        ((self.out, self.oe), self.flags, self.debug) == (before.pins, before.flags, before.debug)
            && before.machines.iter().zip(&self.machines).all(|(before, machine)| before.is_like(&Beat::of(machine, now)))
    }
    /// What went on in the rhythm of somebody outside goes on in it for so long.
    pub fn pass(&mut self, cycles: Cycles) {
        for machine in self.machines.iter_mut().filter(|machine| machine.parked.is_none() && machine.next != NEVER) {
            machine.next += cycles;
            machine.tick += cycles;
        }
    }
}
