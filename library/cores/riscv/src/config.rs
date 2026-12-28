//! What differs from one RISC-V core to the next.

use std::ops::BitOr;

/// The extensions beyond RV32I with `Zicsr` and `Zifencei`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Isa(u32);

impl Isa {
    /// Nothing but the 32 registers and the integer instructions.
    pub const I: Self = Self(0);
    /// Multiplication and division.
    pub const M: Self = Self(1);
    /// Atomic instructions.
    pub const A: Self = Self(1 << 1);
    /// Compressed instructions.
    pub const C: Self = Self(1 << 2);
    /// User mode besides machine mode.
    pub const U: Self = Self(1 << 3);
    /// Address generation, basic bit manipulation, single bits, and bit manipulation for cryptography.
    pub const ZBA: Self = Self(1 << 4);
    pub const ZBB: Self = Self(1 << 5);
    pub const ZBS: Self = Self(1 << 6);
    pub const ZBKB: Self = Self(1 << 7);
    /// More compressed instructions.
    pub const ZCB: Self = Self(1 << 8);

    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The register `misa`: a bit for every letter, and 32 bits.
    pub(crate) const fn misa(self) -> u32 {
        let letters = [(Self::I, 'I'), (Self::M, 'M'), (Self::A, 'A'), (Self::C, 'C'), (Self::U, 'U')];
        let mut value = 1 << 30;
        let mut n = 0;
        while n < letters.len() {
            if self.has(letters[n].0) {
                value |= 1 << (letters[n].1 as u32 - 'A' as u32);
            }
            n += 1;
        }
        value
    }
}

impl BitOr for Isa {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        self.with(other)
    }
}

/// How interrupts reach the core. The inputs are `Bus::irq_lines`, bit n is interrupt n.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interrupts {
    /// As in the privileged architecture: the inputs are `mip`, `mie` enables each of them; external before software before
    /// timer interrupts, then the others from the lowest number on.
    Architecture,
    /// A controller of the chip has already decided which inputs count (enabled, above the threshold), and `Bus::claim` picks
    /// among them. There is no `mie` and no `mip`.
    Controller,
}

/// How cycles and instructions are counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counters {
    /// `mcycle` and `minstret`, and what user mode sees of them.
    Architecture,
    /// `mpcer`, `mpcmr` and `mpccr`: one counter that stands still in WFI, and the GPIO registers 0x803 to 0x805 next to it
    /// (ESP32-C3 TRM 1.4).
    Espressif,
}

/// Cycles beyond the one that every instruction takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// After a conditional branch that is taken.
    pub branch: u8,
    /// After a direct jump, and after one to an address in a register.
    pub jump: u8,
    pub jump_register: u8,
    /// An instruction that needs the result of the load right before it waits this long.
    pub load: u8,
    /// The same for multiplication.
    pub multiply: u8,
    /// Division, and in addition one cycle for so many bits of the quotient (0: always the same time).
    pub divide: u8,
    pub divide_bits: u8,
    /// From the interrupted instruction to the first one of the handler.
    pub trap: u8,
}

/// One kind of core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub isa: Isa,
    /// Where the core starts after a reset.
    pub reset: u32,
    pub vendor: u32,
    pub architecture: u32,
    pub implementation: u32,
    /// Fields of `mstatus` that can be written.
    pub mstatus: u32,
    /// Bits of `mtvec` that can be written, and those that are always set.
    pub mtvec: (u32, u32),
    pub interrupts: Interrupts,
    pub counters: Counters,
    /// Regions of physical memory protection, at most 64.
    pub regions: u8,
    /// Triggers for breakpoints and watchpoints, at most 8.
    pub triggers: u8,
    /// Loads and stores work at every address. Otherwise unaligned ones are an exception.
    pub unaligned: bool,
    pub timing: Timing,
}

pub(crate) const MIE: u32 = 1 << 3;
pub(crate) const MPIE: u32 = 1 << 7;
pub(crate) const MPP: u32 = 3 << 11;
pub(crate) const MPRV: u32 = 1 << 17;
pub(crate) const TW: u32 = 1 << 21;

impl Config {
    /// A core that follows the architecture manuals and has nothing of its own, with all extensions.
    pub const GENERIC: Self = Self {
        isa: Isa::M
            .with(Isa::A)
            .with(Isa::C)
            .with(Isa::U)
            .with(Isa::ZBA)
            .with(Isa::ZBB)
            .with(Isa::ZBS)
            .with(Isa::ZBKB)
            .with(Isa::ZCB),
        reset: 0x1000,
        vendor: 0,
        architecture: 0,
        implementation: 0,
        mstatus: MIE | MPIE | MPP | MPRV | TW,
        mtvec: (!2, 0),
        interrupts: Interrupts::Architecture,
        counters: Counters::Architecture,
        regions: 16,
        triggers: 0,
        unaligned: true,
        timing: Timing { branch: 1, jump: 1, jump_register: 1, load: 1, multiply: 0, divide: 32, divide_bits: 0, trap: 3 },
    };

    /// The core of the ESP32-C3 (TRM 1.4, version 1.4 of the manual): RV32IMC, four stages, 16 protected regions, 8 triggers.
    ///
    /// Espressif does not give the time of single instructions, only what CoreMark gives: 3.02 per MHz (datasheet, "Features"). With
    /// one lost cycle after a taken branch and a jump, and none after a load, it is 3.04 here, built as in Espressif's component
    /// `coremark` (`-O3 -fjump-tables -ftree-switch-conversion`, GCC 15.2; `examples/speed.rs`). A lost cycle after a load whose
    /// result is needed at once would make that 2.86. The latency of interrupts is from TRM 1.5.3.1.
    pub const ESP32C3: Self = Self {
        isa: Isa::M.with(Isa::C).with(Isa::U),
        reset: 0x4000_0000,
        vendor: 0x612,
        architecture: 0x8000_0001,
        implementation: 1,
        mstatus: MIE | MPIE | MPP | TW,
        mtvec: (!0xFF, 1),
        interrupts: Interrupts::Controller,
        counters: Counters::Espressif,
        regions: 16,
        triggers: 8,
        unaligned: true,
        timing: Timing { branch: 1, jump: 1, jump_register: 1, load: 0, multiply: 0, divide: 2, divide_bits: 1, trap: 4 },
    };
}

impl Default for Config {
    fn default() -> Self {
        Self::GENERIC
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn misa_as_in_the_manual() {
        assert_eq!(Config::ESP32C3.isa.misa(), 0x4010_1104); // TRM, register 1.6
    }
}
