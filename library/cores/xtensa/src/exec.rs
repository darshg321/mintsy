//! The hot loop: one big match over decoded instructions.
//!
//! Rare or bulky instructions live elsewhere and are never inlined here, so that the common ones keep the loop's state in
//! host registers.

use crate::access::Fault;
use crate::cpu::{Cpu, NO_LOOP, PS_CALLINC_SHIFT, PS_EXCM, PS_WOE, cause};
use crate::op::{B4CONST, B4CONSTU, Kind};
use crate::runs::{Detail, Run, Runs, need};
use crate::system::Outcome;
use crate::{Bus, Cycles, Memory, Width, timing};
use corekit::Arrival;

/// Why the hot loop ended.
#[derive(Debug)]
pub(crate) enum Flow {
    /// `Cpu::limit` was reached.
    Limit,
    /// There is no code at `Cpu::pc`.
    Fetch,
    Breakpoint,
    Lockup(String),
}

/// What to do with a run that cannot simply be executed to its end.
enum Careful {
    /// Execute this many operations.
    Cut(usize),
    /// An exception instead: go here.
    Jump(u32),
    Breakpoint,
}

/// Where a run ends if no branch leaves it.
#[derive(Clone, Copy)]
struct End {
    next: u32,
    cycles: i64,
    count: u64,
}

impl End {
    fn at(runs: &Runs, run: Run, pc: u32, count: usize) -> Self {
        let before = runs.before(run, count);
        Self { next: pc.wrapping_add(before.offset.into()), cycles: before.cycles.into(), count: count as u64 }
    }
}

