//! Control and status registers.

use crate::config::{Counters, Interrupts, MIE, MPP, TW};
use crate::cpu::Cpu;
use crate::op::{Kind, NOWHERE, Op};
use crate::trap::{Fault, cause};
use crate::{Bus, Cycles, Isa, Memory};

/// A counter that can be set and stopped, beside one that goes on for ever.
#[derive(Debug, Clone, Copy, Default)]
struct Counter {
    offset: u64,
    /// Its value while it stands still.
    stopped: Option<u64>,
}

impl Counter {
    fn read(self, now: u64) -> u64 {
        self.stopped.unwrap_or(now.wrapping_add(self.offset))
    }
    fn set(&mut self, value: u64, now: u64) {
        self.offset = value.wrapping_sub(now);
        if self.stopped.is_some() {
            self.stopped = Some(value);
        }
    }
    fn run(&mut self, on: bool, now: u64) {
        match self.stopped {
            Some(value) if on => (self.offset, self.stopped) = (value.wrapping_sub(now), None),
            None if !on => self.stopped = Some(self.read(now)),
            _ => {}
        }
    }
}

/// What the counters of the core are made of.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Counts {
    /// Cycles spent in WFI.
    pub slept: Cycles,
    cycle: Counter,
    instret: Counter,
    /// The only counter of Espressif's core: `mpcer`, `mpcmr`, `mpccr`.
    events: u32,
    mode: u32,
    own: Counter,
}

/// The two numbers everything else is computed from, at the instruction being executed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moment {
    pub now: Cycles,
    pub instructions: u64,
}

impl Counts {
    /// All counters start at zero after a reset.
    pub fn restart(&mut self, now: Cycles, instructions: u64) {
        *self = Self::default();
        self.cycle.set(0, now);
        self.instret.set(0, instructions);
        self.mode = 3; // TRM, register 1.13
    }

    /// What `mpccr` counts. Cycles and instructions only: the others (hazards, kinds of instructions) stand still.
    fn source(&self, at: Moment) -> u64 {
        // of several events in one cycle it counts one
        if self.events & 1 != 0 {
            at.now - self.slept
        } else if self.events & 2 != 0 {
            at.instructions
        } else {
            0
        }
    }

    fn read(&self, number: u32, at: Moment) -> Option<u32> {
        Some(match number {
            0xB00 | 0xC00 => self.cycle.read(at.now) as u32,
            0xB80 | 0xC80 => (self.cycle.read(at.now) >> 32) as u32,
            0xB02 | 0xC02 => self.instret.read(at.instructions) as u32,
            0xB82 | 0xC82 => (self.instret.read(at.instructions) >> 32) as u32,
            0x320 => u32::from(self.cycle.stopped.is_some()) | u32::from(self.instret.stopped.is_some()) << 2,
            // the counters and events that a core may have besides
            0xB03..=0xB1F | 0xB83..=0xB9F | 0xC03..=0xC1F | 0xC83..=0xC9F | 0x323..=0x33F => 0,
            _ => return None,
        })
    }

    fn write(&mut self, number: u32, value: u32, at: Moment) {
        // the next instruction sees what was written: the one that writes does not count
        let next = at.instructions + 1;
        match number {
            0xB00 => self.cycle.set(self.cycle.read(at.now) >> 32 << 32 | u64::from(value), at.now),
            0xB80 => self.cycle.set(self.cycle.read(at.now) & 0xFFFF_FFFF | u64::from(value) << 32, at.now),
            0xB02 => self.instret.set(self.instret.read(at.instructions) >> 32 << 32 | u64::from(value), next),
            0xB82 => self.instret.set(self.instret.read(at.instructions) & 0xFFFF_FFFF | u64::from(value) << 32, next),
            0x320 => {
                self.cycle.run(value & 1 == 0, at.now);
                self.instret.run(value & 4 == 0, at.instructions);
            }
            _ => {}
        }
    }

    /// `mpccr`
    #[inline]
    fn own(&self, at: Moment) -> u32 {
        self.own.read(self.source(at)) as u32
    }

    /// `mpcer`, `mpcmr` and `mpccr`, also at 0x800 to 0x802, where user mode may use them (`riscv/csr.h` of ESP-IDF).
    fn read_own(&self, number: u32, at: Moment) -> Option<u32> {
        Some(match own(number) {
            0x7E0 => self.events,
            0x7E1 => self.mode,
            0x7E2 => self.own(at),
            _ => return None,
        })
    }

