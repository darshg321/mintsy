//! Decoded instructions as text, the way `objdump` of the ESP32 toolchain writes them. For messages, and for checking the
//! decoder against that tool.

use std::fmt::Write;

#[cfg(test)]
use crate::decode::{decode, length};
use crate::op::{B4CONST, B4CONSTU, Form, Kind, Op};
use crate::{mac16, pie, sr};

/// Small numbers in decimal, others in hexadecimal.
pub(crate) fn number(value: u32) -> String {
    if (-255..256).contains(&(value as i32)) { format!("{}", value as i32) } else { format!("{value:#x}") }
}

/// Name and operands of an instruction at `pc`, separated by one space. `bytes` is its length.
pub(crate) fn text(op: Op, pc: u32, bytes: u32) -> String {
    let (name, form) = op.kind.describe();
    let (a, b, c, imm) = (op.a, op.b, op.c, op.imm);
    let target = format!("{:#x}", pc.wrapping_add(imm));
    let special = || {
        let known = match op.kind {
            Kind::Rur | Kind::Wur => sr::user_name(imm as u8),
            Kind::Wsr if imm == u32::from(sr::INTERRUPT) => Some("intset"),
            _ => sr::name(imm as u8),
        };
        known.unwrap_or("?")
    };
    let operands = match form {
        Form::None => String::new(),
        Form::Abc => format!("a{a}, a{b}, a{c}"),
        Form::Ab | Form::WriteAt => format!("a{a}, a{b}"),
        Form::B | Form::CallX => format!("a{b}"),
        Form::AbImm | Form::Load | Form::Store | Form::Swap => format!("a{a}, a{b}, {}", number(imm)),
        Form::Extract => format!("a{a}, a{b}, {c}, {}", imm.count_ones()),
        Form::AImm => format!("a{a}, {}", number(imm)),
        Form::Imm if op.kind == Kind::Break => format!("{}, {}", imm >> 4, imm & 15),
        Form::Imm => number(imm),
        Form::Literal => format!("a{a}, {target}"),
        Form::Branch => format!("a{b}, a{c}, {target}"),
        Form::BranchZero | Form::Loop => format!("a{b}, {target}"),
        Form::BranchConst => format!("a{b}, {}, {target}", number(B4CONST[usize::from(c & 15)])),
        Form::BranchConstUnsigned => format!("a{b}, {}, {target}", number(B4CONSTU[usize::from(c & 15)])),
        Form::BranchBit => format!("a{b}, {c}, {target}"),
        Form::BranchBool => format!("b{b}, {target}"),
        Form::Jump | Form::Call => target,
        Form::Entry => format!("a{b}, {}", number(imm)),
        Form::Bools => format!("b{a}, b{b}, b{c}"),
        Form::BoolGroup => {
            let count = if matches!(op.kind, Kind::Any4 | Kind::All4) { 4 } else { 8 };
            let group: Vec<String> = (b..b + count).map(|index| format!("b{index}")).collect();
            format!("b{a}, {}", group.join(":"))
        }
        Form::MoveBool => format!("a{a}, a{b}, b{c}"),
        Form::Mac => return mac16::text(imm),
        Form::ReadSpecial | Form::WriteSpecial | Form::SwapSpecial => return format!("{name}.{} a{a}", special()),
        Form::Fabc => format!("f{a}, f{b}, f{c}"),
        Form::Fab => format!("f{a}, f{b}"),
        Form::FaImm => format!("f{a}, {imm}"),
        Form::FromCore => format!("f{a}, a{b}"),
        Form::ToCore => format!("a{a}, f{b}"),
        Form::ToInt => format!("a{a}, f{b}, {imm}"),
        Form::FromInt => format!("f{a}, a{b}, {imm}"),
        Form::Fcompare => format!("b{a}, f{b}, f{c}"),
        Form::FmoveCore => format!("f{a}, f{b}, a{c}"),
        Form::FmoveBool => format!("f{a}, f{b}, b{c}"),
        Form::Fload | Form::Fstore | Form::FloadUpdate | Form::FstoreUpdate => format!("f{a}, a{b}, {}", number(imm)),
        Form::FloadIndex | Form::FstoreIndex | Form::FloadIndexUpdate | Form::FstoreIndexUpdate => format!("f{a}, a{b}, a{c}"),
        Form::Pie => return pie::text(op),
    };
    let mut line = name.to_owned();
    if bytes == 2 && op.kind != Kind::BreakN {
        line.push_str(".n");
    }
    if !operands.is_empty() {
        let _ = write!(line, " {operands}");
    }
    line
}

/// The instruction in the low bytes of `word`, for messages.
#[cfg(test)]
pub(crate) fn disassemble(word: u32, pc: u32) -> String {
    let bytes = length(word as u8);
    match decode(word, pc) {
        Some(op) => text(op, pc, bytes),
        None => {
            format!("unknown instruction {:#0width$x}", word & (u32::MAX >> (32 - 8 * bytes)), width = 2 + 2 * bytes as usize)
        }
    }
}
