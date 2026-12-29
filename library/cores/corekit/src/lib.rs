//! What the CPU cores of this folder and the chips around them share: plain memory with its mappings, the bus to everything else, the
//! loops that wait for a peripheral, and the calendar of a chip.
//!
//! A core keeps decoded instructions by position in [`Memory`], asks the [`Bus`] for every address that is not plain memory, and
//! skips the rounds of a waiting loop with [`Poll`].

#![allow(clippy::inline_always)] // the hot loops of the cores depend on it
#![allow(clippy::doc_markdown)] // names from the manuals
#![allow(clippy::precedence)] // shifts bind tighter than masks, which rustfmt's spacing does not hide
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod events;
pub mod float;
mod memory;
mod poll;
pub mod program;
pub mod runs;

pub use events::{Events, NEVER};
pub use memory::{Access, BlockId, MapError, Memory, PAGE};
pub use poll::{Arrival, Poll};

/// CPU cycles since power-on. The chip converts to nanoseconds using its current clock.
pub type Cycles = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Width {
    Byte,
    Half,
    Word,
}

impl Width {
    #[inline]
    pub const fn bytes(self) -> u32 {
        match self {
            Self::Byte => 1,
            Self::Half => 2,
            Self::Word => 4,
        }
    }
}

/// Why a core returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// `until` was reached.
    Deadline,
    /// [`Bus::stop`] asked for it.
    Requested,
    /// About to execute the instruction at a breakpoint. Running again steps over it.
    Breakpoint { pc: u32 },
    /// The core cannot go on: an instruction that is not simulated, or no code at the exception vector. `reason` is for people.
    Lockup { pc: u32, reason: String },
}

/// A CPU core, for chips that work with several kinds.
pub trait Core {
    /// Run until `until`, or until something stops the core. May overshoot by one instruction.
    fn run<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, until: Cycles) -> Stop;
    /// Reset this core. The cycle and instruction counts and the breakpoints survive.
    fn reset(&mut self);
    /// Let time pass without running: the core is stalled or held in reset. Does nothing if `until` is in the past.
    fn stall(&mut self, until: Cycles);
    fn pc(&self) -> u32;
    /// A general register, by the number in instructions. Zero if there is none.
    fn reg(&self, n: usize) -> u32;
    /// Continue somewhere else, for starting a program without a boot ROM.
    fn set_pc(&mut self, pc: u32);
    /// Since power-on.
    fn cycles(&self) -> Cycles;
    /// Executed since power-on.
    fn instructions(&self) -> u64;
    /// The core sleeps, and no interrupt has woken it. Nothing happens before `next_wake` unless an input changes.
    fn waiting(&self) -> bool;
    /// When something inside the core will wake it, `Cycles::MAX` if never.
    fn next_wake(&self) -> Cycles {
        Cycles::MAX
    }
    /// Stop before the instruction at `pc`. While there are breakpoints the core runs a good deal slower.
    fn set_breakpoint(&mut self, pc: u32, on: bool);
    /// The last thing that went wrong, for people: what, and at which addresses.
    fn last_failure(&self) -> Option<String>;
}

/// Nothing answers at this address: the core raises a load/store error exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusError;

/// Everything outside the core that is not plain memory: peripherals, the outside world, and stores to memory that
/// is not writable.
///
/// `core` is the number given to the constructor of the core. `now` is that core's own cycle count, so that timers and DMA can be
/// brought up to date first. When the cores take turns, `now` jumps back at every change of core, by at most the
/// length of a turn.
pub trait Bus {
    /// Called for every address that [`Memory`] does not show, and only with aligned addresses: the core splits
    /// what is not aligned. The value is in the low bits.
    fn read(&mut self, mem: &mut Memory, core: usize, address: u32, width: Width, now: Cycles) -> Result<u32, BusError>;

    /// As `read`. Also called for stores to memory that is mapped without `write`.
    fn write(
        &mut self,
        mem: &mut Memory,
        core: usize,
        address: u32,
        width: Width,
        value: u32,
        now: Cycles,
    ) -> Result<(), BusError>;

    /// Cycle at which the bus next needs `tick`. The core re-reads it after every bus access.
    fn deadline(&self, core: usize) -> Cycles;

    /// Bring peripherals up to `now`. DMA goes through `mem`. Called again after at least one more instruction if
    /// the deadline does not move.
    fn tick(&mut self, mem: &mut Memory, core: usize, now: Cycles);

    /// The 32 interrupt inputs of the core, level sensitive; bit n is CPU interrupt n. Sampled when `run` starts,
    /// after `tick` and after every bus access. The core knows which of them are edge triggered and latches those.
    /// The timer and software interrupts are the core's own; their bits are ignored here.
    fn irq_lines(&self, core: usize) -> u32;

    /// True makes `run` return [`Stop::Requested`] before the next instruction. Looked at whenever `irq_lines` is.
    /// This is how a write to a reset or stall register ends the turn at once.
    fn stop(&self, _core: usize) -> bool {
        false
    }

    /// Asked after an access or a fetch that failed: it has not been refused, the core has to wait with it. The instruction has not been
    /// executed then and is tried again when the core runs next. `stop` has to be true as well. Only `xtensa` asks: no other
    /// core shares its caches yet.
    fn waits(&self, _core: usize) -> bool {
        false
    }

    /// Whether reading this address again gives the same value and changes nothing, for as long as nobody writes to the bus
    /// and the time stays before `deadline`. Asked only about loops that keep reading, so it may take a few comparisons.
    ///
    /// With `true` the core skips rounds of such loops, see `poll`. When in doubt it is `false`, which only costs speed: for values
    /// computed from the time of the read, for reads that do something, and for changes that do not move `deadline`.
    fn steady(&self, _core: usize, _address: u32) -> bool {
        false
    }

    /// A loop gives commands round after round, such as asking a flash chip whether it is ready. This is called once in every round,
    /// at the same place, and says before which cycle further rounds would find the same as the one since the last call, and do
    /// the same. `None` if that round changed anything, or somebody else did meanwhile; when in doubt, too.
    fn again(&mut self, _core: usize, _now: Cycles) -> Option<Cycles> {
        None
    }

    /// The core skips so many cycles of such rounds: what the last commands have left under way ends that much later.
    fn pass(&mut self, _core: usize, _cycles: Cycles) {}

    /// The eight "dedicated GPIO" inputs (EE.GET_GPIO_IN).
    fn gpio_in(&mut self, _core: usize, _now: Cycles) -> u8 {
        0
    }

    /// The core changed its eight "dedicated GPIO" outputs (EE.SET_BIT_GPIO_OUT, WUR.GPIO_OUT, ...).
    fn gpio_out(&mut self, _core: usize, _value: u8, _now: Cycles) {}

    /// Which of these inputs a core without priorities of its own takes first. Asked right before it does.
    fn claim(&mut self, _core: usize, pending: u32) -> u32 {
        pending.trailing_zeros()
    }

    /// RISC-V: a control and status register that the core does not know. `None` if the chip does not either.
    fn csr_read(&mut self, _mem: &mut Memory, _core: usize, _number: u32, _now: Cycles) -> Option<u32> {
        None
    }

    /// As `csr_read`. False if there is no such register, or it cannot be written.
    fn csr_write(&mut self, _mem: &mut Memory, _core: usize, _number: u32, _value: u32, _now: Cycles) -> bool {
        false
    }
}
