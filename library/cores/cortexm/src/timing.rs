//! The cycle model, all of it.
//!
//! Every instruction costs one cycle, plus the extra cycles below. They follow the Cortex-M4 TRM (DDI 0439B,
//! table 3-1) with zero wait state memory, which is what the STM32F4 flash accelerator gives most of the time.
//! Not modelled: the pairing of consecutive loads, split unaligned accesses, wait states on accelerator misses, bus contention with DMA.

/// Loads take two cycles. Stores take one: the write buffer hides the second.
pub(crate) const LOAD: u64 = 1;
/// Refilling the pipeline after a taken branch, 1 to 3 cycles depending on alignment.
pub(crate) const BRANCH: u64 = 2;
/// MLA and long multiplies are single cycle on the M4; nothing to add.
pub(crate) const FP_MULTIPLY_ADD: u64 = 2;
/// VDIV and VSQRT.
pub(crate) const FP_DIVIDE: u64 = 13;
pub(crate) const EXCEPTION_ENTRY: u64 = 12;
pub(crate) const EXCEPTION_RETURN: u64 = 10;

/// Integer division takes 2 to 12 cycles and stops early; the quotient's length is what matters.
pub(crate) fn divide(dividend: u32, divisor: u32) -> u64 {
    let quotient_bits = divisor.leading_zeros().saturating_sub(dividend.leading_zeros());
    u64::from(1 + (quotient_bits / 3).min(10))
}
