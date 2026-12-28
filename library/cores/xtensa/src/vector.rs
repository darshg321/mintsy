//! What the instructions of the vector extension do (TRM version 1.8, sections 1.5 and 1.8).
//!
//! Most of them do two things at once: compute something, and load or store a register and move the address along. So
//! each is taken apart into a computation (here), a transfer and a step of the address (`transfer`). All read their
//! operands before anything is written, as a pipeline does, and a load or store that fails changes nothing.

use std::sync::LazyLock;

use crate::cpu::Cpu;
use crate::lanes::{interleave, join8, join16, join32, separate, split8, split16, split32, zip_with};
use crate::op::Op;
use crate::pie::{Operands, place};
use crate::pie_table::TABLE;
use crate::transfer::{Failure, Step, Transfer};
use crate::{Bus, Cycles, Memory, sr};

/// Numbers of the user registers in `Registers::user`: ACCX, QACC_H, QACC_L and UA_STATE have several.
pub(crate) const ACCX: usize = 0;
pub(crate) const QACC_H: usize = 2;
pub(crate) const QACC_L: usize = 7;
pub(crate) const SAR_BYTE: usize = 13;
const FFT_BIT_WIDTH: usize = 14;
pub(crate) const UA_STATE: usize = 15;

#[derive(Debug, Clone, Default)]
pub(crate) struct Registers {
    pub q: [u128; 8],
    pub user: [u32; 19],
}

impl Registers {
    pub fn read(&self, number: u8) -> u32 {
        self.user.get(usize::from(number)).copied().unwrap_or(0)
    }

    pub fn write(&mut self, number: u8, value: u32) {
        let mask = match usize::from(number) {
            1 => 0xFF,
            SAR_BYTE | FFT_BIT_WIDTH => 15,
            _ => u32::MAX,
        };
        if let Some(register) = self.user.get_mut(usize::from(number)) {
            *register = value & mask;
        }
    }

    /// Four user registers as one number.
    pub fn wide(&self, first: usize) -> u128 {
        (0..4).fold(0, |value, index| value | u128::from(self.user[first + index]) << (32 * index))
    }

    pub fn set_wide(&mut self, first: usize, value: u128) {
        for index in 0..4 {
            self.user[first + index] = (value >> (32 * index)) as u32;
        }
    }

    /// The accumulator ACCX, 40 bits.
    pub fn accx(&self) -> u64 {
        u64::from(self.user[ACCX]) | u64::from(self.user[ACCX + 1]) << 32
    }

    pub fn set_accx(&mut self, value: u64) {
        self.user[ACCX] = value as u32;
        self.user[ACCX + 1] = (value >> 32) as u32 & 0xFF;
    }

    /// QACC_L and QACC_H as eight times 40 bits. For bytes each of these holds two numbers of 20 bits.
    fn qacc(&self) -> [u64; 8] {
        let mut parts = [0; 8];
        for (half, first) in parts.as_chunks_mut::<4>().0.iter_mut().zip([QACC_L, QACC_H]) {
            let word = |index: usize| u64::from(self.user[first + index]);
            half[0] = word(0) | (word(1) & 0xFF) << 32;
            half[1] = word(1) >> 8 | (word(2) & 0xFFFF) << 24;
            half[2] = word(2) >> 16 | (word(3) & 0xFF_FFFF) << 16;
            half[3] = word(3) >> 24 | word(4) << 8;
        }
        parts
    }

    /// Only the low 40 bits of each part count.
    fn set_qacc(&mut self, parts: [u64; 8]) {
        for (half, first) in parts.as_chunks::<4>().0.iter().zip([QACC_L, QACC_H]) {
            let part = |index: usize| half[index] & PART;
            self.user[first] = part(0) as u32;
            self.user[first + 1] = (part(0) >> 32 | part(1) << 8) as u32;
            self.user[first + 2] = (part(1) >> 24 | part(2) << 16) as u32;
            self.user[first + 3] = (part(2) >> 16 | part(3) << 24) as u32;
            self.user[first + 4] = (part(3) >> 8) as u32;
        }
    }

