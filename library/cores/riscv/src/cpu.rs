//! The core's state and the outer loop: time, interrupts, sleep and stops. Instructions run in `exec`.

use crate::access::Pages;
use crate::config::{Config, MIE, MPP};
use crate::csr::Counts;
use crate::exec::Flow;
use crate::pmp::Pmp;
use crate::runs::Runs;
use crate::trap::Exception;
use crate::trigger::Triggers;
use crate::{Bus, Cycles, Memory, Stop};

/// One RISC-V core.
#[derive(Debug)]
pub struct Cpu {
    pub(crate) config: Config,
    pub(crate) core: usize,
    /// x0 to x31, and at `NOWHERE` what is written to x0. Twice as long as needed, so that an index needs no check.
    pub(crate) x: [u32; 64],
    /// Machine mode, otherwise user mode.
    pub(crate) machine: bool,
    pub(crate) mstatus: u32,
    pub(crate) mtvec: u32,
    pub(crate) mscratch: u32,
    pub(crate) mepc: u32,
    pub(crate) mcause: u32,
    pub(crate) mtval: u32,
    pub(crate) mie: u32,
    pub(crate) mcounteren: u32,
    pub(crate) pmp: Pmp,
    pub(crate) triggers: Triggers,
    pub(crate) counts: Counts,
    /// Address and value of the last LR, until SC.
    pub(crate) reserved: Option<(u32, u32)>,

    /// The interrupt inputs as last seen, and those that would be taken now.
    pub(crate) lines: u32,
    pub(crate) open: u32,

    /// Only valid outside the hot loop, like `cycles` and `instructions`.
    pub(crate) pc: u32,
    pub(crate) cycles: Cycles,
    pub(crate) instructions: u64,
    /// The hot loop gives control back at this cycle count. Zero asks for it as soon as possible.
    pub(crate) limit: Cycles,
    pub(crate) until: Cycles,
    /// Where the hot loop's countdown reaches zero.
    pub(crate) target: Cycles,
    /// Someone outside may have changed something: the hot loop has to look at the interrupts and at the limit.
    pub(crate) bus_used: bool,
    pub(crate) waiting: bool,
    /// Pages that loads and stores can use without a second look.
    pub(crate) loads: Pages,
    pub(crate) stores: Pages,
    /// What the core may do has changed, `loads`, `stores` and the runs by address are wrong.
    pub(crate) rights_changed: bool,
    /// Each instruction has to be looked at: breakpoints.
    pub(crate) stepping: bool,

    pub(crate) breakpoints: Vec<u32>,
    /// Breakpoint already reported; the next instruction runs regardless.
    pub(crate) stepping_over: Option<u32>,
    pub(crate) last_exception: Option<Exception>,
    pub(crate) lockup: Option<String>,
    /// Loops that wait for a peripheral.
    pub(crate) poll: corekit::Poll<[u32; 40]>,
    /// Taken out while the core runs, which must cost nothing: that happens at every turn. `None` until the first time.
    runs: Option<Box<Runs>>,
}

impl Clone for Cpu {
    /// The clone decodes its own code.
    fn clone(&self) -> Self {
        Self {
            pmp: self.pmp.clone(),
            loads: Pages::default(),
            stores: Pages::default(),
            breakpoints: self.breakpoints.clone(),
            lockup: self.lockup.clone(),
            poll: corekit::Poll::default(),
            runs: None,
            ..*self
        }
    }
}

impl Cpu {
    /// The core is as after a reset. The number is what the `Bus` is told and what `mhartid` shows.
    pub fn new(core: usize, config: Config) -> Self {
        Self {
            config,
            core,
            x: [0; 64],
            machine: true,
            mstatus: MPP,
            mtvec: config.mtvec.1,
            mscratch: 0,
            mepc: 0,
            mcause: 0,
            mtval: 0,
            mie: 0,
            mcounteren: 0,
            pmp: Pmp::new(config.regions),
            triggers: Triggers::new(config.triggers),
            counts: Counts::default(),
            reserved: None,
            lines: 0,
            open: 0,
            pc: config.reset,
            cycles: 0,
            instructions: 0,
            limit: 0,
            until: 0,
            target: 0,
            bus_used: false,
            waiting: false,
            loads: Pages::default(),
            stores: Pages::default(),
            rights_changed: false,
            stepping: false,
            breakpoints: Vec::new(),
            stepping_over: None,
            last_exception: None,
            lockup: None,
            poll: corekit::Poll::default(),
            runs: None,
        }
    }

    /// Reset this core. The cycle and instruction counts, breakpoints and `last_exception` survive.
    pub fn reset(&mut self) {
        *self = Self {
            cycles: self.cycles,
            instructions: self.instructions,
            breakpoints: std::mem::take(&mut self.breakpoints),
            last_exception: self.last_exception,
            runs: self.runs.take(),
            rights_changed: true,
            ..Self::new(self.core, self.config)
        };
        self.counts.restart(self.cycles, self.instructions);
        self.update_stepping();
    }

