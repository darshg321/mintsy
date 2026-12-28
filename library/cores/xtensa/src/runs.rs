//! The cache of decoded instructions.
//!
//! A run is a piece of code that is entered at its start only: it ends after a jump, after an instruction that changes
//! how others behave, at the end of a zero-overhead loop, and at the end of a page. Conditional branches leave it early
//! when they are taken. Each core has its own cache.
//!
//! Runs are kept by position in memory, so they survive when flash pages are mapped elsewhere and work at every address
//! that shows them; all displacements count from the start of the run. On top is a small table by address, for speed.

use crate::decode::{decode, length};
use crate::memory::{Memory, PAGE};
use crate::op::{Form, Kind, Op};
use crate::{sr, timing};

/// What an instruction needs. `Cpu::denied` says what it would not get right now.
pub(crate) mod need {
    /// Registers a4 to a7, a8 to a11, a12 to a15: denied while they still belong to another function.
    pub const A4: u8 = 1;
    pub const A8: u8 = 2;
    pub const A12: u8 = 4;
    /// Coprocessors 0 and 3.
    pub const FPU: u8 = 8;
    pub const VECTOR: u8 = 16;
    /// Loads and stores: denied while each address has to be looked at.
    pub const MEMORY: u8 = 32;
    /// Every instruction: denied while single-stepping.
    pub const STEP: u8 = 64;
}

const SLOTS: usize = 1 << 13;
const LONGEST: usize = 32;
/// Start over when more than this has been decoded, a hundred times what a large program has.
const MOST_OPS: usize = 1 << 24;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Run {
    /// Address, in the table by address.
    pub pc: u32,
    /// Index of the first operation.
    pub start: u32,
    /// Number of operations.
    pub count: u8,
    /// In bytes.
    pub length: u8,
    /// If no branch leaves it.
    pub cycles: u8,
    pub needs: u8,
}

/// What came before an operation in its run, and what it needs.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Detail {
    pub offset: u8,
    pub cycles: u8,
    pub needs: u8,
}

/// Index into `Runs::all` plus one for every byte of a page; zero is none.
type Page = Option<Box<[u32; PAGE as usize]>>;

#[derive(Debug)]
pub(crate) struct Runs {
    pub table: Box<[Run; SLOTS]>,
    pub ops: Vec<Op>,
    pub details: Vec<Detail>,
    all: Vec<Run>,
    pages: Vec<Page>,
    /// Positions where some zero-overhead loop ends.
    loop_ends: Vec<u32>,
    contents: u64,
    layout: u64,
}

impl Default for Runs {
    fn default() -> Self {
        Self {
            table: empty_table(),
            ops: Vec::new(),
            details: Vec::new(),
            all: Vec::new(),
            pages: Vec::new(),
            loop_ends: Vec::new(),
            contents: 0,
            layout: 0,
        }
    }
}

const NOTHING: Run = Run { pc: 0, start: 0, count: 0, length: 0, cycles: 0, needs: 0 };

/// Every slot holds an address that belongs into another slot.
fn empty_table() -> Box<[Run; SLOTS]> {
    let table: Result<Box<[Run; SLOTS]>, _> = vec![NOTHING; SLOTS].into_boxed_slice().try_into();
    let mut table = table.unwrap_or_else(|_| unreachable!("the length is SLOTS"));
    table[Runs::slot(0)].pc = 4;
    table
}

impl Runs {
    #[inline(always)]
    pub fn slot(pc: u32) -> usize {
        (pc ^ (pc >> 13)) as usize % SLOTS
    }

    /// Forget what is no longer true. To be called whenever `mem` may have changed.
    pub fn sync(&mut self, mem: &Memory) {
        if self.contents != mem.contents() || self.ops.len() > MOST_OPS {
            *self = Self { contents: mem.contents(), layout: mem.layout(), ..Self::default() };
        } else if self.layout != mem.layout() {
            self.table = empty_table();
            self.layout = mem.layout();
        }
    }

    /// Whether `sync` would do something.
    #[inline]
    pub fn stale(&self, mem: &Memory) -> bool {
        self.contents != mem.contents() || self.layout != mem.layout()
    }

