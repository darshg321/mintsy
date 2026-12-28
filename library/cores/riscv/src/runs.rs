//! The cache of decoded instructions.
//!
//! A run is a piece of code that is entered at its start only: it ends after a jump, after an instruction that changes
//! how others behave, and at the end of a page. Conditional branches leave it early when they are taken. Each core has its
//! own cache.
//!
//! Runs are kept by position in memory, so they survive when flash pages are mapped elsewhere and work at every address
//! that shows them; all displacements count from the start of the run. On top is a small table by address, for speed.

use crate::config::Config;
use crate::decode::{decode, length};
use crate::op::{Kind, Op};
use crate::{Memory, PAGE};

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
}

/// What came before an operation in its run.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Detail {
    pub offset: u8,
    pub cycles: u8,
}

/// Index into `Runs::all` plus one for every halfword of a page; zero is none.
type Page = Option<Box<[u32; PAGE as usize / 2]>>;

#[derive(Debug)]
pub(crate) struct Runs {
    pub table: Box<[Run; SLOTS]>,
    pub ops: Vec<Op>,
    pub details: Vec<Detail>,
    all: Vec<Run>,
    pages: Vec<Page>,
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
            contents: 0,
            layout: 0,
        }
    }
}

/// No instruction starts at an odd address.
const NOTHING: Run = Run { pc: 1, start: 0, count: 0, length: 0, cycles: 0 };

fn empty_table() -> Box<[Run; SLOTS]> {
    let table: Result<Box<[Run; SLOTS]>, _> = vec![NOTHING; SLOTS].into_boxed_slice().try_into();
    table.unwrap_or_else(|_| unreachable!("the length is SLOTS"))
}

impl Runs {
    #[inline(always)]
    pub fn slot(pc: u32) -> usize {
        (pc >> 1 ^ pc >> 14) as usize % SLOTS
    }

    /// Forget what is no longer true. To be called whenever `mem` may have changed. True if addresses may show something else now.
    #[inline]
    pub fn sync(&mut self, mem: &Memory) -> bool {
        if !self.stale(mem) && self.ops.len() <= MOST_OPS {
            return false;
        }
        let moved = self.layout != mem.layout();
        if self.contents != mem.contents() || self.ops.len() > MOST_OPS {
            *self = Self { contents: mem.contents(), layout: mem.layout(), ..Self::default() };
        } else {
            self.forget_addresses();
            self.layout = mem.layout();
        }
        moved
    }

    /// Look every address up again: what the core may execute has changed.
    pub fn forget_addresses(&mut self) {
        self.table.fill(NOTHING);
    }

    /// Whether `sync` would do something.
    #[inline]
    pub fn stale(&self, mem: &Memory) -> bool {
        self.contents != mem.contents() || self.layout != mem.layout()
    }

    /// The run at an address that is not in the table, within `room` bytes. `None` if there is no code.
    #[cold]
    #[inline(never)]
    pub fn find(&mut self, mem: &mut Memory, config: &Config, pc: u32, room: u32) -> Option<Run> {
        let at = mem.code(pc)?;
        let (page, half) = ((at / PAGE) as usize, (at % PAGE / 2) as usize);
        let known = self.pages.get(page).and_then(Option::as_ref).map_or(0, |page| page[half]);
        let known = self.all.get((known as usize).wrapping_sub(1)).filter(|run| u32::from(run.length) <= room);
        let run = if let Some(run) = known {
            *run
        } else {
            let (run, keep) = self.build(mem, config, pc, at, room)?;
            if keep {
                self.all.push(run);
                if self.pages.len() <= page {
                    self.pages.resize_with(page + 1, || None);
                }
                self.pages[page].get_or_insert_with(|| Box::new([0; PAGE as usize / 2]))[half] = self.all.len() as u32;
            }
            run
        };
        let run = Run { pc, ..run };
        self.table[Self::slot(pc)] = run;
        Some(run)
    }

    /// Decode from `pc`, which is at position `start` in memory. The second result is false for a run that must not be found
    /// by position: one that was cut short, or an instruction that reaches into the next page, where something else may be
    /// mapped later.
    fn build(&mut self, mem: &mut Memory, config: &Config, pc: u32, start: u32, room: u32) -> Option<(Run, bool)> {
        let timing = config.timing;
        let page_end = (start / PAGE + 1) * PAGE;
        let first = self.ops.len();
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
            self.details.push(Detail { offset: offset as u8, cycles: cycles as u8 });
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
            self.ops.push(op);
            at += bytes;
            if op.ends_run() || self.ops.len() - first == LONGEST || cycles > 200 || at >= page_end {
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
        };
        Some((run, at <= page_end && !cut))
    }

    /// Position and cycles at operation `index` of a run, or at its end.
    #[inline]
    pub fn before(&self, run: Run, index: usize) -> Detail {
        if index >= usize::from(run.count) {
            return Detail { offset: run.length, cycles: run.cycles };
        }
        self.details.get(run.start as usize + index).copied().unwrap_or_default()
    }
}

fn uses(op: Op, register: u8) -> bool {
    op.s == register || op.t == register && !matches!(op.kind, Kind::Csr | Kind::CsrRead)
}

fn half(mem: &Memory, at: u32) -> u32 {
    mem.bytes().get(at as usize..at as usize + 2).map_or(0, |bytes| u32::from(bytes[0]) | u32::from(bytes[1]) << 8)
}
