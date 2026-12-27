//! The core's state and the outer loop: time, interrupts, sleep and stops.

use crate::{Bus, Cycles, Memory, sr};

/// Where the core starts after a reset: the boot ROM (XCHAL_RESET_VECTOR1_VADDR).
const RESET_VECTOR: u32 = 0x4000_0400;

/// Why `run` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// `until` was reached.
    Deadline,
    /// [`Bus::stop`] asked for it.
    Requested,
    /// About to execute the instruction at a breakpoint. Running again steps over it.
    Breakpoint { pc: u32 },
    /// The core cannot go on: an instruction this crate does not simulate, or no code at the exception vector.
    /// `reason` is for people.
    Lockup { pc: u32, reason: String },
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
    /// The names ESP-IDF prints in its "Guru Meditation Error".
    pub fn name(&self) -> &'static str {
        match self.cause {
            0 => "IllegalInstruction",
            2 => "InstructionFetchError",
            3 => "LoadStoreError",
            6 => "IntegerDivideByZero",
            8 => "PrivilegedInstruction",
            9 => "LoadStoreAlignment",
            20 => "InstFetchProhibited",
            28 => "LoadProhibited",
            29 => "StoreProhibited",
            32..=39 => "CoprocessorDisabled",
            _ => "Exception",
        }
    }
}

/// One Xtensa LX7 core of an ESP32-S3.
#[derive(Debug, Clone)]
pub struct Cpu {
    core: usize,
    ar: [u32; 64],
    window_base: u32,
    pc: u32,
    cycles: Cycles,
    instructions: u64,
    waiting: bool,
    breakpoints: Vec<u32>,
    last_exception: Option<Exception>,
}

impl Cpu {
    /// Core 0 is the "PRO CPU", core 1 the "APP CPU". The number is what the `Bus` is told and what PRID shows.
    /// The core is as after a reset.
    pub fn new(core: usize) -> Self {
        Self {
            core,
            ar: [0; 64],
            window_base: 0,
            pc: RESET_VECTOR,
            cycles: 0,
            instructions: 0,
            waiting: false,
            breakpoints: Vec::new(),
            last_exception: None,
        }
    }

    /// Reset this core. The cycle and instruction counts, breakpoints and `last_exception` survive.
    pub fn reset(&mut self) {
        *self = Self {
            cycles: self.cycles,
            instructions: self.instructions,
            breakpoints: std::mem::take(&mut self.breakpoints),
            last_exception: self.last_exception,
            ..Self::new(self.core)
        };
    }

    /// Run until `until`, or until something stops the core. May overshoot by one instruction.
    ///
    /// A core in WAITI sleeps until the next timer, `until` or bus deadline and does not cost anything.
    pub fn run<B: Bus>(&mut self, _mem: &mut Memory, _bus: &mut B, _until: Cycles) -> Stop {
        Stop::Lockup { pc: self.pc, reason: "the core cannot run instructions yet".to_owned() }
    }

    /// Let time pass without running: the core is stalled (RUNSTALL) or held in reset. CCOUNT stands still, as its clock is
    /// off. Does nothing if `until` is in the past.
    pub fn stall(&mut self, until: Cycles) {
        self.cycles = self.cycles.max(until);
    }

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

    pub fn pc(&self) -> u32 {
        self.pc
    }

    /// Continue somewhere else, for starting a program without a boot ROM.
    pub fn set_pc(&mut self, pc: u32) {
        self.pc = pc;
    }

    fn physical(&self, n: usize) -> usize {
        (self.window_base as usize * 4 + n) % 64
    }

    /// a0 to a15 of the current window; a1 is the stack pointer. Anything above reads as zero.
    pub fn reg(&self, n: usize) -> u32 {
        if n < 16 { self.ar[self.physical(n)] } else { 0 }
    }

    pub fn set_reg(&mut self, n: usize, value: u32) {
        if n < 16 {
            self.ar[self.physical(n)] = value;
        }
    }

    /// A special register by its number (see [`sr`]), without side effects. Zero if there is none.
    pub fn special(&self, number: u8) -> u32 {
        match number {
            sr::WINDOWBASE => self.window_base,
            _ => 0,
        }
    }

    /// The last thing that went wrong, for diagnostics. Firmware usually prints something and restarts.
    pub fn last_exception(&self) -> Option<Exception> {
        self.last_exception
    }

    pub fn set_breakpoint(&mut self, pc: u32, on: bool) {
        self.breakpoints.retain(|&other| other != pc);
        if on {
            self.breakpoints.push(pc);
        }
    }
}