impl Cpu {
    /// Run until `limit`, or until something needs the outer loop.
    pub(crate) fn run_code<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, runs: &mut Runs) -> Flow {
        // The loop's own state. Time is a countdown to `Cpu::target`, so that counting and checking are one operation.
        let mut pc = self.pc;
        let mut left = self.aim(self.cycles);
        let mut count = 0;

        let flow = 'runs: loop {
            if left <= 0 {
                break Flow::Limit;
            }
            let mut run = runs.table[Runs::slot(pc)];
            if run.pc != pc {
                if !self.may_fetch(pc) {
                    break Flow::Fetch;
                }
                match runs.find(mem, pc) {
                    Some(found) => run = found,
                    None => break Flow::Fetch,
                }
            }
            let window = self.window;
            let start = run.start as usize;
            let Some(mut ops) = runs.ops.get(start..start + usize::from(run.count)) else { break Flow::Fetch };
            let length = u32::from(run.length);
            let mut end = End { next: pc.wrapping_add(length), cycles: run.cycles.into(), count: run.count.into() };
            if run.needs & self.denied != 0 || end.cycles > left || self.loop_end.wrapping_sub(pc) < length {
                let now = self.target.wrapping_sub(left as u64);
                match self.careful(mem, runs, run, pc, left, now) {
                    Careful::Cut(at) => {
                        let Some(cut) = runs.ops.get(start..start + at) else { break Flow::Fetch };
                        ops = cut;
                        end = End::at(runs, run, pc, at);
                    }
                    Careful::Jump(target) => {
                        pc = target;
                        left -= i64::from(timing::EXCEPTION);
                        continue;
                    }
                    Careful::Breakpoint => break Flow::Breakpoint,
                }
            }

            // `op` stays a reference: only the fields that an instruction uses are loaded then
            let mut total = ops.len();
            while let Some((op, rest)) = ops.split_first() {
                ops = rest;

                // Registers of the instruction.
                macro_rules! a {
                    () => {
                        self.ar[(window + usize::from(op.a)) % 64]
                    };
                }
                macro_rules! b {
                    () => {
                        self.ar[(window + usize::from(op.b)) % 64]
                    };
                }
                macro_rules! c {
                    () => {
                        self.ar[(window + usize::from(op.c)) % 64]
                    };
                }
                macro_rules! fa {
                    () => {
                        self.f[usize::from(op.a & 15)]
                    };
                }
                macro_rules! fb {
                    () => {
                        self.f[usize::from(op.b & 15)]
                    };
                }
                macro_rules! fc {
                    () => {
                        self.f[usize::from(op.c & 15)]
                    };
                }
                // Number of instructions up to and including this one.
                macro_rules! index {
                    () => {
                        total - ops.len()
                    };
                }
                // Position and time of this instruction.
                macro_rules! here {
                    () => {{
                        let detail: Detail = runs.details.get(start + index!() - 1).copied().unwrap_or_default();
                        detail
                    }};
                }
                macro_rules! now {
                    () => {
                        self.target.wrapping_sub(left as u64) + Cycles::from(here!().cycles)
                    };
                }
                // Leave the run after its last instruction.
                macro_rules! jump {
                    ($target:expr) => {{
                        pc = $target;
                        left -= end.cycles;
                        count += end.count;
                        continue 'runs;
                    }};
                }
                macro_rules! branch_if {
                    ($condition:expr) => {
                        if $condition {
                            pc = pc.wrapping_add(op.imm);
                            left -= i64::from(op.a);
                            count += index!() as u64;
                            continue 'runs;
                        }
                    };
                }
                // Leave the run at this instruction for the handler of an exception.
                macro_rules! leave {
                    ($enter:expr) => {{
                        let here = here!();
                        pc = $enter(pc.wrapping_add(here.offset.into()));
                        left -= i64::from(here.cycles) + i64::from(timing::EXCEPTION);
                        count += index!() as u64 - 1;
                        continue 'runs;
                    }};
                }
                macro_rules! raise {
                    ($cause:expr, $address:expr) => {{
                        let now = now!();
                        leave!(|at| self.raise($cause, at, $address, now))
                    }};
                }
                macro_rules! fault {
                    ($fault:expr) => {{
                        let fault: Fault = $fault;
                        if fault.cause == cause::WAIT {
                            let here = here!();
                            pc = pc.wrapping_add(here.offset.into());
                            left -= i64::from(here.cycles);
                            count += index!() as u64 - 1;
                            self.poll.spoil();
                            break 'runs Flow::Limit;
                        }
                        raise!(fault.cause, Some(fault.address))
                    }};
                }
                // The bus was used, so the limit may have moved, and the run may have to end earlier.
                macro_rules! after_access {
                    () => {
                        if self.bus_used {
                            self.after_bus(mem, bus, runs);
                            left = self.aim(self.target.wrapping_sub(left as u64));
                            if end.cycles > left {
                                let index = index!();
                                let at = Self::last_before(runs, run, index, total, left);
                                ops = ops.get(..at - index).unwrap_or(ops);
                                total = at;
                                end = End::at(runs, run, pc, at);
                            }
                        }
                    };
                }
                macro_rules! load {
                    ($fast:ident, $width:ident, $address:expr) => {{
                        let address: u32 = $address;
                        match mem.$fast(address) {
                            Some(value) => u32::from(value),
                            None => match self.load_slow(mem, bus, address, Width::$width, now!()) {
                                Ok(value) => {
                                    if self.bus_used {
                                        after_access!();
                                        let at = (pc, index!());
                                        if self.poll.hit(at) {
                                            let arrival = Arrival { at, value, time: now!(), count: count + index!() as u64 };
                                            if let Some((cycles, instructions)) = self.poll(mem, bus, arrival, left - end.cycles)
                                            {
                                                left -= cycles;
                                                count += instructions;
                                                after_access!();
                                            }
                                        }
                                    }
                                    value
                                }
                                Err(fault) => fault!(fault),
                            },
                        }
                    }};
                }
                macro_rules! store {
                    ($fast:ident, $width:ident, $int:ty, $address:expr, $value:expr) => {{
                        let (address, value): (u32, u32) = ($address, $value);
                        if self.guarded(address) || !mem.$fast(address, value as $int) {
                            match self.store_slow(mem, bus, address, Width::$width, value, now!()) {
                                Ok(()) => after_access!(),
                                Err(fault) => fault!(fault),
                            }
                        }
                    }};
                }
                macro_rules! at_offset {
                    () => {
                        b!().wrapping_add(op.imm)
                    };
                }
                macro_rules! at_index {
                    () => {
                        b!().wrapping_add(c!())
                    };
                }
                macro_rules! call {
                    ($size:literal, $target:expr) => {{
                        let target: u32 = $target;
                        // the top bits say how far RETW has to turn the window back
                        self.ar[(window + 4 * $size) % 64] =
                            if $size == 0 { end.next } else { $size << 30 | end.next & 0x3FFF_FFFF };
                        if $size != 0 {
                            self.set_callinc($size);
                        }
                        jump!(target)
                    }};
                }
                match op.kind {
                    Kind::Mov => a!() = b!(),
                    Kind::Movi => a!() = op.imm,
                    Kind::Add => a!() = b!().wrapping_add(c!()),
                    Kind::Addx2 => a!() = (b!() << 1).wrapping_add(c!()),
                    Kind::Addx4 => a!() = (b!() << 2).wrapping_add(c!()),
                    Kind::Addx8 => a!() = (b!() << 3).wrapping_add(c!()),
                    Kind::Sub => a!() = b!().wrapping_sub(c!()),
                    Kind::Subx2 => a!() = (b!() << 1).wrapping_sub(c!()),
                    Kind::Subx4 => a!() = (b!() << 2).wrapping_sub(c!()),
                    Kind::Subx8 => a!() = (b!() << 3).wrapping_sub(c!()),
                    Kind::Addi | Kind::Addmi => a!() = b!().wrapping_add(op.imm),
                    Kind::And => a!() = b!() & c!(),
                    Kind::Or => a!() = b!() | c!(),
                    Kind::Xor => a!() = b!() ^ c!(),
                    Kind::Neg => a!() = b!().wrapping_neg(),
                    Kind::Abs => a!() = (b!() as i32).unsigned_abs(),
                    Kind::Moveqz => {
                        if c!() == 0 {
                            a!() = b!();
                        }
                    }
                    Kind::Movnez => {
                        if c!() != 0 {
                            a!() = b!();
                        }
                    }
                    Kind::Movltz => {
                        if (c!() as i32) < 0 {
                            a!() = b!();
                        }
                    }
                    Kind::Movgez => {
                        if c!() as i32 >= 0 {
                            a!() = b!();
                        }
                    }
                    Kind::Movf => {
                        if self.br >> (op.c & 15) & 1 == 0 {
                            a!() = b!();
                        }
                    }
                    Kind::Movt => {
                        if self.br >> (op.c & 15) & 1 != 0 {
                            a!() = b!();
                        }
                    }
                    Kind::Min => a!() = (b!() as i32).min(c!() as i32) as u32,
                    Kind::Max => a!() = (b!() as i32).max(c!() as i32) as u32,
                    Kind::Minu => a!() = b!().min(c!()),
                    Kind::Maxu => a!() = b!().max(c!()),
                    Kind::Salt => a!() = ((b!() as i32) < c!() as i32).into(),
                    Kind::Saltu => a!() = (b!() < c!()).into(),
                    Kind::Sext => {
                        let shift = 31 - op.imm % 32;
                        a!() = ((b!() << shift) as i32 >> shift) as u32;
                    }
                    Kind::Clamps => {
                        let limit = 1i32 << (op.imm % 32);
                        a!() = (b!() as i32).clamp(-limit, limit - 1) as u32;
                    }
                    Kind::Nsa => {
                        let value = b!() as i32;
                        a!() = (value ^ (value >> 31)).leading_zeros() - 1;
                    }
                    Kind::Nsau => a!() = b!().leading_zeros(),

                    Kind::Extui => a!() = b!() >> (op.c & 31) & op.imm,
                    Kind::Slli => a!() = b!().checked_shl(op.imm).unwrap_or(0),
                    Kind::Srli => a!() = b!() >> (op.imm & 31),
                    Kind::Srai => a!() = (b!() as i32 >> (op.imm & 31)) as u32,
                    // SAR holds 32 less the amount
                    Kind::Sll => a!() = b!().checked_shl(32u32.wrapping_sub(self.sar)).unwrap_or(0),
                    Kind::Srl => a!() = (u64::from(b!()) >> (self.sar & 63)) as u32,
                    Kind::Sra => a!() = (i64::from(b!() as i32) >> (self.sar & 63)) as u32,
                    Kind::Src => a!() = ((u64::from(b!()) << 32 | u64::from(c!())) >> (self.sar & 63)) as u32,
                    Kind::Ssr => self.sar = b!() & 31,
                    Kind::Ssl => self.sar = 32 - (b!() & 31),
                    Kind::Ssa8l => self.sar = (b!() & 3) * 8,
                    Kind::Ssa8b => self.sar = 32 - (b!() & 3) * 8,
                    Kind::Ssai => self.sar = op.imm,

                    Kind::Mull => a!() = b!().wrapping_mul(c!()),
                    Kind::Muluh => a!() = (u64::from(b!()) * u64::from(c!()) >> 32) as u32,
                    Kind::Mulsh => a!() = (i64::from(b!() as i32) * i64::from(c!() as i32) >> 32) as u32,
                    Kind::Mul16u => a!() = (b!() & 0xFFFF) * (c!() & 0xFFFF),
                    Kind::Mul16s => a!() = (i32::from(b!() as i16) * i32::from(c!() as i16)) as u32,
                    Kind::Quou | Kind::Quos | Kind::Remu | Kind::Rems => {
                        let (dividend, divisor) = (b!(), c!());
                        if divisor == 0 {
                            raise!(cause::DIVIDE_BY_ZERO, None);
                        }
                        a!() = match op.kind {
                            Kind::Quou => dividend / divisor,
                            Kind::Quos => (dividend as i32).wrapping_div(divisor as i32) as u32,
                            Kind::Remu => dividend % divisor,
                            _ => (dividend as i32).wrapping_rem(divisor as i32) as u32,
                        };
                        left -= if matches!(op.kind, Kind::Quou | Kind::Remu) {
                            timing::divide(dividend, divisor)
                        } else {
                            timing::divide((dividend as i32).unsigned_abs(), (divisor as i32).unsigned_abs())
                        };
                    }
                    Kind::Mac16 => match self.mac16(mem, bus, op.imm, now!()) {
                        Ok(()) => after_access!(),
                        Err(fault) => fault!(fault),
                    },

                    Kind::L8ui => a!() = load!(load8, Byte, at_offset!()),
                    Kind::L16ui => a!() = load!(load16, Half, at_offset!()),
                    Kind::L16si => a!() = load!(load16, Half, at_offset!()) as i16 as u32,
                    Kind::L32i | Kind::L32e => a!() = load!(load32, Word, at_offset!()),
                    // the ones that synchronise ignore the low bits instead of splitting the access
                    Kind::L32ai => a!() = load!(load32, Word, at_offset!() & !3),
                    Kind::L32r => a!() = load!(load32, Word, pc.wrapping_add(op.imm)),
                    Kind::S8i => store!(store8, Byte, u8, at_offset!(), a!()),
                    Kind::S16i => store!(store16, Half, u16, at_offset!(), a!()),
                    Kind::S32i | Kind::S32nb | Kind::S32e => store!(store32, Word, u32, at_offset!(), a!()),
                    Kind::S32ri => store!(store32, Word, u32, at_offset!() & !3, a!()),
                    Kind::S32c1i => match self.compare_and_swap(mem, bus, at_offset!(), a!(), now!()) {
                        Ok(old) => {
                            a!() = old;
                            after_access!();
                        }
                        Err(fault) => fault!(fault),
                    },

                    Kind::Beqz => branch_if!(b!() == 0),
                    Kind::Bnez => branch_if!(b!() != 0),
                    Kind::Bltz => branch_if!((b!() as i32) < 0),
                    Kind::Bgez => branch_if!(b!() as i32 >= 0),
                    Kind::Beqi => branch_if!(b!() == B4CONST[usize::from(op.c & 15)]),
                    Kind::Bnei => branch_if!(b!() != B4CONST[usize::from(op.c & 15)]),
                    Kind::Blti => branch_if!((b!() as i32) < B4CONST[usize::from(op.c & 15)] as i32),
                    Kind::Bgei => branch_if!(b!() as i32 >= B4CONST[usize::from(op.c & 15)] as i32),
                    Kind::Bltui => branch_if!(b!() < B4CONSTU[usize::from(op.c & 15)]),
                    Kind::Bgeui => branch_if!(b!() >= B4CONSTU[usize::from(op.c & 15)]),
                    Kind::Beq => branch_if!(b!() == c!()),
                    Kind::Bne => branch_if!(b!() != c!()),
                    Kind::Blt => branch_if!((b!() as i32) < c!() as i32),
                    Kind::Bltu => branch_if!(b!() < c!()),
                    Kind::Bge => branch_if!(b!() as i32 >= c!() as i32),
                    Kind::Bgeu => branch_if!(b!() >= c!()),
                    Kind::Bnone => branch_if!(b!() & c!() == 0),
                    Kind::Bany => branch_if!(b!() & c!() != 0),
                    Kind::Ball => branch_if!(!b!() & c!() == 0),
                    Kind::Bnall => branch_if!(!b!() & c!() != 0),
                    Kind::Bbc => branch_if!(b!() >> (c!() & 31) & 1 == 0),
                    Kind::Bbs => branch_if!(b!() >> (c!() & 31) & 1 != 0),
                    Kind::Bbci => branch_if!(b!() >> (op.c & 31) & 1 == 0),
                    Kind::Bbsi => branch_if!(b!() >> (op.c & 31) & 1 != 0),
                    Kind::Bf => branch_if!(self.br >> (op.b & 15) & 1 == 0),
                    Kind::Bt => branch_if!(self.br >> (op.b & 15) & 1 != 0),
                    Kind::J => jump!(pc.wrapping_add(op.imm)),
                    Kind::Jx => jump!(b!()),
                    Kind::Call0 => call!(0, pc.wrapping_add(op.imm)),
                    Kind::Call4 => call!(1, pc.wrapping_add(op.imm)),
                    Kind::Call8 => call!(2, pc.wrapping_add(op.imm)),
                    Kind::Call12 => call!(3, pc.wrapping_add(op.imm)),
                    Kind::Callx0 => call!(0, b!()),
                    Kind::Callx4 => call!(1, b!()),
                    Kind::Callx8 => call!(2, b!()),
                    Kind::Callx12 => call!(3, b!()),
                    Kind::Ret => jump!(self.ar[window % 64]),
                    Kind::Entry => {
                        if op.b > 3 || self.ps & (PS_WOE | PS_EXCM) != PS_WOE {
                            raise!(cause::ILLEGAL_INSTRUCTION, None);
                        }
                        let size = self.ps >> PS_CALLINC_SHIFT & 3;
                        let reach = [0, need::A4, need::A8, need::A12][size as usize];
                        if self.denied & reach != 0 {
                            leave!(|at| self.window_overflow(reach, at));
                        }
                        let stack = b!().wrapping_sub(op.imm);
                        self.window = (window + 4 * size as usize) % 64;
                        self.ar[(self.window + usize::from(op.b)) % 64] = stack;
                        self.window_start |= 1 << (self.window / 4);
                        self.update_window();
                    }
                    Kind::Retw => {
                        // or the compiler computes `below` at the start of every run
                        let window = std::hint::black_box(window);
                        let back = self.ar[window % 64];
                        let size = back >> 30;
                        // the caller's frame starts where the nearest one below does, if it is still in the registers
                        let base = window as u32 / 4;
                        let below = (self.window_start << 16 | self.window_start) >> (base + 13) & 7;
                        let nearest = below.leading_zeros().wrapping_sub(28); // 1 to 3, unless there is none
                        if size == 0 || self.ps & (PS_WOE | PS_EXCM) != PS_WOE || below != 0 && nearest != size {
                            raise!(cause::ILLEGAL_INSTRUCTION, None);
                        }
                        if below == 0 {
                            leave!(|at| self.window_underflow(size, at));
                        }
                        self.window_start &= !(1 << base);
                        self.window = (window + 64 - 4 * size as usize) % 64;
                        self.update_window();
                        jump!(pc & 0xC000_0000 | back & 0x3FFF_FFFF)
                    }
                    Kind::Movsp => {
                        let window = std::hint::black_box(window);
                        let below = (self.window_start << 16 | self.window_start) >> (window / 4 + 13) & 7;
                        if below == 0 {
                            raise!(cause::ALLOCA, None);
                        }
                        a!() = b!();
                    }
                    Kind::Loop | Kind::Loopnez | Kind::Loopgtz => {
                        let times = b!();
                        self.lcount = times.wrapping_sub(1);
                        self.lbeg = end.next;
                        self.lend = pc.wrapping_add(op.imm);
                        self.loop_end = if self.lcount == 0 || self.ps & PS_EXCM != 0 { NO_LOOP } else { self.lend };
                        let skip = match op.kind {
                            Kind::Loopnez => times == 0,
                            Kind::Loopgtz => times as i32 <= 0,
                            _ => false,
                        };
                        if skip {
                            left -= i64::from(timing::BRANCH);
                            jump!(self.lend)
                        }
                    }

                    Kind::Nop | Kind::Memw | Kind::Extw | Kind::Isync | Kind::Rsync | Kind::Esync | Kind::Dsync | Kind::Excw => {}
                    Kind::RsrCcount => {
                        self.poll.spoil();
                        a!() = self.ccount(now!());
                    }
                    Kind::Rsr => a!() = self.read_special(op.imm as u8, now!()),
                    Kind::Rur => a!() = self.read_user(op.imm as u8),
                    Kind::Wur => {
                        let now = now!();
                        self.write_user(bus, op.imm as u8, a!(), now);
                    }
                    Kind::Wsr | Kind::Xsr if !ops.is_empty() => {
                        // one of those that change nothing but themselves; `runs` puts the others at the end
                        let now = now!();
                        let (new, old) = (a!(), self.read_special(op.imm as u8, now));
                        self.write_special(op.imm as u8, new, now);
                        if op.kind == Kind::Xsr {
                            a!() = old;
                        }
                    }
                    // registers outside the core belong to the debug and trace units, which are not there
                    Kind::Rer => a!() = 0,
                    Kind::Pitlb | Kind::Pdtlb | Kind::Ritlb0 | Kind::Ritlb1 | Kind::Rdtlb0 | Kind::Rdtlb1 => self.read_tlb(*op),

                    Kind::Andb
                    | Kind::Andbc
                    | Kind::Orb
                    | Kind::Orbc
                    | Kind::Xorb
                    | Kind::Any4
                    | Kind::All4
                    | Kind::Any8
                    | Kind::All8 => self.combine_bools(*op),

                    Kind::Lsi => fa!() = load!(load32, Word, at_offset!()),
                    Kind::Lsx => fa!() = load!(load32, Word, at_index!()),
                    // with P, the address is increased after the access
                    Kind::Lsip | Kind::Lsxp => {
                        let next = if op.kind == Kind::Lsip { at_offset!() } else { at_index!() };
                        fa!() = load!(load32, Word, b!());
                        b!() = next;
                    }
                    Kind::Ssi => store!(store32, Word, u32, at_offset!(), fa!()),
                    Kind::Ssx => store!(store32, Word, u32, at_index!(), fa!()),
                    Kind::Ssip | Kind::Ssxp => {
                        let next = if op.kind == Kind::Ssip { at_offset!() } else { at_index!() };
                        store!(store32, Word, u32, b!(), fa!());
                        b!() = next;
                    }
                    Kind::MovS => fa!() = fb!(),
                    Kind::AbsS => fa!() = fb!() & 0x7FFF_FFFF,
                    Kind::NegS => fa!() = fb!() ^ 0x8000_0000,
                    Kind::Rfr => a!() = fb!(),
                    Kind::Wfr => fa!() = b!(),
                    Kind::MoveqzS => {
                        if c!() == 0 {
                            fa!() = fb!();
                        }
                    }
                    Kind::MovnezS => {
                        if c!() != 0 {
                            fa!() = fb!();
                        }
                    }
                    Kind::MovltzS => {
                        if (c!() as i32) < 0 {
                            fa!() = fb!();
                        }
                    }
                    Kind::MovgezS => {
                        if c!() as i32 >= 0 {
                            fa!() = fb!();
                        }
                    }
                    Kind::MovfS => {
                        if self.br >> (op.c & 15) & 1 == 0 {
                            fa!() = fb!();
                        }
                    }
                    Kind::MovtS => {
                        if self.br >> (op.c & 15) & 1 != 0 {
                            fa!() = fb!();
                        }
                    }
                    Kind::AddS => fa!() = self.fp_add(fb!(), fc!()),
                    Kind::SubS => fa!() = self.fp_sub(fb!(), fc!()),
                    Kind::MulS => fa!() = self.fp_mul(fb!(), fc!()),
                    Kind::MaddS => fa!() = self.fp_mul_add(fa!(), fb!(), fc!(), false),
                    Kind::MsubS => fa!() = self.fp_mul_add(fa!(), fb!(), fc!(), true),
                    Kind::RoundS | Kind::TruncS | Kind::FloorS | Kind::CeilS | Kind::UtruncS => {
                        a!() = self.fp_to_int(op.kind, fb!(), op.imm);
                    }
                    Kind::FloatS | Kind::UfloatS => fa!() = self.fp_from_int(op.kind, b!(), op.imm),
                    Kind::UnS | Kind::OeqS | Kind::UeqS | Kind::OltS | Kind::UltS | Kind::OleS | Kind::UleS => {
                        let result = self.fp_compare(op.kind, fb!(), fc!());
                        let bit = op.a & 15;
                        self.br = self.br & !(1 << bit) | u32::from(result) << bit;
                    }
                    Kind::MaddnS | Kind::DivnS | Kind::ConstS | Kind::Div0S | Kind::Recip0S | Kind::Sqrt0S | Kind::Rsqrt0S => {
                        self.fp_step(*op);
                    }
                    Kind::Nexp01S | Kind::MksadjS | Kind::MkdadjS | Kind::AddexpS | Kind::AddexpmS => self.fp_step(*op),

                    Kind::Pie => match self.vector_op(mem, bus, *op, now!()) {
                        Ok(()) => after_access!(),
                        Err(crate::transfer::Failure::Fault(fault)) => fault!(fault),
                        Err(crate::transfer::Failure::Unknown) => {
                            let here = here!();
                            let reason = format!("the instruction `{}` is not simulated", crate::disasm::text(*op, pc, 3));
                            pc = pc.wrapping_add(here.offset.into());
                            left -= i64::from(here.cycles);
                            count += index!() as u64 - 1;
                            break 'runs Flow::Lockup(reason);
                        }
                    },

                    // everything else is the last instruction of its run
                    _ => {
                        let begin = self.target.wrapping_sub(left as u64);
                        let here = here!();
                        let at = pc.wrapping_add(here.offset.into());
                        let outcome = self.system(*op, at, begin + end.cycles as u64);
                        match outcome {
                            Outcome::Raise(cause) => raise!(cause, None),
                            Outcome::Next => left = self.aim(begin),
                            Outcome::Jump(target) => {
                                left = self.aim(begin);
                                jump!(target)
                            }
                            Outcome::Lockup(reason) => {
                                pc = at;
                                left -= i64::from(here.cycles);
                                count += index!() as u64 - 1;
                                break 'runs Flow::Lockup(reason);
                            }
                        }
                    }
                }
            }

            left -= end.cycles;
            count += end.count;
            pc = end.next;
            if pc == self.loop_end {
                pc = self.lbeg;
                self.lcount -= 1;
                if self.lcount == 0 {
                    self.loop_end = NO_LOOP;
                }
            }
        };
        self.pc = pc;
        self.cycles = self.target.wrapping_sub(left as u64);
        self.instructions += count;
        flow
    }

    /// How many operations of the run may be executed: the first `at least`, and then as long as time is left.
    fn last_before(runs: &Runs, run: Run, at_least: usize, count: usize, left: i64) -> usize {
        (at_least..count).find(|&index| i64::from(runs.before(run, index).cycles) >= left).unwrap_or(count)
    }

    /// Something about this run needs a closer look: it does not fit into the time left, a loop ends inside, or it uses
    /// something it cannot have.
    #[cold]
    #[inline(never)]
    fn careful(&mut self, mem: &mut Memory, runs: &mut Runs, run: Run, pc: u32, left: i64, now: Cycles) -> Careful {
        self.poll.spoilt = true;
        let first = runs.before(run, 0).needs & self.denied;
        if first & need::STEP != 0 {
            if self.breakpoints.contains(&pc) && self.stepping_over != Some(pc) {
                return Careful::Breakpoint;
            }
            if let Some(target) = self.debug_step(pc) {
                return Careful::Jump(target);
            }
        }
        self.stepping_over = None;
        if first & (need::A4 | need::A8 | need::A12) != 0 {
            return Careful::Jump(self.window_overflow(first, pc));
        }
        if first & (need::FPU | need::VECTOR) != 0 {
            let coprocessor = if first & need::FPU != 0 { 0 } else { 3 };
            return Careful::Jump(self.raise(cause::COPROCESSOR_DISABLED + coprocessor, pc, None, now));
        }
        if first & need::MEMORY != 0
            && let Some(op) = runs.ops.get(run.start as usize)
            && let Some(target) = self.check_addresses(*op, pc, now)
        {
            return Careful::Jump(target);
        }
        if first != 0 {
            return Careful::Cut(1);
        }
        let mut count = usize::from(run.count);
        let distance = self.loop_end.wrapping_sub(pc);
        if distance < u32::from(run.length)
            && let Some(inside) = (1..count).find(|&index| u32::from(runs.before(run, index).offset) == distance)
        {
            runs.split(mem, pc, self.loop_end);
            count = inside;
        }
        let denied = (0..count).find(|&index| runs.before(run, index).needs & self.denied != 0).unwrap_or(count);
        Careful::Cut(Self::last_before(runs, run, 1, denied, left))
    }
}
