//! Decoded instructions.

/// How the operands of an instruction are used and written down. `a`, `b`, `c` and `imm` are the fields of [`Op`].
///
/// The assembler puts operands in this order: `a`, `b`, `c`, immediates, branch target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    /// No operands.
    None,
    /// `a = b op c`
    Abc,
    /// `a = op b`
    Ab,
    /// Reads `b`.
    B,
    /// `a = b op imm`
    AbImm,
    /// EXTUI: shift in `c`, mask in `imm`.
    Extract,
    /// `a = imm`
    AImm,
    /// Just an immediate.
    Imm,
    /// `a = [b + imm]`
    Load,
    /// `[b + imm] = a`
    Store,
    /// S32C1I: a store that also writes `a`.
    Swap,
    /// L32R: `a = [pc + imm]`
    Literal,
    /// Compare `b` with `c`; the target is `pc + imm`.
    Branch,
    /// Compare `b` with zero.
    BranchZero,
    /// Compare `b` with B4CONST\[c\].
    BranchConst,
    /// Compare `b` with B4CONSTU\[c\].
    BranchConstUnsigned,
    /// Bit `c` of `b`.
    BranchBit,
    /// Boolean register `b`.
    BranchBool,
    /// The target is `pc + imm`.
    Jump,
    /// CALLn: also writes register `a`.
    Call,
    /// CALLXn: jump to `b`, write register `a`.
    CallX,
    /// LOOP and friends: count in `b`, end at `pc + imm`.
    Loop,
    /// `b = b - imm`, in another window.
    Entry,
    /// Boolean registers: `a = b op c`
    Bools,
    /// Boolean registers: `a = op b`, on four or eight of them.
    BoolGroup,
    /// `if c { a = b }` with a condition in boolean register `c`.
    MoveBool,
    /// MAC16. `imm` is the whole instruction.
    Mac,
    /// RSR, WSR, XSR, RUR, WUR: register `a`, and the special or user register in `imm`.
    ReadSpecial,
    WriteSpecial,
    SwapSpecial,
    /// WER: `[b] = a`; WITLB, WDTLB.
    WriteAt,

    /// Floating point registers: `fa = fb op fc`
    Fabc,
    /// `fa = op fb`
    Fab,
    /// CONST.S: `fa`, index in `imm`.
    FaImm,
    /// `fa = b`, `b` a core register.
    FromCore,
    /// `a = fb`, `a` a core register.
    ToCore,
    /// ROUND.S and friends: `a = fb * 2^imm`
    ToInt,
    /// FLOAT.S, UFLOAT.S: `fa = b / 2^imm`
    FromInt,
    /// Boolean register `a = fb op fc`
    Fcompare,
    /// MOVEQZ.S and friends: `if c op 0 { fa = fb }`, `c` a core register.
    FmoveCore,
    /// MOVF.S, MOVT.S: `c` is a boolean register.
    FmoveBool,
    /// `fa = [b + imm]`
    Fload,
    Fstore,
    /// The same, and `b` becomes the address.
    FloadUpdate,
    FstoreUpdate,
    /// `fa = [b + c]`
    FloadIndex,
    FstoreIndex,
    FloadIndexUpdate,
    FstoreIndexUpdate,

    /// See `pie`.
    Pie,
}

