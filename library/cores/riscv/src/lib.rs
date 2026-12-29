//! RISC-V cores of microcontrollers: RV32 with the extensions and the habits that a [`Config`] names. Knows nothing about the
//! rest of the chip.
//!
//! Machine and user mode, physical memory protection, triggers, and one of two ways to deliver interrupts, see [`Interrupts`].
//! Not simulated: supervisor mode, virtual memory and debug mode.
//!
//! A chip with several cores makes several [`Cpu`]s that work on one [`Memory`] and one [`Bus`] and take turns: `run` the first
//! until some cycle, then the second until the same cycle. A turn never ends inside an atomic instruction.
//!
//! How it is fast: straight pieces of code are decoded once into runs of 8-byte operations, which the hot loop in `exec`
//! dispatches on. Cycles are added up per run beforehand. Plain memory is found by a small table of pages that the core may use as
//! they are; whatever needs a second look (protection within a page, watchpoints, peripherals) never gets into that table.

#![allow(clippy::inline_always)] // the hot loop depends on it
#![allow(clippy::doc_markdown)] // names from the manuals
#![allow(clippy::verbose_bit_mask)] // instruction fields read better as masks
#![allow(clippy::match_same_arms)] // lists of instructions
#![allow(clippy::precedence)] // shifts bind tighter than masks, which rustfmt's spacing does not hide
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod access;
mod config;
mod cpu;
mod csr;
mod decode;
mod exec;
mod op;
mod pmp;
mod runs;
mod trap;
mod trigger;

pub use config::{Config, Counters, Interrupts, Isa, Timing};
pub use corekit::{Access, BlockId, Bus, BusError, Core, Cycles, MapError, Memory, PAGE, Stop, Width};
pub use cpu::Cpu;
pub use trap::Exception;

#[cfg(test)]
mod tests;
