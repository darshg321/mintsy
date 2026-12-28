//! The state machines of a PIO block, exact to the cycle: chapter 3 of the datasheet.
//!
//! A machine is only looked at in the cycles in which it executes something. One that waits, for a pin, a flag or its FIFOs,
//! is not looked at until that changes, and then in the first cycle of its divided clock from there on. The same holds for one in a
//! loop whose rounds are all alike (`Parked`). Registers are in `pio_bus.rs`. Not simulated: `OUT_STICKY`, which only matters when several machines fight over a pin.
use crate::gpio::Past;
use crate::time::NEVER;
use cortexm::Cycles;
use std::collections::VecDeque;

pub(crate) const MACHINES: usize = 4;
/// From an output of a machine back to its own input, with the synchronisers and without (3.5.6.1). All of it is counted at the input.
pub(crate) const SYNC: Cycles = 4;
const BYPASSED: Cycles = 2;

// SMx_EXECCTRL
pub(crate) const STATUS_SEL: u32 = 1 << 4;
const INLINE_OUT_EN: u32 = 1 << 18;
const SIDE_PINDIR: u32 = 1 << 29;
const SIDE_EN: u32 = 1 << 30;
// SMx_SHIFTCTRL
const AUTOPUSH: u32 = 1 << 16;
const AUTOPULL: u32 = 1 << 17;
const IN_RIGHT: u32 = 1 << 18;
const OUT_RIGHT: u32 = 1 << 19;
const JOIN_TX: u32 = 1 << 30;
const JOIN_RX: u32 = 1 << 31;

/// What a machine waits for. The instruction is tried again when that may have changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stall {
    Transmit,
    Receive,
    /// An IN that has shifted, but cannot push.
    InPush,
    Pins,
    Flag,
    /// `irq wait`, after the flag was set.
    FlagClear,
}

#[derive(Debug, Clone)]
pub(crate) struct Machine {
    pub enabled: bool,
    pub clkdiv: u32,
    pub execctrl: u32,
    pub shiftctrl: u32,
    pub pinctrl: u32,
    pub pc: u32,
    pub x: u32,
    pub y: u32,
    pub isr: u32,
    pub osr: u32,
    pub isr_count: u32,
    pub osr_count: u32,
    /// An instruction from SMx_INSTR, or from OUT EXEC and MOV EXEC, comes before the program. One from SMx_INSTR does not wait
    /// for the divided clock, nor for the machine to be enabled (3.5.7).
    pub forced: Option<u16>,
    immediate: bool,
    pub stall: Option<Stall>,
    pub tx: VecDeque<u32>,
    pub rx: VecDeque<u32>,
    /// When it executes next, if it does by itself.
    pub next: Cycles,
    /// A cycle in which the divided clock ticked, and the 1/256 that were left over.
    tick: Cycles,
    fraction: u32,
    /// Ticks since it was switched on, for the length of loops.
    ticks: u64,
    /// The start of a round of its loop that later ones are compared with, how many came since, and after how many another one is taken.
    round: Option<Round>,
    laps: u32,
    patience: u32,
    /// Pins that it wrote to since then, whether that changed them or not.
    written: u32,
    /// X or Y went somewhere since then where more of them than a comparison counts.
    exposed: bool,
    parked: Option<Parked>,
}

