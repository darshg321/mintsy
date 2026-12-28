//! The DSP extension: parallel arithmetic, halfword multiplies and saturating sums. DDI 0403E, A4.4.

use crate::Arch;
use crate::alu::{signed_saturate, unsigned_saturate};
use crate::cpu::Cpu;

/// Bottom and top halfwords, sign extended.
const fn halves(value: u32) -> (i32, i32) {
    (value as i16 as i32, value as i32 >> 16)
}

const fn join(bottom: i32, top: i32) -> u32 {
    bottom as u32 & 0xFFFF | ((top as u32) << 16)
}

impl<A: Arch> Cpu<A> {
    /// `raw` has been checked by the decoder; anything unknown does nothing.
    #[inline(never)]
    pub(crate) fn dsp(&mut self, raw: u32) {
        let (rn, rm) = (self.r[((raw >> 16) & 15) as usize], self.r[(raw & 15) as usize]);
        let rd = ((raw >> 8) & 15) as usize;
        let group = (raw >> 20) & 0xFF;
        let low = (raw >> 4) & 15;
        match (raw >> 24, group & 0xF) {
            (0xF3, 2 | 10) => self.r[rd] = self.saturate_halves(rn, (raw & 15) + u32::from(group & 8 == 0), group & 8 != 0),
            (0xFA, op1) if op1 < 8 => self.r[rd] = extend_halves(raw, rn, rm),
            (0xFA, op1) if low < 8 => self.r[rd] = self.parallel(op1 & 7, low, rn, rm),
            (0xFA, 8) => self.r[rd] = self.saturating_sum(low & 3, rn, rm),
            (0xFA, _) => {
                // SEL: GE bit n picks byte n
                let mask = (0..4).filter(|bit| (self.ge >> bit) & 1 != 0).fold(0, |mask, bit| mask | (0xFF << (bit * 8)));
                self.r[rd] = rn & mask | rm & !mask;
            }
            (0xFB, op1) if op1 < 8 => self.r[rd] = self.multiply_accumulate(raw, op1, low, rn, rm),
            (0xFB, op1) => self.long_accumulate(raw, op1 & 7, low, rn, rm),
            _ => {}
        }
    }

    /// SSAT16, USAT16
    fn saturate_halves(&mut self, value: u32, bits: u32, unsigned: bool) -> u32 {
        let (bottom, top) = halves(value);
        let mut saturate = |half: i32| {
            let (result, saturated) = if unsigned {
                let (result, saturated) = unsigned_saturate(half.into(), bits);
                (result as i32, saturated)
            } else {
                signed_saturate(half.into(), bits)
            };
            self.q |= saturated;
            result
        };
        let (bottom, top) = (saturate(bottom), saturate(top));
        join(bottom, top)
    }

    /// QADD, QDADD, QSUB, QDSUB: Rm op Rn, with Rn doubled for the D forms.
    fn saturating_sum(&mut self, operation: u32, rn: u32, rm: u32) -> u32 {
        let mut n = i64::from(rn as i32);
        if operation & 1 != 0 {
            let (doubled, saturated) = signed_saturate(n * 2, 32);
            self.q |= saturated;
            n = doubled.into();
        }
        let m = i64::from(rm as i32);
        let (result, saturated) = signed_saturate(if operation & 2 == 0 { m + n } else { m - n }, 32);
        self.q |= saturated;
        result as u32
    }

    /// SADD8 to UHSUB16: `operation` selects lanes and signs, `mode` signedness and what happens on overflow.
    fn parallel(&mut self, operation: u32, mode: u32, rn: u32, rm: u32) -> u32 {
        let unsigned = mode & 4 != 0;
        let bytes = matches!(operation, 0 | 4);
        let (lanes, width) = if bytes { (4, 8) } else { (2, 16) };
        let lane = |value: u32, index: u32| {
            let raw = (value >> (index * width)) & (0xFFFF >> (16 - width));
            if unsigned { raw as i32 } else { ((raw << (32 - width)) as i32) >> (32 - width) }
        };
        let (mut result, mut ge) = (0, 0);
        for index in 0..lanes {
            // ASX and SAX exchange the halfwords of Rm; the top lane adds in ASX, the bottom one in SAX.
            let (exchange, subtract) = match operation {
                4 | 5 => (false, true),
                2 => (true, index == 0),
                6 => (true, index == 1),
                _ => (false, false),
            };
            let a = lane(rn, index);
            let b = lane(rm, if exchange { 1 - index } else { index });
            let exact = if subtract { a - b } else { a + b };
            let value = match mode & 3 {
                1 if unsigned => exact.clamp(0, (1 << width) - 1),
                1 => exact.clamp(-(1 << (width - 1)), (1 << (width - 1)) - 1),
                2 => exact >> 1,
                _ => exact,
            };
            result |= (value as u32 & (0xFFFF >> (16 - width))) << (index * width);
            // GE: the result is not negative, or for unsigned sums, that there was a carry
            let at_least = if unsigned && !subtract { exact >= 1 << width } else { exact >= 0 };
            if at_least {
                ge |= if bytes { 1 << index } else { 3 << (index * 2) };
            }
        }
        if mode & 3 == 0 {
            self.ge = ge;
        }
        result
    }

