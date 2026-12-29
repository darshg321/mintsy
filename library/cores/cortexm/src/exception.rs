//! Exception entry, return and priorities, faults and lockup. DDI 0403E, B1.5.

use crate::cpu::{Cpu, Fault, Sleep, Stop};
use crate::scs::{CCR_STKALIGN, FPCCR_ASPEN, FPCCR_LSPACT, FPCCR_LSPEN};
use crate::softfloat::{AHP, DN, FZ, IXC, RMODE_SHIFT};
use crate::{Arch, Bus, Cycles, IRQ_WORDS, Memory, Width};

pub(crate) const NMI: u32 = 2;
pub(crate) const HARD_FAULT: u32 = 3;
pub(crate) const MEM_FAULT: u32 = 4;
pub(crate) const BUS_FAULT: u32 = 5;
pub(crate) const USAGE_FAULT: u32 = 6;
pub(crate) const SVCALL: u32 = 11;
pub(crate) const PENDSV: u32 = 14;
pub(crate) const SYSTICK: u32 = 15;

/// Lower than every real priority: nothing is active.
const IDLE: i32 = 256;

const HFSR_VECTTBL: u32 = 1 << 1;
const HFSR_FORCED: u32 = 1 << 30;
const HFSR_DEBUGEVT: u32 = 1 << 31;

const BASIC_FRAME: u32 = 0x20;
const FP_FRAME: u32 = 0x68;
/// Bit of EXC_RETURN that is clear when the frame holds FPU registers.
const RETURN_BASIC: u32 = 1 << 4;

const FPSCR_MODES: u32 = AHP | DN | FZ | (3 << RMODE_SHIFT);

impl<A: Arch> Cpu<A> {
    /// Handler mode always uses MSP; thread mode picks with CONTROL.SPSEL.
    fn on_psp(&self) -> bool {
        self.use_psp && self.exception == 0
    }

    /// Change mode, stack selection or both, swapping R13 when the active stack changes.
    pub(crate) fn switch_context(&mut self, exception: u32, use_psp: bool) {
        let before = self.on_psp();
        self.exception = exception;
        self.use_psp = use_psp;
        if before != self.on_psp() {
            std::mem::swap(&mut self.r[13], &mut self.other_sp);
        }
    }

    fn priority(&self, exception: u32) -> i32 {
        match exception {
            NMI => -2,
            HARD_FAULT => -1,
            _ => self.scs.priority_byte(exception) as i32,
        }
    }

    /// The part of a priority that decides preemption.
    fn group(&self, priority: i32) -> i32 {
        if priority < 0 { priority } else { priority & !((2 << self.scs.priority_group) - 1) }
    }

    /// Exception numbers being handled.
    fn active_exceptions(&self) -> impl Iterator<Item = u32> {
        let system = bits(self.scs.system_active);
        let irqs = (0..IRQ_WORDS).flat_map(|word| bits(self.scs.active[word]).map(move |bit| 16 + word as u32 * 32 + bit));
        system.chain(irqs)
    }

    /// ExecutionPriority, B1.5.4. PRIMASK can be left out, for WFI.
    fn execution_priority(&self, with_primask: bool) -> i32 {
        let active = self.active_exceptions().map(|exception| self.group(self.priority(exception))).min();
        let mut priority = active.unwrap_or(IDLE);
        if self.basepri != 0 {
            priority = priority.min(self.group(self.basepri.into()));
        }
        if with_primask && self.primask {
            priority = priority.min(0);
        }
        if self.faultmask { priority.min(-1) } else { priority }
    }

    /// The enabled pending exception that would be taken first: lowest priority value, then lowest number.
    pub(crate) fn next_exception(&self) -> Option<(u32, i32)> {
        let scs = &self.scs;
        if !scs.any_ready() {
            return None;
        }
        let irqs = (0..IRQ_WORDS)
            .flat_map(|word| bits(scs.pending[word] & scs.enabled[word]).map(move |bit| 16 + word as u32 * 32 + bit));
        bits(scs.ready_system())
            .chain(irqs)
            .map(|exception| (exception, self.priority(exception)))
            .min_by_key(|&(exception, priority)| (priority, exception))
    }

