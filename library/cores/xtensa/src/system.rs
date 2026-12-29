//! Interrupts, exceptions, special registers and the instructions around them.

use crate::cpu::{
    Cpu, Exception, PS_CALLINC_SHIFT, PS_EXCM, PS_INTLEVEL, PS_OWB_SHIFT, PS_UM, allowed_data, allowed_fetch, cause,
};
use crate::op::{Kind, Op};
use crate::runs::need;
use crate::{Bus, Cycles, sr};

/// Interrupts of each level (XCHAL_INTLEVELn_MASK).
const LEVEL_MASKS: [u32; 8] = [0, 0x0006_37FF, 0x0038_0000, 0x28C0_8800, 0x5300_0000, 0x8401_0000, 0, 0x0000_4000];
/// Interrupts of all levels above PS.INTLEVEL.
const ABOVE: [u32; 16] = {
    let mut above = [0; 16];
    let mut level = 7;
    while level > 0 {
        above[level - 1] = above[level] | LEVEL_MASKS[level];
        level -= 1;
    }
    above
};
/// XCHAL_EXCM_LEVEL: interrupts up to here wait while PS.EXCM is set.
const EXCM_LEVEL: u32 = 3;
pub(crate) const DEBUG_LEVEL: u32 = 6;
const NMI_LEVEL: u32 = 7;
/// XCHAL_INTTYPE_MASK_SOFTWARE, _EXTERN_LEVEL, _EXTERN_EDGE and _NMI.
const SOFTWARE: u32 = 0x2000_0080;
const LEVEL: u32 = 0x8FBE_333F;
const EDGE: u32 = 0x5040_0400;
const NMI: u32 = 0x0000_4000;
/// XCHAL_TIMERn_INTERRUPT
const TIMERS: [u32; 3] = [6, 15, 16];

/// Offsets of the vectors from VECBASE (XCHAL_..._VECOFS). Interrupts from level 2 up are 0x40 apart.
const VECTOR_LEVEL2: u32 = 0x180;
const VECTOR_KERNEL: u32 = 0x300;
const VECTOR_USER: u32 = 0x340;
const VECTOR_DOUBLE: u32 = 0x3C0;

/// Bits of DEBUGCAUSE.
pub(crate) const DEBUG_ICOUNT: u32 = 1;
pub(crate) const DEBUG_IBREAK: u32 = 2;
pub(crate) const DEBUG_DBREAK: u32 = 4;
const DEBUG_BREAK: u32 = 8;
const DEBUG_BREAK_N: u32 = 16;

/// What a system instruction did.
pub(crate) enum Outcome {
    /// Go on with the next instruction.
    Next,
    Jump(u32),
    Raise(u32),
    Lockup(String),
}

impl Cpu {
    /// The INTERRUPT register.
    #[inline(always)]
    pub(crate) fn interrupt(&self) -> u32 {
        self.latched | self.lines & LEVEL
    }

    #[inline(always)]
    pub(crate) fn sample_lines(&mut self, lines: u32) {
        if lines != self.lines {
            self.poll.spoil();
            self.latched |= lines & !self.lines & (EDGE | NMI);
            self.lines = lines;
        }
    }

    /// The level below or at which interrupts wait.
    #[inline]
    pub(crate) fn level(&self) -> u32 {
        let masked = if self.ps & PS_EXCM != 0 { EXCM_LEVEL } else { 0 };
        masked.max(self.ps & PS_INTLEVEL)
    }

    pub(crate) fn update_open(&mut self) {
        // the NMI cannot be masked
        self.open = ABOVE[self.level() as usize & 15] & self.intenable | NMI;
        if self.interrupt() & self.open != 0 {
            self.limit = 0;
        }
    }

    /// The timers whose time has come set their interrupt.
    pub(crate) fn run_timers(&mut self) {
        for (at, interrupt) in self.timers.iter_mut().zip(TIMERS) {
            if *at <= self.cycles {
                self.latched |= 1 << interrupt;
                *at += 1 << 32; // CCOUNT has gone round
            }
        }
    }

