//! The core's state and the outer loop: time, interrupts, sleep and stops. Instructions run in `exec`.

use crate::exec::Flow;
use crate::runs::{Runs, need};
use crate::{Bus, Cycles, Memory, PAGE, Stop, Width, sr};

/// Where the core starts after a reset: the boot ROM (XCHAL_RESET_VECTOR1_VADDR).
const RESET_VECTOR: u32 = 0x4000_0400;

/// Fields of PS.
pub(crate) const PS_INTLEVEL: u32 = 15;
pub(crate) const PS_EXCM: u32 = 1 << 4;
pub(crate) const PS_UM: u32 = 1 << 5;
pub(crate) const PS_OWB_SHIFT: u32 = 8;
pub(crate) const PS_CALLINC_SHIFT: u32 = 16;
pub(crate) const PS_WOE: u32 = 1 << 18;

/// Numbers of the exceptions, as in EXCCAUSE.
pub(crate) mod cause {
    pub const ILLEGAL_INSTRUCTION: u32 = 0;
    pub const SYSCALL: u32 = 1;
    pub const LOAD_STORE_ERROR: u32 = 3;
    pub const LEVEL1_INTERRUPT: u32 = 4;
    pub const ALLOCA: u32 = 5;
    pub const DIVIDE_BY_ZERO: u32 = 6;
    pub const FETCH_PIF_ADDRESS: u32 = 14;
    pub const LOAD_STORE_PIF_ADDRESS: u32 = 15;
    pub const FETCH_PROHIBITED: u32 = 20;
    pub const LOAD_PROHIBITED: u32 = 28;
    pub const STORE_PROHIBITED: u32 = 29;
    /// Plus the number of the coprocessor.
    pub const COPROCESSOR_DISABLED: u32 = 32;
    /// No number for EXCCAUSE: a store hit a watchpoint, whose number is added. That is a debug exception.
    /// Not a cause of the core either: the access has to wait, see `Bus::waits`.
    pub const WAIT: u32 = 128;
    pub const WATCHPOINT: u32 = 256;
}

/// An exception that says something went wrong, unlike interrupts, system calls and register window handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exception {
    /// EXCCAUSE, see [`Exception::name`].
    pub cause: u32,
    /// The instruction it happened at.
    pub pc: u32,
    /// EXCVADDR: the address of a failed load, store or fetch.
    pub address: u32,
    /// It happened while another exception was being entered or left, and went to the double exception vector.
    pub double: bool,
    pub at: Cycles,
}

impl Exception {
    /// The names ESP-IDF prints in its "Guru Meditation Error" (`panic_arch.c`).
    pub fn name(&self) -> &'static str {
        match self.cause {
            cause::ILLEGAL_INSTRUCTION => "IllegalInstruction",
            cause::LOAD_STORE_ERROR => "LoadStoreError",
            cause::DIVIDE_BY_ZERO => "IntegerDivideByZero",
            cause::FETCH_PIF_ADDRESS => "InstrPIFAddrError",
            cause::LOAD_STORE_PIF_ADDRESS => "LoadStorePIFAddrError",
            cause::FETCH_PROHIBITED => "InstrFetchProhibited",
            cause::LOAD_PROHIBITED => "LoadProhibited",
            cause::STORE_PROHIBITED => "StoreProhibited",
            32..=39 => "CoprocessorDisabled",
            _ => "Exception",
        }
    }
}

/// `Cpu::loop_end` while no loop is active. Nothing executes at the very start of the address space.
pub(crate) const NO_LOOP: u32 = 0;

