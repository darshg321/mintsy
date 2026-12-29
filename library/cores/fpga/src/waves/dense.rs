//! The way through a circuit in a block in which much of it moves: everything is computed once, without asking what has changed.
//! `plan` lays it out, here it is walked.
use super::kernels::{Kernel, Op};
use super::wave::Wave;
use super::{NONE, Waves};
use crate::model::Model;

#[derive(Debug, Clone, Copy)]
pub(super) enum Step {
    /// Gates with the same table, as a range of `Dense::ops`.
    Gates(Kernel, u32, u32),
    /// Flip-flops of a unit, as a range of `Dense::ffs`.
    Ffs(u32, u32, u32),
    /// Flip-flops that depend on themselves, as a range of `Dense::recurs`, and those that change or stay.
    Recurs(u32, u32),
    Toggles(u32, u32),
    /// Enable and reset of a unit. The next two are a pair of wires for what comes out, and the place in the order if it has to be
    /// told to a loop.
    Control(u32, u32, u32),
    /// A port, by its place in the order.
    Port(u32),
    /// Several flip-flops that depend on each other, by the number of their loop.
    Solve(u32),
    /// A loop that has to be tried, from place to place, and what it listens to outside, as a range of `Dense::ears`.
    Try(u32, u32, u32, u32),
    /// Keeps the wires of a range of `Dense::cuts` as they are, and goes back to this step until they come out like that.
    Keep(u32, u32),
    Again(u32, u32, u32),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Ff {
    /// Number in its unit.
    pub at: u32,
    pub data: u32,
    pub out: u32,
}

/// A flip-flop whose next level is `low` when it is low and `high` when it is high.
#[derive(Debug, Clone, Copy)]
pub(super) struct Recur {
    /// Unit and bit.
    pub place: u32,
    pub low: u32,
    pub high: u32,
    pub out: u32,
    /// All ones where the wire is the opposite.
    pub flip: [u64; 2],
}

#[derive(Debug, Default)]
pub(super) struct Dense {
    pub steps: Vec<Step>,
    pub ops: Vec<Op>,
    pub ffs: Vec<Ff>,
    pub recurs: Vec<Recur>,
    /// Signals from outside of a loop and the places in it that listen.
    pub ears: Vec<(u32, u32)>,
    /// Wires with which a loop is entered on trial, and where what was assumed is kept.
    pub cuts: Vec<(u32, u32)>,
    /// Wires that are high at the steps of a clock.
    pub clocks: Vec<(u32, u32)>,
    /// Wires that the circuit does not have: inside of gates that were taken apart, and what flip-flops need. They come after all
    /// the others.
    pub inner: u32,
}

impl Dense {
    /// The signals get other numbers.
    pub fn rename(&mut self, name: impl Fn(u32) -> u32) {
        let mut rename = |signal: &mut u32| *signal = name(*signal);
        for op in &mut self.ops {
            op.inputs.iter_mut().chain([&mut op.out]).for_each(&mut rename);
        }
        for ff in &mut self.ffs {
            [&mut ff.data, &mut ff.out].into_iter().for_each(&mut rename);
        }
        for recur in &mut self.recurs {
            [&mut recur.low, &mut recur.high, &mut recur.out].into_iter().for_each(&mut rename);
        }
        self.ears.iter_mut().for_each(|(signal, _)| rename(signal));
        self.cuts.iter_mut().flat_map(|(own, kept)| [own, kept]).for_each(&mut rename);
        self.clocks.iter_mut().for_each(|(_, signal)| rename(signal));
        for step in &mut self.steps {
            if let Step::Control(_, wires, _) = step {
                rename(wires);
            }
        }
    }
    pub fn tried_loops(&self) -> usize {
        self.steps.iter().filter(|step| matches!(step, Step::Try(..))).count()
    }
    /// About how much work it is, in gates of three inputs.
    pub fn size(&self) -> usize {
        self.ops.len() + self.ffs.len() + 8 * self.steps.len()
    }
}

fn range<T>(list: &[T], start: u32, end: u32) -> &[T] {
    &list[start as usize..end as usize]
}

impl<M: Model> Waves<M> {
    /// Computes everything once in its order, loops until they have settled. Something may be left for `propagate`: a
    /// memory that has to be read again because of what was written.
    pub(super) fn compute_all(&mut self) {
        self.all_active = true;
        for (word, in_loop) in self.in_tried_loop.iter().enumerate() {
            self.dirty[word] &= in_loop;
            let bit = 1 << (word & 63);
            self.summary[word >> 6] = self.summary[word >> 6] & !bit | if self.dirty[word] == 0 { 0 } else { bit };
        }
        let dense = std::mem::take(&mut self.dense);
        for (domain, signal) in &dense.clocks {
            self.wave[*signal as usize] = self.domains[*domain as usize].steps;
        }
        let mut next = 0;
        while let Some(step) = dense.steps.get(next) {
            next += 1;
            match *step {
                Step::Gates(kernel, start, end) => kernel(&mut self.wave, range(&dense.ops, start, end)),
                Step::Ffs(unit, start, end) => self.compute_ffs(unit, range(&dense.ffs, start, end)),
                Step::Recurs(start, end) => range(&dense.recurs, start, end).iter().for_each(|ff| self.recur::<false>(ff)),
                Step::Toggles(start, end) => range(&dense.recurs, start, end).iter().for_each(|ff| self.recur::<true>(ff)),
                Step::Control(unit, wires, rank) => {
                    if rank == NONE {
                        self.prepare(unit)
                    } else {
                        self.evaluate(rank as usize)
                    }
                    let unit = &self.units[unit as usize];
                    self.wave[wires as usize] = unit.takes;
                    self.wave[wires as usize + 1] = unit.resets;
                }
                Step::Port(rank) => {
                    self.clean(rank as usize);
                    if !self.is_still(rank as usize) {
                        self.evaluate(rank as usize);
                    }
                }
                Step::Solve(number) => self.solve(number as usize),
                Step::Try(start, end, first, last) => {
                    // all waves were level when the block began
                    for (signal, rank) in range(&dense.ears, first, last) {
                        if !self.wave[*signal as usize].is_level() {
                            self.mark(*rank);
                        }
                    }
                    self.settle(start as usize, end as usize);
                }
                Step::Keep(first, last) => {
                    range(&dense.cuts, first, last)
                        .iter()
                        .for_each(|(own, kept)| self.wave[*kept as usize] = self.wave[*own as usize]);
                }
                Step::Again(first, last, back) => {
                    // What was assumed is right up to its first mistake, and what came out of it is right there too. So this ends,
                    // and as a rule soon: with one round for each time that a counter starts over.
                    let mut is_new = false;
                    for (own, kept) in range(&dense.cuts, first, last) {
                        is_new |= self.wave[*own as usize] != self.wave[*kept as usize];
                        self.wave[*kept as usize] = self.wave[*own as usize];
                    }
                    if is_new {
                        next = back as usize;
                    }
                }
            }
        }
        self.evaluations += (dense.ops.len() + dense.ffs.len()) as u64;
        self.dense = dense;
        self.is_dense = false;
    }