    /// Enter the handler of the highest interrupt that is pending and not masked.
    pub(crate) fn take_interrupt(&mut self) {
        let pending = self.interrupt() & self.open;
        let Some(level) = (1..=NMI_LEVEL).rev().find(|&level| pending & LEVEL_MASKS[level as usize] != 0) else { return };
        if level == NMI_LEVEL {
            self.latched &= !NMI;
        }
        if level == 1 {
            self.pc = self.raise(cause::LEVEL1_INTERRUPT, self.pc, None, self.cycles);
        } else {
            self.pc = self.enter_level(level, self.pc);
        }
        self.cycles += Cycles::from(crate::timing::EXCEPTION);
    }

    /// Interrupts from level 2 up, and debug exceptions: each has its own registers. Returns the vector.
    fn enter_level(&mut self, level: u32, pc: u32) -> u32 {
        self.plain[usize::from(sr::EPC1) + level as usize - 1] = pc;
        self.plain[usize::from(sr::EPS2) + level as usize - 2] = self.ps;
        self.ps = self.ps & !PS_INTLEVEL | level | PS_EXCM;
        self.update();
        self.vector_base() + VECTOR_LEVEL2 + (level - 2) * 0x40
    }

    fn vector_base(&self) -> u32 {
        self.plain[usize::from(sr::VECBASE)]
    }

    /// Enter the handler of an exception at `pc`; returns where that is. `address` goes to EXCVADDR.
    #[cold]
    #[inline(never)]
    pub(crate) fn raise(&mut self, cause: u32, pc: u32, address: Option<u32>, now: Cycles) -> u32 {
        self.poll.spoil();
        if cause >= cause::WATCHPOINT {
            // bits 11:8 of DEBUGCAUSE say which one it was
            let debug_cause = DEBUG_DBREAK | (cause - cause::WATCHPOINT) << 8;
            return self.debug_exception(debug_cause, pc).unwrap_or(pc);
        }
        let double = self.ps & PS_EXCM != 0;
        self.plain[usize::from(sr::EXCCAUSE)] = cause;
        if let Some(address) = address {
            self.plain[usize::from(sr::EXCVADDR)] = address;
        }
        if !matches!(cause, cause::SYSCALL | cause::LEVEL1_INTERRUPT | cause::ALLOCA) {
            // FreeRTOS switches the coprocessors on this way, which is no failure
            let routine = cause >= cause::COPROCESSOR_DISABLED && !double;
            if !routine {
                self.last_exception = Some(Exception { cause, pc, address: address.unwrap_or(0), double, at: now });
            }
        }
        let vector = if double {
            self.plain[usize::from(sr::DEPC)] = pc;
            VECTOR_DOUBLE
        } else {
            self.plain[usize::from(sr::EPC1)] = pc;
            if self.ps & PS_UM != 0 { VECTOR_USER } else { VECTOR_KERNEL }
        };
        self.ps |= PS_EXCM;
        self.update();
        self.vector_base() + vector
    }

    /// Registers from a4 on that the instruction at `pc` needs belong to another function: enter the handler that saves
    /// them. `needs` are the `need` bits for registers.
    #[cold]
    #[inline(never)]
    pub(crate) fn window_overflow(&mut self, needs: u8, pc: u32) -> u32 {
        self.poll.spoil();
        let base = self.window_base();
        let starts = |distance: u32| self.window_start >> ((base + distance) & 15) & 1 != 0;
        // the nearest frame in the way; the instruction reaches it
        let nearest = if starts(1) {
            1
        } else if starts(2) && needs & (need::A8 | need::A12) != 0 {
            2
        } else {
            3
        };
        // and how long that is
        let vector = if starts(nearest + 1) {
            0x00
        } else if starts(nearest + 2) {
            0x80
        } else {
            0x100
        };
        self.enter_window(base + nearest, pc);
        self.vector_base() + vector
    }

    /// RETW into a frame whose registers have been saved: enter the handler that loads them. `size` is 1 to 3.
    #[cold]
    #[inline(never)]
    pub(crate) fn window_underflow(&mut self, size: u32, pc: u32) -> u32 {
        self.poll.spoil();
        self.enter_window(self.window_base().wrapping_sub(size), pc);
        self.vector_base() + 0x40 + (size - 1) * 0x80
    }

