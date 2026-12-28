//! Flags, adders and shifters.

use crate::Arch;
use crate::cpu::Cpu;
use crate::op::{ASR, LSL, LSR, ROR};

/// Shift by an immediate as encoded in `Op::imm` (type and amount, amount 1..=32). Returns the carry too.
#[inline(always)]
pub(crate) fn shift_carry(value: u32, shift: u32, carry: bool) -> (u32, bool) {
    let amount = shift & 0xFF;
    match shift >> 8 {
        LSL => lsl(value, amount),
        LSR => lsr(value, amount),
        ASR => asr(value, amount),
        ROR => ror(value, amount),
        _ => ((value >> 1) | (u32::from(carry) << 31), value & 1 != 0),
    }
}

/// Any amount above zero for all of these; the extra width gives the right answer for 32 and up.
#[inline(always)]
pub(crate) fn lsl(value: u32, amount: u32) -> (u32, bool) {
    let wide = u64::from(value) << amount.min(63);
    (wide as u32, (wide >> 32) & 1 != 0)
}

#[inline(always)]
pub(crate) fn lsr(value: u32, amount: u32) -> (u32, bool) {
    let wide = (u64::from(value) << 1) >> amount.min(63);
    ((wide >> 1) as u32, wide & 1 != 0)
}

#[inline(always)]
pub(crate) fn asr(value: u32, amount: u32) -> (u32, bool) {
    let wide = (i64::from(value as i32) << 1) >> amount.min(63);
    ((wide >> 1) as u32, wide & 1 != 0)
}

#[inline(always)]
pub(crate) fn ror(value: u32, amount: u32) -> (u32, bool) {
    let result = value.rotate_right(amount & 31);
    (result, result >> 31 != 0)
}

impl<A: Arch> Cpu<A> {
    #[inline(always)]
    pub(crate) fn set_nz(&mut self, result: u32) {
        self.n = result;
        self.z = result;
    }

    #[inline(always)]
    pub(crate) fn add_flags(&mut self, a: u32, b: u32) -> u32 {
        let (result, carry) = a.overflowing_add(b);
        self.set_nz(result);
        self.c = carry;
        self.v = (a ^ result) & (b ^ result);
        result
    }

    #[inline(always)]
    pub(crate) fn sub_flags(&mut self, a: u32, b: u32) -> u32 {
        let result = a.wrapping_sub(b);
        self.set_nz(result);
        self.c = a >= b;
        self.v = (a ^ b) & (a ^ result);
        result
    }

    /// AddWithCarry with the current carry; subtraction passes `!b`.
    #[inline(always)]
    pub(crate) fn adc_flags(&mut self, a: u32, b: u32) -> u32 {
        let wide = u64::from(a) + u64::from(b) + u64::from(self.c);
        let result = wide as u32;
        self.set_nz(result);
        self.c = wide >> 32 != 0;
        self.v = (a ^ result) & (b ^ result);
        result
    }

    #[inline(always)]
    pub(crate) fn adc(&self, a: u32, b: u32) -> u32 {
        a.wrapping_add(b).wrapping_add(self.c.into())
    }

    /// Shift by a register: only the low byte counts, and zero leaves the carry alone.
    #[inline(always)]
    pub(crate) fn shift_register(&self, value: u32, amount: u32, shift: impl Fn(u32, u32) -> (u32, bool)) -> (u32, bool) {
        match amount & 0xFF {
            0 => (value, self.c),
            amount => shift(value, amount),
        }
    }

    #[inline(always)]
    pub(crate) fn negative(&self) -> bool {
        self.n >> 31 != 0
    }

    /// Signed less than: N != V.
    #[inline(always)]
    pub(crate) fn less_than(&self) -> bool {
        (self.n ^ self.v) >> 31 != 0
    }

    pub(crate) fn condition(&self, condition: u8) -> bool {
        let holds = match condition >> 1 {
            0 => self.z == 0,
            1 => self.c,
            2 => self.negative(),
            3 => self.v >> 31 != 0,
            4 => self.c && self.z != 0,
            5 => !self.less_than(),
            6 => self.z != 0 && !self.less_than(),
            _ => return true,
        };
        holds == (condition & 1 == 0)
    }

    /// APSR with N, Z, C, V, Q and GE in their architectural places.
    pub(crate) fn apsr(&self) -> u32 {
        self.n & (1 << 31)
            | (u32::from(self.z == 0) << 30)
            | (u32::from(self.c) << 29)
            | (self.v >> 31 << 28)
            | (u32::from(self.q) << 27)
            | (u32::from(self.ge) << 16)
    }

    pub(crate) fn set_nzcv(&mut self, apsr: u32) {
        self.n = apsr;
        self.z = !apsr & (1 << 30);
        self.c = (apsr >> 29) & 1 != 0;
        self.v = apsr << 3;
    }
}

/// Saturate to a signed range of `bits` (1..=32); true if it did.
pub(crate) fn signed_saturate(value: i64, bits: u32) -> (i32, bool) {
    let limit = 1i64 << (bits - 1);
    let result = value.clamp(-limit, limit - 1);
    (result as i32, result != value)
}

/// Saturate to 0..2^bits, bits 0..=31.
pub(crate) fn unsigned_saturate(value: i64, bits: u32) -> (u32, bool) {
    let result = value.clamp(0, (1i64 << bits) - 1);
    (result as u32, result != value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifts_by_32_and_more() {
        assert_eq!(lsl(3, 32), (0, true));
        assert_eq!(lsl(3, 33), (0, false));
        assert_eq!(lsr(0x8000_0000, 32), (0, true));
        assert_eq!(lsr(0x8000_0000, 33), (0, false));
        assert_eq!(lsr(1, 1), (0, true));
        assert_eq!(asr(0x8000_0000, 63), (u32::MAX, true));
        assert_eq!(asr(6, 2), (1, true));
    }

    #[test]
    fn saturation() {
        assert_eq!(signed_saturate(200, 8), (127, true));
        assert_eq!(signed_saturate(-129, 8), (-128, true));
        assert_eq!(signed_saturate(i64::from(i32::MIN), 32), (i32::MIN, false));
        assert_eq!(unsigned_saturate(-1, 8), (0, true));
        assert_eq!(unsigned_saturate(255, 8), (255, false));
    }
}
