//! What the evaluators have to know about the memories and multipliers of a chip.
use std::ops::Range;

/// What a read port makes of its inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The outputs stay as they are.
    Keep,
    /// This row is read; `Model::select` makes the outputs of it.
    Row(u32),
    /// The outputs, without a look at the memory.
    Fixed(u64),
}

/// What a write port does: the bits of `value` where `mask` is 1 go into the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    /// May be `EVERY_ROW`.
    pub row: u32,
    pub value: u64,
    pub mask: u64,
}

pub const EVERY_ROW: u32 = u32::MAX;

/// Instead of a row, in `Model::read_all`: the outputs stay as they are, or do not come from the memory.
pub const KEEP: u32 = u32::MAX;
pub const NO_ROW: u32 = u32::MAX - 1;

/// The memories and multipliers of a chip, usually an enum. `port` is the number of the port in its block, `inputs` holds the
/// levels of its inputs, the first one being bit 0. All functions but `store`, `outputs` and `clock` must change nothing.
pub trait Model: Clone {
    // ---- memories ----
    fn access(&self, _port: usize, _inputs: u64) -> Access {
        Access::Keep
    }
    /// The outputs of a port that reads `word`.
    fn select(&self, _port: usize, _inputs: u64, word: u64) -> u64 {
        word
    }
    /// `access` and `select` for many inputs: which row each of them reads, and what the outputs are with the contents as they are now.
    /// A chip can do better than one after the other, as the kind of memory is the same for all.
    fn read_all(&self, port: usize, inputs: &[u64], rows: &mut [u32], outputs: &mut [u64]) {
        for ((inputs, row), output) in inputs.iter().zip(rows).zip(outputs) {
            (*row, *output) = match self.access(port, *inputs) {
                Access::Keep => (KEEP, 0),
                Access::Fixed(value) => (NO_ROW, value),
                Access::Row(row) => (row, self.select(port, *inputs, self.word(row))),
            };
        }
    }
    fn change(&self, _port: usize, _inputs: u64) -> Option<Write> {
        None
    }
    fn word(&self, _row: u32) -> u64 {
        0
    }
    /// Carries out a write. True when the contents changed.
    fn store(&mut self, _write: &Write) -> bool {
        false
    }
    /// All rows are 0.
    fn is_blank(&self) -> bool {
        false
    }

    // ---- logic ----
    /// The present outputs. It may be called at any time, and is called whenever an input has changed.
    fn outputs(&mut self, _inputs: &[u64]) -> u64 {
        0
    }
    /// Takes a clock edge. True when a register changed, so that the next edge may change something again.
    fn clock(&mut self, _inputs: &[u64]) -> bool {
        false
    }
    /// A block of steps at once, if there is a quick way: writes the outputs at each position, and leaves the registers as they are
    /// at the last one. `inputs` has a list for each word of inputs, with a number for each position. Between the positions `k` and
    /// `k + 1` is a clock edge if bit `k` of `edges` is high. `wired` are the outputs that somebody uses; the others may be wrong.
    /// `false`: nothing was done.
    fn run(&mut self, _inputs: &[&[u64]], _edges: &[u64], _wired: u64, _outputs: &mut [u64]) -> bool {
        false
    }
    /// The inputs that change registers without a clock when they are high; `outputs` does that.
    fn resets(&self) -> Range<usize> {
        0..0
    }
    /// Can a clock change what comes out? `is_wired` says whether somebody uses an output.
    fn is_registered(&self, _is_wired: &dyn Fn(usize) -> bool) -> bool {
        false
    }
}

/// A chip without memories and multipliers, for tests.
#[derive(Debug, Clone)]
pub enum Nothing {}
impl Model for Nothing {}