    fn enter_window(&mut self, base: u32, pc: u32) {
        self.plain[usize::from(sr::EPC1)] = pc;
        self.ps = self.ps & !(15 << PS_OWB_SHIFT) | self.window_base() << PS_OWB_SHIFT | PS_EXCM;
        self.set_window_base(base);
        self.update();
    }

    /// A debug exception, or `None` if the level is too high for one.
    pub(crate) fn debug_exception(&mut self, debug_cause: u32, pc: u32) -> Option<u32> {
        if self.level() >= DEBUG_LEVEL {
            return None;
        }
        self.plain[usize::from(sr::DEBUGCAUSE)] = debug_cause;
        Some(self.enter_level(DEBUG_LEVEL, pc))
    }

    pub(crate) fn set_cpenable(&mut self, value: u32) {
        self.plain[usize::from(sr::CPENABLE)] = value & 0xFF;
        self.denied &= !(need::FPU | need::VECTOR);
        if value & 1 == 0 {
            self.denied |= need::FPU;
        }
        if value & 8 == 0 {
            self.denied |= need::VECTOR;
        }
    }

    /// Whether the hot loop has to look at every instruction, or at every load and store.
    pub(crate) fn update_debug(&mut self) {
        let step = !self.breakpoints.is_empty()
            || self.plain[usize::from(sr::IBREAKENABLE)] & 3 != 0
            || self.plain[usize::from(sr::ICOUNTLEVEL)] & 15 != 0;
        // FreeRTOS watches the end of the stack of every task for stores, so these must cost next to nothing: only a block of
        // 64 bytes around them is looked at, which is as far as the mask in DBREAKC reaches
        let control = |index: usize| self.plain[usize::from(sr::DBREAKC0) + index];
        let block = |index: usize| self.plain[usize::from(sr::DBREAKA0) + index] & !63;
        let guard = match (control(0) >> 31 != 0, control(1) >> 31 != 0) {
            (false, false) => (0, 0),
            (true, false) => (block(0), 64),
            (false, true) => (block(1), 64),
            (true, true) => {
                let first = block(0).min(block(1));
                (first, (block(0).max(block(1)) - first).saturating_add(64))
            }
        };
        // while a loop is watched, every store has to be seen
        self.guard = if self.poll.active { (0, u32::MAX) } else { guard };
        let watch = (control(0) | control(1)) >> 30 & 1 != 0
            // the regions that hold memory; the others are checked on the way to the bus
            || self.dtlb[1..4].iter().any(|&attribute| !allowed_data(attribute));
        self.denied &= !(need::STEP | need::MEMORY);
        self.denied |= if step { need::STEP } else { 0 } | if watch { need::MEMORY } else { 0 };
    }

    #[inline]
    pub(crate) fn ccount(&self, now: Cycles) -> u32 {
        (now as u32).wrapping_add(self.ccount_offset)
    }

    /// When CCOUNT will next have this value. If it has it now, that is after going round once.
    fn when(&self, ccompare: u32, now: Cycles) -> Cycles {
        let distance = ccompare.wrapping_sub(self.ccount(now));
        now + if distance == 0 { 1 << 32 } else { Cycles::from(distance) }
    }

    /// A special register by its number (see [`sr`]), without side effects. Zero if there is none.
    pub fn special(&self, number: u8) -> u32 {
        self.read_special(number, self.cycles)
    }

    pub(crate) fn read_special(&self, number: u8, now: Cycles) -> u32 {
        match number {
            sr::LBEG => self.lbeg,
            sr::LEND => self.lend,
            sr::LCOUNT => self.lcount,
            sr::SAR => self.sar,
            sr::BR => self.br,
            sr::SCOMPARE1 => self.scompare1,
            sr::ACCLO => self.acc as u32,
            sr::ACCHI => (self.acc >> 32) as u32,
            32..=35 => self.m[usize::from(number - sr::M0)],
            sr::WINDOWBASE => self.window_base(),
            sr::WINDOWSTART => self.window_start,
            sr::PS => self.ps,
            sr::INTERRUPT => self.interrupt(),
            sr::INTENABLE => self.intenable,
            sr::CCOUNT => self.ccount(now),
            _ => self.plain[usize::from(number)],
        }
    }

