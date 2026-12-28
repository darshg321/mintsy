//! What differs between the architectures: which instructions exist, how long they take, which faults there are. Everything is
//! decided when the code is compiled, so that no chip pays for another one.

use std::fmt::Debug;

use crate::timing;

/// The profile a [`Cpu`](crate::Cpu) follows. Implemented by the types in this module and nothing else.
pub trait Arch: Debug + Clone + Copy + Default + PartialEq + Eq + 'static {
    /// ARMv6-M: the small instruction set, faults that all end in the hard fault, four priorities, and loads and stores
    /// whose length the bus decides.
    const V6M: bool;
    /// Bits of a priority byte that exist.
    const PRIORITY: u8;
    /// Refilling the pipeline after a taken branch.
    const BRANCH: u64;
    const EXCEPTION_ENTRY: u64;
    const EXCEPTION_RETURN: u64;
}

/// ARMv7E-M, the Cortex-M4F.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct V7em;

impl Arch for V7em {
    const V6M: bool = false;
    const PRIORITY: u8 = 0xF0;
    const BRANCH: u64 = timing::BRANCH;
    const EXCEPTION_ENTRY: u64 = timing::EXCEPTION_ENTRY;
    const EXCEPTION_RETURN: u64 = timing::EXCEPTION_RETURN;
}

/// ARMv6-M, the Cortex-M0+.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct V6m;

impl Arch for V6m {
    const V6M: bool = true;
    const PRIORITY: u8 = 0xC0;
    /// Cortex-M0+ TRM (DDI 0484C), table 3-1: a taken branch is 2 cycles.
    const BRANCH: u64 = 1;
    /// Cortex-M0+ TRM, 3.6 "Exceptions": 15 cycles with memory that needs no wait states.
    const EXCEPTION_ENTRY: u64 = 15;
    /// Not in the TRM; the eight loads and the refill, as measured by others.
    const EXCEPTION_RETURN: u64 = 13;
}