/// Until something happens that it can notice, or a counter runs out, this machine goes round and round without an effect. Its registers
/// are those at the start of the first of these rounds; `Pio::rouse` works out where it really is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Parked {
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
struct Round {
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
    fn of(machine: &Machine) -> Self {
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
    fn new() -> Self {
        Self {
            enabled: false,
            clkdiv: 1 << 16,
            execctrl: 0x1_F000,
            shiftctrl: 0xC_0000,
            pinctrl: 0x1400_0000,
            pc: 0,
            x: 0,
            y: 0,
            isr: 0,
            osr: 0,
            isr_count: 0,
            osr_count: 32,
            forced: None,
            immediate: false,
            stall: None,
            tx: VecDeque::with_capacity(8),
            rx: VecDeque::with_capacity(8),
            next: NEVER,
            tick: 0,
            fraction: 0,
            ticks: 0,
            round: None,
            laps: 0,
            patience: 1,
            written: 0,
            exposed: false,
            parked: None,
        }
    }

    pub fn tx_room(&self) -> usize {
        match self.shiftctrl & (JOIN_TX | JOIN_RX) {
            0 => 4,
            JOIN_TX => 8,
            _ => 0,
        }
    }
    pub fn rx_room(&self) -> usize {
        match self.shiftctrl & (JOIN_TX | JOIN_RX) {
            0 => 4,
            JOIN_RX => 8,
            _ => 0,
        }
    }
    fn push_threshold(&self) -> u32 {
        (((self.shiftctrl >> 20) & 31).wrapping_sub(1) & 31) + 1
    }
    fn pull_threshold(&self) -> u32 {
        (((self.shiftctrl >> 25) & 31).wrapping_sub(1) & 31) + 1
    }

    // ---- its clock -----------------------------------------------------------------------------------------------------------------

    /// Length of a tick in 1/256 cycles. An integer part of 0 stands for 65536 (3.7).
    fn divisor(&self) -> u64 {
        let whole = u64::from(self.clkdiv >> 16);
        if whole == 0 { 65536 << 8 } else { whole << 8 | u64::from((self.clkdiv >> 8) & 0xFF) }
    }
    fn advance(&mut self, ticks: u64) {
        let total = u64::from(self.fraction) + ticks * self.divisor();
        self.tick += total >> 8;
        self.fraction = (total & 0xFF) as u32;
        self.ticks += ticks;
    }
    /// Ticks from the last one to the first in this cycle or later.
    fn ticks_to(&self, cycle: Cycles) -> u64 {
        if cycle <= self.tick {
            return 0;
        }
        let behind = ((cycle - self.tick) << 8).saturating_sub(u64::from(self.fraction));
        behind.div_ceil(self.divisor()).max(1)
    }
    /// Move on to the first tick in this cycle or later. The clock runs whether the machine does or not.
    fn seek(&mut self, cycle: Cycles) {
        self.advance(self.ticks_to(cycle));
    }
    /// The clock ticks between this cycle and the next instruction.
    fn ticks_before_next(&self, cycle: Cycles) -> bool {
        let total = u64::from(self.fraction) + self.ticks_to(cycle) * self.divisor();
        self.tick + (total >> 8) < self.next
    }
    pub fn restart_clock(&mut self, now: Cycles) {
        (self.tick, self.fraction) = (now, 0);
        if self.next != NEVER {
            self.next = now + 1;
            self.seek(now + 1);
        }
    }
    pub fn set_divider(&mut self, value: u32, now: Cycles) {
        self.seek(now);
        self.clkdiv = value & 0xFFFF_FF00;
    }

    /// Something that the machine may wait for changed, or it was set going: it looks again from `cycle` on.
    pub fn wake(&mut self, cycle: Cycles) {
        if self.forced.is_some() && self.immediate {
            self.next = self.next.min(cycle);
        } else if self.enabled {
            self.seek(cycle);
            self.next = self.next.min(self.tick);
        }
    }

    /// SMx_INSTR was written.
    pub fn force(&mut self, word: u16, now: Cycles) {
        (self.forced, self.immediate, self.stall) = (Some(word), true, None);
        self.next = now + 1;
    }

    /// SM_RESTART: 3.7, CTRL. X, Y, the program counter and the configuration stay.
    pub fn restart(&mut self) {
        (self.isr, self.isr_count, self.osr_count) = (0, 0, 32);
        (self.stall, self.forced) = (None, None);
    }

    /// Data for the OSR came while the machine was busy with something else (3.5.4.2).
    pub fn refill(&mut self) -> bool {
        if self.shiftctrl & AUTOPULL == 0 || self.osr_count < self.pull_threshold() {
            return false;
        }
        let Some(value) = self.tx.pop_front() else { return false };
        (self.osr, self.osr_count) = (value, 0);
        true
    }
}

/// What a cycle of the block changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Effects {
    pub pins: bool,
    pub fifos: bool,
    pub flags: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Pio {
    pub machines: [Machine; MACHINES],
    pub memory: [u16; 32],
    /// The eight interrupt flags.
    pub flags: u8,
    pub out: u32,
    pub oe: u32,
    pub bypass: u32,
    /// RXSTALL, RXUNDER, TXOVER, TXSTALL.
    pub debug: u32,
    pub enable: [u32; 2],
    pub force: [u32; 2],
    /// Go through every round of every loop.
    #[cfg(test)]
    plain: bool,
}

/// One machine at work in one cycle.
struct Cycle<'a> {
    at: Cycles,
    index: usize,
    inputs: u32,
    /// Flags as they were when the cycle began.
    flags: u8,
    change: &'a mut Change,
    out: &'a mut u32,
    oe: &'a mut u32,
    debug: &'a mut u32,
    /// Pins that it writes to.
    written: u32,
    exposed: bool,
}