    pub(crate) fn write_special(&mut self, number: u8, value: u32, now: Cycles) {
        // the others are in `poll::State`
        if !matches!(number, sr::LBEG | sr::LEND | sr::LCOUNT | sr::SAR | sr::BR | sr::SCOMPARE1 | sr::ACCLO | sr::ACCHI)
            && !matches!(number, 32..=35 | sr::WINDOWBASE | sr::WINDOWSTART | sr::PS)
        {
            self.poll.spoil();
        }
        let index = usize::from(number);
        match number {
            sr::LBEG => self.lbeg = value,
            sr::LEND => self.lend = value,
            sr::LCOUNT => self.lcount = value,
            sr::SAR => self.sar = value & 63,
            sr::BR => self.br = value & 0xFFFF,
            sr::SCOMPARE1 => self.scompare1 = value,
            sr::ACCLO => self.acc = self.acc & !0xFFFF_FFFF | i64::from(value),
            sr::ACCHI => self.acc = i64::from(value as u8 as i8) << 32 | self.acc & 0xFFFF_FFFF,
            32..=35 => self.m[usize::from(number - sr::M0)] = value,
            sr::WINDOWBASE => self.set_window_base(value),
            sr::WINDOWSTART => self.window_start = value & 0xFFFF,
            // without rings, those bits are not there
            sr::PS => self.ps = value & 0x7_0F3F,
            sr::INTERRUPT => self.latched |= value & SOFTWARE,
            sr::INTCLEAR => self.latched &= !(value & (SOFTWARE | EDGE)),
            sr::INTENABLE => self.intenable = value,
            sr::CPENABLE => self.set_cpenable(value),
            sr::VECBASE => self.plain[index] = value & !0x3FF,
            sr::CCOUNT => {
                self.ccount_offset = value.wrapping_sub(now as u32);
                self.timers = [0, 1, 2].map(|timer| self.when(self.plain[usize::from(sr::CCOMPARE0) + timer], now));
            }
            240..=242 => {
                let timer = usize::from(number - sr::CCOMPARE0);
                self.plain[index] = value;
                self.timers[timer] = self.when(value, now);
                self.latched &= !(1 << TIMERS[timer]);
            }
            sr::IBREAKENABLE | 160 | 161 | sr::ICOUNTLEVEL => {
                self.plain[index] = value;
                self.update_debug();
            }
            _ => self.plain[index] = value,
        }
        if matches!(number, sr::LEND | sr::LCOUNT | sr::WINDOWBASE | sr::WINDOWSTART | sr::PS | sr::INTERRUPT | sr::INTENABLE) {
            self.update();
        }
        if matches!(number, sr::CCOUNT | 240..=242) {
            // the limit may have been one of the timers
            self.limit = 0;
        }
    }

    pub(crate) fn read_user(&self, number: u8) -> u32 {
        match number {
            sr::THREADPTR => self.threadptr,
            sr::FCR => self.fcr,
            sr::FSR => self.fsr,
            _ => self.vector.read(number),
        }
    }

    pub(crate) fn write_user<B: Bus>(&mut self, bus: &mut B, number: u8, value: u32, now: Cycles) {
        if !matches!(number, sr::THREADPTR | sr::FCR | sr::FSR) {
            self.poll.spoil();
        }
        match number {
            sr::THREADPTR => self.threadptr = value,
            sr::FCR => self.set_fcr(value),
            sr::FSR => self.set_fsr(value),
            sr::GPIO_OUT => self.set_gpio_out(bus, value as u8, now),
            _ => self.vector.write(number, value),
        }
    }

