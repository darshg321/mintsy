//! Decoded instructions.

/// Writes to x0 go here, so that `Cpu::x[0]` is always zero.
pub(crate) const NOWHERE: u8 = 32;

/// `d`, `s`, `t` are the registers rd, rs1 and rs2, `i` is the immediate.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `i` is the instruction.
    Illegal,
    /// d = i
    Li,
    /// d = address of the run + i
    Auipc,
    /// d = s
    Mv,
    Addi,
    Slti,
    Sltiu,
    Xori,
    Ori,
    Andi,
    Slli,
    Srli,
    Srai,
    Add,
    Sub,
    Sll,
    Slt,
    Sltu,
    Xor,
    Srl,
    Sra,
    Or,
    And,
    Mul,
    Mulh,
    Mulhsu,
    Mulhu,
    Div,
    Divu,
    Rem,
    Remu,
    Lb,
    Lh,
    Lw,
    Lbu,
    Lhu,
    /// memory at s + i = t
    Sb,
    Sh,
    Sw,
    /// Go to address of the run + i. `d` is the time of the run up to here if the branch is taken.
    Beq,
    Bne,
    Blt,
    Bge,
    Bltu,
    Bgeu,
    J,
    Jal,
    /// Go to s + i.
    Jr,
    Jalr,
    Fence,
    Ecall,
    Ebreak,
    Mret,
    Wfi,
    /// d = CSR number i
    CsrRead,
    /// Bits 14:12 of the instruction are in `t`, the number of the CSR in `i`, the register or the immediate in `s`.
    Csr,
    LrW,
    ScW,
    /// Bits 31:27 of the instruction are in `i`.
    Amo,
    // Zba, Zbb, Zbs, Zbkb
    Sh1add,
    Sh2add,
    Sh3add,
    Andn,
    Orn,
    Xnor,
    Min,
    Minu,
    Max,
    Maxu,
    Rol,
    Ror,
    Rori,
    Clz,
    Ctz,
    Cpop,
    SextB,
    SextH,
    ZextH,
    OrcB,
    Rev8,
    Bclr,
    Bext,
    Binv,
    Bset,
    Bexti,
    Pack,
    Packh,
    Brev8,
    Zip,
    Unzip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Op {
    pub kind: Kind,
    /// rd, `NOWHERE` for x0.
    pub d: u8,
    pub s: u8,
    pub t: u8,
    pub i: u32,
}

impl Op {
    pub const fn illegal(word: u32) -> Self {
        Self { kind: Kind::Illegal, d: NOWHERE, s: 0, t: 0, i: word }
    }

    pub fn is_load(self) -> bool {
        matches!(self.kind, Kind::Lb | Kind::Lh | Kind::Lw | Kind::Lbu | Kind::Lhu | Kind::LrW | Kind::ScW | Kind::Amo)
    }

    pub fn is_store(self) -> bool {
        matches!(self.kind, Kind::Sb | Kind::Sh | Kind::Sw | Kind::ScW | Kind::Amo)
    }

    /// Bytes that a load or store moves.
    pub fn bytes(self) -> u32 {
        match self.kind {
            Kind::Lb | Kind::Lbu | Kind::Sb => 1,
            Kind::Lh | Kind::Lhu | Kind::Sh => 2,
            _ => 4,
        }
    }

    pub fn is_branch(self) -> bool {
        matches!(self.kind, Kind::Beq | Kind::Bne | Kind::Blt | Kind::Bge | Kind::Bltu | Kind::Bgeu)
    }

    pub fn is_multiply(self) -> bool {
        matches!(self.kind, Kind::Mul | Kind::Mulh | Kind::Mulhsu | Kind::Mulhu)
    }

    /// Jumps, and whatever changes the conditions under which the next instruction runs.
    pub fn ends_run(self) -> bool {
        matches!(
            self.kind,
            Kind::Illegal
                | Kind::J
                | Kind::Jal
                | Kind::Jr
                | Kind::Jalr
                | Kind::Ecall
                | Kind::Ebreak
                | Kind::Mret
                | Kind::Wfi
                | Kind::Csr
        )
    }
}
