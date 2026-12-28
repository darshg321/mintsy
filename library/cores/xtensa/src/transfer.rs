//! The loads and stores of the vector extension, and how they move the address along (TRM version 1.8, tables 1.6-2 and 1.6-3).
//!
//! Addresses are rounded down to the size of the access. Sixteen bytes therefore never cross a page, and either all of them can
//! be reached or none.

use crate::access::Fault;
use crate::cpu::Cpu;
use crate::lanes::{interleave, join16, join32, split16, split32, zip_with};
use crate::pie::{Operands, Place, place};
use crate::vector::{Lane, QACC_H, QACC_L, SAR_BYTE, UA_STATE};
use crate::{Bus, Cycles, Memory};

/// Why an instruction did not happen.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Failure {
    Fault(Fault),
    /// This crate cannot do it.
    Unknown,
}

impl From<Fault> for Failure {
    fn from(fault: Fault) -> Self {
        Self::Fault(fault)
    }
}

/// How the address changes afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    None,
    Bytes(i32),
    /// The immediate operand times this.
    Immediate(u32),
    /// The register `ad`.
    Register,
    /// It does not, but the immediate operand is added for the access.
    Offset,
}

/// What is loaded or stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transfer {
    None,
    /// Sixteen bytes to `qu`.
    Load,
    /// To `qu`, with the four words in reverse order.
    LoadReversed,
    /// To `qu`; SAR_BYTE remembers the low bits of the address.
    LoadUnaligned,
    /// `qu` gets the bytes at an unaligned address, from here and from the last time (UA_STATE).
    LoadStream,
    /// Every 16-bit number twice, to `qu` and `qu1`.
    LoadTwice,
    /// One number of so many bytes to all elements of `qu`.
    Broadcast(u32),
    /// Half of `qu`: the lower one or the upper one.
    LoadHalf(bool),
    /// A word of `qu`, from an address with an index out of `qs`.
    LoadWord,
    LoadAccx,
    /// The user registers from this one on: four, or the fifth one of QACC_H or QACC_L.
    LoadWide(usize),
    LoadTop(usize),
    LoadQacc(Lane),
    /// So many floating point registers.
    LoadFloats(u32),
    Store,
    /// ST.QR names its register `qs`.
    StoreSource,
    StoreHalf(bool),
    StoreWord,
    StoreAccx,
    StoreWide(usize),
    StoreTop(usize),
    StoreFloats(u32),
    /// `qs1` and `qs0` shifted right by SAR_BYTE.
    StoreAligned,
    /// The results of FFT instructions.
    StoreButterfly,
    StoreReversed,
    StoreProduct,
    StoreAms,
}

/// Floating point registers, the lowest first.
const LOADED: [Place; 4] = [place("fu0"), place("fu1"), place("fu2"), place("fu3")];
const STORED: [Place; 4] = [place("fv0"), place("fv1"), place("fv2"), place("fv3")];