    /// An instruction that ends its run and is no simple jump. `now` is the time at its end.
    #[inline(never)]
    pub(crate) fn system(&mut self, op: Op, pc: u32, now: Cycles) -> Outcome {
        let number = op.imm as u8;
        if !matches!(op.kind, Kind::Wsr | Kind::Xsr | Kind::Rsil | Kind::Rotw) {
            self.poll.spoil();
        }
        match op.kind {
            Kind::Wsr => self.write_special(number, self.a(op.a), now),
            Kind::Xsr => {
                // the register of the window as it was, also when this changes WINDOWBASE
                let register = (self.window + usize::from(op.a)) % 64;
                let old = self.read_special(number, now);
                self.write_special(number, self.ar[register], now);
                self.ar[register] = old;
            }
            Kind::Rsil => {
                self.set_a(op.a, self.ps);
                self.ps = self.ps & !PS_INTLEVEL | op.imm;
                self.update_open();
            }
            Kind::Waiti => {
                self.ps = self.ps & !PS_INTLEVEL | op.imm;
                self.update_open();
                self.waiting = true;
                self.poll.spoil(); // sleeping is not running
                self.limit = 0;
            }
            Kind::Rotw => {
                self.set_window_base(self.window_base().wrapping_add(op.imm));
                self.update_window();
            }
            Kind::Rfe => {
                self.ps &= !PS_EXCM;
                self.update();
                return Outcome::Jump(self.plain[usize::from(sr::EPC1)]);
            }
            Kind::Rfde => return Outcome::Jump(self.plain[usize::from(sr::DEPC)]),
            Kind::Rfwo | Kind::Rfwu => {
                let bit = 1 << self.window_base();
                if op.kind == Kind::Rfwo {
                    self.window_start &= !bit;
                } else {
                    self.window_start |= bit;
                }
                self.ps &= !PS_EXCM;
                self.set_window_base(self.ps >> PS_OWB_SHIFT);
                self.update();
                return Outcome::Jump(self.plain[usize::from(sr::EPC1)]);
            }
            Kind::Rfi => {
                let level = op.imm as usize;
                if !(2..=7).contains(&level) {
                    return Outcome::Raise(cause::ILLEGAL_INSTRUCTION);
                }
                self.ps = self.plain[usize::from(sr::EPS2) + level - 2];
                self.update();
                return Outcome::Jump(self.plain[usize::from(sr::EPC1) + level - 1]);
            }
            Kind::Syscall => return Outcome::Raise(cause::SYSCALL),
            Kind::Break | Kind::BreakN => {
                let debug_cause = if op.kind == Kind::Break { DEBUG_BREAK } else { DEBUG_BREAK_N };
                // without effect in a debug handler
                return self.debug_exception(debug_cause, pc).map_or(Outcome::Next, Outcome::Jump);
            }
            Kind::Witlb | Kind::Wdtlb => {
                let (region, attribute) = ((self.a(op.b) >> 29) as usize, self.a(op.a) as u8 & 15);
                if op.kind == Kind::Witlb {
                    self.itlb[region] = attribute;
                } else {
                    self.dtlb[region] = attribute;
                    self.update_debug();
                }
            }
            // no entry can be invalid with region protection
            Kind::Iitlb | Kind::Idtlb => {}
            Kind::Rfdo | Kind::Rfdd | Kind::Lddr32p | Kind::Sddr32p => {
                return Outcome::Lockup(format!(
                    "`{}` works only for a debugger, which is not simulated",
                    crate::disasm::text(op, pc, 3)
                ));
            }
            // including SIMCALL, which only simulators of the manufacturer know
            _ => return Outcome::Raise(cause::ILLEGAL_INSTRUCTION),
        }
        Outcome::Next
    }

    /// Instructions that only read the TLBs or the registers outside the core.
    #[inline(never)]
    pub(crate) fn read_tlb(&mut self, op: Op) {
        let address = self.a(op.b);
        let region = (address >> 29) as usize;
        let page = address & 0xE000_0000;
        let value = match op.kind {
            // the entry that translates the address
            Kind::Pitlb | Kind::Pdtlb => page | 8,
            Kind::Ritlb0 | Kind::Rdtlb0 => page,
            Kind::Ritlb1 => page | u32::from(self.itlb[region]),
            _ => page | u32::from(self.dtlb[region]),
        };
        self.set_a(op.a, value);
    }

    /// Whether instructions may be fetched from this address, as far as the region protection is concerned.
    #[inline(always)]
    pub(crate) fn may_fetch(&self, pc: u32) -> bool {
        allowed_fetch(self.itlb[(pc >> 29) as usize])
    }

    /// CALLn remembers its size for ENTRY.
    #[inline(always)]
    pub(crate) fn set_callinc(&mut self, size: u32) {
        self.ps = self.ps & !(3 << PS_CALLINC_SHIFT) | size << PS_CALLINC_SHIFT;
    }
}
