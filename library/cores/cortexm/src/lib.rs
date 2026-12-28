//! ARMv7E-M (Cortex-M4F), ARMv7-M (Cortex-M3) and ARMv6-M (Cortex-M0 and M0+) cores. Knows nothing about any particular chip.
//!
//! The signatures here are the contract with `stm32`; see `DESIGN.md`.
//!
//! How it is fast: flash is decoded once into 8-byte [`op::Op`]s next to the memory it came from, the hot loop
//! in `exec` dispatches on those, plain memory is found with one table lookup, and time, interrupts and
//! breakpoints are only looked at when a cycle limit is hit. Anything that could change them lowers the limit.

#![allow(clippy::inline_always)] // the hot loop depends on it
#![allow(clippy::doc_markdown)] // names from the architecture manual
#![allow(clippy::verbose_bit_mask)] // instruction fields read better as masks
#![deny(clippy::precedence_bits)] // `x >> 9 & 1 << 2` is not what it looks like
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod alu;
mod arch;
mod cpu;
mod decode;
mod decode32;
mod decode_fp;
mod dsp;
mod exception;
mod exec;
mod fp;
#[cfg(test)]
mod golden;
mod idle;
mod lines;
mod memory;
mod op;
mod scs;
mod slow;
mod softfloat;
mod systick;
#[cfg(test)]
mod tests;
mod timing;

pub use arch::{Arch, V6m, V6mM0, V7em, V7m};
pub use cpu::{Cpu, Stop};
pub use memory::Memory;

/// CPU cycles since power-on. The chip converts to nanoseconds using its current clock.
pub type Cycles = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Width {
    Byte,
    Half,
    Word,
}

impl Width {
    pub const fn bytes(self) -> u32 {
        match self {
            Self::Byte => 1,
            Self::Half => 2,
            Self::Word => 4,
        }
    }
}

/// Nothing answers at this address: the core raises a bus fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusError;

/// Everything outside the core that is not plain memory: peripherals, bit-band regions, and writes to
/// read-only regions (flash programming).
pub trait Bus {
    /// `now` is the cycle count at the access, so timers and DMA can be brought up to date first.
    fn read(&mut self, mem: &mut Memory, address: u32, width: Width, now: Cycles) -> Result<u32, BusError>;
    fn write(&mut self, mem: &mut Memory, address: u32, width: Width, value: u32, now: Cycles) -> Result<(), BusError>;
    /// Cycle at which the bus next needs `tick`. The core re-reads it after every bus access.
    fn deadline(&self) -> Cycles;
    /// The core has to stand still, for the bus knows how long. `run` ends at the next `deadline`, before the next instruction.
    fn is_stalled(&self) -> bool {
        false
    }
    /// From this cycle on the core has to leave the bus alone, because somebody else goes first. `run` ends with `Stop::Held` before an
    /// instruction that would touch it. What only needs memory goes on.
    fn held_from(&self) -> Cycles {
        Cycles::MAX
    }
    /// Bring peripherals up to `now`. DMA goes through `mem`.
    fn tick(&mut self, mem: &mut Memory, now: Cycles);
    /// ARMv6-M: cycles that the access just made took beyond the first one. 0 at the single-cycle I/O port, 1 at a bus without
    /// wait states.
    fn extra_cycles(&self) -> Cycles {
        1
    }
    /// ARMv6-M: this code lies behind a cache (`Memory::set_lines`) that does not hold it. Brings it there and returns how long
    /// that took.
    fn fetch(&mut self, _mem: &mut Memory, _address: u32, _now: Cycles) -> Cycles {
        0
    }
    /// ARMv6-M: until when reading this address again would give the same value and change nothing, as long as nobody writes to
    /// the bus. `now` or less if it is not so. See `idle`.
    fn steady(&self, _address: u32, _now: Cycles) -> Cycles {
        0
    }
    /// ARMv6-M: a round of a loop begins that may turn out to change nothing.
    fn begin_round(&mut self, _now: Cycles) {}
    /// ARMv6-M: the round is over, and the core is as it was. Until when would the same accesses in the same rhythm go on to change nothing?
    /// `now` or less if this round already did, or if that is not known. `stored`: there were stores among them.
    fn came_round(&mut self, stored: bool, _now: Cycles) -> Cycles {
        if stored { 0 } else { Cycles::MAX }
    }
    /// ARMv6-M: the core goes through that round again and again for so many cycles, and is where it was.
    fn pass(&mut self, _cycles: Cycles) {}
    /// SEV: whoever listens to this core's events hears one.
    fn send_event(&mut self) {}
    /// Interrupt lines, bit n of word n/32 = IRQn, level sensitive. Sampled after `tick` and every bus access.
    fn irq_lines(&self) -> [u32; IRQ_WORDS];
}

/// Interrupts a core can have here, in words of 32.
pub const IRQ_WORDS: usize = 4;

/// What the chip around the core decides about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// Number of interrupts.
    pub interrupts: u8,
    /// What reads at 0xE004_2000, `DBGMCU_IDCODE` of ST.
    pub device_id: u32,
}
impl Identity {
    /// The interrupts that exist in word `index`.
    pub(crate) fn irq_mask(self, index: usize) -> u32 {
        let left = u32::from(self.interrupts).saturating_sub(index as u32 * 32);
        if left >= 32 { u32::MAX } else { (1 << left) - 1 }
    }
}
impl Default for Identity {
    /// The STM32F405, revision 1.
    fn default() -> Self {
        Self { interrupts: 82, device_id: 0x100F_6413 }
    }
}

/// A block of plain memory. Writes from the CPU to a read-only region go to the `Bus` instead.
#[derive(Debug, Clone)]
pub struct Region {
    pub base: u32,
    pub data: Vec<u8>,
    pub writable: bool,
}
