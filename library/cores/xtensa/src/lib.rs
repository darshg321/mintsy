//! Xtensa LX7 core as configured in the ESP32-S3. Knows nothing about the rest of the chip.
//!
//! The signatures here are the contract with `esp32s3`; see `DESIGN.md`.
//!
//! The chip has two of these cores. Each is a [`Cpu`]; both work on one [`Memory`] and one [`Bus`], and the chip
//! lets them take turns: `run` the first until some cycle, then the second until the same cycle. Nothing is
//! shared behind the back of the borrow checker, and S32C1I is atomic because a turn never ends inside one.
//!
//! How it is fast: straight pieces of code are decoded once into runs of 8-byte operations, which the hot loop in
//! `exec` dispatches on. Whatever can be known about a run beforehand (cycles, highest register, coprocessors) is
//! compared once per run instead of once per instruction. Plain memory is found with one table lookup.

#![allow(clippy::inline_always)] // the hot loop depends on it
#![allow(clippy::doc_markdown)] // names from the architecture manual
#![allow(clippy::verbose_bit_mask)] // instruction fields read better as masks
#![allow(clippy::match_same_arms)] // lists of instructions
#![allow(clippy::precedence)] // shifts bind tighter than masks, which rustfmt's spacing does not hide
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod access;
mod cpu;
mod debug;
mod decode;
mod disasm;
mod exec;
#[cfg(test)]
mod fft_test;
mod fpu;
#[cfg(test)]
mod golden;
mod lanes;
mod mac16;
mod memory;
mod op;
mod pie;
mod pie_table;
mod poll;
#[cfg(test)]
mod poll_tests;
#[cfg(test)]
mod replay;
mod runs;
#[cfg(test)]
mod sequences;
mod softfloat;
pub mod sr;
mod system;
mod timing;
mod transfer;
mod vector;
#[cfg(test)]
mod vector_tests;
#[cfg(test)]
mod watch_tests;

pub use cpu::{Cpu, Exception, Stop};
pub use memory::{Access, BlockId, MapError, Memory, PAGE};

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

/// Nothing answers at this address: the core raises a load/store error exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusError;

/// Everything outside the core that is not plain memory: peripherals, the outside world, and stores to memory that
/// is not writable.
///
/// `core` is the number given to [`Cpu::new`]. `now` is that core's own cycle count, so that timers and DMA can be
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

    /// Whether reading this address again gives the same value and changes nothing, for as long as nobody writes to the bus
    /// and the time stays before `deadline`. Asked only about loops that keep reading, so it may take a few comparisons.
    ///
    /// With `true` the core skips rounds of such loops, see `poll`. When in doubt it is `false`, which only costs speed: for values
    /// computed from the time of the read, for reads that do something, and for changes that do not move `deadline`.
    fn steady(&self, _core: usize, _address: u32) -> bool {
        false
    }

    /// The eight "dedicated GPIO" inputs (EE.GET_GPIO_IN).
    fn gpio_in(&mut self, _core: usize, _now: Cycles) -> u8 {
        0
    }

    /// The core changed its eight "dedicated GPIO" outputs (EE.SET_BIT_GPIO_OUT, WUR.GPIO_OUT, ...).
    fn gpio_out(&mut self, _core: usize, _value: u8, _now: Cycles) {}
}