/// What came of a cycle, and flags that go up and down at its end.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Change {
    effects: Effects,
    raise: u8,
    lower: u8,
}

/// How an instruction ended.
enum Done {
    Next,
    Jump(u32),
    Wait(Stall),
}

/// Bits of `count` pins from `base` on, wrapping around at 32.
fn place(word: &mut u32, written: &mut u32, base: u32, count: u32, value: u32) -> bool {
    if count == 0 {
        return false;
    }
    let mask = (u32::MAX >> (32 - count.min(32))).rotate_left(base);
    *written |= mask;
    let new = *word & !mask | value.rotate_left(base) & mask;
    std::mem::replace(word, new) != new
}

impl Machine {
    fn status(&self) -> u32 {
        let level = if self.execctrl & STATUS_SEL == 0 { self.tx.len() } else { self.rx.len() };
        if level < (self.execctrl & 15) as usize { u32::MAX } else { 0 }
    }

    /// Flag number of an instruction, relative to the machine if it says so (3.4.9).
    fn flag(number: u32, index: usize) -> u8 {
        let bit = if number & 0x10 != 0 { number & 4 | (number + index as u32) & 3 } else { number & 7 };
        1 << bit
    }

    fn step(&mut self, memory: &[u16; 32], cycle: &mut Cycle) {
        let forced = self.forced.is_some();
        let word = u32::from(self.forced.unwrap_or(memory[(self.pc & 31) as usize]));
        let is_out = word >> 13 == 3;
        if !is_out && self.shiftctrl & AUTOPULL != 0 && self.refill() {
            cycle.change.effects.fifos = true;
        }
        let done = self.execute(word, cycle);
        // The side of a stalled instruction is set all the same, and wins over what it does to the same pins.
        let field = (word >> 8) & 31;
        let side_bits = self.pinctrl >> 29;
        let delay = field & (0x1F >> side_bits);
        if side_bits > 0 {
            let optional = self.execctrl & SIDE_EN != 0;
            if !optional || field & 16 != 0 {
                let count = side_bits - u32::from(optional);
                let value = (field >> (5 - side_bits)) & !(u32::from(optional) << count);
                let target = if self.execctrl & SIDE_PINDIR != 0 { &mut *cycle.oe } else { &mut *cycle.out };
                cycle.change.effects.pins |= place(target, &mut cycle.written, (self.pinctrl >> 10) & 31, count, value);
            }
        }
        match done {
            Done::Wait(stall) => {
                self.stall = Some(stall);
                self.next = NEVER;
                return;
            }
            Done::Jump(target) => self.pc = target & 31,
            Done::Next if forced => {}
            Done::Next => {
                self.pc = if self.pc == (self.execctrl >> 12) & 31 { (self.execctrl >> 7) & 31 } else { (self.pc + 1) & 31 };
            }
        }
        self.stall = None;
        if !self.enabled {
            self.next = if self.forced.is_some() { cycle.at + 1 } else { NEVER };
            return;
        }
        // an OUT EXEC or MOV EXEC has no delay of its own (3.5.7)
        let delay = if is_exec(word) { 0 } else { u64::from(delay) };
        self.seek(cycle.at); // a forced instruction may come between two ticks
        self.advance(delay + u64::from(self.tick == cycle.at));
        self.next = self.tick;
    }

