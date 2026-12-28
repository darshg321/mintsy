//! The vector extension of the ESP32-S3 ("processor instruction extensions", TRM chapter 1): decoding.
//!
//! Its instructions scatter their operands over the word, each in its own way. So the table holds the "Instruction
//! Word" of every one as the TRM prints it, and is turned into masks and bit positions once.

use std::sync::LazyLock;

use crate::disasm::number;
use crate::op::{Kind, Op};
use crate::pie_table::TABLE;

/// One instruction of the extension.
pub(crate) struct Row {
    pub name: &'static str,
    /// Names of the operands in assembler order, as in the TRM; "0" is a constant.
    pub operands: &'static str,
    /// Bits from high to low: constants, and `field[high:low]`.
    pub word: &'static str,
}

/// Position, width, and whether it is signed.
pub(crate) type Place = (u8, u8, bool);

/// Where each operand goes in the decoded [`Op`]: position and width there, counted over `b`, `c` and `imm`, and
/// whether it is signed. Operands that never occur together share a place.
pub(crate) const fn place(field: &str) -> Place {
    match field.as_bytes() {
        // the core register that holds an address, and the other core register
        b"as" => (0, 4, false),
        b"ad" | b"at" | b"ax" | b"ay" | b"au" => (4, 4, false),
        // immediates
        b"imm1" | b"imm2" | b"imm256" => (8, 8, false),
        b"imm" | b"imm4" | b"imm8" | b"imm16" | b"imm16f" => (8, 8, true),
        b"sel2" | b"sar2" | b"sel8" | b"sel16" | b"sar16" => (8, 4, false),
        b"sel4" | b"upd4" => (12, 2, false),
        b"sar4" => (14, 2, false),
        // vector and floating point registers
        b"qu" | b"qv" | b"fu0" | b"fv0" => (16, 4, false),
        b"qa" | b"qz" | b"qa0" | b"fu1" | b"fv1" => (20, 4, false),
        b"qx" | b"qs" | b"fu2" | b"fv2" => (24, 4, false),
        b"qy" | b"fu3" | b"fv3" => (28, 4, false),
        b"qs0" | b"qz1" | b"qa1" | b"qu1" => (32, 4, false),
        b"qs1" | b"qm" => (36, 4, false),
        // the constant "0"
        _ => (0, 0, false),
    }
}

/// VRELU has two core operands and no address: its `ax` takes the place of that.
const fn place_in(row: &Row, field: &str) -> Place {
    if matches!(row.operands.as_bytes(), b"qs, ax, ay") && matches!(field.as_bytes(), b"ax") {
        return place("as");
    }
    place(field)
}

/// The operands of a decoded instruction.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Operands(u64);

impl Operands {
    #[inline]
    pub fn of(op: Op) -> Self {
        Self(u64::from(op.b) | (u64::from(op.c) << 8) | (u64::from(op.imm) << 16))
    }

    #[inline(always)]
    pub fn get(self, (at, width, signed): Place) -> u32 {
        let value = (self.0 >> at) as u32 & ((1 << width) - 1);
        if signed { value as u8 as i8 as u32 } else { value }
    }
}

struct Pattern {
    length: u32,
    mask: u32,
    value: u32,
    /// Bit in the instruction, bit in `Operands`.
    moves: Vec<(u8, u8)>,
}

fn compile(row: &Row) -> Pattern {
    // from high to low: a constant bit, or a bit of a field
    let mut bits: Vec<Result<bool, (&str, u8)>> = Vec::new();
    for token in row.word.split(' ') {
        if let Some((field, range)) = token.trim_end_matches(']').split_once('[') {
            let (high, low) = range.split_once(':').unwrap_or((range, range));
            let bound = |text: &str| text.parse::<u8>().unwrap_or(0);
            bits.extend((bound(low)..=bound(high)).rev().map(|bit| Err((field, bit))));
        } else {
            bits.extend(token.bytes().map(|digit| Ok(digit == b'1')));
        }
    }
    let mut pattern = Pattern { length: bits.len() as u32 / 8, mask: 0, value: 0, moves: Vec::new() };
    let widest = |field: &str| bits.iter().filter(|bit| matches!(bit, Err((name, _)) if *name == field)).count() as u8;
    for (from, bit) in bits.iter().rev().enumerate() {
        match *bit {
            Ok(one) => {
                pattern.mask |= 1 << from;
                pattern.value |= u32::from(one) << from;
            }
            Err((field, bit)) => {
                let (at, width, signed) = place_in(row, field);
                pattern.moves.push((from as u8, at + bit));
                // the sign bit fills the rest
                if signed && bit + 1 == widest(field) {
                    pattern.moves.extend((bit + 1..width).map(|bit| (from as u8, at + bit)));
                }
            }
        }
    }
    pattern
}

