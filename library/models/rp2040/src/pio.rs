//! The state machines of a PIO block, exact to the cycle: chapter 3 of the datasheet.
//!
//! A machine is only looked at in the cycles in which it executes something. One that waits, for a pin, a flag or its FIFOs,
//! is not looked at until that changes, and then in the first cycle of its divided clock from there on. Registers are in
//! `pio_bus.rs`. Not simulated: `OUT_STICKY`, which only matters when several machines fight over a pin.
use crate::gpio::Past;
use crate::time::NEVER;
use cortexm::Cycles;
use std::collections::VecDeque;

pub(crate) const MACHINES: usize = 4;
/// From an output of a machine back to its own input, with the synchronisers and without (3.5.6.1). All of it is counted at the input.
const SYNC: Cycles = 4;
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
}

/// A machine that has just jumped back. If it comes there again and nothing but its counters has moved, it goes on like
/// that until one of them runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Round {
    pc: u32,
    isr: (u32, u32),
    osr: (u32, u32),
    x: u32,
    y: u32,
    ticks: u64,
}

impl Round {
    fn of(machine: &Machine) -> Self {
        let Machine { pc, x, y, ticks, .. } = *machine;
        Self { pc, isr: (machine.isr, machine.isr_count), osr: (machine.osr, machine.osr_count), x, y, ticks }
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
fn place(word: &mut u32, base: u32, count: u32, value: u32) -> bool {
    if count == 0 {
        return false;
    }
    let mask = (u32::MAX >> (32 - count.min(32))).rotate_left(base);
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
                cycle.change.effects.pins |= place(target, (self.pinctrl >> 10) & 31, count, value);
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
                    None => self.osr = self.x,
                }
                self.osr_count = 0;
                Done::Next
            }
            5 => {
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
                    0 => cycle.change.effects.pins |= place(cycle.out, base, count, value),
                    1 => self.x = value,
                    2 => self.y = value,
                    4 => cycle.change.effects.pins |= place(cycle.oe, base, count, value),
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
        cycle.change.effects.pins |= place(target, self.pinctrl & 31, (self.pinctrl >> 20) & 63, value);
    }

