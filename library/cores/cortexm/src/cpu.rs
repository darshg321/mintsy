//! The core's state and the outer loop: time, interrupts, sleep and stops. Instructions run in `exec`.

use crate::exec::{Flow, Local};
use crate::idle::Idle;
use crate::op::{Op, OpCell};
use crate::scs::Scs;
use crate::{Arch, Bus, Cycles, Identity, Memory, V7em};

/// Why `run` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// `until` was reached.
    Deadline,
    /// The next instruction uses the bus in cycle `at`, and `Bus::held_from` does not allow that yet. Or the core sleeps until then.
    Held { at: Cycles },
    /// The firmware asked for a system reset (AIRCR.SYSRESETREQ).
    ResetRequested,
    /// The core locked up: a fault that nothing could handle.
    Lockup { pc: u32, reason: String },
    /// About to execute the instruction at a breakpoint. Running again steps over it.
    Breakpoint { pc: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sleep {
    Awake,
    /// WFI
    Interrupt,
    /// WFE
    Event,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fault {
    Undefined,
    InvalidState,
    InvalidReturn(u32),
    NoCoprocessor,
    Unaligned(u32),
    DivideByZero,
    /// Data access that nothing answered.
    Data {
        address: u32,
        write: bool,
    },
    /// Instruction fetch that nothing answered.
    Fetch,
    /// Instruction fetch from memory that may never hold code.
    ExecuteNever,
    Stacking,
    Unstacking,
    VectorTable,
    Breakpoint,
    /// None at all: the instruction has to wait, see `Bus::held_from`.
    Held(Cycles),
}

/// A Cortex-M4F, or what `A` says.
#[derive(Debug, Clone)]
pub struct Cpu<A: Arch = V7em> {
    pub(crate) r: [u32; 16],
    /// Flags, unpacked. N and V are bit 31 of their word, Z is set when `z` is zero.
    pub(crate) n: u32,
    pub(crate) z: u32,
    pub(crate) v: u32,
    pub(crate) c: bool,
    pub(crate) q: bool,
    pub(crate) ge: u8,
    /// ITSTATE of the next instruction, zero outside IT blocks.
    pub(crate) it: u8,
    pub(crate) thumb: bool,
    /// FPU registers can be used right now: enabled, lazy stacking done, CONTROL.FPCA set.
    pub(crate) fp_ready: bool,
    /// The host's arithmetic gives this FPSCR's results and there is no inexact flag left to track.
    pub(crate) fp_host: bool,
    pub(crate) s: [u32; 32],
    /// Without the condition flags, which are in `fp_flags`.
    pub(crate) fpscr: u32,
    /// N, Z, C, V of the last VCMP in bits 31:28.
    pub(crate) fp_flags: u32,

    /// Only valid outside the hot loop.
    pub(crate) pc: u32,
    pub(crate) cycles: Cycles,
    pub(crate) instructions: u64,
    /// The hot loop gives control back at this cycle count. Zero asks for it as soon as possible.
    pub(crate) limit: Cycles,
    pub(crate) until: Cycles,
    /// Where the hot loop's countdown reaches zero.
    pub(crate) target: Cycles,
    /// Cycles this run of the hot loop spent beyond one per instruction.
    pub(crate) extra_cycles: u64,

    /// The stack pointer that is not in `r[13]`.
    pub(crate) other_sp: u32,
    /// CONTROL.SPSEL and CONTROL.nPRIV
    pub(crate) use_psp: bool,
    pub(crate) unprivileged: bool,
    /// CONTROL.FPCA
    pub(crate) fp_context: bool,
    /// IPSR; zero is thread mode.
    pub(crate) exception: u32,
    pub(crate) primask: bool,
    pub(crate) faultmask: bool,
    pub(crate) basepri: u8,
    /// Local exclusive monitor.
    pub(crate) exclusive: bool,
    pub(crate) sleep: Sleep,
    /// Cycles that went by asleep.
    pub(crate) slept: Cycles,
    pub(crate) event: bool,
    pub(crate) fault: Fault,
    pub(crate) reset_requested: bool,
    /// Something changed that may let an exception in.
    pub(crate) check_exceptions: bool,
    pub(crate) scs: Scs,

    breakpoints: Vec<u32>,
    /// Breakpoint already reported; the next instruction runs regardless.
    stepping_over: Option<u32>,
    pub(crate) last_fault: Option<String>,
    pub(crate) arch: std::marker::PhantomData<A>,
    pub(crate) idle: Idle,
}

impl<A: Arch> Default for Cpu<A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A: Arch> Cpu<A> {
    /// The core of a particular chip.
    pub fn of(identity: Identity) -> Self {
        let mut cpu = Self::new();
        cpu.scs.identity = identity;
        cpu
    }
    pub fn new() -> Self {
        Self {
            r: [0; 16],
            n: 0,
            z: 1,
            v: 0,
            c: false,
            q: false,
            ge: 0,
            it: 0,
            thumb: true,
            fp_ready: false,
            fp_host: false,
            s: [0; 32],
            fpscr: 0,
            fp_flags: 0,
            pc: 0,
            cycles: 0,
            instructions: 0,
            limit: 0,
            until: 0,
            target: 0,
            extra_cycles: 0,
            other_sp: 0,
            use_psp: false,
            unprivileged: false,
            fp_context: false,
            exception: 0,
            primask: false,
            faultmask: false,
            basepri: 0,
            exclusive: false,
            sleep: Sleep::Awake,
            slept: 0,
            event: false,
            fault: Fault::Undefined,
            reset_requested: false,
            check_exceptions: false,
            scs: Scs::new::<A>(),
            breakpoints: Vec::new(),
            stepping_over: None,
            last_fault: None,
            arch: std::marker::PhantomData,
            idle: Idle::default(),
        }
    }

    /// System reset: SP and PC come from address 0, through the boot alias. Cycle and instruction counts and
    /// breakpoints survive.
    pub fn reset(&mut self, mem: &Memory) {
        let fresh = Self::of(self.scs.identity);
        *self = Self {
            cycles: self.cycles,
            instructions: self.instructions,
            breakpoints: std::mem::take(&mut self.breakpoints),
            ..fresh
        };
        self.enter(mem, 0);
    }

    /// Go on with the program whose vector table lies here, as a bootloader does.
    pub fn start_at(&mut self, mem: &Memory, table: u32) {
        if A::MOVES_VECTORS {
            self.scs.vtor = table;
        }
        self.enter(mem, table);
    }

    fn enter(&mut self, mem: &Memory, table: u32) {
        // A bad vector shows up as a fault on the first fetch, as on the real part.
        self.r[13] = mem.read_u32(table).unwrap_or(0) & !3;
        self.r[14] = u32::MAX;
        let entry = mem.read_u32(table + 4).unwrap_or(0);
        self.pc = entry & !1;
        self.thumb = entry & 1 != 0;
    }

    pub fn cycles(&self) -> Cycles {
        self.cycles
    }
    /// How many of them the core has slept, in WFI or WFE.
    pub fn slept(&self) -> Cycles {
        self.slept
    }

    pub fn instructions(&self) -> u64 {
        self.instructions
    }

    pub fn pc(&self) -> u32 {
        self.pc
    }

    /// R0 to R15; R13 is the active stack pointer. Anything above reads as zero.
    pub fn reg(&self, n: usize) -> u32 {
        if n == 15 { self.pc } else { self.r.get(n).copied().unwrap_or(0) }
    }

    /// Exception number being handled, zero in thread mode.
    pub fn active_exception(&self) -> u32 {
        self.exception
    }

    /// The last fault since reset, for diagnostics. Firmware usually hides it by rebooting.
    pub fn last_fault(&self) -> Option<&str> {
        self.last_fault.as_deref()
    }

    /// Another core executed SEV.
    pub fn send_event(&mut self) {
        self.event = true;
        self.check_exceptions = true;
    }

    /// Executes every instruction of every loop from now on, to compare with.
    pub fn set_plain(&mut self, plain: bool) {
        self.idle = Idle::default();
        self.idle.is_off = plain;
    }

    /// The core goes round in a loop that changes nothing, as far as was seen.
    pub fn is_idling(&self) -> bool {
        self.idle.idling
    }

    /// The core sleeps in WFI or WFE.
    pub fn is_waiting(&self) -> bool {
        self.sleep != Sleep::Awake
    }

    /// The core sleeps, and these interrupts do not wake it: until `next_alarm`, `run` would only let the time go by.
    #[inline]
    pub fn sleeps_on(&self, lines: [u32; crate::IRQ_WORDS]) -> bool {
        self.sleep != Sleep::Awake && !self.check_exceptions && lines == self.scs.lines
    }

    /// The time that such a core has slept.
    #[inline]
    pub fn sleep_until(&mut self, now: Cycles) {
        if now > self.cycles {
            self.idle.spoil();
            self.slept += now - self.cycles;
            self.cycles = now;
        }
    }

    /// When SysTick next reaches zero.
    pub fn next_alarm(&self) -> Cycles {
        self.scs.systick.next_event()
    }

    /// The clock stood still for this core, or it was not started yet, until `now`.
    pub fn stall(&mut self, now: Cycles) {
        self.cycles = self.cycles.max(now);
    }

    /// Cycles per tick of the external clock that SysTick can count, and what SYST_CALIB reads.
    pub fn set_reference(&mut self, cycles: Cycles, calibration: u32) {
        self.scs.systick.set_reference(cycles, calibration, self.cycles);
    }

    /// Start with these, as code that has the core does (a debugger, a boot program).
    pub fn set_pc(&mut self, pc: u32) {
        self.pc = pc & !1;
        self.thumb = true;
    }

    pub fn set_breakpoint(&mut self, pc: u32, on: bool) {
        let pc = pc & !1;
        self.breakpoints.retain(|&other| other != pc);
        if on {
            self.breakpoints.push(pc);
        }
    }

    /// Run until `until`, or until something stops the core. May overshoot by one instruction.
    pub fn run<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, until: Cycles) -> Stop {
        self.until = until;
        self.sample_irq_lines(bus);
        loop {
            self.catch_up(mem, bus);
            if self.reset_requested {
                self.reset_requested = false;
                return Stop::ResetRequested;
            }
            if self.cycles >= until || bus.is_stalled() {
                return Stop::Deadline;
            }
            if self.check_exceptions
                && let Err(stop) = self.take_pending(mem, bus)
            {
                return stop;
            }
            if self.sleep != Sleep::Awake {
                let held = bus.held_from();
                if self.cycles >= held {
                    return Stop::Held { at: self.cycles };
                }
                let awake = self.next_event(bus).min(held).max(self.cycles + 1);
                self.idle.spoil();
                self.slept += awake - self.cycles;
                self.cycles = awake;
                continue;
            }
            self.limit = self.next_event(bus);
            if !self.breakpoints.is_empty() {
                if self.stepping_over.take() != Some(self.pc) && self.breakpoints.contains(&self.pc) {
                    self.stepping_over = Some(self.pc);
                    return Stop::Breakpoint { pc: self.pc };
                }
                self.limit = self.cycles + 1;
            }
            let watch = A::V6M && self.idle.is_due(self.cycles);
            let flow = if watch { self.run_watched(mem, bus) } else { self.run_instructions::<B, false>(mem, bus) };
            let handled = match flow {
                // an IT block left halfway resumes from `it`
                Flow::Next | Flow::ItBlock => Ok(()),
                Flow::Svc => self.supervisor_call(mem, bus),
                Flow::Fault => match self.fault {
                    Fault::Held(at) => return Stop::Held { at },
                    _ => self.take_fault(mem, bus),
                },
                Flow::Outside => self.leave_code(mem, bus),
            };
            if let Err(stop) = handled {
                return stop;
            }
        }
    }

    /// Bring the bus and SysTick up to now if they asked for it.
    fn catch_up<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B) {
        if bus.deadline() <= self.cycles {
            bus.tick(mem, self.cycles);
            self.sample_irq_lines(bus);
        }
        if self.scs.systick.next_event() <= self.cycles && self.scs.systick.advance(self.cycles) {
            self.pend_systick();
        }
    }

    /// The next cycle count at which something happens without the CPU doing it.
    pub(crate) fn next_event<B: Bus>(&self, bus: &B) -> Cycles {
        // A bus whose deadline does not move still gets one instruction in between.
        let bus_event = bus.deadline().max(self.cycles + 1);
        self.until.min(bus_event).min(self.scs.systick.next_event())
    }

    /// After a bus access: something may be due earlier than before.
    #[inline(always)]
    pub(crate) fn after_bus<B: Bus>(&mut self, bus: &B) {
        self.sample_irq_lines(bus);
        self.limit = if self.check_exceptions { 0 } else { self.until.min(bus.deadline()).min(self.scs.systick.next_event()) };
    }

    #[inline(always)]
    pub(crate) fn sample_irq_lines<B: Bus>(&mut self, bus: &B) {
        let lines = bus.irq_lines();
        if lines != self.scs.lines {
            self.set_irq_lines(lines);
        }
    }

    pub(crate) fn fetch(mem: &mut Memory, code: &[OpCell], base: u32, pc: u32) -> Option<Op> {
        let op = code.get((pc.wrapping_sub(base) >> 1) as usize)?.get();
        Some(if op.kind == crate::op::Kind::Undecoded { mem.decode::<A>(pc) } else { op })
    }

    /// Aim the countdown at `limit`; returns the cycles left from `now`.
    #[inline(always)]
    pub(crate) fn aim(&mut self, now: Cycles) -> i64 {
        const FAR: Cycles = 1 << 62;
        self.target = self.limit.clamp(now, now + FAR);
        (self.target - now) as i64
    }

    #[inline(always)]
    pub(crate) fn now(&self, local: Local) -> Cycles {
        self.target.wrapping_sub(local.left as u64)
    }

    pub(crate) fn enter_loop(&mut self) -> Local {
        self.extra_cycles = 0;
        Local { pc: self.pc, left: self.aim(self.cycles) }
    }

    pub(crate) fn leave_loop(&mut self, local: Local) {
        let now = self.now(local);
        self.pc = local.pc;
        self.instructions += now - self.cycles - self.extra_cycles;
        self.cycles = now;
    }
}