    fn execute(&mut self, word: u32, cycle: &mut Cycle) -> Done {
        let was_forced = self.forced.take();
        let was_immediate = std::mem::take(&mut self.immediate);
        let result = self.carry_out(word, cycle);
        if matches!(result, Done::Wait(_)) && self.forced.is_none() {
            (self.forced, self.immediate) = (was_forced, was_immediate);
        }
        result
    }

    fn carry_out(&mut self, word: u32, cycle: &mut Cycle) -> Done {
        let count = ((word & 31).wrapping_sub(1) & 31) + 1;
        let first = self.stall.is_none();
        match word >> 13 {
            0 => {
                let taken = match (word >> 5) & 7 {
                    0 => true,
                    1 => self.x == 0,
                    2 => {
                        self.x = self.x.wrapping_sub(1);
                        self.x != u32::MAX
                    }
                    3 => self.y == 0,
                    4 => {
                        self.y = self.y.wrapping_sub(1);
                        self.y != u32::MAX
                    }
                    5 => self.x != self.y,
                    6 => (cycle.inputs >> ((self.execctrl >> 24) & 31)) & 1 != 0,
                    _ => self.osr_count < self.pull_threshold(),
                };
                if taken { Done::Jump(word & 31) } else { Done::Next }
            }
            1 => {
                let (polarity, number) = (word & 0x80 != 0, word & 31);
                let level = match (word >> 5) & 3 {
                    0 => (cycle.inputs >> number) & 1 != 0,
                    1 => (cycle.inputs >> ((number + ((self.pinctrl >> 15) & 31)) & 31)) & 1 != 0,
                    2 => {
                        let flag = Self::flag(number, cycle.index);
                        let set = cycle.flags & flag != 0;
                        if set && polarity {
                            cycle.change.lower |= flag;
                        }
                        if set != polarity {
                            return Done::Wait(Stall::Flag);
                        }
                        return Done::Next;
                    }
                    _ => polarity,
                };
                if level == polarity { Done::Next } else { Done::Wait(Stall::Pins) }
            }
            2 => self.shift_in(word, count, first, cycle),
            3 => self.shift_out(word, count, cycle),
            4 if word & 0x80 == 0 => {
                if word & 0x40 != 0 && self.isr_count < self.push_threshold() {
                    return Done::Next;
                }
                if self.rx.len() >= self.rx_room() {
                    *cycle.debug |= 1 << cycle.index; // RXSTALL
                    if word & 0x20 != 0 {
                        return Done::Wait(Stall::Receive);
                    }
                } else {
                    self.rx.push_back(self.isr);
                    cycle.change.effects.fifos = true;
                }
                (self.isr, self.isr_count) = (0, 0);
                Done::Next
            }
            4 => {
                if word & 0x40 != 0 && self.osr_count < self.pull_threshold()
                    || self.shiftctrl & AUTOPULL != 0 && self.osr_count == 0
                {
                    return Done::Next;
                }
                match self.tx.pop_front() {
                    Some(value) => {
                        self.osr = value;
                        cycle.change.effects.fifos = true;
                    }
                    None if word & 0x20 != 0 => {
                        *cycle.debug |= 1 << (24 + cycle.index); // TXSTALL
                        return Done::Wait(Stall::Transmit);
                    }
                    None => {
                        self.osr = self.x;
                        cycle.exposed = true;
                    }
                }
                self.osr_count = 0;
                Done::Next
            }
            5 => {
                cycle.exposed |= matches!(word & 7, 1 | 2);
                let value = match word & 7 {
                    0 => cycle.inputs.rotate_right((self.pinctrl >> 15) & 31),
                    1 => self.x,
                    2 => self.y,
                    5 => self.status(),
                    6 => self.isr,
                    7 => self.osr,
                    _ => 0,
                };
                let value = match (word >> 3) & 3 {
                    1 => !value,
                    2 => value.reverse_bits(),
                    _ => value,
                };
                match (word >> 5) & 7 {
                    0 => self.put(cycle, false, value),
                    1 => self.x = value,
                    2 => self.y = value,
                    4 => self.forced = Some(value as u16),
                    5 => return Done::Jump(value),
                    6 => (self.isr, self.isr_count) = (value, 0),
                    7 => (self.osr, self.osr_count) = (value, 0),
                    _ => {}
                }
                Done::Next
            }
            6 => {
                let flag = Self::flag(word & 31, cycle.index);
                if word & 0x40 != 0 {
                    cycle.change.lower |= flag;
                    return Done::Next;
                }
                if first {
                    cycle.change.raise |= flag;
                    return if word & 0x20 != 0 { Done::Wait(Stall::FlagClear) } else { Done::Next };
                }
                if cycle.flags & flag != 0 { Done::Wait(Stall::FlagClear) } else { Done::Next }
            }
            _ => {
                let value = word & 31;
                let (base, count) = ((self.pinctrl >> 5) & 31, (self.pinctrl >> 26) & 7);
                match (word >> 5) & 7 {
                    0 => cycle.change.effects.pins |= place(cycle.out, &mut cycle.written, base, count, value),
                    1 => self.x = value,
                    2 => self.y = value,
                    4 => cycle.change.effects.pins |= place(cycle.oe, &mut cycle.written, base, count, value),
                    _ => {}
                }
                Done::Next
            }
        }
    }