macro_rules! kinds {
    ($($(#[$note:meta])* $kind:ident $name:literal $form:ident;)*) => {
        /// What to do. One kind per operation, so that the hot loop needs a single dispatch.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub(crate) enum Kind {
            $($(#[$note])* $kind,)*
        }

        impl Kind {
            #[cfg(test)]
            pub const ALL: &[Self] = &[$(Self::$kind,)*];

            /// Mnemonic, and the way operands are used.
            pub const fn describe(self) -> (&'static str, Form) {
                match self {
                    $(Self::$kind => ($name, Form::$form),)*
                }
            }
        }
    };
}

kinds! {
    /// Not an instruction, or ILL.
    Illegal "ill" None;

    Mov "mov" Ab;
    Movi "movi" AImm;
    Add "add" Abc;
    Addx2 "addx2" Abc;
    Addx4 "addx4" Abc;
    Addx8 "addx8" Abc;
    Sub "sub" Abc;
    Subx2 "subx2" Abc;
    Subx4 "subx4" Abc;
    Subx8 "subx8" Abc;
    Addi "addi" AbImm;
    Addmi "addmi" AbImm;
    And "and" Abc;
    Or "or" Abc;
    Xor "xor" Abc;
    Neg "neg" Ab;
    Abs "abs" Ab;
    Moveqz "moveqz" Abc;
    Movnez "movnez" Abc;
    Movltz "movltz" Abc;
    Movgez "movgez" Abc;
    Movf "movf" MoveBool;
    Movt "movt" MoveBool;
    Min "min" Abc;
    Max "max" Abc;
    Minu "minu" Abc;
    Maxu "maxu" Abc;
    Salt "salt" Abc;
    Saltu "saltu" Abc;
    Sext "sext" AbImm;
    Clamps "clamps" AbImm;
    Nsa "nsa" Ab;
    Nsau "nsau" Ab;

    Extui "extui" Extract;
    Slli "slli" AbImm;
    Srli "srli" AbImm;
    Srai "srai" AbImm;
    Sll "sll" Ab;
    Srl "srl" Ab;
    Sra "sra" Ab;
    Src "src" Abc;
    Ssr "ssr" B;
    Ssl "ssl" B;
    Ssa8l "ssa8l" B;
    Ssa8b "ssa8b" B;
    Ssai "ssai" Imm;

    Mull "mull" Abc;
    Muluh "muluh" Abc;
    Mulsh "mulsh" Abc;
    Mul16u "mul16u" Abc;
    Mul16s "mul16s" Abc;
    Quou "quou" Abc;
    Quos "quos" Abc;
    Remu "remu" Abc;
    Rems "rems" Abc;
    Mac16 "mac16" Mac;

    L8ui "l8ui" Load;
    L16ui "l16ui" Load;
    L16si "l16si" Load;
    L32i "l32i" Load;
    L32r "l32r" Literal;
    L32ai "l32ai" Load;
    L32e "l32e" Load;
    S8i "s8i" Store;
    S16i "s16i" Store;
    S32i "s32i" Store;
    S32ri "s32ri" Store;
    S32nb "s32nb" Store;
    S32e "s32e" Store;
    S32c1i "s32c1i" Swap;
    /// Debug port: load or store DDR, then add 4 to `b`.
    Lddr32p "lddr32.p" B;
    Sddr32p "sddr32.p" B;

    Beqz "beqz" BranchZero;
    Bnez "bnez" BranchZero;
    Bltz "bltz" BranchZero;
    Bgez "bgez" BranchZero;
    Beqi "beqi" BranchConst;
    Bnei "bnei" BranchConst;
    Blti "blti" BranchConst;
    Bgei "bgei" BranchConst;
    Bltui "bltui" BranchConstUnsigned;
    Bgeui "bgeui" BranchConstUnsigned;
    Beq "beq" Branch;
    Bne "bne" Branch;
    Blt "blt" Branch;
    Bltu "bltu" Branch;
    Bge "bge" Branch;
    Bgeu "bgeu" Branch;
    Bnone "bnone" Branch;
    Bany "bany" Branch;
    Ball "ball" Branch;
    Bnall "bnall" Branch;
    Bbc "bbc" Branch;
    Bbs "bbs" Branch;
    Bbci "bbci" BranchBit;
    Bbsi "bbsi" BranchBit;
    Bf "bf" BranchBool;
    Bt "bt" BranchBool;
    J "j" Jump;
    Jx "jx" B;
    Call0 "call0" Call;
    Call4 "call4" Call;
    Call8 "call8" Call;
    Call12 "call12" Call;
    Callx0 "callx0" CallX;
    Callx4 "callx4" CallX;
    Callx8 "callx8" CallX;
    Callx12 "callx12" CallX;
    Ret "ret" None;
    Retw "retw" None;
    Entry "entry" Entry;
    Loop "loop" Loop;
    Loopnez "loopnez" Loop;
    Loopgtz "loopgtz" Loop;

    Andb "andb" Bools;
    Andbc "andbc" Bools;
    Orb "orb" Bools;
    Orbc "orbc" Bools;
    Xorb "xorb" Bools;
    Any4 "any4" BoolGroup;
    All4 "all4" BoolGroup;
    Any8 "any8" BoolGroup;
    All8 "all8" BoolGroup;

    Nop "nop" None;
    Memw "memw" None;
    Extw "extw" None;
    Isync "isync" None;
    Rsync "rsync" None;
    Esync "esync" None;
    Dsync "dsync" None;
    Excw "excw" None;
    Rsr "rsr" ReadSpecial;
    Wsr "wsr" WriteSpecial;
    Xsr "xsr" SwapSpecial;
    /// RSR.CCOUNT, which delay loops use all the time.
    RsrCcount "rsr" ReadSpecial;
    Rur "rur" ReadSpecial;
    Wur "wur" WriteSpecial;
    Rsil "rsil" AImm;
    Waiti "waiti" Imm;
    Movsp "movsp" Ab;
    Rotw "rotw" Imm;
    Syscall "syscall" None;
    Simcall "simcall" None;
    Break "break" Imm;
    BreakN "break.n" Imm;
    Rfe "rfe" None;
    Rfde "rfde" None;
    Rfwo "rfwo" None;
    Rfwu "rfwu" None;
    Rfi "rfi" Imm;
    Rfdo "rfdo" Imm;
    Rfdd "rfdd" None;
    Rer "rer" Ab;
    Wer "wer" WriteAt;
    Witlb "witlb" WriteAt;
    Wdtlb "wdtlb" WriteAt;
    Iitlb "iitlb" B;
    Idtlb "idtlb" B;
    Pitlb "pitlb" Ab;
    Pdtlb "pdtlb" Ab;
    Ritlb0 "ritlb0" Ab;
    Ritlb1 "ritlb1" Ab;
    Rdtlb0 "rdtlb0" Ab;
    Rdtlb1 "rdtlb1" Ab;

    Lsi "lsi" Fload;
    Lsip "lsip" FloadUpdate;
    Lsx "lsx" FloadIndex;
    Lsxp "lsxp" FloadIndexUpdate;
    Ssi "ssi" Fstore;
    Ssip "ssip" FstoreUpdate;
    Ssx "ssx" FstoreIndex;
    Ssxp "ssxp" FstoreIndexUpdate;
    AddS "add.s" Fabc;
    SubS "sub.s" Fabc;
    MulS "mul.s" Fabc;
    MaddS "madd.s" Fabc;
    MsubS "msub.s" Fabc;
    MaddnS "maddn.s" Fabc;
    DivnS "divn.s" Fabc;
    MovS "mov.s" Fab;
    AbsS "abs.s" Fab;
    NegS "neg.s" Fab;
    ConstS "const.s" FaImm;
    Div0S "div0.s" Fab;
    Recip0S "recip0.s" Fab;
    Sqrt0S "sqrt0.s" Fab;
    Rsqrt0S "rsqrt0.s" Fab;
    Nexp01S "nexp01.s" Fab;
    MksadjS "mksadj.s" Fab;
    MkdadjS "mkdadj.s" Fab;
    AddexpS "addexp.s" Fab;
    AddexpmS "addexpm.s" Fab;
    Rfr "rfr" ToCore;
    Wfr "wfr" FromCore;
    RoundS "round.s" ToInt;
    TruncS "trunc.s" ToInt;
    FloorS "floor.s" ToInt;
    CeilS "ceil.s" ToInt;
    UtruncS "utrunc.s" ToInt;
    FloatS "float.s" FromInt;
    UfloatS "ufloat.s" FromInt;
    UnS "un.s" Fcompare;
    OeqS "oeq.s" Fcompare;
    UeqS "ueq.s" Fcompare;
    OltS "olt.s" Fcompare;
    UltS "ult.s" Fcompare;
    OleS "ole.s" Fcompare;
    UleS "ule.s" Fcompare;
    MoveqzS "moveqz.s" FmoveCore;
    MovnezS "movnez.s" FmoveCore;
    MovltzS "movltz.s" FmoveCore;
    MovgezS "movgez.s" FmoveCore;
    MovfS "movf.s" FmoveBool;
    MovtS "movt.s" FmoveBool;

    /// The vector extension: `a` is the index of the instruction in `pie_table::TABLE`, the operands are in the rest.
    Pie "ee" Pie;
}

/// One decoded instruction, 8 bytes so that eight of them share a cache line.
///
/// Displacements in `imm` are relative to the instruction when `decode` returns it, and to the start of the run once
/// it is part of one (see `runs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Op {
    pub imm: u32,
    pub kind: Kind,
    /// Usually the destination. In conditional branches of a run: cycles spent when it is taken, counted from the start.
    pub a: u8,
    pub b: u8,
    pub c: u8,
}

impl Op {
    pub const ILLEGAL: Self = Self::new(Kind::Illegal, 0, 0, 0, 0);

    pub const fn new(kind: Kind, a: u32, b: u32, c: u32, imm: u32) -> Self {
        Self { imm, kind, a: a as u8, b: b as u8, c: c as u8 }
    }

    /// Core registers that are read, as a bit mask.
    #[allow(clippy::match_same_arms)] // a list of forms, too long for one line
    pub fn reads(self) -> u32 {
        let (a, b, c) = (1 << (self.a & 15), 1 << (self.b & 15), 1 << (self.c & 15));
        match self.kind.describe().1 {
            Form::Abc | Form::Branch | Form::FloadIndex | Form::FstoreIndex | Form::FloadIndexUpdate => b | c,
            Form::FstoreIndexUpdate => b | c,
            Form::Ab | Form::B | Form::AbImm | Form::Extract | Form::Load | Form::BranchZero | Form::BranchConst => b,
            Form::BranchConstUnsigned | Form::BranchBit | Form::CallX | Form::Loop | Form::Entry | Form::MoveBool => b,
            Form::FromCore | Form::FromInt | Form::Fload | Form::Fstore | Form::FloadUpdate | Form::FstoreUpdate => b,
            Form::Store | Form::Swap | Form::WriteAt => a | b,
            Form::WriteSpecial | Form::SwapSpecial => a,
            Form::FmoveCore => c,
            Form::Mac => crate::mac16::registers(self.imm).0,
            Form::Pie => crate::pie::registers(self).0,
            _ => 0,
        }
    }

    /// Core registers that are written.
    #[allow(clippy::match_same_arms)]
    pub fn writes(self) -> u32 {
        let (a, b) = (1 << (self.a & 15), 1 << (self.b & 15));
        match self.kind.describe().1 {
            Form::Abc | Form::Ab | Form::AbImm | Form::Extract | Form::AImm | Form::Load | Form::Swap => a,
            Form::Literal | Form::Call | Form::CallX | Form::MoveBool | Form::ReadSpecial | Form::SwapSpecial => a,
            Form::ToCore | Form::ToInt => a,
            Form::FloadUpdate | Form::FstoreUpdate | Form::FloadIndexUpdate | Form::FstoreIndexUpdate => b,
            Form::B if matches!(self.kind, Kind::Lddr32p | Kind::Sddr32p) => b,
            Form::Mac => crate::mac16::registers(self.imm).1,
            Form::Pie => crate::pie::registers(self).1,
            _ => 0,
        }
    }
}

/// Constants that compare-with-immediate branches can name.
pub(crate) const B4CONST: [u32; 16] = [u32::MAX, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 32, 64, 128, 256];
/// The same for unsigned comparisons.
pub(crate) const B4CONSTU: [u32; 16] = [0x8000, 0x1_0000, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 32, 64, 128, 256];