/// One Xtensa LX7 core of an ESP32-S3.
#[derive(Debug)]
pub struct Cpu {
    core: usize,
    pub(crate) ar: [u32; 64],
    /// Index of a0 in `ar`: four times WINDOWBASE.
    pub(crate) window: usize,
    /// One bit for every four registers in which the frame of a function starts.
    pub(crate) window_start: u32,
    pub(crate) sar: u32,
    /// Boolean registers.
    pub(crate) br: u32,
    pub(crate) lbeg: u32,
    pub(crate) lend: u32,
    pub(crate) lcount: u32,
    /// LEND while the loop runs, otherwise `NO_LOOP`.
    pub(crate) loop_end: u32,
    /// The 40-bit accumulator of MAC16, sign extended.
    pub(crate) acc: i64,
    pub(crate) m: [u32; 4],
    pub(crate) scompare1: u32,
    pub(crate) threadptr: u32,
    pub(crate) f: [u32; 16],
    pub(crate) fcr: u32,
    pub(crate) fsr: u32,
    /// The host's arithmetic gives this rounding mode's results and there is no inexact flag left to track.
    pub(crate) fp_host: bool,
    pub(crate) vector: crate::vector::Registers,
    pub(crate) ps: u32,
    /// What `need` bits cannot be had now: see `update`.
    pub(crate) denied: u8,
    /// Special registers that are nothing but storage, by number.
    pub(crate) plain: Box<[u32; 256]>,
    /// Where stores have to be looked at because of a watchpoint: the first address, and the length, usually zero.
    pub(crate) guard: (u32, u32),
    /// Region protection: the access rights of each 512 MB, for instructions and for data.
    pub(crate) itlb: [u8; 8],
    pub(crate) dtlb: [u8; 8],

    /// Interrupts that stay pending until something clears them: software, edge triggered and timers.
    pub(crate) latched: u32,
    /// The inputs as last seen.
    pub(crate) lines: u32,
    pub(crate) intenable: u32,
    /// Interrupts that would be taken now if they were pending.
    pub(crate) open: u32,

    /// Only valid outside the hot loop, like `cycles` and `instructions`.
    pub(crate) pc: u32,
    pub(crate) cycles: Cycles,
    pub(crate) instructions: u64,
    /// CCOUNT less the low half of `cycles`.
    pub(crate) ccount_offset: u32,
    /// When CCOUNT will be equal to CCOMPARE0 to CCOMPARE2.
    pub(crate) timers: [Cycles; 3],
    /// The hot loop gives control back at this cycle count. Zero asks for it as soon as possible.
    pub(crate) limit: Cycles,
    pub(crate) until: Cycles,
    /// Where the hot loop's countdown reaches zero.
    pub(crate) target: Cycles,
    /// Someone outside may have changed something: the hot loop has to look at the interrupts and at the limit.
    pub(crate) bus_used: bool,
    pub(crate) waiting: bool,

    pub(crate) breakpoints: Vec<u32>,
    /// Breakpoint already reported; the next instruction runs regardless.
    pub(crate) stepping_over: Option<u32>,
    pub(crate) last_exception: Option<Exception>,
    pub(crate) lockup: Option<String>,
    /// Loops that wait for a peripheral.
    pub(crate) poll: crate::poll::Poll,
    /// Taken out while the core runs, which must cost nothing: that happens at every turn. `None` until the first time.
    runs: Option<Box<Runs>>,
}

impl Clone for Cpu {
    /// The clone decodes its own code.
    fn clone(&self) -> Self {
        Self {
            plain: self.plain.clone(),
            breakpoints: self.breakpoints.clone(),
            lockup: self.lockup.clone(),
            vector: self.vector.clone(),
            poll: crate::poll::Poll::default(),
            runs: None,
            ..*self
        }
    }
}

