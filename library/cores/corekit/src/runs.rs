//! Decoded instructions, for the cores that work on [`Memory`].
//!
//! A run is a piece of code that is entered at its start only: it ends after a jump, after an instruction that changes how others
//! behave, and at the end of a page. Conditional branches leave it early when they are taken. Each core has its own.
//!
//! Runs are kept by position in memory, so they survive when flash pages are mapped elsewhere and work at every address that shows
//! them; all displacements count from the start of the run. On top is a small table by address, for speed. How a run is made of the
//! instructions of a core is up to that core.

use crate::{Memory, PAGE};

const SLOTS: usize = 1 << 13;
/// Start over when more than this has been decoded, a hundred times what a large program has.
const MOST_OPS: usize = 1 << 24;

#[derive(Debug, Clone, Copy)]
pub struct Run {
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
    /// What its instructions need that the core may not have to give, as bits of the core's own.
    pub needs: u8,
}

/// What came before an operation in its run, and what it needs.
#[derive(Debug, Clone, Copy, Default)]
pub struct Detail {
    pub offset: u8,
    pub cycles: u8,
    pub needs: u8,
}

/// Where a run ends if no branch leaves it.
#[derive(Debug, Clone, Copy)]
pub struct End {
    pub next: u32,
    pub cycles: i64,
    pub count: u64,
}

/// What to do with a run that cannot simply be executed to its end.
#[derive(Debug, Clone, Copy)]
pub enum Careful {
    /// Execute this many operations.
    Cut(usize),
    /// An exception instead: go here.
    Jump(u32),
    Breakpoint,
}

/// Why the hot loop of a core ended.
#[derive(Debug)]
pub enum Flow {
    /// The time it had is over.
    Limit,
    /// There is no code where it wants to go on.
    Fetch,
    Breakpoint,
    /// It cannot go on; the reason is for people.
    Lockup(String),
}

/// The runs of a core whose instructions begin at multiples of `1 << ALIGN` bytes and are decoded into `Op`.
#[derive(Debug)]
pub struct Runs<Op, const ALIGN: u32> {
    pub table: Box<[Run; SLOTS]>,
    pub ops: Vec<Op>,
    pub details: Vec<Detail>,
    /// Positions at which every run has to end, besides pages: the ends of loops without a branch.
    pub ends: Vec<u32>,
    all: Vec<Run>,
    /// For every page and every place in it where an instruction can begin: index into `all` plus one, zero is none.
    pages: Vec<Option<Box<[u32]>>>,
    contents: u64,
    layout: u64,
}

const NOTHING: Run = Run { pc: 0, start: 0, count: 0, length: 0, cycles: 0, needs: 0 };

impl<Op, const ALIGN: u32> Default for Runs<Op, ALIGN> {
    fn default() -> Self {
        let table: Result<Box<[Run; SLOTS]>, _> = vec![NOTHING; SLOTS].into_boxed_slice().try_into();
        let mut runs = Self {
            table: table.unwrap_or_else(|_| unreachable!("the length is SLOTS")),
            ops: Vec::new(),
            details: Vec::new(),
            ends: Vec::new(),
            all: Vec::new(),
            pages: Vec::new(),
            contents: 0,
            layout: 0,
        };
        runs.forget_addresses();
        runs
    }
}

impl<Op, const ALIGN: u32> Runs<Op, ALIGN> {
    #[inline(always)]
    pub fn slot(pc: u32) -> usize {
        ((pc ^ pc >> 13) >> ALIGN) as usize % SLOTS
    }

    /// Forget what is no longer true. To be called whenever `mem` may have changed.
    #[inline]
    pub fn sync(&mut self, mem: &Memory) {
        if self.contents != mem.contents() || self.ops.len() > MOST_OPS {
            *self = Self { contents: mem.contents(), layout: mem.code_layout(), ..Self::default() };
        } else if self.layout != mem.code_layout() {
            self.layout = mem.code_layout();
            self.forget_addresses();
        }
    }

    /// Whether `sync` would do something.
    #[inline]
    pub fn stale(&self, mem: &Memory) -> bool {
        self.contents != mem.contents() || self.layout != mem.code_layout()
    }

    /// Look every address up again: what the core may execute has changed.
    pub fn forget_addresses(&mut self) {
        self.table.fill(NOTHING);
        self.clear_slot(Self::slot(0));
    }
    /// An empty slot holds an address that belongs into another one.
    fn clear_slot(&mut self, slot: usize) {
        self.table[slot] = Run { pc: if slot == Self::slot(0) { 4 } else { 0 }, ..NOTHING };
    }

    /// The run at `pc`, which is not in the table, within `room` bytes, or what `build` makes of the code there; it is given the
    /// position in memory. The second result of `build` is false for a run that must not be found by position: something else may
    /// follow it another time. `None` if there is no code.
    #[inline]
    pub fn find(
        &mut self,
        mem: &mut Memory,
        pc: u32,
        room: u32,
        build: impl FnOnce(&mut Self, &mut Memory, u32) -> Option<(Run, bool)>,
    ) -> Option<Run> {
        let at = mem.code(pc)?;
        let (page, place) = ((at / PAGE) as usize, (at % PAGE >> ALIGN) as usize);
        let known = self.pages.get(page).and_then(Option::as_ref).map_or(0, |page| page[place]);
        let known = self.all.get((known as usize).wrapping_sub(1)).filter(|run| u32::from(run.length) <= room).copied();
        let run = if let Some(run) = known {
            run
        } else {
            let (run, keep) = build(self, mem, at)?;
            if keep {
                self.all.push(run);
                if self.pages.len() <= page {
                    self.pages.resize_with(page + 1, || None);
                }
                let places = self.pages[page].get_or_insert_with(|| vec![0; (PAGE >> ALIGN) as usize].into_boxed_slice());
                places[place] = self.all.len() as u32;
            }
            run
        };
        let run = Run { pc, ..run };
        self.table[Self::slot(pc)] = run;
        Some(run)
    }

    /// Forget the run at `pc`, which has to end at another place from now on.
    pub fn forget(&mut self, mem: &Memory, pc: u32) {
        let Some(at) = mem.code(pc) else { return };
        if let Some(Some(page)) = self.pages.get_mut((at / PAGE) as usize) {
            page[(at % PAGE >> ALIGN) as usize] = 0;
        }
        self.clear_slot(Self::slot(pc));
    }

    /// Position, cycles and needs at operation `index` of a run, or at its end.
    #[inline]
    pub fn before(&self, run: Run, index: usize) -> Detail {
        if index >= usize::from(run.count) {
            return Detail { offset: run.length, cycles: run.cycles, needs: 0 };
        }
        self.details.get(run.start as usize + index).copied().unwrap_or_default()
    }

    /// Where the run at `pc` ends if only so many operations are executed.
    pub fn end(&self, run: Run, pc: u32, count: usize) -> End {
        let before = self.before(run, count);
        End { next: pc.wrapping_add(before.offset.into()), cycles: before.cycles.into(), count: count as u64 }
    }

    /// How many operations of the run may be executed: the first `at_least`, and then up to `count` as long as cycles are `left`.
    pub fn last_before(&self, run: Run, at_least: usize, count: usize, left: i64) -> usize {
        (at_least..count).find(|&index| i64::from(self.before(run, index).cycles) >= left).unwrap_or(count)
    }
}