    /// Fill QACC with the numbers in a register, made wider.
    pub fn fill_qacc(&mut self, q: u128, lane: Lane) {
        self.set_qacc(match lane {
            Lane::S8 => pairs(split8(q).map(i64::from)),
            Lane::U8 => pairs(split8(q).map(|byte| i64::from(byte as u8))),
            Lane::S16 => split16(q).map(|half| half as u64),
            Lane::U16 => split16(q).map(|half| u64::from(half as u16)),
        });
    }

    /// The two registers `qs1` and `qs0` as one number, shifted right by SAR_BYTE bytes: data from an unaligned address.
    pub fn unaligned(&self, high: u128, low: u128) -> u128 {
        shift_right(high, low, self.user[SAR_BYTE] & 15).1
    }
}

const PART: u64 = (1 << 40) - 1;

/// Sixteen numbers of 20 bits as the parts of `Registers::qacc`.
fn pairs(values: [i64; 16]) -> [u64; 8] {
    std::array::from_fn(|index| values[2 * index] as u64 & 0xF_FFFF | (values[2 * index + 1] as u64 & 0xF_FFFF) << 20)
}

/// `value` has `bits` bits.
const fn sign_extend(value: u64, bits: u32) -> i64 {
    (value << (64 - bits)) as i64 >> (64 - bits)
}

/// Shift 32 bytes right by up to 16 of them, filling with zeros.
fn shift_right(high: u128, low: u128, bytes: u32) -> (u128, u128) {
    match bytes * 8 {
        0 => (high, low),
        128.. => (0, high),
        bits => (high >> bits, high << (128 - bits) | low >> bits),
    }
}

fn shift_left(high: u128, low: u128, bytes: u32) -> (u128, u128) {
    match bytes * 8 {
        0 => (high, low),
        128.. => (low, 0),
        bits => (high << bits | low >> (128 - bits), low << bits),
    }
}