    /// OUT or MOV to the pins, or to their directions.
    fn put(&self, cycle: &mut Cycle, directions: bool, value: u32) {
        // one bit of the data can say whether the rest is written at all (3.5.6.1)
        if self.execctrl & INLINE_OUT_EN != 0 && (value >> ((self.execctrl >> 19) & 31)) & 1 == 0 {
            return;
        }
        let target = if directions { &mut *cycle.oe } else { &mut *cycle.out };
        cycle.change.effects.pins |= place(target, &mut cycle.written, self.pinctrl & 31, (self.pinctrl >> 20) & 63, value);
    }

    fn shift_in(&mut self, word: u32, count: u32, first: bool, cycle: &mut Cycle) -> Done {
        if first {
            cycle.exposed |= matches!((word >> 5) & 7, 1 | 2);
            let value = match (word >> 5) & 7 {
                0 => cycle.inputs.rotate_right((self.pinctrl >> 15) & 31),
                1 => self.x,
                2 => self.y,
                6 => self.isr,
                7 => self.osr,
                _ => 0,
            };
            let value = value & (u32::MAX >> (32 - count));
            self.isr = if count == 32 {
                value
            } else if self.shiftctrl & IN_RIGHT != 0 {
                self.isr >> count | value << (32 - count)
            } else {
                self.isr << count | value
            };
            self.isr_count = (self.isr_count + count).min(32);
        }
        if self.shiftctrl & AUTOPUSH != 0 && self.isr_count >= self.push_threshold() {
            if self.rx.len() >= self.rx_room() {
                *cycle.debug |= 1 << cycle.index;
                return Done::Wait(Stall::InPush);
            }
            self.rx.push_back(self.isr);
            (self.isr, self.isr_count) = (0, 0);
            cycle.change.effects.fifos = true;
        }
        Done::Next
    }

    fn shift_out(&mut self, word: u32, count: u32, cycle: &mut Cycle) -> Done {
        let automatic = self.shiftctrl & AUTOPULL != 0;
        if automatic && self.osr_count >= self.pull_threshold() {
            // it cannot fill the OSR and use it in the same cycle
            if self.refill() {
                cycle.change.effects.fifos = true;
            } else {
                *cycle.debug |= 1 << (24 + cycle.index);
            }
            return Done::Wait(Stall::Transmit);
        }
        let mask = u32::MAX >> (32 - count);
        let value = if self.shiftctrl & OUT_RIGHT != 0 {
            let value = self.osr & mask;
            self.osr = self.osr.checked_shr(count).unwrap_or(0);
            value
        } else {
            let value = (self.osr >> (32 - count)) & mask;
            self.osr = self.osr.checked_shl(count).unwrap_or(0);
            value
        };
        self.osr_count = (self.osr_count + count).min(32);
        if automatic && self.refill() {
            cycle.change.effects.fifos = true;
        }
        match (word >> 5) & 7 {
            0 => self.put(cycle, false, value),
            1 => self.x = value,
            2 => self.y = value,
            4 => self.put(cycle, true, value),
            5 => return Done::Jump(value),
            6 => (self.isr, self.isr_count) = (value, count),
            7 => self.forced = Some(value as u16),
            _ => {}
        }
        Done::Next
    }