    fn write_own(&mut self, number: u32, value: u32, at: Moment) {
        let count = self.own.read(self.source(at)) & 0xFFFF_FFFF;
        let number = own(number);
        match number {
            0x7E0 => self.events = value & 0x7FF,
            0x7E1 => self.mode = value & 3,
            _ => {}
        }
        let source = self.source(at);
        self.own.stopped = None;
        self.own.set(if number == 0x7E2 { value.into() } else { count }, source);
        self.own.run(self.mode & 1 != 0, source);
    }
}

/// The number in machine mode of a counter register of Espressif's core.
const fn own(number: u32) -> u32 {
    if number >> 4 == 0x80 { number - 0x800 + 0x7E0 } else { number }
}

/// The value changes by itself, so that a loop which reads it is never the same twice.
const fn counts(number: u32) -> bool {
    matches!(number, 0xB00..=0xCFF | 0x7E0..=0x7E2 | 0x800..=0x802)
}

impl Cpu {
    /// CSRRW and its relatives. The result is what goes to rd.
    #[inline(never)]
    pub(crate) fn csr<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, op: Op, at: Moment) -> Result<u32, Fault> {
        let number = op.i;
        // `mpccr` for user mode: what delay loops of ESP-IDF read all the time (`rv_utils_get_cycle_count`)
        if number == 0x802 && op.kind == Kind::CsrRead && self.config.counters == Counters::Espressif {
            self.poll.spoil();
            return Ok(self.counts.own(at));
        }
        let fault = || {
            let (d, s, t) = (u32::from(op.d % NOWHERE), u32::from(op.s), u32::from(op.t));
            Fault { cause: cause::ILLEGAL, value: number << 20 | s << 15 | t << 12 | d << 7 | 0x73 }
        };
        let writes = op.kind != Kind::CsrRead;
        // bits 9 and 8 are the lowest mode that may use it, bits 11 and 10 say whether it can be written
        if number >> 8 & 3 != 0 && !self.machine || number >> 10 == 3 && writes {
            return Err(fault());
        }
        // the others are compared from round to round
        if counts(number) || writes && !matches!(number, 0x300 | 0x304 | 0x340..=0x343) {
            self.poll.spoil();
        }
        let operand = if op.t & 4 != 0 { op.s.into() } else { self.x[usize::from(op.s % 32)] };
        let old = self.read_csr(mem, bus, number, at).ok_or_else(fault)?;
        if writes {
            let new = match op.t & 3 {
                1 => operand,
                2 => old | operand,
                _ => old & !operand,
            };
            if !self.write_csr(mem, bus, number, new, at) {
                return Err(fault());
            }
        }
        Ok(old)
    }

    fn read_csr<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, number: u32, at: Moment) -> Option<u32> {
        let architecture = self.config.counters == Counters::Architecture;
        let mie = self.config.interrupts == Interrupts::Architecture;
        let known = match number {
            0x300 => Some(self.mstatus),
            0x301 => Some(self.config.isa.misa()),
            0x304 if mie => Some(self.mie),
            0x305 => Some(self.mtvec),
            0x340 => Some(self.mscratch),
            0x341 => Some(self.mepc),
            0x342 => Some(self.mcause),
            0x343 => Some(self.mtval),
            0x344 if mie => Some(self.lines),
            0x3A0..=0x3AF => self.pmp.config(number as usize & 15),
            0x3B0..=0x3EF => self.pmp.address(number as usize - 0x3B0),
            0x7A0..=0x7A5 => self.triggers.read(number),
            0xF11 => Some(self.config.vendor),
            0xF12 => Some(self.config.architecture),
            0xF13 => Some(self.config.implementation),
            0xF14 => Some(self.core as u32),
            0x7E0..=0x7E2 | 0x800..=0x802 if !architecture => self.counts.read_own(number, at),
            // `ustatus`: the boot ROM switches interrupts of user mode on, but there is nothing that could deliver them
            0 if !architecture => Some(0),
            // mstatush, menvcfg, menvcfgh, mconfigptr
            0x310 | 0x30A | 0x31A | 0xF15 if architecture => Some(0),
            0x306 if architecture => Some(self.mcounteren),
            0xC00..=0xC9F if architecture && !self.machine && self.mcounteren >> (number & 31) & 1 == 0 => return None,
            _ if architecture => self.counts.read(number, at),
            _ => None,
        };
        known.or_else(|| bus.csr_read(mem, self.core, number, at.now))
    }

    /// False if there is no such register.
    fn write_csr<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, number: u32, value: u32, at: Moment) -> bool {
        match number {
            0x300 => {
                let fields = self.config.mstatus;
                // there is no supervisor mode, and perhaps no user mode
                let user = self.config.isa.has(Isa::U);
                let mpp = if value & MPP == 0 && user { 0 } else { MPP };
                let rights = self.data_as_machine();
                self.mstatus = value & fields & !MPP | mpp;
                self.update_open();
                if rights != self.data_as_machine() {
                    self.forget_pages();
                }
            }
            0x301 | 0x344 => {}
            0x304 => {
                self.mie = value;
                self.update_open();
            }
            0x305 => self.mtvec = value & self.config.mtvec.0 | self.config.mtvec.1,
            0x340 => self.mscratch = value,
            0x341 => self.mepc = value & if self.config.isa.has(Isa::C) { !1 } else { !3 },
            0x342 => self.mcause = value,
            0x343 => self.mtval = value,
            0x3A0..=0x3AF => {
                self.pmp.set_config(number as usize & 15, value);
                self.rights_changed = true;
            }
            0x3B0..=0x3EF => {
                self.pmp.set_address(number as usize - 0x3B0, value);
                self.rights_changed = true;
            }
            0x7A0..=0x7A5 if self.config.triggers != 0 => {
                self.triggers.write(number, value);
                self.update_stepping();
                self.rights_changed = true;
            }
            0 if self.config.counters == Counters::Espressif => {}
            0x7E0..=0x7E2 | 0x800..=0x802 if self.config.counters == Counters::Espressif => {
                self.counts.write_own(number, value, at);
            }
            0x306 => self.mcounteren = value & 7,
            _ if self.config.counters == Counters::Architecture && self.counts.read(number, at).is_some() => {
                self.counts.write(number, value, at);
            }
            0x310 | 0x30A | 0x31A => {}
            _ => {
                self.bus_used = true;
                return bus.csr_write(mem, self.core, number, value, at.now);
            }
        }
        // what was forbidden may be allowed now, or an interrupt may be due
        if self.rights_changed || self.lines & self.open != 0 {
            self.limit = 0;
        }
        true
    }

    /// WFI. False if user mode must not sleep.
    pub(crate) fn sleep(&mut self) -> bool {
        if !self.machine && self.mstatus & TW != 0 {
            return false;
        }
        self.waiting = true;
        self.poll.spoil(); // sleeping is not running
        self.limit = 0;
        true
    }

    /// `mstatus`, for tests and debuggers.
    pub fn interrupts_on(&self) -> bool {
        self.mstatus & MIE != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_counter_can_be_set_and_stopped() {
        let mut counts = Counts::default();
        counts.restart(1000, 50);
        let at = |now| Moment { now, instructions: 60 };
        assert_eq!((counts.read(0xB00, at(1500)), counts.read(0xB02, at(1500))), (Some(500), Some(10)));
        counts.write(0xB80, 7, at(1500));
        assert_eq!((counts.read(0xC00, at(1600)), counts.read(0xC80, at(1600))), (Some(600), Some(7)));
        counts.write(0x320, 1, at(1600));
        assert_eq!((counts.read(0xB00, at(9000)), counts.read(0x320, at(9000))), (Some(600), Some(1)));
        counts.write(0x320, 0, at(9000));
        assert_eq!(counts.read(0xB00, at(9001)), Some(601));
    }

    /// TRM, registers 1.12 to 1.14: cycles do not count in WFI, COUNT_EN stops.
    #[test]
    fn the_counter_of_espressif() {
        let mut counts = Counts::default();
        counts.restart(0, 0);
        let at = |now| Moment { now, instructions: 3 };
        assert_eq!(counts.read_own(0x7E1, at(0)), Some(3));
        counts.write_own(0x7E0, 1, at(100));
        counts.write_own(0x7E2, 5, at(100));
        assert_eq!(counts.read_own(0x7E2, at(150)), Some(55));
        counts.slept += 20;
        assert_eq!(counts.read_own(0x7E2, at(180)), Some(65));
        counts.write_own(0x7E1, 0, at(180));
        assert_eq!(counts.read_own(0x7E2, at(500)), Some(65));
        counts.write_own(0x7E1, 1, at(500));
        assert_eq!(counts.read_own(0x7E2, at(510)), Some(75));
    }
}