static PATTERNS: LazyLock<Vec<Pattern>> = LazyLock::new(|| TABLE.iter().map(compile).collect());

/// Decode an instruction of three or four bytes.
pub(crate) fn decode(word: u32, length: u32) -> Option<Op> {
    let index = PATTERNS.iter().position(|pattern| pattern.length == length && word & pattern.mask == pattern.value)?;
    let mut operands = 0;
    for &(from, to) in &PATTERNS[index].moves {
        operands |= u64::from((word >> from) & 1) << to;
    }
    Some(Op::new(Kind::Pie, index as u32, operands as u32 & 0xFF, (operands >> 8) as u32 & 0xFF, (operands >> 16) as u32))
}

/// Core registers read and written, as bit masks.
pub(crate) fn registers(op: Op) -> (u32, u32) {
    let Some(row) = TABLE.get(usize::from(op.a)) else { return (0, 0) };
    let (mut reads, mut writes) = (0, 0);
    for field in row.operands.split(", ") {
        let register = 1 << (Operands::of(op).get(place_in(row, field)) & 15);
        match field {
            "au" => writes |= register,
            "at" => (reads, writes) = (reads | register, writes | register),
            _ if field.starts_with('a') => reads |= register,
            _ => {}
        }
    }
    (reads, writes)
}

pub(crate) fn text(op: Op) -> String {
    let Some(row) = TABLE.get(usize::from(op.a)) else { return String::new() };
    let operands: Vec<String> = row
        .operands
        .split(", ")
        .filter(|field| !field.is_empty())
        .map(|field| {
            let value = Operands::of(op).get(place_in(row, field));
            let scale = match field {
                "imm2" => 2,
                "imm4" => 4,
                "imm8" => 8,
                "imm" | "imm16" | "imm16f" => 16,
                _ => 1,
            };
            match field.as_bytes()[0] {
                letter @ (b'a' | b'q' | b'f') => format!("{}{value}", char::from(letter)),
                b'0' => "0".to_owned(),
                _ => number(value.wrapping_mul(scale)),
            }
        })
        .collect();
    format!("{} {}", row.name, operands.join(", ")).trim_end().to_owned()
}

/// Whether the instruction moves floating point registers, which belong to the other coprocessor.
pub(crate) fn touches_fpu(op: Op) -> bool {
    TABLE.get(usize::from(op.a)).is_some_and(|row| row.operands.contains("fu") || row.operands.contains("fv"))
}

pub(crate) fn touches_memory(op: Op) -> bool {
    transfer(op).is_some()
}

/// The register that holds the address of a load or store, the number of bytes, and whether it is a store. The address is
/// rounded down to that many bytes.
pub(crate) fn transfer(op: Op) -> Option<(u8, u32, bool)> {
    let name = TABLE.get(usize::from(op.a))?.name;
    let store = name.contains("st") && !name.contains("ld");
    let moves = [".ld", ".st", "vld", "vst", "ld.qr", "st.qr"].iter().any(|part| name.contains(part));
    let bytes = if name.contains(".32") && !name.contains("vadds") {
        4
    } else if name.contains("64") || name.contains("accx.ip") {
        8
    } else if name.contains("ldbc.16") || name.contains("s16.qacc.ldbc") || name.contains("u16.qacc.ldbc") {
        2
    } else if name.contains("ldbc") {
        1
    } else {
        16
    };
    moves.then_some((op.b & 15, bytes, store))
}

/// Machine code of an instruction. Operands that are not given are zero.
#[cfg(test)]
pub(crate) fn encode(name: &str, operands: &[(&str, u32)]) -> Vec<u8> {
    let index = TABLE.iter().position(|row| row.name == name).unwrap();
    let pattern = &PATTERNS[index];
    let mut fields = 0u64;
    for (field, value) in operands.iter().filter(|(field, _)| TABLE[index].operands.split(", ").any(|name| name == *field)) {
        fields |= u64::from(*value) << place_in(&TABLE[index], field).0;
    }
    let bits = pattern.moves.iter().map(|&(from, to)| ((fields >> to & 1) as u32) << from);
    let word = bits.fold(pattern.value, |word, bit| word | bit);
    word.to_le_bytes()[..pattern.length as usize].to_vec()
}
