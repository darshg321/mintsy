//! The 8-bit AVR core as it is in the ATtiny and ATmega chips (AVRe and AVRe+ in DS40002198, "AVR Instruction Set Manual").
//! Knows nothing about the rest of the chip.
//!
//! The chip is a [`Bus`]: registers from 0x20 up to the start of the memory, interrupts, and whatever happens at a certain time. The
//! core has the memories: [`Flash`], which can be written while the program runs, and the data space, where the 32 working
//! registers are the first 32 bytes, as in the chip.
//!
//! How it is fast: every word of the flash is decoded once, into an operation of eight bytes, and the hot loop in `exec` only
//! looks at the clock. Whatever else could matter (interrupts, sleep, reset) can only change through the bus, through SREG
//! or at `deadline`, and there the hot loop ends. Loops that count down to pass the time are done in one step
//! (`Code::Delay`), and so are rounds of loops that wait for something (`poll`).

#![allow(clippy::doc_markdown)] // names from the manuals
#![allow(clippy::precedence)] // shifts bind tighter than masks, which rustfmt's spacing does not hide
#![allow(clippy::many_single_char_names)] // the names of the manual
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod alu;
mod cpu;
mod decode;
mod exec;
mod flash;
mod poll;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vectors;

pub use cpu::{Cpu, Stop};
pub use flash::Flash;

/// CPU cycles since power-on. The chip converts to nanoseconds using its present clock.
pub type Cycles = u64;

/// Bits of SREG.
pub mod flag {
    pub const C: u8 = 1;
    pub const Z: u8 = 2;
    pub const N: u8 = 4;
    pub const V: u8 = 8;
    pub const S: u8 = 0x10;
    pub const H: u8 = 0x20;
    pub const T: u8 = 0x40;
    pub const I: u8 = 0x80;
}

/// What differs between the cores of the chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// Size of the flash in words, a power of two. More than 64K of them make return addresses of three bytes.
    pub flash_words: u32,
    /// Where the memory starts; below are the registers.
    pub ram_start: u16,
    /// Bytes of memory.
    pub ram_bytes: u16,
    /// Bits of the stack pointer that exist.
    pub sp_mask: u16,
    /// Bits of RAMPZ and EIND that exist, 0 where there is no such register.
    pub rampz_mask: u8,
    pub eind_mask: u8,
    /// AVRe+: with MUL and its relatives.
    pub mul: bool,
}

impl Shape {
    /// Chips with more than 8 KB have JMP and CALL (DS40002198, "not available on all devices").
    pub const fn has_jmp(&self) -> bool {
        self.flash_words > 4096
    }
    pub const fn has_wide_pc(&self) -> bool {
        self.flash_words > 0x1_0000
    }
}

/// The chip around the core.
///
/// `now` is the core's cycle count at the moment of the access: the last cycle of the instruction for reads, its end for writes.
/// So `out` takes effect one cycle after an `in` at the same place would have read.
pub trait Bus {
    /// A register, 0x20 up to `Shape::ram_start`, but SREG, SP, RAMPZ and EIND, which the core has.
    fn read(&mut self, address: u16, now: Cycles) -> u8;
    fn write(&mut self, address: u16, value: u8, now: Cycles);
    /// SBI and CBI, 0x20 to 0x3F. They touch one bit only, so flags that are cleared by writing a one stay as they are elsewhere in the
    /// register.
    fn write_bit(&mut self, address: u16, bit: u8, on: bool, now: Cycles);

    /// Cycle at which the bus next needs `tick`. The core looks again after every access.
    fn deadline(&self) -> Cycles;
    /// Bring everything up to `now`. Called again after at least one more instruction if the deadline does not move.
    fn tick(&mut self, flash: &mut Flash, now: Cycles);
    /// True makes `run` return [`Stop::Requested`] before the next instruction.
    fn stop(&self) -> bool;
    /// Cycles for which the core stands still because of what it has just done. Asked once after every access and `tick`.
    fn stall(&mut self) -> Cycles;

    /// Number of the most urgent interrupt that is flagged and enabled.
    fn interrupt(&self) -> Option<u8>;
    /// The core takes this one. Returns the address of its vector, in words.
    fn acknowledge(&mut self, number: u8, now: Cycles) -> u32;

    /// SLEEP. False if sleep is not enabled, which makes it a NOP.
    fn sleep(&mut self, now: Cycles) -> bool;
    /// An interrupt ends the sleep. Returns the cycles until the clock runs again.
    fn wake(&mut self, now: Cycles) -> Cycles;
    /// WDR.
    fn restart_watchdog(&mut self, now: Cycles);

    /// SPM at `pc`, with the address from RAMPZ:Z and the data from R1:R0.
    fn store_program(&mut self, flash: &mut Flash, address: u32, data: u16, pc: u32, now: Cycles);
    /// LPM and ELPM while `Flash::guarded` is set: then they do not have to read the flash.
    fn load_program(&mut self, flash: &Flash, address: u32, now: Cycles) -> u8;

    /// Until when reading this register again gives the same value and changes nothing, provided that nobody writes to the bus.
    /// 0 when in doubt, which only costs speed.
    fn steady_until(&self, _address: u16, _now: Cycles) -> Cycles {
        0
    }
    /// The program touched a data address where the chip has nothing.
    fn stray(&mut self, _address: u16, _pc: u32) {}
    /// The program came to a word that is no instruction of this chip.
    fn odd(&mut self, _word: u16, _pc: u32) {}
}