    /// The run at an address that is not in the table. `None` if there is no code.
    #[cold]
    #[inline(never)]
    pub fn find(&mut self, mem: &mut Memory, pc: u32) -> Option<Run> {
        let at = mem.code(pc)?;
        let (page, offset) = ((at / PAGE) as usize, (at % PAGE) as usize);
        let known = self.pages.get(page).and_then(Option::as_ref).map_or(0, |page| page[offset]);
        let run = if let Some(run) = self.all.get((known as usize).wrapping_sub(1)) {
            *run
        } else {
            let (run, whole) = self.build(mem, pc, at)?;
            if whole {
                self.all.push(run);
                if self.pages.len() <= page {
                    self.pages.resize_with(page + 1, || None);
                }
                self.pages[page].get_or_insert_with(|| Box::new([0; PAGE as usize]))[offset] = self.all.len() as u32;
            }
            run
        };
        let run = Run { pc, ..run };
        self.table[Self::slot(pc)] = run;
        Some(run)
    }

    /// A loop ends inside the run at `pc`: remember that, and take the run apart.
    #[cold]
    #[inline(never)]
    pub fn split(&mut self, mem: &Memory, pc: u32, end: u32) {
        let Some(at) = mem.code(pc) else { return };
        let end = at.wrapping_add(end.wrapping_sub(pc));
        if !self.loop_ends.contains(&end) {
            self.loop_ends.push(end);
        }
        if let Some(Some(page)) = self.pages.get_mut((at / PAGE) as usize) {
            page[(at % PAGE) as usize] = 0;
        }
        self.table[Self::slot(pc)] = if Self::slot(pc) == Self::slot(0) { Run { pc: 4, ..NOTHING } } else { NOTHING };
    }

    /// Decode from `pc`, which is at position `start` in memory. The second result is false for an instruction that
    /// reaches into the next page: what is mapped there may change, so that is not kept by position.
    fn build(&mut self, mem: &mut Memory, pc: u32, start: u32) -> Option<(Run, bool)> {
        let page_end = (start / PAGE + 1) * PAGE;
        let first = self.ops.len();
        let mut at = start;
        let mut cycles = 0;
        let mut needs = 0;
        // registers whose value is late, and the cycle at which it is there
        let mut late = [0u32; 16];
        loop {
            let word = read_word(mem, pc, start, at);
            let bytes = length(word as u8);
            let offset = at - start;
            if at + bytes > page_end {
                if offset != 0 {
                    break; // a run of its own
                }
                let tail = mem.code(pc.wrapping_add(bytes - 1))?;
                mem.mark(tail, 1);
            }
            let mut op = decode(word, at).unwrap_or(Op::ILLEGAL);
            let (reads, writes) = (op.reads(), op.writes());
            let ready = (0..16).filter(|index| reads >> index & 1 != 0).map(|index| late[index]).max().unwrap_or(0);
            let before = Detail { offset: offset as u8, cycles: cycles as u8, needs: needs_of(op, reads | writes) };
            cycles = ready.max(cycles) + 1;
            for (index, late) in late.iter_mut().enumerate() {
                if writes >> index & 1 != 0 {
                    *late = cycles - 1 + timing::latency(op);
                }
            }
            needs |= before.needs;
            let (_, form) = op.kind.describe();
            match form {
                Form::Branch
                | Form::BranchZero
                | Form::BranchConst
                | Form::BranchConstUnsigned
                | Form::BranchBit
                | Form::BranchBool => {
                    op.a = (cycles + timing::BRANCH) as u8;
                    op.imm = op.imm.wrapping_add(offset);
                }
                Form::Literal | Form::Jump | Form::Call | Form::Loop => op.imm = op.imm.wrapping_add(offset),
                _ => {}
            }
            if timing::jumps(op) {
                cycles += timing::BRANCH;
            }
            if form == Form::Loop {
                // the body comes next, and must not run into what follows it
                let end = start.wrapping_add(op.imm);
                if !self.loop_ends.contains(&end) {
                    self.loop_ends.push(end);
                }
            }
            self.ops.push(op);
            self.details.push(before);
            at += bytes;
            let count = self.ops.len() - first;
            if ends_run(op) || count == LONGEST || cycles > 200 || at >= page_end || self.loop_ends.contains(&at) {
                break;
            }
        }
        mem.mark(start, at.min(page_end) - start);
        let run = Run {
            pc,
            start: first as u32,
            count: (self.ops.len() - first) as u8,
            length: (at - start) as u8,
            cycles: cycles as u8,
            needs,
        };
        Some((run, at <= page_end))
    }