    // ---- loops -------------------------------------------------------------------------------------------------------------------------

    /// Whatever it does from now on may differ from the rounds before.
    fn forget_rounds(&mut self) {
        (self.round, self.laps, self.patience) = (None, 0, 1);
        (self.written, self.exposed) = (0, false);
    }
    /// It has just jumped back. If the round behind it was like one before, all that follow are too, and nobody has to look at them.
    /// `settled`: from there on its inputs were at rest.
    fn came_round(&mut self, settled: Cycles) {
        let now = Round::of(self);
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
            (self.written, self.exposed) = (0, false);
        }
    }
    /// The cycle in which the clock has ticked so many times more.
    fn tick_after(&self, ticks: u64) -> Cycles {
        self.tick + ((u64::from(self.fraction) + ticks * self.divisor()) >> 8)
    }
    /// All rounds that are over, or have begun, by the end of this cycle become true. What is left of the last one has to be run.
    fn leave_loop(&mut self, now: Cycles) {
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

/// OUT EXEC and MOV EXEC.
fn is_exec(word: u32) -> bool {
    word >> 13 == 3 && (word >> 5) & 7 == 7 || word >> 13 == 5 && (word >> 5) & 7 == 4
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
    #[cfg(test)]
    pub fn set_plain(&mut self, plain: bool) {
        self.plain = plain;
    }
    pub fn rhythm(&self, now: Cycles) -> Rhythm {
        let machines = self.machines.each_ref().map(|machine| Beat::of(machine, now));
        Rhythm { machines, pins: (self.out, self.oe), flags: self.flags, debug: self.debug }
    }
    /// Everything is as it was then, but later.
    pub fn goes_on_like(&self, before: &Rhythm, now: Cycles) -> bool {
        let rhythm = self.rhythm(now);
        (rhythm.pins, rhythm.flags, rhythm.debug) == (before.pins, before.flags, before.debug)
            && before.machines.iter().zip(&rhythm.machines).all(|(before, now)| before.is_like(now))
    }
    /// What went on in the rhythm of somebody outside goes on in it for so long.
    pub fn pass(&mut self, cycles: Cycles) {
        for machine in self.machines.iter_mut().filter(|machine| machine.parked.is_none() && machine.next != NEVER) {
            machine.next += cycles;
            machine.tick += cycles;
        }
    }

    /// A machine that stands still raises its flag in every cycle, so clearing it does not last. Programs wait for the end of what they
    /// have sent in this way.
    pub fn still_stalled(&mut self) {
        for (index, machine) in self.machines.iter().enumerate().filter(|(_, machine)| machine.enabled) {
            match machine.stall {
                Some(Stall::Transmit) if machine.tx.is_empty() => self.debug |= 1 << (24 + index),
                Some(Stall::Receive | Stall::InPush) if machine.rx.len() >= machine.rx_room() => self.debug |= 1 << index,
                _ => {}
            }
        }
    }

    pub fn new() -> Self {
        Self {
            machines: std::array::from_fn(|_| Machine::new()),
            memory: [0; 32],
            flags: 0,
            out: 0,
            oe: 0,
            bypass: 0,
            debug: 0,
            enable: [0; 2],
            force: [0; 2],
            #[cfg(test)]
            plain: false,
        }
    }

    /// When the first of the machines executes something.
    #[inline]
    pub fn next(&self) -> Cycles {
        self.machines.iter().map(|machine| machine.next).fold(NEVER, Cycles::min)
    }

    /// INTR: FIFOs and the first four flags.
    pub fn raw_interrupts(&self) -> u32 {
        self.machines.iter().enumerate().fold(u32::from(self.flags & 15) << 8, |all, (index, machine)| {
            all | u32::from(!machine.rx.is_empty()) << index | u32::from(machine.tx.len() < machine.tx_room()) << (4 + index)
        })
    }
    pub fn irq(&self, line: usize) -> bool {
        self.raw_interrupts() & self.enable[line] | self.force[line] != 0
    }

    /// Runs up to `horizon`, before which nobody outside looks, or to the first cycle with an effect that somebody has to hear
    /// of: one on the pins, or one of `heard`. `Err` is when the block goes on by itself if there was none.
    pub fn run(&mut self, horizon: Cycles, heard: Effects, past: &Past) -> Result<(Cycles, Effects), Cycles> {
        loop {
            // who is next, and until when it has the block for itself
            let (mut first, mut at, mut second) = (0, NEVER, NEVER);
            for (index, machine) in self.machines.iter().enumerate() {
                if machine.next < at {
                    (first, at, second) = (index, machine.next, at);
                } else {
                    second = second.min(machine.next);
                }
            }
            if at > horizon || at == NEVER {
                return Err(at);
            }
            let mut change = Change::default();
            let mut rest = 0;
            if second > at {
                at = self.run_alone(first, horizon.min(second - 1), past, &mut change);
                // what it did to the pins may bring another one back in this same cycle, see `pins_moved`
                rest = if change.effects.pins { first + 1 } else { MACHINES };
            }
            if rest < MACHINES {
                let inputs = self.inputs(at, past);
                for index in rest..MACHINES {
                    if self.machines[index].next == at {
                        self.step(index, at, inputs, past, &mut change);
                    }
                }
            }
            if change.raise | change.lower != 0 {
                let flags = self.flags & !change.lower | change.raise;
                if flags != self.flags {
                    self.set_flags(flags, at, past);
                    change.effects.flags = true;
                }
            }
            let Effects { pins, fifos, flags } = change.effects;
            if pins || fifos && heard.fifos || flags && heard.flags {
                return Ok((at, change.effects));
            }
        }
    }

    /// One machine while the others wait. Ends at `limit`, or with a change. Returns the cycle of its last instruction.
    fn run_alone(&mut self, index: usize, limit: Cycles, past: &Past, change: &mut Change) -> Cycles {
        let settled = past.changed().saturating_add(SYNC);
        let mut at = self.machines[index].next;
        let mut inputs = self.inputs(at, past);
        loop {
            self.step(index, at, inputs, past, change);
            let next = self.machines[index].next;
            if next > limit || *change != Change::default() {
                return at;
            }
            if at < settled {
                inputs = self.inputs(next, past);
            }
            at = next;
        }
    }

    /// What the machines see in this cycle.
    fn inputs(&self, at: Cycles, past: &Past) -> u32 {
        let late = past.at(at.saturating_sub(SYNC)) as u32;
        if self.bypass == 0 { late } else { late & !self.bypass | past.at(at.saturating_sub(BYPASSED)) as u32 & self.bypass }
    }

    #[inline]
    fn step(&mut self, index: usize, at: Cycles, inputs: u32, past: &Past, change: &mut Change) {
        let machine = &mut self.machines[index];
        if machine.parked.is_some() {
            machine.leave_loop(at);
        }
        let mut own = Change::default();
        let mut cycle = Cycle {
            at,
            index,
            inputs,
            flags: self.flags,
            change: &mut own,
            out: &mut self.out,
            oe: &mut self.oe,
            debug: &mut self.debug,
            written: 0,
            exposed: false,
        };
        let (place, before) = (machine.pc, (*cycle.out, *cycle.oe));
        machine.step(&self.memory, &mut cycle);
        machine.written |= cycle.written;
        machine.exposed |= cycle.exposed;
        if machine.stall == Some(Stall::Transmit)
            && machine.shiftctrl & AUTOPULL != 0
            && machine.osr_count < machine.pull_threshold()
        {
            // the OSR was filled in this cycle, and the OUT goes on in the next
            machine.advance(1);
            machine.next = machine.tick;
        }
        if own == Change::default() {
            let jumped = machine.stall.is_none() && machine.pc <= place && machine.next != NEVER && machine.forced.is_none();
            #[cfg(test)]
            let jumped = jumped && !self.plain;
            if jumped {
                // from here on the inputs stay the same for all we know
                machine.came_round(past.changed().saturating_add(SYNC));
            }
            return;
        }
        machine.forget_rounds();
        let Effects { pins, fifos, flags } = own.effects;
        change.effects = Effects {
            pins: change.effects.pins | pins,
            fifos: change.effects.fifos | fifos,
            flags: change.effects.flags | flags,
        };
        change.raise |= own.raise;
        change.lower |= own.lower;
        if pins {
            self.pins_moved(index, before, at, past);
        }
    }
    /// Others may write to the same pins again and again, and until now that changed nothing. In one cycle the last machine wins.
    fn pins_moved(&mut self, by: usize, before: (u32, u32), now: Cycles, past: &Past) {
        let after = (self.out, self.oe);
        let moved = (after.0 ^ before.0) | (after.1 ^ before.1);
        (self.out, self.oe) = before;
        for index in 0..MACHINES {
            if index != by && self.machines[index].written & moved != 0 {
                self.rouse(index, if index < by { now } else { now - 1 }, past);
            }
        }
        (self.out, self.oe) = after;
    }

    /// Something that a machine in a loop may notice is about to change: brings it to where it is after this cycle, as it saw things until
    /// now.
    fn rouse(&mut self, index: usize, now: Cycles, past: &Past) {
        if self.machines[index].parked.is_some() {
            self.machines[index].leave_loop(now);
            let mut nothing = Change::default();
            while self.machines[index].next <= now {
                let at = self.machines[index].next;
                self.step(index, at, self.inputs(at, past), past, &mut nothing);
            }
            debug_assert_eq!(nothing.effects, Effects::default());
        }
        self.machines[index].forget_rounds();
    }
    pub fn rouse_all(&mut self, now: Cycles, past: &Past) {
        for index in 0..MACHINES {
            self.rouse(index, now, past);
        }
    }

    /// The interrupt flags are others after this cycle. Machines that wait for one look again.
    pub fn set_flags(&mut self, flags: u8, now: Cycles, past: &Past) {
        self.rouse_all(now, past);
        self.flags = flags;
        for machine in &mut self.machines {
            if matches!(machine.stall, Some(Stall::Flag | Stall::FlagClear)) {
                machine.wake(now + 1);
            }
        }
    }
    /// `past` has the new inputs already.
    pub fn inputs_changed(&mut self, changed: u32, now: Cycles, past: &Past) {
        self.rouse_all(now, past);
        for machine in &mut self.machines {
            if machine.stall == Some(Stall::Pins) {
                machine.wake(now + if changed & self.bypass != 0 { BYPASSED } else { SYNC });
            }
        }
    }

    /// Somebody writes to a transmit FIFO. False if it is full.
    pub fn send(&mut self, index: usize, value: u32, now: Cycles, past: &Past) -> bool {
        self.rouse(index, now, past);
        let machine = &mut self.machines[index];
        if machine.tx.len() >= machine.tx_room() {
            self.debug |= 1 << (16 + index); // TXOVER
            return false;
        }
        machine.tx.push_back(value);
        if machine.stall == Some(Stall::Transmit) {
            machine.wake(now + 1);
        } else if machine.enabled && machine.shiftctrl & AUTOPULL != 0 {
            // Unless the very next thing is an OUT, there is a cycle in between that fills the OSR.
            let word = machine.forced.unwrap_or(self.memory[(machine.pc & 31) as usize]);
            if word >> 13 != 3 || machine.ticks_before_next(now + 1) {
                machine.refill();
            }
        }
        true
    }
    pub fn receive(&mut self, index: usize, now: Cycles, past: &Past) -> u32 {
        self.rouse(index, now, past);
        let machine = &mut self.machines[index];
        let value = machine.rx.pop_front();
        if value.is_none() {
            self.debug |= 1 << (8 + index); // RXUNDER
        }
        if matches!(machine.stall, Some(Stall::Receive | Stall::InPush)) {
            machine.wake(now + 1);
        }
        value.unwrap_or(0)
    }
}

#[cfg(test)]
#[path = "pio_tests.rs"]
mod tests;