impl Cpu {
    /// Core 0 is the "PRO CPU", core 1 the "APP CPU". The number is what the `Bus` is told and what PRID shows.
    /// The core is as after a reset.
    pub fn new(core: usize) -> Self {
        let mut plain = Box::new([0; 256]);
        plain[usize::from(sr::VECBASE)] = 0x4000_0000; // XCHAL_VECBASE_RESET_VADDR
        plain[usize::from(sr::PRID)] = if core == 0 { 0xCDCD } else { 0xABAB };
        plain[usize::from(sr::CONFIGID0)] = 0xC2F0_FFFE; // XCHAL_HW_CONFIGID0
        plain[usize::from(sr::CONFIGID1)] = 0x2309_0F1F; // XCHAL_HW_CONFIGID1
        let mut cpu = Self {
            core,
            ar: [0; 64],
            window: 0,
            window_start: 1,
            sar: 0,
            br: 0,
            lbeg: 0,
            lend: 0,
            lcount: 0,
            loop_end: NO_LOOP,
            acc: 0,
            m: [0; 4],
            scompare1: 0,
            threadptr: 0,
            f: [0; 16],
            fcr: 0,
            fsr: 0,
            fp_host: false,
            vector: crate::vector::Registers::default(),
            // all interrupts masked, as in an exception
            ps: PS_EXCM | PS_INTLEVEL,
            denied: 0,
            plain,
            guard: (0, 0),
            // XTHAL_FAM_BYPASS for everything
            itlb: [2; 8],
            dtlb: [2; 8],
            latched: 0,
            lines: 0,
            intenable: 0,
            open: 0,
            pc: RESET_VECTOR,
            cycles: 0,
            instructions: 0,
            ccount_offset: 0,
            timers: [Cycles::MAX; 3],
            limit: 0,
            until: 0,
            target: 0,
            bus_used: false,
            waiting: false,
            breakpoints: Vec::new(),
            stepping_over: None,
            last_exception: None,
            lockup: None,
            poll: crate::poll::Poll::default(),
            runs: None,
        };
        cpu.set_cpenable(0);
        cpu
    }

    /// Reset this core. The cycle and instruction counts, breakpoints and `last_exception` survive.
    pub fn reset(&mut self) {
        let cycles = self.cycles;
        *self = Self {
            cycles,
            instructions: self.instructions,
            // CCOUNT starts at zero, and CCOMPARE too
            ccount_offset: (cycles as u32).wrapping_neg(),
            timers: [cycles + (1 << 32); 3],
            breakpoints: std::mem::take(&mut self.breakpoints),
            last_exception: self.last_exception,
            runs: self.runs.take(),
            ..Self::new(self.core)
        };
        self.update();
    }