/// What the elements of a register are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    S8,
    U8,
    S16,
    U16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Size {
    Byte,
    Half,
    Word,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compute {
    Nothing,
    And,
    Or,
    Xor,
    Not,
    Zero,
    Move,
    Add(Size),
    Subtract(Size),
    Max(Size),
    Min(Size),
    Equal(Size),
    Greater(Size),
    Less(Size),
    Multiply(Lane),
    ComplexMultiply,
    /// Add all products to ACCX.
    Accx(Lane),
    /// Add each product to its part of QACC.
    Qacc(Lane),
    /// The same, with one element of the second register for all.
    QaccOne(Lane),
    ZeroAccx,
    ZeroQacc,
    FillQacc(Lane),
    /// Shift ACCX or QACC right, and take it out with saturation.
    ShiftAccx,
    ShiftQacc(Size),
    ToCore,
    FromCore,
    ShiftWordsLeft,
    ShiftWordsRight,
    Prelu(Size),
    Relu(Size),
    Zip(Size),
    Unzip(Size),
    /// Shifts of two registers by bytes: immediate, or by a core register that is then increased.
    ShiftPairLeft,
    ShiftPairLeftStep,
    ShiftPairRight,
    ShiftPairRightStep,
    /// Shift two registers by SAR_BYTE: the result goes to `qa`, and with `Up` the second register becomes the first.
    Align,
    AlignUp,
    /// The same into the first of them.
    AlignInPlace,
    BitReverse,
    Butterfly,
    ButterflyStore,
    FftMultiply,
    /// FFT.AMS on the complex number at this position.
    FftAms(usize),
    FftAmsStore,
    SetGpio,
    ClearGpio,
    WriteGpio,
    ReadGpio,
}

/// An instruction, taken apart.
#[derive(Debug)]
struct Action {
    compute: Compute,
    /// Afterwards, shift `qs1` and `qs0` right by SAR_BYTE into `qs0` (`.qup`).
    align: bool,
    transfer: Transfer,
    step: Step,
}

static ACTIONS: LazyLock<Vec<Option<Action>>> = LazyLock::new(|| TABLE.iter().map(|row| parse(row.name)).collect());

fn lane(name: &str) -> Option<Lane> {
    Some(match name {
        "s8" => Lane::S8,
        "u8" => Lane::U8,
        "s16" => Lane::S16,
        "u16" => Lane::U16,
        _ => return None,
    })
}

fn size(name: &str) -> Option<Size> {
    Some(match name {
        "s8" | "8" => Size::Byte,
        "s16" | "16" => Size::Half,
        "s32" | "32" => Size::Word,
        _ => return None,
    })
}

fn parse(name: &str) -> Option<Action> {
    let name = name.strip_prefix("ee.").unwrap_or(name);
    let (rest, align) = match name.strip_suffix(".qup") {
        Some(rest) if rest != "src.q" => (rest, true),
        _ => (name, false),
    };
    let (rest, transfer, step) = crate::transfer::parse(rest);
    Some(Action { compute: parse_compute(rest)?, align, transfer, step })
}

/// `name` is without the part that says what is loaded or stored.
fn parse_compute(name: &str) -> Option<Compute> {
    let (first, rest) = name.split_once('.').unwrap_or((name, ""));
    let (second, third) = rest.split_once('.').unwrap_or((rest, ""));
    Some(match (first, second, third) {
        ("", ..) => Compute::Nothing,
        ("andq", ..) => Compute::And,
        ("orq", ..) => Compute::Or,
        ("xorq", ..) => Compute::Xor,
        ("notq", ..) => Compute::Not,
        ("mv", ..) => Compute::Move,
        ("zero", "q", _) => Compute::Zero,
        ("zero", "accx", _) => Compute::ZeroAccx,
        ("zero", ..) => Compute::ZeroQacc,
        ("vadds", bits, _) => Compute::Add(size(bits)?),
        ("vsubs", bits, _) => Compute::Subtract(size(bits)?),
        ("vmax", bits, _) => Compute::Max(size(bits)?),
        ("vmin", bits, _) => Compute::Min(size(bits)?),
        ("vcmp", "eq", bits) => Compute::Equal(size(bits)?),
        ("vcmp", "gt", bits) => Compute::Greater(size(bits)?),
        ("vcmp", "lt", bits) => Compute::Less(size(bits)?),
        ("vmul", kind, _) => Compute::Multiply(lane(kind)?),
        ("cmul", ..) => Compute::ComplexMultiply,
        ("vmulas", kind, "accx") => Compute::Accx(lane(kind)?),
        ("vmulas", kind, "qacc") => Compute::Qacc(lane(kind)?),
        ("vsmulas", kind, "qacc") => Compute::QaccOne(lane(kind)?),
        ("mov", kind, "qacc") => Compute::FillQacc(lane(kind)?),
        ("srs", ..) => Compute::ShiftAccx,
        ("srcmb", bits, _) => Compute::ShiftQacc(size(bits)?),
        ("movi", "32", "a") => Compute::ToCore,
        ("movi", "32", "q") => Compute::FromCore,
        ("vsl", ..) => Compute::ShiftWordsLeft,
        ("vsr", ..) => Compute::ShiftWordsRight,
        ("vprelu", bits, _) => Compute::Prelu(size(bits)?),
        ("vrelu", bits, _) => Compute::Relu(size(bits)?),
        ("vzip", bits, _) => Compute::Zip(size(bits)?),
        ("vunzip", bits, _) => Compute::Unzip(size(bits)?),
        ("slci", ..) => Compute::ShiftPairLeft,
        ("slcxxp", ..) => Compute::ShiftPairLeftStep,
        ("srci", ..) => Compute::ShiftPairRight,
        ("srcxxp", ..) => Compute::ShiftPairRightStep,
        ("src", "q", "") => Compute::Align,
        ("src", "q", "qup") => Compute::AlignUp,
        ("src", "q", "ld") => Compute::AlignInPlace,
        ("bitrev", ..) => Compute::BitReverse,
        ("fft", "r2bf", "s16") => Compute::Butterfly,
        ("fft", "r2bf", _) => Compute::ButterflyStore,
        ("fft", "cmul", _) => Compute::FftMultiply,
        ("fft", "ams", "s16.uaup") => Compute::FftAms(0),
        ("fft", "ams", "s16") => Compute::FftAms(1),
        ("fft", "ams", "s16.r32") => Compute::FftAms(2),
        ("fft", "ams", _) => Compute::FftAmsStore,
        ("set_bit_gpio_out", ..) => Compute::SetGpio,
        ("clr_bit_gpio_out", ..) => Compute::ClearGpio,
        ("wr_mask_gpio_out", ..) => Compute::WriteGpio,
        ("get_gpio_in", ..) => Compute::ReadGpio,
        _ => return None,
    })
}

/// Do the same with each pair of elements, whatever their size.
macro_rules! each {
    ($size:expr, $x:expr, $y:expr, $f:expr) => {
        match $size {
            Size::Byte => join8(zip_with(split8($x), split8($y), $f)),
            Size::Half => join16(zip_with(split16($x), split16($y), $f)),
            Size::Word => join32(zip_with(split32($x), split32($y), $f)),
        }
    };
}

/// Halves of a complex product, `x * y` or `conj(x) * y`, before the shift.
fn complex(x: [i16; 2], y: [i32; 2], conjugate: bool) -> (i64, i64) {
    let product = |a: i16, b: i32| i64::from(a) * i64::from(b);
    let (real, imaginary) = (product(x[0], y[0]), product(x[1], y[1]));
    if conjugate {
        (real + imaginary, product(x[0], y[1]) - product(x[1], y[0]))
    } else {
        (real - imaginary, product(x[0], y[1]) + product(x[1], y[0]))
    }
}

/// The two results that FFT.AMS computes from the complex numbers `x`, `y` and `m`.
fn add_multiply_subtract(x: [i16; 2], y: [i16; 2], m: [i16; 2], conjugate: bool, sar: u32) -> ([i16; 2], [i16; 2]) {
    let sum = [x[0].wrapping_add(y[0]), x[1].wrapping_sub(y[1])];
    // these two keep all their bits: only `temp0` to `temp3` have 16
    let turned = [i32::from(x[0]) - i32::from(y[0]), i32::from(x[1]) + i32::from(y[1])];
    let (real, imaginary) = complex(m, turned, conjugate);
    let product = [(real >> sar) as i16, (imaginary >> sar) as i16];
    (zip_with(sum, product, i16::wrapping_add), [sum[0].wrapping_sub(product[0]), product[1].wrapping_sub(sum[1])])
}

/// Element `index` counted in complex numbers.
fn number(lanes: [i16; 8], index: usize) -> [i16; 2] {
    [lanes[2 * index % 8], lanes[(2 * index + 1) % 8]]
}

impl Cpu {
    pub(crate) fn set_gpio_out<B: Bus>(&mut self, bus: &mut B, value: u8, now: Cycles) {
        self.vector.write(sr::GPIO_OUT, value.into());
        bus.gpio_out(self.core(), value, now);
    }

    #[inline(never)]
    pub(crate) fn vector_op<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, op: Op, now: Cycles) -> Result<(), Failure> {
        self.poll.spoilt = true;
        let Some(Some(action)) = ACTIONS.get(usize::from(op.a)) else { return Err(Failure::Unknown) };
        let operands = Operands::of(op);
        macro_rules! field {
            ($name:literal) => {
                operands.get(const { place($name) })
            };
        }
        // before anything changes
        let offset = if action.step == Step::Offset { field!("imm16").wrapping_mul(16) } else { 0 };
        let loaded = self.transfer(mem, bus, action.transfer, operands, offset, now)?;
        let step = match action.step {
            Step::None | Step::Offset => None,
            Step::Bytes(bytes) => Some(bytes as u32),
            Step::Immediate(size) => Some(field!("imm16").wrapping_mul(size)),
            Step::Register => Some(self.a(field!("ad") as u8)),
        };
        let base = field!("as") as u8;
        let next = step.map(|step| self.a(base).wrapping_add(step));
        let aligned = action.align.then(|| {
            let (low, high) = (self.vector.q[field!("qs0") as usize & 7], self.vector.q[field!("qs1") as usize & 7]);
            self.vector.unaligned(high, low)
        });
        self.compute(bus, action.compute, operands, now);
        if let Some(value) = aligned {
            self.vector.q[field!("qs0") as usize & 7] = value;
        }
        self.finish_load(action.transfer, operands, loaded);
        if let Some(next) = next {
            self.set_a(base, next);
        }
        Ok(())
    }

    #[allow(clippy::redundant_closure_for_method_calls)] // in `each`, one closure stands for three types
    fn compute<B: Bus>(&mut self, bus: &mut B, compute: Compute, operands: Operands, now: Cycles) {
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
        macro_rules! q {
            ($name:literal) => {
                self.vector.q[index!($name)]
            };
        }
        let sar = self.sar & 63;
        // results go to `qa`; `qz` has the same place
        let result = match compute {
            Compute::Nothing => return,
            Compute::And => q!("qx") & q!("qy"),
            Compute::Or => q!("qx") | q!("qy"),
            Compute::Xor => q!("qx") ^ q!("qy"),
            Compute::Not => !q!("qx"),
            Compute::Zero => 0,
            Compute::Move => {
                self.vector.q[index!("qu")] = q!("qs");
                return;
            }
            Compute::Add(size) => each!(size, q!("qx"), q!("qy"), |x, y| x.saturating_add(y)),
            Compute::Subtract(size) => each!(size, q!("qx"), q!("qy"), |x, y| x.saturating_sub(y)),
            Compute::Max(size) => each!(size, q!("qx"), q!("qy"), |x, y| x.max(y)),
            Compute::Min(size) => each!(size, q!("qx"), q!("qy"), |x, y| x.min(y)),
            Compute::Equal(size) => each!(size, q!("qx"), q!("qy"), |x, y| if x == y { -1 } else { 0 }),
            Compute::Greater(size) => each!(size, q!("qx"), q!("qy"), |x, y| if x > y { -1 } else { 0 }),
            Compute::Less(size) => each!(size, q!("qx"), q!("qy"), |x, y| if x < y { -1 } else { 0 }),
            Compute::Multiply(lane) => multiply(lane, q!("qx"), q!("qy"), sar),
            Compute::ComplexMultiply => {
                let (x, y, select) = (split16(q!("qx")), split16(q!("qy")), field!("sel4"));
                let mut z = split16(q!("qz"));
                let first = 2 * (select as usize & 1);
                for at in [first, first + 1] {
                    let (real, imaginary) = complex(number(x, at), number(y, at).map(i32::from), select & 2 != 0);
                    (z[2 * at], z[2 * at + 1]) = ((real >> sar) as i16, (imaginary >> sar) as i16);
                }
                join16(z)
            }
            Compute::Accx(lane) => {
                let sum = dot_product(lane, q!("qx"), q!("qy"));
                let accx = self.vector.accx();
                self.vector.set_accx(match lane {
                    Lane::S8 | Lane::S16 => (sign_extend(accx, 40) + sum).clamp(-(1 << 39), (1 << 39) - 1) as u64,
                    Lane::U8 | Lane::U16 => (accx + sum as u64).min(PART),
                });
                return;
            }
            Compute::Qacc(lane) => {
                self.accumulate(lane, q!("qx"), q!("qy"));
                return;
            }
            Compute::QaccOne(lane) => {
                let y = if lane == Lane::S8 {
                    join8([split8(q!("qy"))[field!("sel16") as usize & 15]; 16])
                } else {
                    join16([split16(q!("qy"))[index!("sel8")]; 8])
                };
                self.accumulate(lane, q!("qx"), y);
                return;
            }
            Compute::ZeroAccx => {
                self.vector.set_accx(0);
                return;
            }
            Compute::ZeroQacc => {
                self.vector.set_qacc([0; 8]);
                return;
            }
            Compute::FillQacc(lane) => {
                self.vector.fill_qacc(q!("qs"), lane);
                return;
            }
            Compute::ShiftAccx => {
                let shifted = sign_extend(self.vector.accx(), 40) >> (self.a(field!("as") as u8) & 63);
                self.vector.set_accx(shifted as u64);
                self.set_a(field!("au") as u8, shifted.clamp(i32::MIN.into(), i32::MAX.into()) as u32);
                return;
            }
            Compute::ShiftQacc(size) => {
                self.vector.q[index!("qu")] = self.shift_qacc(size, self.a(field!("as") as u8));
                return;
            }
            Compute::ToCore => {
                self.set_a(field!("au") as u8, split32(q!("qs"))[index!("sel4") & 3] as u32);
                return;
            }
            Compute::FromCore => {
                let mut words = split32(q!("qu"));
                words[index!("sel4") & 3] = self.a(field!("as") as u8) as i32;
                self.vector.q[index!("qu")] = join32(words);
                return;
            }
            Compute::ShiftWordsLeft => join32(split32(q!("qs")).map(|word| (i64::from(word) << sar) as i32)),
            Compute::ShiftWordsRight => join32(split32(q!("qs")).map(|word| (i64::from(word) >> sar) as i32)),
            Compute::Prelu(size) => leaky(size, q!("qx"), q!("qy"), self.a(field!("ay") as u8)),
            Compute::Relu(size) => {
                // its operands are `ax` and `ay`; the first is in the place of the address
                let factor = self.a(field!("as") as u8);
                let y = if size == Size::Byte { join8([factor as i8; 16]) } else { join16([factor as i16; 8]) };
                self.vector.q[index!("qs")] = leaky(size, q!("qs"), y, self.a(field!("ay") as u8));
                return;
            }
            Compute::Zip(size) | Compute::Unzip(size) => {
                let bytes = [1, 2, 4][size as usize];
                let pair = (q!("qs0"), q!("qs1"));
                let (low, high) =
                    if matches!(compute, Compute::Zip(_)) { interleave(pair, bytes) } else { separate(pair, bytes) };
                self.set_pair(operands, high, low);
                return;
            }
            Compute::ShiftPairLeft => {
                let (high, low) = shift_left(q!("qs1"), q!("qs0"), field!("sar16") + 1);
                self.set_pair(operands, high, low);
                return;
            }
            Compute::ShiftPairRight => {
                let (high, low) = shift_right(q!("qs1"), q!("qs0"), field!("sar16") + 1);
                self.set_pair(operands, high, low);
                return;
            }
            Compute::ShiftPairLeftStep | Compute::ShiftPairRightStep => {
                let bytes = (self.a(field!("as") as u8) & 15) + 1;
                let shift = if compute == Compute::ShiftPairLeftStep { shift_left } else { shift_right };
                let (high, low) = shift(q!("qs1"), q!("qs0"), bytes);
                self.set_pair(operands, high, low);
                return;
            }
            Compute::Align => self.vector.unaligned(q!("qs1"), q!("qs0")),
            Compute::AlignUp => {
                let (high, low) = (q!("qs1"), q!("qs0"));
                self.vector.q[index!("qs0")] = high;
                self.vector.unaligned(high, low)
            }
            Compute::AlignInPlace => {
                self.vector.q[index!("qs0")] = self.vector.unaligned(q!("qs1"), q!("qs0"));
                return;
            }
            Compute::BitReverse => {
                let (width, start) = (self.vector.user[FFT_BIT_WIDTH], self.a(field!("as") as u8));
                join16(std::array::from_fn(|lane| bit_reversed(start, lane as u32, width)))
            }
            Compute::Butterfly => {
                let (x, y) = (split32(q!("qx")), split32(q!("qy")));
                let [a, b] = if field!("sel2") == 0 {
                    [[x[0], x[1], y[0], y[1]], [x[2], x[3], y[2], y[3]]]
                } else {
                    [[x[0], x[2], y[0], y[2]], [x[1], x[3], y[1], y[3]]]
                };
                let (a, b) = (split16(join32(a)), split16(join32(b)));
                let (sum, difference) = (zip_with(a, b, i16::wrapping_add), zip_with(a, b, i16::wrapping_sub));
                let half = |first: usize| {
                    join16(std::array::from_fn(|lane| if lane < 4 { sum[first + lane] } else { difference[first + lane - 4] }))
                };
                self.vector.q[index!("qa1")] = half(4);
                half(0)
            }
            Compute::ButterflyStore => each!(Size::Half, q!("qx"), q!("qy"), |x, y| x.wrapping_sub(y)),
            Compute::FftMultiply => {
                let select = field!("sel8");
                let mut z = split16(q!("qz"));
                let at = select as usize / 2;
                let product = self.fft_product(operands, at, sar);
                (z[2 * at % 8], z[(2 * at + 1) % 8]) = (product[0], product[1]);
                join16(z)
            }
            Compute::FftAms(at) => {
                let [x, y, m] = [q!("qx"), q!("qy"), q!("qm")].map(|q| number(split16(q), at));
                let (first, second) = add_multiply_subtract(x, y, m, field!("sel2") != 0, sar);
                let mut other = split16(q!("qz1"));
                other[2 * at..2 * at + 2].copy_from_slice(&second);
                self.vector.q[index!("qz1")] = join16(other);
                let mut z = split16(q!("qz"));
                z[2 * at..2 * at + 2].copy_from_slice(&first);
                join16(z)
            }
            Compute::FftAmsStore => {
                let [x, y, m] = [q!("qx"), q!("qy"), q!("qm")].map(|q| number(split16(q), 3));
                let (first, second) = add_multiply_subtract(x, y, m, field!("sel2") != 0, sar);
                let mut other = split16(q!("qz1"));
                other[6..].copy_from_slice(&second);
                self.vector.q[index!("qz1")] = join16(other);
                self.set_a(field!("at") as u8, u32::from(first[1] as u16) << 16 | u32::from(first[0] as u16));
                return;
            }
            Compute::SetGpio | Compute::ClearGpio | Compute::WriteGpio => {
                let (old, bits) = (self.vector.read(sr::GPIO_OUT), field!("imm256"));
                let value = match compute {
                    Compute::SetGpio => old | bits,
                    Compute::ClearGpio => old & !bits,
                    _ => {
                        let mask = self.a(field!("ax") as u8);
                        old & !mask | self.a(field!("as") as u8) & mask
                    }
                };
                self.set_gpio_out(bus, value as u8, now);
                return;
            }
            Compute::ReadGpio => {
                let value = bus.gpio_in(self.core(), now);
                self.set_a(field!("au") as u8, value.into());
                return;
            }
        };
        self.vector.q[index!("qa")] = result;
    }

    fn set_pair(&mut self, operands: Operands, high: u128, low: u128) {
        self.vector.q[operands.get(const { place("qs1") }) as usize & 7] = high;
        self.vector.q[operands.get(const { place("qs0") }) as usize & 7] = low;
    }

    /// The product of FFT.CMUL, of the complex numbers at position `at`. Its even variants multiply by a conjugate.
    pub(crate) fn fft_product(&self, operands: Operands, at: usize, sar: u32) -> [i16; 2] {
        let [x, y] = const { [place("qx"), place("qy")] }.map(|at| self.vector.q[operands.get(at) as usize & 7]);
        let (x, y) = (number(split16(x), at), number(split16(y), at));
        let (real, imaginary) = complex(y, x.map(i32::from), operands.get(const { place("sel8") }) & 1 == 0);
        [(real >> sar) as i16, (imaginary >> sar) as i16]
    }

    /// Add the products to QACC, each part of which stays at its limit when it is reached.
    #[inline(always)]
    fn accumulate(&mut self, lane: Lane, x: u128, y: u128) {
        let mut parts = self.vector.qacc();
        match lane {
            Lane::S8 => {
                let (x, y) = (split8(x), split8(y));
                for (index, part) in parts.iter_mut().enumerate() {
                    let sum = |old: u64, index: usize| {
                        let product = i64::from(i32::from(x[index]) * i32::from(y[index]));
                        (sign_extend(old & 0xF_FFFF, 20) + product).clamp(-(1 << 19), (1 << 19) - 1) as u64 & 0xF_FFFF
                    };
                    *part = sum(*part, 2 * index) | sum(*part >> 20, 2 * index + 1) << 20;
                }
            }
            Lane::U8 => {
                let (x, y) = (split8(x), split8(y));
                for (index, part) in parts.iter_mut().enumerate() {
                    let sum = |old: u64, index: usize| {
                        ((old & 0xF_FFFF) + u64::from(x[index] as u8) * u64::from(y[index] as u8)).min(0xF_FFFF)
                    };
                    *part = sum(*part, 2 * index) | sum(*part >> 20, 2 * index + 1) << 20;
                }
            }
            Lane::S16 => {
                for (part, product) in parts.iter_mut().zip(zip_with(split16(x), split16(y), |x, y| i32::from(x) * i32::from(y)))
                {
                    *part = (sign_extend(*part, 40) + i64::from(product)).clamp(-(1 << 39), (1 << 39) - 1) as u64;
                }
            }
            Lane::U16 => {
                let (x, y) = (split16(x), split16(y));
                for (index, part) in parts.iter_mut().enumerate() {
                    *part = (*part + u64::from(x[index] as u16) * u64::from(y[index] as u16)).min(PART);
                }
            }
        }
        self.vector.set_qacc(parts);
    }

    /// SRCMB: shift every part of QACC right, and return them with saturation.
    fn shift_qacc(&mut self, size: Size, amount: u32) -> u128 {
        let parts = self.vector.qacc();
        if size == Size::Byte {
            let shifted: [i64; 16] =
                std::array::from_fn(|index| sign_extend(parts[index / 2] >> (20 * (index % 2)) & 0xF_FFFF, 20) >> (amount & 31));
            self.vector.set_qacc(pairs(shifted));
            join8(shifted.map(|value| value.clamp(i8::MIN.into(), i8::MAX.into()) as i8))
        } else {
            let shifted = parts.map(|part| sign_extend(part, 40) >> (amount & 63));
            self.vector.set_qacc(shifted.map(|value| value as u64));
            join16(shifted.map(|value| value.clamp(i16::MIN.into(), i16::MAX.into()) as i16))
        }
    }
}