    fn shift_in(&mut self, word: u32, count: u32, first: bool, cycle: &mut Cycle) -> Done {
        if first {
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

    /// The machine came round since `before`. Go through all rounds that are like this one and end before `limit`.
    fn repeat(&mut self, before: &Round, limit: Cycles) {
        let now = Round::of(self);
        let rounds = before.repeats(&now);
        if rounds == 0 {
            return;
        }
        let ticks = now.ticks - before.ticks;
        let room = (limit.saturating_sub(self.next) << 8) / (ticks * self.divisor()).max(1);
        let rounds = rounds.min(room.saturating_sub(1));
        self.x = self.x.wrapping_sub(before.x.wrapping_sub(now.x).wrapping_mul(rounds as u32));
        self.y = self.y.wrapping_sub(before.y.wrapping_sub(now.y).wrapping_mul(rounds as u32));
        self.advance(rounds * ticks);
        self.next = self.tick;
    }

    /// In a loop of one instruction, `label: jmp x-- label`, as delays are written: go through all rounds before `horizon` in one
    /// step. Called after the first.
    fn spin(&mut self, memory: &[u16; 32], horizon: Cycles) {
        let word = u32::from(memory[(self.pc & 31) as usize]);
        let divisor = self.divisor();
        // JMP X-- or Y--, to itself, without a side-set that would change anything after the first round
        if self.forced.is_some() || !matches!((word >> 5) & 0x707, 0x002 | 0x004) || word & 31 != self.pc {
            return;
        }
        let counter = if (word >> 5) & 7 == 2 { &mut self.x } else { &mut self.y };
        let ticks = u64::from((word >> 8) & (0x1F >> (self.pinctrl >> 29))) + 1;
        let room = (horizon.saturating_sub(self.next) << 8) / (ticks * divisor);
        let rounds = u64::from(*counter).min(room.saturating_sub(1));
        if rounds > 1 {
            *counter -= rounds as u32;
            self.advance(rounds * ticks);
            self.next = self.tick;
        }
    }
}

/// OUT EXEC and MOV EXEC.
fn is_exec(word: u32) -> bool {
    word >> 13 == 3 && (word >> 5) & 7 == 7 || word >> 13 == 5 && (word >> 5) & 7 == 4
}

impl Pio {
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
    /// of. `Err` is when the block goes on by itself if there was none.
    pub fn run(&mut self, horizon: Cycles, past: &Past) -> Result<(Cycles, Effects), Cycles> {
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
            if at > horizon {
                return Err(at);
            }
            let mut change = Change::default();
            if second > at {
                at = self.run_alone(first, horizon.min(second - 1), past, &mut change);
            } else {
                let inputs = self.inputs(at, past);
                for index in 0..MACHINES {
                    if self.machines[index].next == at {
                        self.step(index, at, horizon, inputs, &mut change);
                    }
                }
            }
            if change.raise | change.lower != 0 {
                let flags = self.flags & !change.lower | change.raise;
                if flags != self.flags {
                    self.flags = flags;
                    change.effects.flags = true;
                    self.flags_changed(at + 1);
                }
            }
            if change.effects != Effects::default() {
                return Ok((at, change.effects));
            }
        }
    }

    /// One machine while the others wait. Ends at `limit`, or with a change. Returns the cycle of its last instruction.
    fn run_alone(&mut self, index: usize, limit: Cycles, past: &Past, change: &mut Change) -> Cycles {
        // from here on the inputs stay the same for all we know
        let settled = past.changed().saturating_add(SYNC);
        let mut at = self.machines[index].next;
        let mut inputs = self.inputs(at, past);
        let mut round: Option<Round> = None;
        loop {
            let place = self.machines[index].pc;
            self.step(index, at, limit, inputs, change);
            let machine = &mut self.machines[index];
            if machine.next > limit || *change != Change::default() {
                return at;
            }
            if machine.pc < place && machine.forced.is_none() && at >= settled {
                if let Some(before) = round {
                    machine.repeat(&before, limit);
                }
                round = Some(Round::of(machine));
            }
            let next = machine.next;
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
    fn step(&mut self, index: usize, at: Cycles, horizon: Cycles, inputs: u32, change: &mut Change) {
        let machine = &mut self.machines[index];
        let mut cycle =
            Cycle { at, index, inputs, flags: self.flags, change, out: &mut self.out, oe: &mut self.oe, debug: &mut self.debug };
        let place = machine.pc;
        machine.step(&self.memory, &mut cycle);
        match machine.stall {
            // the OSR was filled in this cycle, and the OUT goes on in the next
            Some(Stall::Transmit) if machine.shiftctrl & AUTOPULL != 0 && machine.osr_count < machine.pull_threshold() => {
                machine.advance(1);
                machine.next = machine.tick;
            }
            None if machine.pc == place && machine.next != NEVER => machine.spin(&self.memory, horizon),
            _ => {}
        }
    }

    /// Machines that wait for a flag look again.
    pub fn flags_changed(&mut self, from: Cycles) {
        for machine in &mut self.machines {
            if matches!(machine.stall, Some(Stall::Flag | Stall::FlagClear)) {
                machine.wake(from);
            }
        }
    }
    pub fn inputs_changed(&mut self, changed: u32, now: Cycles) {
        for machine in &mut self.machines {
            if machine.stall == Some(Stall::Pins) {
                machine.wake(now + if changed & self.bypass != 0 { BYPASSED } else { SYNC });
            }
        }
    }

    /// Somebody writes to a transmit FIFO. False if it is full.
    pub fn send(&mut self, index: usize, value: u32, now: Cycles) -> bool {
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
    pub fn receive(&mut self, index: usize, now: Cycles) -> u32 {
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
