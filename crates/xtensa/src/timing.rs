//! The cycle model, all of it.
//!
//! Every instruction costs one cycle, plus the extra cycles below. Latencies are the ones GCC schedules for (its
//! `xtensa.md`, "xtensa_memory" and following): a result that comes late costs a wait only when the very next
//! instructions need it. The core has the 5-stage pipeline (`XCHAL_DATA_PIPE_DELAY` is 1), in which a taken branch
//! throws two fetched instructions away. Not modelled: misses of the flash and PSRAM caches, waits on the peripheral bus and
//! between the cores, unaligned branch targets, split unaligned accesses, and waits for results in floating point and vector
//! registers.

use crate::op::{Form, Kind, Op};

/// Refilling the pipeline after a taken branch, a jump, a call or a return.
pub(crate) const BRANCH: u32 = 2;
/// From the interrupted instruction to the first one of the handler.
pub(crate) const EXCEPTION: u32 = 3;

/// Cycles until the result can be used by the next instruction without waiting.
pub(crate) fn latency(op: Op) -> u32 {
    match op.kind {
        Kind::L8ui | Kind::L16ui | Kind::L16si | Kind::L32i | Kind::L32r | Kind::L32ai | Kind::L32e | Kind::S32c1i => 2,
        Kind::Rsr | Kind::Rur | Kind::Xsr | Kind::RsrCcount => 2,
        Kind::Mull | Kind::Muluh | Kind::Mulsh | Kind::Mul16u | Kind::Mul16s => 2,
        Kind::Rfr | Kind::RoundS | Kind::TruncS | Kind::FloorS | Kind::CeilS | Kind::UtruncS => 2,
        _ => 1,
    }
}

/// Whether the instruction always goes somewhere else.
pub(crate) fn jumps(op: Op) -> bool {
    matches!(op.kind.describe().1, Form::Jump | Form::Call | Form::CallX)
        || matches!(op.kind, Kind::Jx | Kind::Ret | Kind::Retw | Kind::Rfe | Kind::Rfde | Kind::Rfi | Kind::Rfwo | Kind::Rfwu)
}

/// Extra cycles of a division, which stops early; what matters is the length of the quotient.
pub(crate) fn divide(dividend: u32, divisor: u32) -> i64 {
    let quotient_bits = divisor.leading_zeros().saturating_sub(dividend.leading_zeros());
    i64::from(1 + (quotient_bits / 3).min(10))
}
