//! The hot loop: one big match over decoded instructions.
//!
//! Rare or bulky instructions live elsewhere and are never inlined here, so that the common ones keep the loop's state in
//! host registers.

use crate::cpu::Cpu;
use crate::csr::Moment;
use crate::op::Kind;
use crate::runs::{Detail, Run, Runs};
use crate::trap::{Fault, cause};
use crate::trigger::Access;
use crate::{Bus, Cycles, Memory, Width};
use corekit::Arrival;

/// Why the hot loop ended.
#[derive(Debug)]
pub(crate) enum Flow {
    /// `Cpu::limit` was reached.
    Limit,
    /// There is no code at `Cpu::pc`.
    Fetch,
    Breakpoint,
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
                match runs.find(mem, &self.config, pc, self.room(pc)) {
                    Some(found) => run = found,
                    None => break Flow::Fetch,
                }
            }
            let start = run.start as usize;
            let Some(mut ops) = runs.ops.get(start..start + usize::from(run.count)) else { break Flow::Fetch };
            let mut end = End { next: pc.wrapping_add(run.length.into()), cycles: run.cycles.into(), count: run.count.into() };
            if end.cycles > left || self.stepping {
                match self.careful(runs, run, pc, left) {
                    Careful::Cut(at) => {
                        let Some(cut) = runs.ops.get(start..start + at) else { break Flow::Fetch };
                        ops = cut;
                        end = End::at(runs, run, pc, at);
                    }
                    Careful::Jump(target) => {
                        pc = target;
                        left -= i64::from(self.config.timing.trap);
                        if self.limit == 0 {
                            left = self.aim(self.target.wrapping_sub(left as u64));
                        }
                        continue;
                    }
                    Careful::Breakpoint => break Flow::Breakpoint,
                }
            }

            // `op` stays a reference: only the fields that an instruction uses are loaded then
            let mut total = ops.len();
            while let Some((op, rest)) = ops.split_first() {
                ops = rest;

                macro_rules! d {
                    () => {
                        self.x[usize::from(op.d % 64)]
                    };
                }
                macro_rules! s {
                    () => {
                        self.x[usize::from(op.s % 64)]
                    };
                }
                macro_rules! t {
                    () => {
                        self.x[usize::from(op.t % 64)]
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
                            pc = pc.wrapping_add(op.i);
                            left -= i64::from(op.d);
                            count += index!() as u64;
                            continue 'runs;
                        }
                    };
                }
                // Leave the run at this instruction for the handler of an exception.
                macro_rules! fault {
                    ($fault:expr) => {{
                        let (fault, here): (Fault, Detail) = ($fault, here!());
                        let now = now!();
                        pc = self.raise(fault, pc.wrapping_add(here.offset.into()), now);
                        left -= i64::from(here.cycles) + i64::from(self.config.timing.trap);
                        count += index!() as u64 - 1;
                        if self.limit == 0 {
                            left = self.aim(self.target.wrapping_sub(left as u64));
                        }
                        continue 'runs;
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
                    ($get:ident, $width:ident, $int:ty) => {{
                        let address = s!().wrapping_add(op.i);
                        let value = match self.loads.find(address, Width::$width.bytes()).and_then(|at| mem.$get(at)) {
                            Some(value) => value.into(),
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
                        };
                        d!() = value as $int as u32;
                    }};
                }
                macro_rules! store {
                    ($put:ident, $width:ident, $int:ty) => {{
                        let (address, value) = (s!().wrapping_add(op.i), t!());
                        let done = match self.stores.find(address, Width::$width.bytes()) {
                            Some(at) => mem.$put(at, value as $int),
                            None => false,
                        };
                        if !done {
                            match self.store_slow(mem, bus, address, Width::$width, value, now!()) {
                                Ok(()) => after_access!(),
                                Err(fault) => fault!(fault),
                            }
                        }
                    }};
                }
                match op.kind {
                    Kind::Li => d!() = op.i,
                    Kind::Auipc => d!() = pc.wrapping_add(op.i),
                    Kind::Mv => d!() = s!(),
                    Kind::Addi => d!() = s!().wrapping_add(op.i),
                    Kind::Slti => d!() = ((s!() as i32) < op.i as i32).into(),
                    Kind::Sltiu => d!() = (s!() < op.i).into(),
                    Kind::Xori => d!() = s!() ^ op.i,
                    Kind::Ori => d!() = s!() | op.i,
                    Kind::Andi => d!() = s!() & op.i,
                    Kind::Slli => d!() = s!() << (op.i % 32),
                    Kind::Srli => d!() = s!() >> (op.i % 32),
                    Kind::Srai => d!() = (s!() as i32 >> (op.i % 32)) as u32,
                    Kind::Add => d!() = s!().wrapping_add(t!()),
                    Kind::Sub => d!() = s!().wrapping_sub(t!()),
                    Kind::Sll => d!() = s!() << (t!() % 32),
                    Kind::Slt => d!() = ((s!() as i32) < t!() as i32).into(),
                    Kind::Sltu => d!() = (s!() < t!()).into(),
                    Kind::Xor => d!() = s!() ^ t!(),
                    Kind::Srl => d!() = s!() >> (t!() % 32),
                    Kind::Sra => d!() = (s!() as i32 >> (t!() % 32)) as u32,
                    Kind::Or => d!() = s!() | t!(),
                    Kind::And => d!() = s!() & t!(),

                    Kind::Mul => d!() = s!().wrapping_mul(t!()),
                    Kind::Mulh => d!() = (i64::from(s!() as i32) * i64::from(t!() as i32) >> 32) as u32,
                    Kind::Mulhsu => d!() = (i64::from(s!() as i32) * i64::from(t!()) >> 32) as u32,
                    Kind::Mulhu => d!() = (u64::from(s!()) * u64::from(t!()) >> 32) as u32,
                    Kind::Div | Kind::Divu | Kind::Rem | Kind::Remu => {
                        let (dividend, divisor) = (s!(), t!());
                        d!() = divide(op.kind, dividend, divisor);
                        left -= self.divide_time(op.kind, dividend, divisor);
                    }

                    Kind::Lw => load!(get32, Word, u32),
                    Kind::Lbu => load!(get8, Byte, u8),
                    Kind::Lhu => load!(get16, Half, u16),
                    Kind::Lb => load!(get8, Byte, i8),
                    Kind::Lh => load!(get16, Half, i16),
                    Kind::Sw => store!(put32, Word, u32),
                    Kind::Sb => store!(put8, Byte, u8),
                    Kind::Sh => store!(put16, Half, u16),

                    Kind::Beq => branch_if!(s!() == t!()),
                    Kind::Bne => branch_if!(s!() != t!()),
                    Kind::Blt => branch_if!((s!() as i32) < t!() as i32),
                    Kind::Bge => branch_if!(s!() as i32 >= t!() as i32),
                    Kind::Bltu => branch_if!(s!() < t!()),
                    Kind::Bgeu => branch_if!(s!() >= t!()),

                    Kind::J => jump!(pc.wrapping_add(op.i)),
                    Kind::Jal => {
                        d!() = end.next;
                        jump!(pc.wrapping_add(op.i))
                    }
                    Kind::Jr => jump!(s!().wrapping_add(op.i) & !1),
                    Kind::Jalr => {
                        let target = s!().wrapping_add(op.i) & !1;
                        d!() = end.next;
                        jump!(target)
                    }

                    Kind::Fence => {}
                    Kind::Illegal => fault!(Fault { cause: cause::ILLEGAL, value: op.i }),
                    Kind::Ebreak => {
                        let at = pc.wrapping_add(here!().offset.into());
                        fault!(Fault { cause: cause::BREAKPOINT, value: at })
                    }
                    Kind::Ecall => {
                        let cause = if self.machine { cause::CALL_FROM_MACHINE } else { cause::CALL_FROM_USER };
                        fault!(Fault { cause, value: 0 })
                    }
                    Kind::Mret => {
                        if !self.machine {
                            fault!(Fault { cause: cause::ILLEGAL, value: 0x3020_0073 });
                        }
                        self.poll.spoil();
                        let target = self.leave_trap();
                        if self.lines & self.open != 0 {
                            self.limit = 0;
                        }
                        if self.limit == 0 {
                            left = self.aim(self.target.wrapping_sub(left as u64));
                        }
                        jump!(target)
                    }
                    Kind::Wfi => {
                        if !self.sleep() {
                            fault!(Fault { cause: cause::ILLEGAL, value: 0x1050_0073 });
                        }
                        left = self.aim(self.target.wrapping_sub(left as u64));
                    }
                    Kind::CsrRead | Kind::Csr => {
                        let at = Moment { now: now!(), instructions: self.instructions + count + index!() as u64 - 1 };
                        match self.csr(mem, bus, *op, at) {
                            Ok(old) => d!() = old,
                            Err(fault) => fault!(fault),
                        }
                        after_access!();
                        if self.limit == 0 {
                            left = self.aim(self.target.wrapping_sub(left as u64));
                        }
                    }
                    Kind::LrW | Kind::ScW | Kind::Amo => match self.atomic(mem, bus, *op, now!()) {
                        Ok(old) => {
                            d!() = old;
                            after_access!();
                        }
                        Err(fault) => fault!(fault),
                    },

                    Kind::Sh1add => d!() = (s!() << 1).wrapping_add(t!()),
                    Kind::Sh2add => d!() = (s!() << 2).wrapping_add(t!()),
                    Kind::Sh3add => d!() = (s!() << 3).wrapping_add(t!()),
                    Kind::Andn => d!() = s!() & !t!(),
                    Kind::Orn => d!() = s!() | !t!(),
                    Kind::Xnor => d!() = !(s!() ^ t!()),
                    Kind::Min => d!() = (s!() as i32).min(t!() as i32) as u32,
                    Kind::Minu => d!() = s!().min(t!()),
                    Kind::Max => d!() = (s!() as i32).max(t!() as i32) as u32,
                    Kind::Maxu => d!() = s!().max(t!()),
                    Kind::Rol => d!() = s!().rotate_left(t!() % 32),
                    Kind::Ror => d!() = s!().rotate_right(t!() % 32),
                    Kind::Rori => d!() = s!().rotate_right(op.i % 32),
                    Kind::Clz => d!() = s!().leading_zeros(),
                    Kind::Ctz => d!() = s!().trailing_zeros(),
                    Kind::Cpop => d!() = s!().count_ones(),
                    Kind::SextB => d!() = s!() as i8 as u32,
                    Kind::SextH => d!() = s!() as i16 as u32,
                    Kind::ZextH => d!() = s!() & 0xFFFF,
                    Kind::OrcB => d!() = u32::from_le_bytes(s!().to_le_bytes().map(|byte| if byte == 0 { 0 } else { 0xFF })),
                    Kind::Rev8 => d!() = s!().swap_bytes(),
                    Kind::Bclr => d!() = s!() & !(1 << (t!() % 32)),
                    Kind::Bext => d!() = s!() >> (t!() % 32) & 1,
                    Kind::Binv => d!() = s!() ^ 1 << (t!() % 32),
                    Kind::Bset => d!() = s!() | 1 << (t!() % 32),
                    Kind::Bexti => d!() = s!() >> (op.i % 32) & 1,
                    Kind::Pack => d!() = s!() & 0xFFFF | t!() << 16,
                    Kind::Packh => d!() = s!() & 0xFF | (t!() & 0xFF) << 8,
                    Kind::Brev8 => d!() = s!().swap_bytes().reverse_bits(),
                    Kind::Zip => d!() = zip(s!()),
                    Kind::Unzip => d!() = unzip(s!()),
                }
            }
            pc = end.next;
            left -= end.cycles;
            count += end.count;
        };
        self.pc = pc;
        self.cycles = self.target.wrapping_sub(left as u64);
        self.instructions += count;
        flow
    }

    /// The largest number of operations, at least `at_least`, that are over when `left` cycles have passed.
    fn last_before(runs: &Runs, run: Run, at_least: usize, count: usize, left: i64) -> usize {
        (at_least..count).find(|&index| i64::from(runs.before(run, index).cycles) >= left).unwrap_or(count)
    }

    /// Time runs out within this run, or somebody wants to stop at an instruction.
    #[cold]
    #[inline(never)]
    fn careful(&mut self, runs: &Runs, run: Run, pc: u32, left: i64) -> Careful {
        self.poll.spoilt = true;
        if self.stepping {
            if self.breakpoints.contains(&pc) && self.stepping_over != Some(pc) {
                return Careful::Breakpoint;
            }
            self.stepping_over = None;
            if self.triggers.matches(pc, 1, Access::Execute, self.machine) {
                let now = self.target.wrapping_sub(left as u64);
                return Careful::Jump(self.raise(Fault { cause: cause::BREAKPOINT, value: pc }, pc, now));
            }
            return Careful::Cut(1);
        }
        Careful::Cut(Self::last_before(runs, run, 1, run.count.into(), left))
    }

    /// The loop being watched has come round, see `corekit::Poll::arrive`.
    #[cold]
    #[inline(never)]
    fn poll<B: Bus>(&mut self, mem: &Memory, bus: &mut B, arrival: Arrival, room: i64) -> Option<(i64, u64)> {
        let mut state = [0; 40];
        state[..32].copy_from_slice(&self.x[..32]);
        // writing any other register spoils the round
        let others = [self.mstatus, self.mie, self.mscratch, self.mepc, self.mcause, self.mtval];
        state[32..38].copy_from_slice(&others);
        if self.poll.takes_command()
            && let Some(instructions) = self.commands(&state, mem, bus, arrival)
        {
            return Some((0, instructions));
        }
        let was_active = self.poll.active;
        let skipped = self.poll.arrive(&state, mem, arrival, room);
        if self.poll.active && !was_active {
            self.stores.clear(); // so that it hears of every store
        }
        skipped
    }

    /// The loop gives a command in every round. Skips those that would be the same: moves `target`, and with it the time, and returns
    /// the instructions.
    fn commands<B: Bus>(&mut self, state: &[u32; 40], mem: &Memory, bus: &mut B, arrival: Arrival) -> Option<u64> {
        let arrival = Arrival { count: self.instructions + arrival.count, ..arrival };
        let round = self.poll.round(state, mem, arrival);
        let limit = bus.again(self.core, arrival.time);
        let ((cycles, instructions), limit) = (round?, limit?.min(self.until));
        let rounds = limit.saturating_sub(arrival.time).checked_div(cycles).filter(|rounds| *rounds != 0)?;
        bus.pass(self.core, rounds * cycles);
        self.poll.passed(rounds * cycles, rounds * instructions);
        self.target += rounds * cycles;
        self.bus_used = true;
        Some(rounds * instructions)
    }

    fn divide_time(&self, kind: Kind, dividend: u32, divisor: u32) -> i64 {
        let timing = self.config.timing;
        let size = |value: u32| if matches!(kind, Kind::Div | Kind::Rem) { (value as i32).unsigned_abs() } else { value };
        let bits = size(divisor).leading_zeros().saturating_sub(size(dividend).leading_zeros());
        i64::from(timing.divide) + i64::from(bits.checked_div(timing.divide_bits.into()).unwrap_or(0))
    }
}

/// "M" Extension, table "Semantics for division by zero and division overflow".
fn divide(kind: Kind, dividend: u32, divisor: u32) -> u32 {
    let (a, b) = (dividend as i32, divisor as i32);
    match kind {
        Kind::Div => {
            if b == 0 {
                u32::MAX
            } else {
                a.wrapping_div(b) as u32
            }
        }
        Kind::Divu => dividend.checked_div(divisor).unwrap_or(u32::MAX),
        Kind::Rem => {
            if b == 0 {
                dividend
            } else {
                a.wrapping_rem(b) as u32
            }
        }
        _ => dividend.checked_rem(divisor).unwrap_or(dividend),
    }
}

fn zip(value: u32) -> u32 {
    (0..16).fold(0, |out, n| out | (value >> n & 1) << (2 * n) | (value >> (n + 16) & 1) << (2 * n + 1))
}

fn unzip(value: u32) -> u32 {
    (0..16).fold(0, |out, n| out | (value >> (2 * n) & 1) << n | (value >> (2 * n + 1) & 1) << (n + 16))
}
