//! Xtensa LX7 core as configured in the ESP32-S3. Knows nothing about the rest of the chip.
//!
//! The signatures here are the contract with `esp32s3`; see `DESIGN.md`.
//!
//! The chip has two of these cores. Each is a [`Cpu`]; both work on one [`Memory`] and one [`Bus`] of `corekit`, and the chip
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

pub use corekit::{Access, BlockId, Bus, BusError, Core, Cycles, MapError, Memory, PAGE, Stop, Width};
pub use cpu::{Cpu, Exception};