/// Take the name of an instruction apart (without `ee.` and `.qup`): what is computed, what is transferred, and the step.
pub(crate) fn parse(name: &str) -> (&str, Transfer, Step) {
    let (rest, step) = match name.rsplit_once('.') {
        Some((rest, "ip")) => (rest, Step::Immediate(16)),
        Some((rest, "xp")) => (rest, Step::Register),
        Some((rest, "incp")) => (rest, Step::Bytes(16)),
        Some((rest, "decp")) => (rest, Step::Bytes(-16)),
        _ => (name, Step::None),
    };
    let by = |size: u32| if step == Step::None || step == Step::Register { step } else { Step::Immediate(size) };
    match rest {
        "ld.qr" => ("", Transfer::Load, Step::Offset),
        "st.qr" => ("", Transfer::StoreSource, Step::Offset),
        "vld.128" => ("", Transfer::Load, step),
        "vst.128" => ("", Transfer::Store, step),
        "vld.l.64" => ("", Transfer::LoadHalf(false), by(8)),
        "vld.h.64" => ("", Transfer::LoadHalf(true), by(8)),
        "vst.l.64" => ("", Transfer::StoreHalf(false), by(8)),
        "vst.h.64" => ("", Transfer::StoreHalf(true), by(8)),
        "vldbc.8" => ("", Transfer::Broadcast(1), by(1)),
        "vldbc.16" => ("", Transfer::Broadcast(2), by(2)),
        "vldbc.32" => ("", Transfer::Broadcast(4), by(4)),
        "vldhbc.16" => ("", Transfer::LoadTwice, step),
        "ld.128.usar" => ("", Transfer::LoadUnaligned, step),
        "ld.accx" => ("", Transfer::LoadAccx, by(8)),
        "st.accx" => ("", Transfer::StoreAccx, by(8)),
        "ld.qacc_h.h.32" => ("", Transfer::LoadTop(QACC_H), by(4)),
        "ld.qacc_l.h.32" => ("", Transfer::LoadTop(QACC_L), by(4)),
        "st.qacc_h.h.32" => ("", Transfer::StoreTop(QACC_H), by(4)),
        "st.qacc_l.h.32" => ("", Transfer::StoreTop(QACC_L), by(4)),
        "ld.qacc_h.l.128" => ("", Transfer::LoadWide(QACC_H), step),
        "ld.qacc_l.l.128" => ("", Transfer::LoadWide(QACC_L), step),
        "st.qacc_h.l.128" => ("", Transfer::StoreWide(QACC_H), step),
        "st.qacc_l.l.128" => ("", Transfer::StoreWide(QACC_L), step),
        "ld.ua_state" => ("", Transfer::LoadWide(UA_STATE), step),
        "st.ua_state" => ("", Transfer::StoreWide(UA_STATE), step),
        "ldqa.s8.128" => ("", Transfer::LoadQacc(Lane::S8), step),
        "ldqa.u8.128" => ("", Transfer::LoadQacc(Lane::U8), step),
        "ldqa.s16.128" => ("", Transfer::LoadQacc(Lane::S16), step),
        "ldqa.u16.128" => ("", Transfer::LoadQacc(Lane::U16), step),
        "ldf.64" => ("", Transfer::LoadFloats(2), by(8)),
        "ldf.128" => ("", Transfer::LoadFloats(4), step),
        "stf.64" => ("", Transfer::StoreFloats(2), by(8)),
        "stf.128" => ("", Transfer::StoreFloats(4), step),
        "ldxq.32" => ("", Transfer::LoadWord, Step::None),
        "stxq.32" => ("", Transfer::StoreWord, Step::None),
        "srcq.128.st" => ("", Transfer::StoreAligned, step),
        "slcxxp.2q" | "srcxxp.2q" => (name, Transfer::None, Step::Register),
        "bitrev" => (name, Transfer::None, Step::Bytes(8)),
        // the computation needs to know that it is this one
        "src.q.ld" => (rest, Transfer::Load, step),
        "fft.r2bf.s16.st" => (rest, Transfer::StoreButterfly, step),
        "fft.vst.r32" => ("", Transfer::StoreReversed, step),
        "fft.cmul.s16.st" => ("", Transfer::StoreProduct, step),
        "fft.ams.s16.st" => (rest, Transfer::StoreAms, step),
        "fft.ams.s16.ld.r32" => ("fft.ams.s16.r32", Transfer::LoadReversed, step),
        "fft.ams.s16.ld.incp.uaup" => ("fft.ams.s16.uaup", Transfer::LoadStream, Step::Bytes(16)),
        _ => match rest.rsplit_once('.') {
            Some((compute, "ld")) => (compute, Transfer::Load, step),
            Some((compute, "st")) => (compute, Transfer::Store, step),
            Some((compute, "ldbc")) => {
                let bytes = if compute.contains("16") { 2 } else { 1 };
                (compute, Transfer::Broadcast(bytes), Step::Bytes(bytes as i32))
            }
            _ => (name, Transfer::None, Step::None),
        },
    }
}

impl Cpu {
    fn register(&self, operands: Operands, place: Place) -> u128 {
        self.vector.q[operands.get(place) as usize & 7]
    }