fn multiply(lane: Lane, x: u128, y: u128, sar: u32) -> u128 {
    // a product has 32 bits at most, and a shift by 31 leaves nothing but the sign
    let (signed, unsigned) = (sar.min(31), |product: u32| (u64::from(product) >> sar) as u32);
    match lane {
        Lane::S8 => join8(zip_with(split8(x), split8(y), |x, y| (i32::from(x) * i32::from(y) >> signed) as i8)),
        Lane::U8 => join8(zip_with(split8(x), split8(y), |x, y| unsigned(u32::from(x as u8) * u32::from(y as u8)) as i8)),
        Lane::S16 => join16(zip_with(split16(x), split16(y), |x, y| (i32::from(x) * i32::from(y) >> signed) as i16)),
        Lane::U16 => join16(zip_with(split16(x), split16(y), |x, y| unsigned(u32::from(x as u16) * u32::from(y as u16)) as i16)),
    }
}

fn dot_product(lane: Lane, x: u128, y: u128) -> i64 {
    let (bytes, halves) = ((split8(x), split8(y)), (split16(x), split16(y)));
    match lane {
        Lane::S8 => bytes.0.iter().zip(bytes.1).map(|(&x, y)| i32::from(x) * i32::from(y)).sum::<i32>().into(),
        Lane::U8 => bytes.0.iter().zip(bytes.1).map(|(&x, y)| i32::from(x as u8) * i32::from(y as u8)).sum::<i32>().into(),
        Lane::S16 => halves.0.iter().zip(halves.1).map(|(&x, y)| i64::from(i32::from(x) * i32::from(y))).sum(),
        Lane::U16 => halves.0.iter().zip(halves.1).map(|(&x, y)| i64::from(x as u16) * i64::from(y as u16)).sum(),
    }
}

