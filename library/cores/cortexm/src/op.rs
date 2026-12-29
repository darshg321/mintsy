//! Decoded instructions.

use std::cell::Cell;

/// What to do. One kind per operation and operand form, so that the hot loop needs a single dispatch.
///
/// Operand forms: `I` immediate, `R` register, `X` register with an immediate shift. A trailing lower-case `s`
/// in the operation (`Ands`) sets the flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
#[rustfmt::skip]
pub(crate) enum Kind {
    /// Not decoded yet. Must stay the first.
    Undecoded,
    Undefined,
    /// Coprocessor other than the FPU.
    NoCoprocessor,
    /// The instruction in `imm` writes SP: run it, then clear the low two bits of SP.
    WriteSp,
    Nop, It,

    AndI, AndR, AndX, AndsI, AndsR, AndsX,
    BicI, BicR, BicX, BicsI, BicsR, BicsX,
    OrrI, OrrR, OrrX, OrrsI, OrrsR, OrrsX,
    OrnI, OrnR, OrnX, OrnsI, OrnsR, OrnsX,
    EorI, EorR, EorX, EorsI, EorsR, EorsX,
    AddI, AddR, AddX, AddsI, AddsR, AddsX,
    AdcI, AdcR, AdcX, AdcsI, AdcsR, AdcsX,
    SbcI, SbcR, SbcX, SbcsI, SbcsR, SbcsX,
    SubI, SubR, SubX, SubsI, SubsR, SubsX,
    RsbI, RsbR, RsbX, RsbsI, RsbsR, RsbsX,
    MvnI, MvnR, MvnX, MvnsI, MvnsR, MvnsX,
    MovI, MovR, MovsI, MovsR,
    TstI, TstR, TstX, TeqI, TeqR, TeqX, CmpI, CmpR, CmpX, CmnI, CmnR, CmnX,
    /// `rd = align(pc, 4) + imm`
    Adr,
    /// `rd = pc + imm`, plus the old `rd` with `FLAG0` in `b`.
    ReadPc,
    Movt,
    LslI, LslsI, LsrI, LsrsI, AsrI, AsrsI, RorI, RorsI, Rrx, Rrxs,
    LslR, LslsR, LsrR, LsrsR, AsrR, AsrsR, RorR, RorsR,

    Mul, Muls, Mla, Mls, Umull, Smull, Umlal, Smlal, Udiv, Sdiv,
    Sxtb, Sxth, Uxtb, Uxth, Sxtab, Sxtah, Uxtab, Uxtah,
    Ubfx, Sbfx, Bfi, Clz, Rbit, Rev, Rev16, Revsh, Pkhbt, Pkhtb,
    Ssat, Usat,
    /// Everything else in the DSP extension; `imm` is the whole instruction. Handled out of line.
    Dsp,

    LdrI, LdrR, LdrPre, LdrPost, LdrbI, LdrbR, LdrbPre, LdrbPost, LdrhI, LdrhR, LdrhPre, LdrhPost,
    LdrsbI, LdrsbR, LdrsbPre, LdrsbPost, LdrshI, LdrshR, LdrshPre, LdrshPost,
    StrI, StrR, StrPre, StrPost, StrbI, StrbR, StrbPre, StrbPost, StrhI, StrhR, StrhPre, StrhPost,
    /// PC-relative loads.
    LdrL, LdrbL, LdrhL, LdrsbL, LdrshL, LdrdL,
    /// Loads into PC.
    LdrPcI, LdrPcR, LdrPcL,
    Ldrd, Strd, Ldrex, Strex, Clrex,
    Push, Pop, PopPc, Ldm, LdmPc, Stm,

    B, Beq, Bne, Bcs, Bcc, Bmi, Bpl, Bvs, Bvc, Bhi, Bls, Bge, Blt, Bgt, Ble,
    Bl, Bx, Blx, Cbz, Cbnz, Tbb, Tbh, MovPc, AddPc,
    Svc, Bkpt, Wfi, Wfe, Sev, Cps, Mrs, Msr,