    /// The 32-bit multiplies other than MUL, MLA and MLS.
    fn multiply_accumulate(&mut self, raw: u32, op1: u32, low: u32, rn: u32, rm: u32) -> u32 {
        let accumulate = (raw >> 12) & 15 != 15;
        let ra = if accumulate { self.r[((raw >> 12) & 15) as usize] } else { 0 };
        let addend = i64::from(ra as i32);
        let (n, m) = (i64::from(rn as i32), i64::from(rm as i32));
        let (n_low, n_high) = halves(rn);
        let (m_low, m_high) = halves(rm);
        let pick = |high: bool, (bottom, top): (i32, i32)| i64::from(if high { top } else { bottom });
        let flag = low & 1 != 0;
        let sum = match op1 {
            // SMLABB and friends, SMULBB and friends
            1 => pick(low & 2 != 0, (n_low, n_high)) * pick(flag, (m_low, m_high)) + addend,
            // SMLAD, SMUAD, SMLSD, SMUSD; X exchanges the halfwords of Rm
            2 | 4 => {
                let first = i64::from(n_low) * pick(flag, (m_low, m_high));
                let second = i64::from(n_high) * pick(!flag, (m_low, m_high));
                first + if op1 == 2 { second } else { -second } + addend
            }
            // SMLAWB, SMLAWT, SMULWB, SMULWT
            3 => ((n * pick(flag, (m_low, m_high))) >> 16) + addend,
            // SMMLA, SMMUL, SMMLS; R rounds
            5 | 6 => {
                let product = if op1 == 5 { n * m } else { (n * m).wrapping_neg() };
                let round = if flag { 0x8000_0000 } else { 0 };
                return ((addend << 32).wrapping_add(product).wrapping_add(round) >> 32) as u32;
            }
            // USADA8, USAD8
            _ => {
                let bytes = rn.to_le_bytes().into_iter().zip(rm.to_le_bytes());
                return bytes.fold(ra, |sum, (a, b)| sum.wrapping_add(a.abs_diff(b).into()));
            }
        };
        self.q |= i64::from(sum as i32) != sum;
        sum as u32
    }

    /// SMLALBB and friends, SMLALD, SMLSLD, UMAAL
    fn long_accumulate(&mut self, raw: u32, op1: u32, low: u32, rn: u32, rm: u32) {
        let (rd_low, rd_high) = (((raw >> 12) & 15) as usize, ((raw >> 8) & 15) as usize);
        let accumulator = (u64::from(self.r[rd_high]) << 32) | u64::from(self.r[rd_low]);
        let (n_low, n_high) = halves(rn);
        let (m_low, m_high) = halves(rm);
        let flag = low & 1 != 0;
        let result = if op1 == 6 {
            u64::from(rn) * u64::from(rm) + u64::from(self.r[rd_low]) + u64::from(self.r[rd_high])
        } else {
            let (straight, crossed) = if flag { (m_high, m_low) } else { (m_low, m_high) };
            let product = if low < 12 {
                i64::from(if low & 2 != 0 { n_high } else { n_low }) * i64::from(straight)
            } else {
                let (first, second) = (i64::from(n_low) * i64::from(straight), i64::from(n_high) * i64::from(crossed));
                if op1 == 4 { first + second } else { first - second }
            };
            accumulator.wrapping_add(product as u64)
        };
        self.r[rd_low] = result as u32;
        self.r[rd_high] = (result >> 32) as u32;
    }
}

/// SXTB16, UXTB16 and the forms that add Rn. The halfword ones have kinds of their own.
fn extend_halves(raw: u32, rn: u32, rm: u32) -> u32 {
    let rotated = rm.rotate_right(((raw >> 4) & 3) * 8);
    let unsigned = (raw >> 20) & 1 == 1;
    let extend = |byte: u32| if unsigned { (byte & 0xFF) as i32 } else { i32::from(byte as i8) };
    let (bottom, top) = if (raw >> 16) & 15 == 15 { (0, 0) } else { halves(rn) };
    join(bottom.wrapping_add(extend(rotated)), top.wrapping_add(extend(rotated >> 16)))
}