    /// Run until `until`, or until something stops the core. May overshoot by one instruction.
    ///
    /// A core in WAITI sleeps until the next timer, `until` or bus deadline and does not cost anything.
    pub fn run<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, until: Cycles) -> Stop {
        self.until = until;
        self.poll.spoil();
        let mut runs = self.runs.take().unwrap_or_default();
        let stop = self.run_with(mem, bus, &mut runs);
        self.runs = Some(runs);
        stop
    }

    /// Operations decoded so far.
    #[cfg(test)]
    pub(crate) fn decoded(&self) -> usize {
        self.runs.as_ref().map_or(0, |runs| runs.ops.len())
    }

    fn run_with<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, runs: &mut Runs) -> Stop {
        if let Some(reason) = &self.lockup {
            return Stop::Lockup { pc: self.pc, reason: reason.clone() };
        }
        loop {
            if bus.deadline(self.core) <= self.cycles {
                bus.tick(mem, self.core, self.cycles);
            }
            runs.sync(mem);
            self.sample_lines(bus.irq_lines(self.core));
            self.run_timers();
            if bus.stop(self.core) {
                return Stop::Requested;
            }
            if self.cycles >= self.until {
                return Stop::Deadline;
            }
            if self.interrupt() & self.open != 0 {
                self.waiting = false;
                self.take_interrupt();
            }
            if self.waiting {
                self.cycles = self.next_event(bus);
                continue;
            }
            self.limit = self.next_event(bus);
            self.poll.spoilt = true;
            match self.run_code(mem, bus, runs) {
                Flow::Limit => {}
                Flow::Fetch => self.fetch_failed(mem, bus),
                Flow::Breakpoint => {
                    self.stepping_over = Some(self.pc);
                    return Stop::Breakpoint { pc: self.pc };
                }
                Flow::Lockup(reason) => {
                    self.lockup = Some(reason.clone());
                    return Stop::Lockup { pc: self.pc, reason };
                }
            }
        }
    }

    /// The next cycle count at which something happens without the core doing it.
    #[inline]
    fn next_event<B: Bus>(&self, bus: &B) -> Cycles {
        // a bus whose deadline does not move still gets one instruction in between
        let bus_event = bus.deadline(self.core).max(self.cycles + 1);
        self.until.min(bus_event).min(self.next_timer())
    }

    #[inline]
    pub(crate) fn next_timer(&self) -> Cycles {
        self.timers[0].min(self.timers[1]).min(self.timers[2])
    }

    /// The bus has been used: something may be due earlier than before.
    pub(crate) fn after_bus<B: Bus>(&mut self, mem: &Memory, bus: &B, runs: &Runs) {
        self.bus_used = false;
        self.sample_lines(bus.irq_lines(self.core));
        let now = self.interrupt() & self.open != 0 || bus.stop(self.core) || runs.stale(mem);
        self.limit = if now { 0 } else { self.until.min(bus.deadline(self.core)).min(self.next_timer()) };
    }

    /// Nothing can be fetched from `pc`, or from the next page, into which the instruction reaches. The bus is told, which may map
    /// something there or report it.
    #[cold]
    fn fetch_failed<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) {
        let allowed = self.may_fetch(self.pc);
        let missing = if allowed && mem.code(self.pc).is_some() { (self.pc | (PAGE - 1)).wrapping_add(1) } else { self.pc };
        if allowed
            && mem.code(missing).is_none()
            && bus.read(mem, self.core, missing & !3, Width::Word, self.cycles).is_ok()
            && mem.code(missing).is_some()
        {
            return;
        }
        if bus.waits(self.core) {
            return;
        }
        let cause = if allowed { cause::FETCH_PIF_ADDRESS } else { cause::FETCH_PROHIBITED };
        let vector_failed = self.ps & PS_EXCM != 0 && self.pc.wrapping_sub(self.plain[usize::from(sr::VECBASE)]) < 0x400;
        if vector_failed {
            self.lockup = Some(format!("no code at the exception vector {:#010x} (VECBASE)", self.pc));
        }
        self.pc = self.raise(cause, self.pc, Some(missing), self.cycles);
        self.cycles += 1;
    }

    /// Aim the countdown at `limit`; returns the cycles left from `now`.
    #[inline(always)]
    pub(crate) fn aim(&mut self, now: Cycles) -> i64 {
        const FAR: Cycles = 1 << 62;
        self.target = self.limit.clamp(now, now + FAR);
        (self.target - now) as i64
    }

    /// Bring everything up to date that depends on PS, the window, the loop and what is enabled.
    pub(crate) fn update(&mut self) {
        let in_exception = self.ps & PS_EXCM != 0;
        self.loop_end = if self.lcount == 0 || in_exception { NO_LOOP } else { self.lend };
        self.update_window();
        self.update_open();
    }

    /// Which registers of the window belong to another function, so that using them is a window overflow.
    #[inline(always)]
    pub(crate) fn update_window(&mut self) {
        // index: whether a frame starts at a4, a8 and a12
        const DENIED: [u8; 8] = {
            const ALL: u8 = need::A4 | need::A8 | need::A12;
            [0, ALL, need::A8 | need::A12, ALL, need::A12, ALL, need::A8 | need::A12, ALL]
        };
        self.denied &= !(need::A4 | need::A8 | need::A12);
        if self.ps & (PS_WOE | PS_EXCM) == PS_WOE {
            let twice = self.window_start | (self.window_start << 16);
            self.denied |= DENIED[(twice >> (self.window / 4 + 1) & 7) as usize];
        }
    }

    pub(crate) fn window_base(&self) -> u32 {
        self.window as u32 / 4
    }

    pub(crate) fn set_window_base(&mut self, base: u32) {
        self.window = (base & 15) as usize * 4;
    }

    pub(crate) fn a(&self, n: u8) -> u32 {
        self.ar[(self.window + usize::from(n)) % 64]
    }

    pub(crate) fn set_a(&mut self, n: u8, value: u32) {
        self.ar[(self.window + usize::from(n)) % 64] = value;
    }

    /// Let time pass without running: the core is stalled (RUNSTALL) or held in reset. CCOUNT goes on. Does nothing if
    /// `until` is in the past.
    pub fn stall(&mut self, until: Cycles) {
        self.cycles = self.cycles.max(until);
    }

    #[inline]
    pub fn core(&self) -> usize {
        self.core
    }

    pub fn cycles(&self) -> Cycles {
        self.cycles
    }

    /// Instructions executed since power-on.
    pub fn instructions(&self) -> u64 {
        self.instructions
    }

    /// The core sleeps in WAITI and no interrupt has woken it.
    pub fn waiting(&self) -> bool {
        self.waiting
    }

    /// When the core's own timers will next do something, `Cycles::MAX` if never. While `waiting`, nothing happens before that
    /// unless an input changes.
    pub fn next_wake(&self) -> Cycles {
        self.next_timer()
    }

    pub fn pc(&self) -> u32 {
        self.pc
    }

    /// Continue somewhere else, for starting a program without a boot ROM.
    pub fn set_pc(&mut self, pc: u32) {
        self.pc = pc;
        self.lockup = None;
    }

    /// a0 to a15 of the current window; a1 is the stack pointer. Anything above reads as zero.
    pub fn reg(&self, n: usize) -> u32 {
        if n < 16 { self.a(n as u8) } else { 0 }
    }

    pub fn set_reg(&mut self, n: usize, value: u32) {
        if n < 16 {
            self.set_a(n as u8, value);
        }
    }

    /// Floating point registers f0 to f15, as bits.
    pub fn float_reg(&self, n: usize) -> u32 {
        self.f.get(n).copied().unwrap_or(0)
    }

    /// The last thing that went wrong, for diagnostics. Firmware usually prints something and restarts.
    pub fn last_exception(&self) -> Option<Exception> {
        self.last_exception
    }

    /// Stop before the instruction at `pc`. While there are breakpoints the core runs a good deal slower.
    pub fn set_breakpoint(&mut self, pc: u32, on: bool) {
        self.breakpoints.retain(|&other| other != pc);
        if on {
            self.breakpoints.push(pc);
        }
        self.update_debug();
    }
}