    /// Run until `until`, or until something stops the core. May overshoot by one instruction.
    ///
    /// A core in WFI sleeps until `until` or the bus deadline and does not cost anything.
    pub fn run<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, until: Cycles) -> Stop {
        self.until = until;
        self.poll.spoil();
        let mut runs = self.runs.take().unwrap_or_default();
        let stop = self.run_with(mem, bus, &mut runs);
        self.runs = Some(runs);
        stop
    }

    fn run_with<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, runs: &mut Runs) -> Stop {
        if let Some(reason) = &self.lockup {
            return Stop::Lockup { pc: self.pc, reason: reason.clone() };
        }
        loop {
            if bus.deadline(self.core) <= self.cycles {
                bus.tick(mem, self.core, self.cycles);
            }
            self.sync(mem, runs);
            self.lines = bus.irq_lines(self.core);
            if bus.stop(self.core) {
                return Stop::Requested;
            }
            if self.cycles >= self.until {
                return Stop::Deadline;
            }
            if self.waiting {
                // whatever is enabled wakes the core, also while MIE is off
                if self.lines & self.enabled() == 0 {
                    let next = self.next_event(bus);
                    self.counts.slept += next - self.cycles;
                    self.cycles = next;
                    continue;
                }
                self.waiting = false;
            }
            if self.lines & self.open != 0 {
                self.take_interrupt(bus);
                self.sync(mem, runs);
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
            }
            if let Some(reason) = &self.lockup {
                return Stop::Lockup { pc: self.pc, reason: reason.clone() };
            }
        }
    }

    /// Forget everything about addresses that has changed since the hot loop was last left.
    #[inline]
    fn sync(&mut self, mem: &Memory, runs: &mut Runs) {
        let moved = runs.sync(mem);
        if std::mem::take(&mut self.rights_changed) {
            runs.forget_addresses();
        } else if !moved {
            return;
        }
        self.loads = Pages::default();
        self.stores = Pages::default();
    }

    /// The next cycle count at which something happens without the core doing it.
    #[inline]
    fn next_event<B: Bus>(&self, bus: &B) -> Cycles {
        // a bus whose deadline does not move still gets one instruction in between
        self.until.min(bus.deadline(self.core).max(self.cycles + 1))
    }

    /// The bus has been used: something may be due earlier than before.
    pub(crate) fn after_bus<B: Bus>(&mut self, mem: &Memory, bus: &B, runs: &Runs) {
        self.bus_used = false;
        self.lines = bus.irq_lines(self.core);
        let now = self.lines & self.open != 0 || bus.stop(self.core) || runs.stale(mem);
        self.limit = if now { 0 } else { self.until.min(bus.deadline(self.core)) };
    }

    /// Aim the countdown at `limit`; returns the cycles left from `now`.
    #[inline(always)]
    pub(crate) fn aim(&mut self, now: Cycles) -> i64 {
        const FAR: Cycles = 1 << 62;
        self.target = self.limit.clamp(now, now + FAR);
        (self.target - now) as i64
    }

    /// Bring `open` up to date with the mode, `mstatus` and `mie`.
    pub(crate) fn update_open(&mut self) {
        self.open = if !self.machine || self.mstatus & MIE != 0 { self.enabled() } else { 0 };
    }

    /// Let time pass without running: the core is stalled or held in reset. Does nothing if `until` is in the past.
    pub fn stall(&mut self, until: Cycles) {
        self.cycles = self.cycles.max(until);
    }

    pub fn core(&self) -> usize {
        self.core
    }

    /// Since power-on.
    pub fn cycles(&self) -> Cycles {
        self.cycles
    }

    /// Instructions executed since power-on.
    pub fn instructions(&self) -> u64 {
        self.instructions
    }

    /// The core sleeps in WFI and no interrupt has woken it. Nothing happens unless an input changes.
    pub fn waiting(&self) -> bool {
        self.waiting
    }

    pub fn pc(&self) -> u32 {
        self.pc
    }

    /// Continue somewhere else, for starting a program without a boot ROM.
    pub fn set_pc(&mut self, pc: u32) {
        self.pc = pc & !1;
        self.lockup = None;
    }

    /// x0 to x31: x1 is the return address, x2 the stack pointer. Anything above reads as zero.
    pub fn reg(&self, n: usize) -> u32 {
        if n < 32 { self.x[n] } else { 0 }
    }

    pub fn set_reg(&mut self, n: usize, value: u32) {
        if (1..32).contains(&n) {
            self.x[n] = value;
        }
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
        self.update_stepping();
    }

    pub(crate) fn update_stepping(&mut self) {
        self.stepping = !self.breakpoints.is_empty() || self.triggers.on_instructions();
    }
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
    fn set_breakpoint(&mut self, pc: u32, on: bool) {
        Self::set_breakpoint(self, pc, on);
    }
    fn last_failure(&self) -> Option<String> {
        self.last_exception().map(|e| format!("{} at 0x{:08X}, mtval 0x{:08X}", e.name(), e.pc, e.value))
    }
}
