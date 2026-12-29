//! Exceptions and interrupts: entering a handler and leaving it.

use crate::config::{Interrupts, MIE, MPIE, MPP, MPRV};
use crate::cpu::Cpu;
use crate::{Bus, Cycles, Isa, Memory};

/// Numbers of the exceptions, as in `mcause`.
pub(crate) mod cause {
    pub const FETCH: u32 = 1;
    pub const ILLEGAL: u32 = 2;
    pub const BREAKPOINT: u32 = 3;
    pub const LOAD_UNALIGNED: u32 = 4;
    pub const LOAD: u32 = 5;
    pub const STORE_UNALIGNED: u32 = 6;
    pub const STORE: u32 = 7;
    pub const CALL_FROM_USER: u32 = 8;
    pub const CALL_FROM_MACHINE: u32 = 11;
}
const INTERRUPT: u32 = 1 << 31;

/// Something that ends an instruction: `mcause` and `mtval`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fault {
    pub cause: u32,
    pub value: u32,
}

/// An exception that says something went wrong, unlike interrupts and system calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exception {
    /// `mcause`, see [`Exception::name`].
    pub cause: u32,
    /// The instruction it happened at.
    pub pc: u32,
    /// `mtval`: the address of a failed load, store or fetch, or the illegal instruction.
    pub value: u32,
    pub at: Cycles,
}

impl Exception {
    /// The names ESP-IDF prints in its "Guru Meditation Error" (`panic_arch.c`), which are those of the architecture manual.
    pub fn name(&self) -> &'static str {
        match self.cause {
            0 => "Instruction address misaligned",
            cause::FETCH => "Instruction access fault",
            cause::ILLEGAL => "Illegal instruction",
            cause::BREAKPOINT => "Breakpoint",
            cause::LOAD_UNALIGNED => "Load address misaligned",
            cause::LOAD => "Load access fault",
            cause::STORE_UNALIGNED => "Store address misaligned",
            cause::STORE => "Store access fault",
            _ => "Exception",
        }
    }
}

impl Cpu {
    /// The inputs that may wake the core and interrupt it.
    #[inline]
    pub(crate) fn enabled(&self) -> u32 {
        match self.config.interrupts {
            Interrupts::Architecture => self.mie,
            Interrupts::Controller => u32::MAX,
        }
    }

    /// Enter the handler of the most important interrupt.
    pub(crate) fn take_interrupt<B: Bus>(&mut self, bus: &mut B) {
        let pending = self.lines & self.open;
        let number = match self.config.interrupts {
            // privileged specification, "Machine Interrupt Registers": external, software, timer
            Interrupts::Architecture => {
                [11, 3, 7].into_iter().find(|n| pending >> n & 1 != 0).unwrap_or(pending.trailing_zeros())
            }
            Interrupts::Controller => bus.claim(self.core, pending),
        };
        self.pc = self.enter(INTERRUPT | number & 31, 0, self.pc);
        self.cycles += Cycles::from(self.config.timing.trap);
    }

    /// Save where we are and go to machine mode. Returns the address of the handler.
    fn enter(&mut self, cause: u32, value: u32, pc: u32) -> u32 {
        self.mepc = pc;
        self.mcause = cause;
        self.mtval = value;
        let before = self.mstatus;
        self.mstatus &= !(MIE | MPIE | MPP);
        if before & MIE != 0 {
            self.mstatus |= MPIE;
        }
        if self.machine {
            self.mstatus |= MPP;
        }
        self.triggers.enter();
        self.set_mode(true);
        let base = self.mtvec & !3;
        if cause & INTERRUPT != 0 && self.mtvec & 1 != 0 { base + 4 * (cause & 31) } else { base }
    }

    /// MRET. Returns where to go on.
    pub(crate) fn leave_trap(&mut self) -> u32 {
        let before = self.mstatus;
        self.mstatus = self.mstatus & !(MIE | MPP) | MPIE;
        if before & MPIE != 0 {
            self.mstatus |= MIE;
        }
        // the least privileged mode there is
        if !self.config.isa.has(Isa::U) {
            self.mstatus |= MPP;
        }
        let machine = before & MPP == MPP;
        if !machine {
            self.mstatus &= !MPRV;
        }
        self.triggers.leave();
        self.set_mode(machine);
        self.mepc
    }

    fn set_mode(&mut self, machine: bool) {
        if self.machine != machine {
            self.machine = machine;
            if self.pmp.is_used() {
                self.rights_changed = true;
                self.limit = 0;
            }
        }
        self.update_open();
    }

    /// An exception at the instruction at `pc`. Returns the address of the handler.
    #[cold]
    pub(crate) fn raise(&mut self, fault: Fault, pc: u32, now: Cycles) -> u32 {
        self.poll.spoil();
        if !matches!(fault.cause, cause::CALL_FROM_USER | cause::CALL_FROM_MACHINE) {
            self.last_exception = Some(Exception { cause: fault.cause, pc, value: fault.value, at: now });
        }
        self.enter(fault.cause, fault.value, pc)
    }

    /// Nothing can be fetched from `pc`, or from the next page, into which the instruction reaches. The bus is told, which may map
    /// something there or report it.
    #[cold]
    pub(crate) fn fetch_failed<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) {
        let missing = if self.room(self.pc) >= 2 && mem.code(self.pc).is_some() { self.pc.wrapping_add(2) } else { self.pc };
        if self.room(missing) >= 2
            && mem.code(missing).is_none()
            && bus.read(mem, self.core, missing & !3, crate::Width::Word, self.cycles).is_ok()
            && mem.code(missing).is_some()
        {
            return;
        }
        if self.machine && self.pc.wrapping_sub(self.mtvec & !3) < 0x80 {
            self.lockup = Some(format!("no code at the trap vector {:#010x} (mtvec)", self.pc));
            return;
        }
        let fault = Fault { cause: cause::FETCH, value: missing };
        self.pc = self.raise(fault, self.pc, self.cycles);
        self.cycles += Cycles::from(self.config.timing.trap);
    }
}