/// Access rights in the TLBs of the region protection option, from `XCHAL_FCA_LIST`, `XCHAL_LCA_LIST` and `XCHAL_SCA_LIST` in
/// `core-matmap.h`.
pub(crate) const fn allowed_fetch(attribute: u8) -> bool {
    matches!(attribute, 1..=6)
}

pub(crate) const fn allowed_data(attribute: u8) -> bool {
    matches!(attribute, 0..=2 | 4..=6)
}

impl corekit::Core for Cpu {
    fn run<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, until: Cycles) -> Stop {
        Self::run(self, mem, bus, until)
    }
    fn reset(&mut self) {
        Self::reset(self);
    }
    fn stall(&mut self, until: Cycles) {
        Self::stall(self, until);
    }
    fn pc(&self) -> u32 {
        Self::pc(self)
    }
    fn reg(&self, n: usize) -> u32 {
        Self::reg(self, n)
    }
    fn set_pc(&mut self, pc: u32) {
        Self::set_pc(self, pc);
    }
    fn cycles(&self) -> Cycles {
        Self::cycles(self)
    }
    fn instructions(&self) -> u64 {
        Self::instructions(self)
    }
    fn waiting(&self) -> bool {
        Self::waiting(self)
    }
    fn next_wake(&self) -> Cycles {
        Self::next_wake(self)
    }
    fn set_breakpoint(&mut self, pc: u32, on: bool) {
        Self::set_breakpoint(self, pc, on);
    }
    fn last_failure(&self) -> Option<String> {
        self.last_exception().map(|e| format!("{} at 0x{:08X}, address 0x{:08X}", e.name(), e.pc, e.address))
    }
}