    pub(crate) fn set_irq_lines(&mut self, lines: [u32; IRQ_WORDS]) {
        let scs = &mut self.scs;
        for ((pending, new), old) in scs.pending.iter_mut().zip(lines).zip(scs.lines) {
            // The latch stays set even if the line drops again before the handler runs.
            let rising = new & !old;
            *pending |= rising;
            if rising != 0 && scs.scr & (1 << 4) != 0 {
                self.event = true; // SEVONPEND
                self.check_exceptions = true;
            }
        }
        scs.lines = lines;
        self.check_exceptions |= scs.any_ready();
    }

    /// Take the most urgent pending exception if it may preempt, and see to sleeping.
    pub(crate) fn take_pending<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) -> Result<(), Stop> {
        self.check_exceptions = false;
        if self.sleep == Sleep::Event && self.event {
            self.event = false;
            self.sleep = Sleep::Awake;
        }
        let Some((exception, priority)) = self.next_exception() else { return Ok(()) };
        let group = self.group(priority);
        if group < self.execution_priority(true) {
            self.sleep = Sleep::Awake;
            return self.enter_exception(mem, bus, exception);
        }
        // WFI ends on an interrupt that only PRIMASK keeps out.
        if self.sleep == Sleep::Interrupt && group < self.execution_priority(false) {
            self.sleep = Sleep::Awake;
        }
        Ok(())
    }

    fn set_active(&mut self, exception: u32, active: bool) {
        let (word, bit) = if exception < 16 {
            (Some(&mut self.scs.system_active), exception)
        } else {
            (self.scs.active.get_mut((exception as usize - 16) / 32), (exception % 32) ^ 16)
        };
        if let Some(word) = word {
            *word = *word & !(1 << bit) | (u32::from(active) << bit);
        }
    }

    fn clear_pending(&mut self, exception: u32) {
        if exception < 16 {
            self.scs.system_pending &= !(1 << exception);
        } else if let Some(word) = self.scs.pending.get_mut((exception as usize - 16) / 32) {
            *word &= !(1 << ((exception % 32) ^ 16));
        }
    }

    fn enter_exception<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, mut exception: u32) -> Result<(), Stop> {
        self.idle.spoil();
        if self.push_frame(mem, bus).is_err() {
            // No usable stack. The hard fault handler still gets to run, on whatever SP is left.
            self.record(Fault::Stacking);
            if exception > HARD_FAULT {
                self.scs.hfsr |= HFSR_FORCED;
                exception = HARD_FAULT;
            }
        }
        self.start_handler(mem, bus, exception)
    }

    /// ExceptionTaken, B1.5.6: what is left of exception entry once the frame is on the stack.
    fn start_handler<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, exception: u32) -> Result<(), Stop> {
        let vector = self.scs.vtor.wrapping_add(exception * 4);
        let Ok(entry) = self.read_slow(mem, bus, vector, Width::Word, self.cycles) else {
            self.scs.hfsr |= HFSR_VECTTBL;
            self.record(Fault::VectorTable);
            return Err(self.lockup("the vector table cannot be read"));
        };
        self.clear_pending(exception);
        self.set_active(exception, true);
        self.switch_context(exception, false);
        self.pc = entry & !1;
        self.thumb = entry & 1 != 0;
        self.it = 0;
        self.fp_context = false;
        self.fp_ready = false;
        self.exclusive = false;
        self.event = true;
        self.cycles += A::EXCEPTION_ENTRY;
        // Something more urgent may have arrived together with this one.
        self.check_exceptions = self.scs.any_ready();
        if self.pc >> 28 == 15 {
            // Erased or missing vector. Only a branch means an exception return up there; this is a bad fetch.
            self.fault = Fault::ExecuteNever;
            return self.take_fault(mem, bus);
        }
        Ok(())
    }

    /// PushStack, B1.5.6. Leaves EXC_RETURN in LR.
    fn push_frame<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) -> Result<(), Fault> {
        let with_fp = self.fp_context;
        let sp = self.r[13];
        let align = with_fp || self.scs.ccr & CCR_STKALIGN != 0;
        let padding = u32::from(align && sp & 4 != 0);
        let size = if with_fp { FP_FRAME } else { BASIC_FRAME };
        let frame = sp.wrapping_sub(size + padding * 4);
        let words = [self.r[0], self.r[1], self.r[2], self.r[3], self.r[12], self.r[14], self.pc, self.xpsr() | (padding << 9)];
        let mode = match (self.exception, self.use_psp) {
            (0, false) => 0x9,
            (0, true) => 0xD,
            _ => 0x1,
        };
        self.r[13] = frame;
        self.r[14] = 0xFFFF_FFE0 | mode | if with_fp { 0 } else { RETURN_BASIC };
        for (offset, word) in (0..).step_by(4).zip(words) {
            self.write_slow(mem, bus, frame.wrapping_add(offset), Width::Word, word, self.cycles)?;
        }
        let fp_frame = frame.wrapping_add(BASIC_FRAME);
        if with_fp && self.scs.fpccr & FPCCR_LSPEN == 0 {
            self.save_fp_state(mem, bus, fp_frame, self.cycles)?;
        } else if with_fp {
            self.scs.fpcar = fp_frame;
            self.scs.fpccr |= FPCCR_LSPACT;
        }
        Ok(())
    }

    /// Write the FPU registers to the space reserved for them on exception entry.
    fn save_fp_state<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, base: u32, now: Cycles) -> Result<(), Fault> {
        for index in 0..16 {
            let address = base.wrapping_add(index as u32 * 4);
            self.write_slow(mem, bus, address, Width::Word, self.s[index], now)?;
        }
        let fpscr = self.fpscr | self.fp_flags;
        self.write_slow(mem, bus, base.wrapping_add(64), Width::Word, fpscr, now)
    }

    /// ExecuteFPCheck: the first FPU instruction since something changed. Enabled? Then finish lazy stacking
    /// and start a context for the current code.
    #[cold]
    #[inline(never)]
    pub(crate) fn prepare_fp<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, now: Cycles) -> Result<(), Fault> {
        self.idle.spoil();
        let allowed = match (self.scs.cpacr >> 20) & 3 {
            3 => true,
            1 => !(self.unprivileged && self.exception == 0),
            _ => false,
        };
        if !allowed {
            return Err(Fault::NoCoprocessor);
        }
        if self.scs.fpccr & FPCCR_LSPACT != 0 {
            self.save_fp_state(mem, bus, self.scs.fpcar, now)?;
            self.scs.fpccr &= !FPCCR_LSPACT;
        }
        if self.scs.fpccr & FPCCR_ASPEN != 0 && !self.fp_context {
            self.fpscr = self.fpscr & !FPSCR_MODES | self.scs.fpdscr & FPSCR_MODES;
            self.fp_context = true;
        }
        self.update_fp_host();
        self.fp_ready = true;
        Ok(())
    }

    /// Host arithmetic rounds to nearest, keeps denormals and propagates NaNs. Once the sticky inexact flag is
    /// set there is nothing left to record for ordinary results either.
    pub(crate) fn update_fp_host(&mut self) {
        self.fp_host = self.fpscr & (DN | FZ | (3 << RMODE_SHIFT) | IXC) == IXC;
    }

    pub(crate) fn xpsr(&self) -> u32 {
        let it = u32::from(self.it);
        self.apsr() | ((it & 3) << 25) | ((it >> 2) << 10) | (u32::from(self.thumb) << 24) | self.exception
    }

    /// A branch to somewhere that holds no code: an exception return, or a mistake.
    pub(crate) fn leave_code<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) -> Result<(), Stop> {
        if self.pc >> 28 == 15 && self.exception != 0 && self.thumb {
            return self.exception_return(mem, bus, self.pc | 1);
        }
        self.fault = match self.pc >> 28 {
            _ if !self.thumb => Fault::InvalidState,
            // peripherals, external devices and the system area: B3.1, table B3-1
            4 | 5 | 0xA..=0xF => Fault::ExecuteNever,
            _ => Fault::Fetch,
        };
        self.take_fault(mem, bus)
    }

    fn exception_return<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, value: u32) -> Result<(), Stop> {
        let returning = self.exception;
        let nested = self.scs.active_count();
        let was_active = self.active_exceptions().any(|exception| exception == returning);
        let target = match value & 15 {
            0x1 if nested > 1 => Some((true, false)),
            0x9 if nested == 1 || self.scs.ccr & 1 != 0 => Some((false, false)),
            0xD if nested == 1 || self.scs.ccr & 1 != 0 => Some((false, true)),
            _ => None,
        };
        self.set_active(returning, false);
        self.scs.repend_lines();
        if returning != NMI {
            self.faultmask = false;
        }
        let Some((to_handler, use_psp)) = target.filter(|_| was_active) else {
            // The old frame stays where it is and the fault handler takes over directly, without a new one.
            self.fault = Fault::InvalidReturn(value);
            let exception = self.pick_fault_handler(mem)?;
            self.r[14] = value;
            return self.start_handler(mem, bus, exception);
        };
        if !to_handler {
            self.switch_context(0, use_psp);
        }
        self.cycles += A::EXCEPTION_RETURN;
        if let Err(fault) = self.pop_frame(mem, bus, !A::V6M && value & RETURN_BASIC == 0) {
            self.fault = if matches!(fault, Fault::InvalidReturn(_)) { fault } else { Fault::Unstacking };
            return self.take_fault(mem, bus);
        }
        if to_handler != (self.exception != 0) {
            self.fault = Fault::InvalidReturn(value);
            return self.take_fault(mem, bus);
        }
        self.exclusive = false;
        self.event = true;
        self.check_exceptions = true;
        if !to_handler && nested == 1 && self.scs.scr & (1 << 1) != 0 {
            self.sleep = Sleep::Interrupt; // SLEEPONEXIT
        }
        Ok(())
    }

    /// PopStack, B1.5.8. The active stack must already be selected.
    fn pop_frame<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, with_fp: bool) -> Result<(), Fault> {
        let frame = self.r[13];
        let mut words = [0; 8];
        for (offset, word) in (0..).step_by(4).zip(&mut words) {
            *word = self.read_slow(mem, bus, frame.wrapping_add(offset), Width::Word, self.cycles)?;
        }
        if with_fp {
            if self.scs.fpccr & FPCCR_LSPACT != 0 {
                self.scs.fpccr &= !FPCCR_LSPACT; // never saved, so still in place
            } else {
                for index in 0..17 {
                    let address = frame.wrapping_add(BASIC_FRAME + index as u32 * 4);
                    let word = self.read_slow(mem, bus, address, Width::Word, self.cycles)?;
                    match self.s[..16].get_mut(index) {
                        Some(register) => *register = word,
                        None => self.set_fpscr(word),
                    }
                }
            }
        }
        self.fp_context = with_fp && !A::V6M;
        self.fp_ready = false;
        let [r0, r1, r2, r3, r12, lr, pc, psr] = words;
        [self.r[0], self.r[1], self.r[2], self.r[3]] = [r0, r1, r2, r3];
        (self.r[12], self.r[14], self.pc) = (r12, lr, pc & !1);
        let size = if with_fp { FP_FRAME } else { BASIC_FRAME };
        let align = with_fp || self.scs.ccr & CCR_STKALIGN != 0;
        self.r[13] = frame.wrapping_add(size) | if align { ((psr >> 9) & 1) << 2 } else { 0 };
        self.set_nzcv(psr);
        if !A::V6M {
            self.q = (psr >> 27) & 1 != 0;
            self.ge = ((psr >> 16) & 15) as u8;
            self.it = ((psr >> 25) & 3 | (psr >> 8) & 0xFC) as u8;
        }
        self.thumb = (psr >> 24) & 1 != 0;
        self.exception = psr & 0x1FF;
        Ok(())
    }

    /// SVC. PC already points past it.
    pub(crate) fn supervisor_call<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) -> Result<(), Stop> {
        if self.group(self.priority(SVCALL)) < self.execution_priority(true) {
            return self.enter_exception(mem, bus, SVCALL);
        }
        self.note("SVC at a priority that blocks it");
        let exception = self.escalate(HFSR_FORCED)?;
        self.enter_exception(mem, bus, exception)
    }

    /// CPSID f and MSR FAULTMASK. Setting it does nothing in the NMI and hard fault handlers (B5.2.1, B5.2.3): only
    /// the return from another exception would clear it again.
    pub(crate) fn set_faultmask(&mut self, on: bool) {
        self.faultmask = on && (self.faultmask || self.execution_priority(true) > -1);
    }

    /// Set the status bits for a fault and return the exception that handles it.
    fn record(&mut self, fault: Fault) -> u32 {
        let scs = &mut self.scs;
        let (exception, status) = match fault {
            Fault::Undefined => (USAGE_FAULT, 1 << 16),
            Fault::InvalidState => (USAGE_FAULT, 1 << 17),
            Fault::InvalidReturn(_) => (USAGE_FAULT, 1 << 18),
            Fault::NoCoprocessor => (USAGE_FAULT, 1 << 19),
            Fault::Unaligned(_) => (USAGE_FAULT, 1 << 24),
            Fault::DivideByZero => (USAGE_FAULT, 1 << 25),
            Fault::Fetch => (BUS_FAULT, 1 << 8),
            Fault::Data { address, .. } => {
                scs.bfar = address;
                (BUS_FAULT, (1 << 9) | (1 << 15)) // PRECISERR, BFARVALID
            }
            Fault::Unstacking => (BUS_FAULT, 1 << 11),
            Fault::Stacking => (BUS_FAULT, 1 << 12),
            Fault::ExecuteNever => (MEM_FAULT, 1),
            Fault::VectorTable | Fault::Breakpoint | Fault::Held(_) => (HARD_FAULT, 0),
        };
        scs.cfsr |= status;
        exception
    }

    /// Take `self.fault`, which happened at `self.pc`.
    pub(crate) fn take_fault<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) -> Result<(), Stop> {
        let exception = self.pick_fault_handler(mem)?;
        self.enter_exception(mem, bus, exception)
    }

    /// Record `self.fault` and decide which exception handles it.
    fn pick_fault_handler(&mut self, mem: &Memory) -> Result<u32, Stop> {
        let exception = if A::V6M { HARD_FAULT } else { self.record(self.fault) };
        let text = describe(self.fault, mem.read_u16(self.pc).ok());
        self.note(&text);
        if exception == HARD_FAULT {
            return self.escalate(HFSR_DEBUGEVT);
        }
        let enabled = (self.scs.fault_enable >> 16 << MEM_FAULT >> exception) & 1 != 0;
        if enabled && self.group(self.priority(exception)) < self.execution_priority(true) {
            return Ok(exception);
        }
        self.escalate(HFSR_FORCED)
    }

    /// To the hard fault handler, unless that is what just failed.
    fn escalate(&mut self, status: u32) -> Result<u32, Stop> {
        if self.execution_priority(true) <= -1 {
            return Err(self.lockup("a fault while handling a hard fault"));
        }
        self.scs.hfsr |= status;
        Ok(HARD_FAULT)
    }

    /// Keep a readable account of the latest fault, with the one before it if this one is nested.
    fn note(&mut self, text: &str) {
        let place = match self.exception {
            0 => "thread mode".to_owned(),
            HARD_FAULT => "the hard fault handler".to_owned(),
            exception @ 0..=15 => format!("exception {exception}"),
            irq => format!("the handler of IRQ {}", irq - 16),
        };
        let text = format!("{text} at PC {:#010x} in {place} (LR {:#010x}, SP {:#010x})", self.pc, self.r[14], self.r[13]);
        self.last_fault = Some(match self.last_fault.take() {
            Some(first) if self.exception == HARD_FAULT => format!("{text}, after: {first}"),
            _ => text,
        });
    }

    fn lockup(&self, why: &str) -> Stop {
        let fault = self.last_fault.as_deref().unwrap_or("no earlier fault");
        Stop::Lockup { pc: self.pc, reason: format!("{why}: {fault}") }
    }
}

