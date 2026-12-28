//! The core's own debug registers: instruction counting, breakpoints and watchpoints. FreeRTOS can watch the ends of its
//! stacks with them, and a GDB stub in the firmware needs them. All of this runs only while something is switched on.

use crate::cpu::{Cpu, allowed_data, cause};
use crate::op::{Form, Kind, Op};
use crate::system::{DEBUG_DBREAK, DEBUG_IBREAK, DEBUG_ICOUNT};
use crate::{Cycles, mac16, pie, sr};

impl Cpu {
    /// Before the instruction at `pc`: IBREAK and ICOUNT. Returns the handler if there is an exception.
    pub(crate) fn debug_step(&mut self, pc: u32) -> Option<u32> {
        let enabled = self.plain[usize::from(sr::IBREAKENABLE)];
        for index in 0..2 {
            if enabled >> index & 1 != 0 && self.plain[usize::from(sr::IBREAKA0) + index] == pc {
                return self.debug_exception(DEBUG_IBREAK, pc);
            }
        }
        // counts instructions below ICOUNTLEVEL; going from -1 to 0 is the exception
        if self.level() < self.plain[usize::from(sr::ICOUNTLEVEL)] & 15 {
            let count = &mut self.plain[usize::from(sr::ICOUNT)];
            if *count == u32::MAX {
                return self.debug_exception(DEBUG_ICOUNT, pc);
            }
            *count += 1;
        }
        None
    }

    /// Before a load or store while addresses matter: watchpoints for loads, and regions that hold memory but forbid the access.
    /// Watchpoints for stores alone are in `access`.
    /// The other checks are in `access`. Returns the handler if there is an exception.
    pub(crate) fn check_addresses(&mut self, op: Op, pc: u32, now: Cycles) -> Option<u32> {
        let base = self.a(op.b);
        let (address, bytes, store) = match op.kind.describe().1 {
            Form::Literal => (pc.wrapping_add(op.imm), 4, false),
            Form::FloadUpdate | Form::FloadIndexUpdate => (base, 4, false),
            Form::FstoreUpdate | Form::FstoreIndexUpdate => (base, 4, true),
            Form::Load | Form::Fload => (base.wrapping_add(op.imm), size(op.kind), false),
            Form::Store | Form::Swap | Form::Fstore => (base.wrapping_add(op.imm), size(op.kind), true),
            Form::FloadIndex => (base.wrapping_add(self.a(op.c)), 4, false),
            Form::FstoreIndex => (base.wrapping_add(self.a(op.c)), 4, true),
            Form::Mac => {
                let (_, register, step) = mac16::fields(op.imm).load?;
                (self.a(register as u8).wrapping_add_signed(step), 4, false)
            }
            Form::Pie => {
                let (register, bytes, store) = pie::transfer(op)?;
                (self.a(register) & !(bytes - 1), bytes, store)
            }
            _ => return None,
        };
        // the ones that synchronise ignore the low bits
        let rounded = matches!(op.kind, Kind::L32ai | Kind::S32ri | Kind::S32c1i);
        let address = if rounded { address & !3 } else { address };
        if !allowed_data(self.dtlb[(address >> 29) as usize]) {
            let cause = if store { cause::STORE_PROHIBITED } else { cause::LOAD_PROHIBITED };
            return Some(self.raise(cause, pc, Some(address), now));
        }
        let index = self.watched(address, bytes, store)?;
        // bits 11:8 say which one it was
        self.debug_exception(DEBUG_DBREAK | (index << 8), pc)
    }

    /// Which DBREAK matches this access. DBREAKC has the bits "store" and "load" at the top, and a mask for the
    /// address at the bottom.
    pub(crate) fn watched(&self, address: u32, bytes: u32, store: bool) -> Option<u32> {
        (0..2).find(|&index| {
            let control = self.plain[usize::from(sr::DBREAKC0) + index as usize];
            let wanted = if store { control >> 31 } else { control >> 30 & 1 };
            let mask = control & 0x3F | !0x3F;
            let watch = self.plain[usize::from(sr::DBREAKA0) + index as usize] & mask;
            wanted != 0 && (0..bytes).any(|offset| address.wrapping_add(offset) & mask == watch)
        })
    }
}

fn size(kind: Kind) -> u32 {
    match kind {
        Kind::L8ui | Kind::S8i => 1,
        Kind::L16ui | Kind::L16si | Kind::S16i => 2,
        _ => 4,
    }
}