    /// Do the load, whose result `finish_load` puts away, or the store.
    pub(crate) fn transfer<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        transfer: Transfer,
        operands: Operands,
        offset: u32,
        now: Cycles,
    ) -> Result<u128, Fault> {
        macro_rules! field {
            ($name:literal) => {
                operands.get(const { place($name) })
            };
        }
        let mut address = self.a(field!("as") as u8).wrapping_add(offset);
        if matches!(transfer, Transfer::LoadWord | Transfer::StoreWord) {
            let index = split16(self.register(operands, const { place("qs") }))[field!("sel8") as usize & 7] as u16;
            address = address.wrapping_add(u32::from(index) * 4);
        }
        let (value, words) = match transfer {
            Transfer::None => return Ok(0),
            Transfer::Load | Transfer::LoadReversed | Transfer::LoadUnaligned | Transfer::LoadStream => {
                return self.load_words(mem, bus, address, 4, now);
            }
            Transfer::LoadTwice | Transfer::LoadWide(_) | Transfer::LoadQacc(_) | Transfer::LoadFloats(4) => {
                return self.load_words(mem, bus, address, 4, now);
            }
            Transfer::LoadHalf(_) | Transfer::LoadAccx | Transfer::LoadFloats(_) => {
                return self.load_words(mem, bus, address, 2, now);
            }
            Transfer::LoadWord | Transfer::LoadTop(_) | Transfer::Broadcast(4) => {
                return self.load_words(mem, bus, address, 1, now);
            }
            Transfer::Broadcast(bytes) => {
                let address = address & !(bytes - 1);
                let word = self.load_words(mem, bus, address, 1, now)?;
                return Ok(word >> (8 * (address & 3)));
            }
            Transfer::Store => (self.register(operands, const { place("qv") }), 4),
            Transfer::StoreSource => (self.register(operands, const { place("qs") }), 4),
            Transfer::StoreHalf(false) => (self.register(operands, const { place("qv") }), 2),
            Transfer::StoreHalf(true) => (self.register(operands, const { place("qv") }) >> 64, 2),
            Transfer::StoreWord => (self.register(operands, const { place("qv") }) >> (32 * (field!("sel4") & 3)), 1),
            Transfer::StoreAccx => (self.vector.accx().into(), 2),
            Transfer::StoreWide(first) => (self.vector.wide(first), 4),
            Transfer::StoreTop(first) => (self.vector.user[first + 4].into(), 1),
            Transfer::StoreFloats(count) => {
                let float = |index: usize| u128::from(self.f[operands.get(STORED[index]) as usize & 15]);
                ((0..count as usize).fold(0, |all, index| all | float(index) << (32 * index)), count)
            }
            Transfer::StoreAligned => (
                self.vector
                    .unaligned(self.register(operands, const { place("qs1") }), self.register(operands, const { place("qs0") })),
                4,
            ),
            Transfer::StoreButterfly => {
                let (x, y) = (
                    split16(self.register(operands, const { place("qx") })),
                    split16(self.register(operands, const { place("qy") })),
                );
                let shift = field!("sar4") & 3;
                (join16(zip_with(x, y, |x, y| ((i32::from(x) + i32::from(y)) >> shift) as i16)), 4)
            }
            Transfer::StoreReversed => {
                let halves = split16(self.register(operands, const { place("qv") })).map(|half| half >> (field!("sar2") & 1));
                let mut words = split32(join16(halves));
                words.reverse();
                (join32(words), 4)
            }
            Transfer::StoreProduct => (self.product_to_store(operands), 4),
            Transfer::StoreAms => {
                // the results of the last time, and halved while the numbers would grow too large
                let value = self.register(operands, const { place("qv") }) << 32 | u128::from(self.a(field!("at") as u8));
                let shift = u32::from(field!("sel2") == 0);
                (join16(split16(value).map(|half| half >> shift)), 4)
            }
        };
        self.store_words(mem, bus, address, value, words, now)?;
        Ok(0)
    }

    /// FFT.CMUL.ST: the product, and what `upd4` selects from `qx` and `qv`.
    fn product_to_store(&self, operands: Operands) -> u128 {
        let product = self.fft_product(operands, 3, self.sar & 63);
        let (x, v) =
            (split16(self.register(operands, const { place("qx") })), split16(self.register(operands, const { place("qv") })));
        let shift = operands.get(const { place("sar4") }) & 3;
        let x = x.map(|half| half >> shift);
        let low = match operands.get(const { place("upd4") }) & 3 {
            0 => [v[0], v[1], v[2], v[3], v[4], v[5]],
            1 => [x[0], x[1], x[2], x[3], v[4], v[5]],
            _ => [x[0], x[1], v[4], v[5], x[2], x[3]],
        };
        join16([low[0], low[1], low[2], low[3], low[4], low[5], product[0], product[1]])
    }

    /// Put away what `transfer` has loaded.
    pub(crate) fn finish_load(&mut self, transfer: Transfer, operands: Operands, loaded: u128) {
        macro_rules! field {
            ($name:literal) => {
                operands.get(const { place($name) })
            };
        }
        macro_rules! index {
            ($name:literal) => {
                field!($name) as usize & 7
            };
        }
        let word = |index: usize| (loaded >> (32 * index)) as u32;
        let to = index!("qu");
        match transfer {
            Transfer::Load => self.vector.q[to] = loaded,
            Transfer::LoadReversed => {
                let mut words = split32(loaded);
                words.reverse();
                self.vector.q[to] = join32(words);
            }
            Transfer::LoadUnaligned => {
                self.vector.q[to] = loaded;
                self.vector.user[SAR_BYTE] = self.a(field!("as") as u8) & 15;
            }
            Transfer::LoadStream => {
                self.vector.q[to] = self.vector.unaligned(loaded, self.vector.wide(UA_STATE));
                self.vector.set_wide(UA_STATE, loaded);
            }
            Transfer::LoadTwice => {
                (self.vector.q[to], self.vector.q[index!("qu1")]) = interleave((loaded, loaded), 2);
            }
            Transfer::Broadcast(bytes) => {
                let every = match bytes {
                    1 => u128::MAX / 0xFF,
                    2 => u128::MAX / 0xFFFF,
                    _ => u128::MAX / 0xFFFF_FFFF,
                };
                self.vector.q[to] = (loaded & ((1 << (8 * bytes)) - 1)) * every;
            }
            Transfer::LoadHalf(upper) => {
                let old = self.vector.q[to];
                let low = u128::from(u64::MAX);
                self.vector.q[to] = if upper { old & low | loaded << 64 } else { old & !low | loaded & low };
            }
            Transfer::LoadWord => {
                let mut words = split32(self.vector.q[to]);
                words[index!("sel4") & 3] = loaded as i32;
                self.vector.q[to] = join32(words);
            }
            Transfer::LoadAccx => self.vector.set_accx(loaded as u64),
            Transfer::LoadWide(first) => self.vector.set_wide(first, loaded),
            Transfer::LoadTop(first) => self.vector.user[first + 4] = word(0),
            Transfer::LoadQacc(lane) => self.vector.fill_qacc(loaded, lane),
            Transfer::LoadFloats(count) => {
                for (position, place) in LOADED.iter().enumerate().take(count as usize) {
                    self.f[operands.get(*place) as usize & 15] = word(position);
                }
            }
            _ => {}
        }
    }

    /// Load 1, 2 or 4 words. The address is rounded down to a multiple of that.
    #[inline]
    fn load_words<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        words: u32,
        now: Cycles,
    ) -> Result<u128, Fault> {
        let address = address & !(4 * words - 1);
        if words == 4
            && let Some(value) = mem.load128(address)
        {
            return Ok(value);
        }
        let mut value = 0;
        for index in 0..words {
            value |= u128::from(self.load32(mem, bus, address + 4 * index, now)?) << (32 * index);
        }
        Ok(value)
    }

    #[inline]
    fn store_words<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        value: u128,
        words: u32,
        now: Cycles,
    ) -> Result<(), Fault> {
        let address = address & !(4 * words - 1);
        // all of it or nothing
        self.check_watchpoints(address, 4 * words)?;
        if words == 4 && mem.store128(address, value) {
            return Ok(());
        }
        for index in 0..words {
            self.store32(mem, bus, address + 4 * index, (value >> (32 * index)) as u32, now)?;
        }
        Ok(())
    }
}