fn describe(fault: Fault, instruction: Option<u16>) -> String {
    match fault {
        Fault::Undefined => match instruction {
            Some(halfword) => format!("undefined instruction {halfword:#06x}"),
            None => "undefined instruction".to_owned(),
        },
        Fault::InvalidState => "branch to an even address (ARM state)".to_owned(),
        Fault::InvalidReturn(value) => format!("bad exception return {value:#010x}"),
        Fault::NoCoprocessor => "FPU or coprocessor instruction while it is disabled".to_owned(),
        Fault::Unaligned(address) => format!("unaligned access to {address:#010x}"),
        Fault::DivideByZero => "division by zero".to_owned(),
        Fault::Data { address, write } => {
            format!("nothing answers a {} at {address:#010x}", if write { "write" } else { "read" })
        }
        Fault::Fetch => "no code here".to_owned(),
        Fault::ExecuteNever => "jump into a region that cannot hold code".to_owned(),
        Fault::Stacking => "no memory at SP on exception entry".to_owned(),
        Fault::Unstacking => "no memory at SP on exception return".to_owned(),
        Fault::VectorTable => "vector table cannot be read".to_owned(),
        Fault::Breakpoint => "BKPT without a debugger".to_owned(),
        Fault::Held(_) => "no fault".to_owned(),
    }
}

/// Positions of the set bits, lowest first.
fn bits(mut word: u32) -> impl Iterator<Item = u32> {
    std::iter::from_fn(move || {
        let bit = word.trailing_zeros();
        word &= word.wrapping_sub(1);
        (bit < 32).then_some(bit)
    })
}