    fn compute_ffs(&mut self, index: u32, ffs: &[Ff]) {
        let unit = &mut self.units[index as usize];
        let is_idle = unit.takes.is_low();
        // They keep what they have, and their waves say so since the block began, unless they came out differently in a round before this
        // one. Only with a clock that was left out does it matter whether they wait for it.
        if is_idle && unit.touched == 0 && !self.domains[unit.domain as usize].left_out {
            return;
        }
        if unit.touched == 0 {
            self.touched_units.push(index);
        }
        unit.touched = ffs.iter().fold(unit.touched, |touched, ff| touched | 1 << ff.at);
        // enabled all the time and no reset, as most are most of the time
        let is_free = unit.gaps.is_none() && unit.resets.is_low();
        if is_idle {
            ffs.iter().for_each(|ff| self.wave[ff.out as usize] = Wave::splat(unit.start(ff.at)));
            return;
        }
        for ff in ffs {
            let data = self.wave[ff.data as usize];
            self.wave[ff.out as usize] = if is_free { data.next_from(unit.start(ff.at)) } else { unit.wave(ff.at, data) };
        }
    }
    #[inline]
    fn recur<const TOGGLES: bool>(&mut self, ff: &Recur) {
        self.touch(ff.place);
        let start = self.units[(ff.place >> 6) as usize].start(ff.place & 63);
        let [low, high] =
            [(ff.low, ff.flip[0]), (ff.high, ff.flip[1])].map(|(signal, flip)| self.wave[signal as usize].flipped(flip));
        self.wave[ff.out as usize] = if TOGGLES { Wave::toggle(start, low) } else { Wave::recur(start, low, high) };
    }
}