/// PRELU and RELU: multiply what is not above zero, and shift it right by the low bits of `amount`.
fn leaky(size: Size, x: u128, y: u128, amount: u32) -> u128 {
    if size == Size::Byte {
        let shift = amount & 31;
        join8(zip_with(split8(x), split8(y), |x, y| if x > 0 { x } else { (i32::from(x) * i32::from(y) >> shift) as i8 }))
    } else {
        let shift = (amount & 63).min(31);
        join16(zip_with(split16(x), split16(y), |x, y| if x > 0 { x } else { (i32::from(x) * i32::from(y) >> shift) as i16 }))
    }
}

/// BITREV: the larger one of `start + lane` and the same number with its bits in reverse order.
///
/// FFT_BIT_WIDTH is the number of bits itself, 3 to 10, as in the description of the instruction. (Section 1.5.1.2 says 0 to 7
/// for 3 to 10 bits, but Espressif's `dl_bitrev2r_sc16_aes3_` writes the logarithm of the size.) With 3 bits the last two
/// elements are zero. What other widths do is not documented; here nothing is reversed.
fn bit_reversed(start: u32, lane: u32, width: u32) -> i16 {
    let value = start.wrapping_add(lane);
    match width {
        3 if lane >= 6 => 0,
        3..=10 => {
            let value = value & ((1 << width) - 1);
            value.max(value.reverse_bits() >> (32 - width)) as i16
        }
        _ => value as i16,
    }
}