    /// Position, cycles and needs at operation `index` of a run, or at its end.
    #[inline]
    pub fn before(&self, run: Run, index: usize) -> Detail {
        if index >= usize::from(run.count) {
            return Detail { offset: run.length, cycles: run.cycles, needs: 0 };
        }
        self.details.get(run.start as usize + index).copied().unwrap_or_default()
    }
}

/// Four bytes at position `at`, in a run that starts at `pc` and `start`. The last ones may be on the next page, which can be
/// anywhere, or missing.
fn read_word(mem: &Memory, pc: u32, start: u32, at: u32) -> u32 {
    let byte = |index: u32| {
        let same_page = (at + index) / PAGE == start / PAGE;
        let from = if same_page { Some(at + index) } else { mem.code(pc.wrapping_add(at - start + index)) };
        from.and_then(|from| mem.bytes().get(from as usize)).copied().unwrap_or(0)
    };
    u32::from_le_bytes([byte(0), byte(1), byte(2), byte(3)])
}

fn needs_of(op: Op, registers: u32) -> u8 {
    let window = match registers {
        0..=0xF => 0,
        0x10..=0xFF => need::A4,
        0x100..=0xFFF => need::A8,
        _ => need::A12,
    };
    let (_, form) = op.kind.describe();
    let coprocessor = match form {
        Form::Pie => need::VECTOR | if crate::pie::touches_fpu(op) { need::FPU } else { 0 },
        Form::ReadSpecial | Form::WriteSpecial if matches!(op.kind, Kind::Rur | Kind::Wur) => match op.imm as u8 {
            sr::THREADPTR => 0,
            sr::FCR | sr::FSR => need::FPU,
            _ => need::VECTOR,
        },
        Form::Fabc | Form::Fab | Form::FaImm | Form::FromCore | Form::ToCore | Form::ToInt | Form::FromInt => need::FPU,
        Form::Fcompare | Form::FmoveCore | Form::FmoveBool | Form::Fload | Form::Fstore => need::FPU,
        Form::FloadUpdate | Form::FstoreUpdate | Form::FloadIndex | Form::FstoreIndex => need::FPU,
        Form::FloadIndexUpdate | Form::FstoreIndexUpdate => need::FPU,
        _ => 0,
    };
    let memory = match form {
        Form::Load | Form::Store | Form::Swap | Form::Literal | Form::Fload | Form::Fstore | Form::FloadUpdate => need::MEMORY,
        Form::FstoreUpdate | Form::FloadIndex | Form::FstoreIndex | Form::FloadIndexUpdate => need::MEMORY,
        Form::FstoreIndexUpdate => need::MEMORY,
        Form::Mac if crate::mac16::fields(op.imm).load.is_some() => need::MEMORY,
        Form::Pie if crate::pie::touches_memory(op) => need::MEMORY,
        _ => 0,
    };
    window | coprocessor | memory | need::STEP
}

/// Jumps, and whatever changes the conditions under which the next instruction runs: the register window, loops,
/// interrupts, coprocessors, or the code itself.
#[allow(clippy::enum_glob_use)]
fn ends_run(op: Op) -> bool {
    use Kind::*;
    match op.kind {
        J | Jx | Call0 | Call4 | Call8 | Call12 | Callx0 | Callx4 | Callx8 | Callx12 | Ret | Retw | Entry => true,
        Loop | Loopnez | Loopgtz | Illegal | Rotw | Rsil | Waiti | Syscall | Simcall | Break | BreakN => true,
        Rfe | Rfde | Rfwo | Rfwu | Rfi | Rfdo | Rfdd | Lddr32p | Sddr32p => true,
        Witlb | Wdtlb | Iitlb | Idtlb | Wer => true,
        Wsr | Xsr => !matches!(
            op.imm as u8,
            sr::SAR | sr::BR | sr::SCOMPARE1 | sr::ACCLO | sr::ACCHI | 32..=35 | 177..=183 | 192..=199 | 209..=215 | 244..=247
        ),
        _ => false,
    }
}
