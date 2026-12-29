//! Pieces of code, decoded once: see `corekit::runs`. Here a run also ends after an instruction that `Op::ends_run` names.

use crate::config::Config;
use crate::decode::{decode, length};
use crate::op::{Kind, Op};
use crate::{Memory, PAGE};
use corekit::runs::{Detail, Run};

pub(crate) type Runs = corekit::runs::Runs<Op, 1>;

const LONGEST: usize = 32;

/// The run at an address that is not in the table, within `room` bytes. `None` if there is no code.
#[cold]
#[inline(never)]
pub(crate) fn find(runs: &mut Runs, mem: &mut Memory, config: &Config, pc: u32, room: u32) -> Option<Run> {
    runs.find(mem, pc, room, |runs, mem, start| build(runs, mem, config, pc, start, room))
}

/// Decode from `pc`, which is at position `start` in memory. The second result is false for a run that must not be found
/// by position: one that was cut short, or an instruction that reaches into the next page, where something else may be
/// mapped later.
fn build(runs: &mut Runs, mem: &mut Memory, config: &Config, pc: u32, start: u32, room: u32) -> Option<(Run, bool)> {
    let timing = config.timing;
    let page_end = (start / PAGE + 1) * PAGE;
    let first = runs.ops.len();
    let mut at = start;
    let mut cycles = 0;
    // the register whose value is late, and the cycle at which it is there
    let mut late = (0, 0);
    let mut cut = false;
    loop {
        let low = half(mem, at);
        let bytes = length(low);
        let offset = at - start;
        if offset + bytes > room {
            // the first instruction is only partly allowed, or the next one belongs to another run
            if offset == 0 {
                return None;
            }
            cut = true;
            break;
        }
        let high = if at + 2 < page_end || bytes == 2 {
            half(mem, at + 2)
        } else {
            if offset != 0 {
                break; // a run of its own
            }
            let tail = mem.code(pc.wrapping_add(2))?;
            mem.mark(tail, 2);
            half(mem, tail)
        };
        let mut op = decode(low | high << 16, config.isa);
        if late.1 > cycles && uses(op, late.0) {
            cycles = late.1;
        }
        runs.details.push(Detail { offset: offset as u8, cycles: cycles as u8, needs: 0 });
        cycles += 1;
        if op.is_load() {
            late = (op.d, cycles + u32::from(timing.load));
        } else if op.is_multiply() {
            late = (op.d, cycles + u32::from(timing.multiply));
        }
        match op.kind {
            Kind::J | Kind::Jal => cycles += u32::from(timing.jump),
            Kind::Jr | Kind::Jalr | Kind::Mret => cycles += u32::from(timing.jump_register),
            _ => {}
        }
        if op.is_branch() {
            op.d = (cycles + u32::from(timing.branch)) as u8;
        }
        if op.is_branch() || matches!(op.kind, Kind::J | Kind::Jal | Kind::Auipc) {
            op.i = op.i.wrapping_add(offset);
        }
        runs.ops.push(op);
        at += bytes;
        if op.ends_run() || runs.ops.len() - first == LONGEST || cycles > 200 || at >= page_end {
            break;
        }
    }
    mem.mark(start, at.min(page_end) - start);
    let run = Run {
        pc,
        start: first as u32,
        count: (runs.ops.len() - first) as u8,
        length: (at - start) as u8,
        cycles: cycles as u8,
        needs: 0,
    };
    Some((run, at <= page_end && !cut))
}

fn uses(op: Op, register: u8) -> bool {
    op.s == register || op.t == register && !matches!(op.kind, Kind::Csr | Kind::CsrRead)
}

fn half(mem: &Memory, at: u32) -> u32 {
    mem.bytes().get(at as usize..at as usize + 2).map_or(0, |bytes| u32::from(bytes[0]) | u32::from(bytes[1]) << 8)
}