    Vldr, VldrL, Vstr, VmovToS, VmovToCore, VmovR, VmovI, Vabs, Vneg,
    Vadd, Vsub, Vmul, Vnmul, Vdiv, Vsqrt, Vmla, Vmls, Vnmla, Vnmls, Vfma, Vfms, Vfnma, Vfnms,
    Vcmp, VmrsApsr, VcvtToS32, VcvtToU32, VcvtFromS32, VcvtFromU32,
    /// The rest of the FPU; `imm` is the whole instruction. Handled out of line.
    VfpOther,
    /// VLDM, VSTM, VPUSH, VPOP and the double-word VLDR and VSTR.
    VfpBlock,
}

impl Kind {
    /// 16-bit data processing instructions set the flags, except inside an IT block.
    pub(crate) const fn without_flags(self) -> Self {
        match self {
            Self::AndsR => Self::AndR,
            Self::BicsR => Self::BicR,
            Self::OrrsR => Self::OrrR,
            Self::EorsR => Self::EorR,
            Self::AddsI => Self::AddI,
            Self::AddsR => Self::AddR,
            Self::AdcsR => Self::AdcR,
            Self::SbcsR => Self::SbcR,
            Self::SubsI => Self::SubI,
            Self::SubsR => Self::SubR,
            Self::RsbsI => Self::RsbI,
            Self::MvnsR => Self::MvnR,
            Self::MovsI => Self::MovI,
            Self::MovsR => Self::MovR,
            Self::LslsI => Self::LslI,
            Self::LsrsI => Self::LsrI,
            Self::AsrsI => Self::AsrI,
            Self::LslsR => Self::LslR,
            Self::LsrsR => Self::LsrR,
            Self::AsrsR => Self::AsrR,
            Self::RorsR => Self::RorR,
            Self::Muls => Self::Mul,
            other => other,
        }
    }
}

/// One decoded instruction, 8 bytes so that eight of them share a cache line.
///
/// `a`, `b` and `c` hold a register number in the low five bits. The top three bits of `a` are the length in
/// bytes; those of `b` and `c` are free for the kind to use.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Op {
    pub kind: Kind,
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub imm: u32,
}

/// Flag bits in the top of `b` and `c`.
pub(crate) const FLAG0: u8 = 0x20;
pub(crate) const FLAG1: u8 = 0x40;

impl Op {
    pub const UNDECODED: Self = Self::new(Kind::Undecoded, 0, 0, 0, 0);
    /// The decoder fills in the length, which matters when an IT condition skips the instruction.
    pub const UNDEFINED: Self = Self::new(Kind::Undefined, 0, 0, 0, 0);

    pub const fn new(kind: Kind, a: u8, b: u8, c: u8, imm: u32) -> Self {
        Self { kind, a, b, c, imm }
    }

    #[inline(always)]
    pub const fn len(self) -> u32 {
        (self.a >> 5) as u32
    }
}

/// An [`Op`] in the decode cache. Every field is its own cell because the hot loop then reads them with one plain
/// load each instead of taking a copied word apart.
#[derive(Debug)]
pub(crate) struct OpCell {
    pub imm: Cell<u32>,
    pub kind: Cell<Kind>,
    pub a: Cell<u8>,
    pub b: Cell<u8>,
    pub c: Cell<u8>,
}

impl OpCell {
    pub const fn new(op: Op) -> Self {
        Self { imm: Cell::new(op.imm), kind: Cell::new(op.kind), a: Cell::new(op.a), b: Cell::new(op.b), c: Cell::new(op.c) }
    }

    #[inline(always)]
    pub fn get(&self) -> Op {
        Op { kind: self.kind.get(), a: self.a.get(), b: self.b.get(), c: self.c.get(), imm: self.imm.get() }
    }

    #[inline(always)]
    pub fn len(&self) -> u32 {
        (self.a.get() >> 5).into()
    }

    pub fn set(&self, op: Op) {
        self.imm.set(op.imm);
        self.kind.set(op.kind);
        self.a.set(op.a);
        self.b.set(op.b);
        self.c.set(op.c);
    }
}

/// Shift types as stored in bits 8.. of `imm` for the `X` forms; the amount (1..=32) is in the low byte.
pub(crate) const LSL: u32 = 0;
pub(crate) const LSR: u32 = 1;
pub(crate) const ASR: u32 = 2;
pub(crate) const ROR: u32 = 3;
pub(crate) const RRX: u32 = 4;
