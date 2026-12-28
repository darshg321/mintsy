//! Results and flags of the arithmetic instructions, DS40002198 chapter 6. All functions take SREG as it was and return it as it
//! will be.
use crate::flag::{C, H, N, S, V, Z};

/// N, Z and S for a result, given V.
#[inline]
fn signs(result: u8, overflow: bool) -> u8 {
    let negative = result & 0x80 != 0;
    u8::from(result == 0) * Z + u8::from(negative) * N + u8::from(overflow) * V + u8::from(negative != overflow) * S
}

const LOGIC: u8 = Z | N | V | S;
const ALL: u8 = LOGIC | C | H;

#[inline]
pub(crate) fn add(sreg: u8, a: u8, b: u8, carry: bool) -> (u8, u8) {
    let result = a.wrapping_add(b).wrapping_add(u8::from(carry));
    let carries = a & b | (a | b) & !result;
    let overflow = (a ^ result) & (b ^ result) & 0x80 != 0;
    let flags = signs(result, overflow) | carries >> 7 | (carries >> 3 & 1) * H;
    (result, sreg & !ALL | flags)
}

#[inline]
pub(crate) fn sub(sreg: u8, a: u8, b: u8) -> (u8, u8) {
    let result = a.wrapping_sub(b);
    let borrows = !a & b | (!a | b) & result;
    let overflow = (a ^ b) & (a ^ result) & 0x80 != 0;
    let flags = signs(result, overflow) | borrows >> 7 | (borrows >> 3 & 1) * H;
    (result, sreg & !ALL | flags)
}

/// SBC, SBCI and CPC: Z only stays set, so that it holds for all bytes of a long number.
#[inline]
pub(crate) fn sub_carry(sreg: u8, a: u8, b: u8) -> (u8, u8) {
    let result = a.wrapping_sub(b).wrapping_sub(sreg & C);
    let borrows = !a & b | (!a | b) & result;
    let overflow = (a ^ b) & (a ^ result) & 0x80 != 0;
    let flags = signs(result, overflow) & (!Z | sreg) | borrows >> 7 | (borrows >> 3 & 1) * H;
    (result, sreg & !ALL | flags)
}

#[inline]
pub(crate) fn logic(sreg: u8, result: u8) -> u8 {
    sreg & !LOGIC | signs(result, false)
}

#[inline]
pub(crate) fn com(sreg: u8, a: u8) -> (u8, u8) {
    (!a, logic(sreg, !a) | C)
}

#[inline]
pub(crate) fn inc(sreg: u8, a: u8) -> (u8, u8) {
    let result = a.wrapping_add(1);
    (result, sreg & !LOGIC | signs(result, result == 0x80))
}

#[inline]
pub(crate) fn dec(sreg: u8, a: u8) -> (u8, u8) {
    let result = a.wrapping_sub(1);
    (result, sreg & !LOGIC | signs(result, result == 0x7F))
}

/// LSR, ROR and ASR: `top` is what comes in at bit 7. V is N xor C.
#[inline]
pub(crate) fn shift_right(sreg: u8, a: u8, top: u8) -> (u8, u8) {
    let result = a >> 1 | top;
    let carry = a & 1;
    let overflow = result >> 7 != carry;
    (result, sreg & !(LOGIC | C) | signs(result, overflow) | carry)
}

/// N, Z, S of a word.
#[inline]
fn word_signs(result: u16, overflow: bool) -> u8 {
    let negative = result & 0x8000 != 0;
    u8::from(result == 0) * Z + u8::from(negative) * N + u8::from(overflow) * V + u8::from(negative != overflow) * S
}

#[inline]
pub(crate) fn add_word(sreg: u8, a: u16, k: u16) -> (u16, u8) {
    let result = a.wrapping_add(k);
    let flags = word_signs(result, !a & result & 0x8000 != 0) | u8::from(a & !result & 0x8000 != 0);
    (result, sreg & !(LOGIC | C) | flags)
}

#[inline]
pub(crate) fn sub_word(sreg: u8, a: u16, k: u16) -> (u16, u8) {
    let result = a.wrapping_sub(k);
    let flags = word_signs(result, a & !result & 0x8000 != 0) | u8::from(!a & result & 0x8000 != 0);
    (result, sreg & !(LOGIC | C) | flags)
}

/// C and Z of a product; FMUL and its relatives shift it left first, and C is the bit that drops out.
#[inline]
pub(crate) fn product(sreg: u8, product: u16, fractional: bool) -> (u16, u8) {
    let result = if fractional { product << 1 } else { product };
    (result, sreg & !(C | Z) | (product >> 15) as u8 | u8::from(result == 0) * Z)
}
