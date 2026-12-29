//! Memories and multipliers in a block of steps. They work on numbers and not on waves, so their inputs are turned into one
//! word per step, and their outputs back.
use super::wave::{POSITIONS, Wave};
use super::{NONE, Node, PortState, Waves};
use crate::circuit::Role;
use crate::model::{Access, EVERY_ROW, KEEP, Model, NO_ROW, Write};

/// Rows of a memory, one bit each; in a memory with more rows several share a bit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Rows([u64; 8]);

impl Rows {
    fn add(&mut self, row: u32) {
        if row == EVERY_ROW {
            self.0 = [u64::MAX; 8];
        }
        self.0[(row >> 6 & 7) as usize] |= 1 << (row & 63);
    }
    fn has(&self, row: u32) -> bool {
        self.0[(row >> 6 & 7) as usize] >> (row & 63) & 1 == 1
    }
    fn meets(&self, other: &Self) -> bool {
        self.0.iter().zip(&other.0).any(|(a, b)| a & b != 0)
    }
}

/// What a memory takes in during a block. It gets into the memory itself when the steps are really over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Log {
    /// In the order in which they happen.
    writes: Vec<Entry>,
    rows: Rows,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    step: u32,
    port: u32,
    write: Write,
}

impl Log {
    /// The word of `row` as a read at `step` sees it: a write at the same step comes too late.
    fn read(&self, step: u32, row: u32, stored: u64) -> u64 {
        if !self.rows.has(row) {
            return stored;
        }
        let before = self.writes.iter().take_while(|entry| entry.step < step).map(|entry| &entry.write);
        before
            .filter(|write| write.row == row || write.row == EVERY_ROW)
            .fold(stored, |word, write| word & !write.mask | write.value & write.mask)
    }
}

/// Rows of a memory with what a log has written into them so far, while reads go forward in time.
#[derive(Default)]
struct Changed {
    /// Writes of the log that are in, and all wipes of all rows together.
    done: usize,
    wipe: Option<Write>,
    words: Vec<(u32, u64)>,
    /// Where in `words` a row may be: the last one with these low bits, counted from 1, and for each word the one before it.
    last: Option<Box<[u16; 256]>>,
    before: Vec<u16>,
}

impl Changed {
    /// The word of `row` as a read at `step` sees it, if it is not as in the memory. The steps must not go back.
    fn word<M: Model>(&mut self, log: &Log, model: &M, step: u32, row: u32) -> Option<u64> {
        while let Some(entry) = log.writes.get(self.done).filter(|entry| entry.step < step) {
            self.done += 1;
            let write = entry.write;
            if write.row == EVERY_ROW {
                self.words.iter_mut().for_each(|(_, word)| *word = *word & !write.mask | write.value & write.mask);
                // one after the other they may each have wiped other bits
                let before = self.wipe.map_or((0, 0), |wipe| (wipe.value, wipe.mask));
                let value = before.0 & !write.mask | write.value & write.mask;
                self.wipe = Some(Write { value, mask: before.1 | write.mask, ..write });
                continue;
            }
            let at = self.find(write.row).unwrap_or_else(|| {
                let word = self.wiped(model.word(write.row));
                self.words.push((write.row, word));
                let last = &mut self.last.get_or_insert_with(|| Box::new([0; 256]))[(write.row & 255) as usize];
                self.before.push(std::mem::replace(last, self.words.len() as u16));
                self.words.len() - 1
            });
            let word = &mut self.words[at].1;
            *word = *word & !write.mask | write.value & write.mask;
        }
        match self.find(row) {
            Some(at) => Some(self.words[at].1),
            None => self.wipe.map(|_| self.wiped(model.word(row))),
        }
    }
    fn wiped(&self, word: u64) -> u64 {
        self.wipe.map_or(word, |write| word & !write.mask | write.value & write.mask)
    }
    fn find(&self, row: u32) -> Option<usize> {
        let mut at = usize::from(self.last.as_ref()?[(row & 255) as usize]);
        while at > 0 && self.words[at - 1].0 != row {
            at = usize::from(self.before[at - 1]);
        }
        at.checked_sub(1)
    }
}

/// The waves are the rows of squares of bits, in which rows and columns change places (Hacker's Delight, section 7-3).
fn transpose<const SIZE: usize>(rows: &mut [Wave; SIZE]) {
    let mut half = SIZE / 2;
    while half > 0 {
        let low = u64::MAX / ((1 << half) + 1);
        for group in rows.chunks_exact_mut(2 * half) {
            let (first, second) = group.split_at_mut(half);
            for (a, b) in first.iter_mut().zip(second) {
                for (a, b) in a.0.iter_mut().zip(&mut b.0) {
                    let differs = (*a >> half ^ *b) & low;
                    *b ^= differs;
                    *a ^= differs << half;
                }
            }
        }
        half /= 2;
    }
}

/// One number per position from up to 64 waves, the first of them being bit 0. Only the first `positions` are needed.
pub(super) fn numbers(waves: impl Iterator<Item = Wave>, positions: usize) -> [u64; POSITIONS] {
    fn turn<const SIZE: usize>(rows: &mut [Wave; 64], positions: usize, numbers: &mut [u64; POSITIONS]) {
        let Some(rows) = rows.first_chunk_mut::<SIZE>() else { return };
        transpose(rows);
        for (word, numbers) in numbers.as_chunks_mut::<64>().0.iter_mut().enumerate().take(positions.div_ceil(64)) {
            for (group, numbers) in numbers.as_chunks_mut::<SIZE>().0.iter_mut().enumerate() {
                for (number, row) in numbers.iter_mut().zip(rows.iter()) {
                    *number = row.0[word] >> (SIZE * group) & u64::MAX >> (64 - SIZE);
                }
            }
        }
    }
    let mut rows = [Wave::LOW; 64];
    let count = rows.iter_mut().zip(waves).map(|(row, wave)| *row = wave).count();
    let mut numbers = [0; POSITIONS];
    match count {
        0..=8 => turn::<8>(&mut rows, positions, &mut numbers),
        9..=16 => turn::<16>(&mut rows, positions, &mut numbers),
        17..=32 => turn::<32>(&mut rows, positions, &mut numbers),
        _ => turn::<64>(&mut rows, positions, &mut numbers),
    }
    numbers
}
/// The other way: wave `index` holds bit `index` of the first `positions` numbers, and later on something or other.
pub(super) fn waves_of(numbers: &[u64; POSITIONS], count: usize, positions: usize, mut each: impl FnMut(usize, Wave)) {
    fn turn<const SIZE: usize>(numbers: &[u64; POSITIONS], positions: usize, rows: &mut [Wave; 64]) {
        let Some(rows) = rows.first_chunk_mut::<SIZE>() else { return };
        for (word, numbers) in numbers.as_chunks::<64>().0.iter().enumerate().take(positions.div_ceil(64)) {
            for (group, numbers) in numbers.as_chunks::<SIZE>().0.iter().enumerate() {
                for (row, number) in rows.iter_mut().zip(numbers) {
                    row.0[word] |= (number & u64::MAX >> (64 - SIZE)) << (SIZE * group);
                }
            }
        }
        transpose(rows);
    }
    let mut rows = [Wave::LOW; 64];
    match count {
        0..=8 => turn::<8>(numbers, positions, &mut rows),
        9..=16 => turn::<16>(numbers, positions, &mut rows),
        17..=32 => turn::<32>(numbers, positions, &mut rows),
        _ => turn::<64>(numbers, positions, &mut rows),
    }
    rows.iter().enumerate().take(count).for_each(|(index, wave)| each(index, *wave));
}

impl PortState {
    /// The outputs that somebody uses.
    fn wired(&self) -> u64 {
        self.outputs.iter().enumerate().fold(0, |wired, (i, signal)| wired | u64::from(*signal > 1) << i)
    }
}

impl<M: Model> Waves<M> {
    /// The inputs of a port, 64 from number `first` on, as a number for each position.
    fn numbers_of(&self, port: usize, first: usize) -> [u64; POSITIONS] {
        let inputs = &self.ports[port].inputs;
        let inputs = &inputs[first..inputs.len().min(first + 64)];
        numbers(inputs.iter().map(|signal| self.wave[*signal as usize]), self.steps + 1)
    }
    /// The same at one position.
    fn number_at(&self, port: usize, first: usize, position: usize) -> u64 {
        let signals = self.ports[port].inputs[first..].iter().take(64).enumerate();
        signals.fold(0, |number, (i, signal)| number | u64::from(self.wave[*signal as usize].bit(position)) << i)
    }
    /// Steps at which a port is clocked and enabled.
    fn enabled(&self, port: usize) -> Wave {
        let port = &self.ports[port];
        let steps = self.domains[port.domain as usize].steps;
        port.inputs[port.enables.clone()].iter().fold(steps, |steps, signal| steps & self.wave[*signal as usize])
    }

    /// Gives the outputs what was read at the steps in `taken`; they keep it in between.
    fn hold(&mut self, port: usize, taken: Wave, numbers: &[u64; POSITIONS]) {
        let gaps = Wave::gaps(taken.later(1) | Wave::only(0));
        let count = self.ports[port].outputs.len();
        let mut waves = [Wave::LOW; 64];
        if !taken.is_low() {
            waves_of(numbers, count, self.steps + 1, |i, wave| waves[i] = wave);
        }
        for (i, wave) in waves.iter().enumerate().take(count) {
            let mut wave = (*wave & taken).later(1);
            wave.0[0] |= self.ports[port].out >> i & 1;
            let signal = self.ports[port].outputs[i];
            self.store_output(signal, wave.fill(&gaps));
        }
    }
    /// Gives the outputs their numbers of all positions.
    fn follow(&mut self, port: usize, numbers: &[u64; POSITIONS]) {
        let count = self.ports[port].outputs.len();
        let mut waves = [Wave::LOW; 64];
        waves_of(numbers, count, self.steps + 1, |i, wave| waves[i] = wave.held_from(self.steps));
        for (i, wave) in waves.iter().enumerate().take(count) {
            let signal = self.ports[port].outputs[i];
            self.store_output(signal, *wave);
        }
    }
    fn store_output(&mut self, signal: u32, wave: Wave) {
        // outputs that nobody reads are the constant low
        if signal > 1 {
            self.store(signal, wave);
        }
    }

    /// Nothing happens to this port in a block that begins: its inputs stay as they are, and a clock would change nothing.
    pub(super) fn is_still(&self, rank: usize) -> bool {
        let Node::Port(port) = self.order[rank] else { return false };
        let state = &self.ports[port as usize];
        !state.waits
            && !self.has_news
            && self.blocks[state.block as usize].log.writes.is_empty()
            && state.inputs.iter().all(|signal| self.wave[*signal as usize].is_level())
    }

    pub(super) fn evaluate_port(&mut self, port: usize) {
        self.blocks[self.ports[port].block as usize].touched = true;
        match self.ports[port].role {
            Role::Read => self.read(port),
            Role::Write => self.write(port),
            Role::Look => self.look(port),
            Role::Logic => self.logic(port),
        }
    }

    fn read(&mut self, port: usize) {
        let steps = self.enabled(port);
        let mut result = [0; POSITIONS];
        let mut taken = Wave::LOW;
        if steps.is_low() {
            (self.ports[port].rows, self.ports[port].is_computed) = (Rows::default(), true);
        } else {
            let inputs = self.numbers_of(port, 0);
            taken = self.look_up(port, steps, &inputs, &mut result);
        }
        self.hold(port, taken, &result);
    }
    fn look(&mut self, port: usize) {
        let inputs = self.numbers_of(port, 0);
        let mut result = [0; POSITIONS];
        // it always shows some row or other
        self.look_up(port, Wave::first(self.steps + 1), &inputs, &mut result);
        self.follow(port, &result);
    }
    /// What a port reads with these inputs at some positions, and those at which it does read.
    fn look_up(&mut self, port: usize, at: Wave, inputs: &[u64; POSITIONS], result: &mut [u64; POSITIONS]) -> Wave {
        let (number, block) = (self.ports[port].number as usize, &self.blocks[self.ports[port].block as usize]);
        let (mut places, mut asked) = ([0_u8; POSITIONS], [0; POSITIONS]);
        let mut count = 0;
        for position in at.positions() {
            (places[count], asked[count]) = (position as u8, inputs[position]);
            count += 1;
        }
        let (places, asked) = (&places[..count], &asked[..count]);
        let (mut found, mut words) = ([0; POSITIONS], [0; POSITIONS]);
        block.model.read_all(number, asked, &mut found[..count], &mut words[..count]);
        let (mut rows, mut taken) = (Rows::default(), Wave::LOW);
        for ((place, row), word) in places.iter().zip(&found).zip(&words) {
            if *row != KEEP {
                taken.0[usize::from(place >> 6)] |= 1 << (place & 63);
                result[usize::from(*place)] = *word;
                if *row != NO_ROW {
                    rows.add(*row);
                }
            }
        }
        if rows.meets(&block.log.rows) {
            // some of these rows are written in this block
            let mut changed = Changed::default();
            for ((place, row), asked) in places.iter().zip(&found).zip(asked) {
                if *row < NO_ROW
                    && block.log.rows.has(*row)
                    && let Some(word) = changed.word(&block.log, &block.model, u32::from(*place), *row)
                {
                    result[usize::from(*place)] = block.model.select(number, *asked, word);
                }
            }
        }
        (self.ports[port].rows, self.ports[port].is_computed) = (rows, true);
        taken
    }

    fn write(&mut self, port: usize) {
        let steps = self.enabled(port);
        let (number, index) = (self.ports[port].number, self.ports[port].block as usize);
        self.ports[port].is_computed = true;
        if steps.is_low() && self.blocks[index].log.writes.is_empty() {
            return;
        }
        let mut writes = Vec::new();
        if !steps.is_low() {
            let inputs = self.numbers_of(port, 0);
            let model = &self.blocks[index].model;
            for step in steps.positions() {
                if let Some(write) = model.change(number as usize, inputs[step]) {
                    writes.push(Entry { step: step as u32, port: number, write });
                }
            }
        }
        let block = &mut self.blocks[index];
        let is_alone = block.writers == 1;
        let same = if is_alone {
            block.log.writes == writes
        } else {
            block.log.writes.iter().filter(|entry| entry.port == number).eq(&writes)
        };
        if same {
            return;
        }
        if !is_alone {
            writes.extend(block.log.writes.iter().filter(|entry| entry.port != number));
            writes.sort_by_key(|entry| (entry.step, entry.port));
        }
        let mut rows = Rows::default();
        for entry in &writes {
            rows.add(entry.write.row);
        }
        let before = std::mem::replace(&mut block.log, Log { writes, rows });
        // who has read rows that were or are written has to look again, and another write port may have left out writes that
        // made no difference so far
        for other in self.blocks[index].ports.clone() {
            let state = &self.ports[other as usize];
            if !state.is_computed || state.rows.meets(&rows) || state.rows.meets(&before.rows) {
                let rank = state.rank;
                self.mark(rank);
                self.goes_back = true;
            }
        }
    }

    fn logic(&mut self, port: usize) {
        match self.ports[port].inputs.len().div_ceil(64) {
            0 | 1 => self.logic_of::<1>(port),
            2 => self.logic_of::<2>(port),
            3 => self.logic_of::<3>(port),
            _ => self.logic_of::<WORDS_MAX>(port),
        }
    }
    /// With so many words of inputs.
    fn logic_of<const WORDS: usize>(&mut self, port: usize) {
        let inputs: [[u64; POSITIONS]; WORDS] = std::array::from_fn(|word| self.numbers_of(port, 64 * word));
        let state = &self.ports[port];
        let steps = if state.is_registered { self.domains[state.domain as usize].steps } else { Wave::LOW };
        let mut model = self.blocks[state.block as usize].model.clone();
        let mut result = [0; POSITIONS];
        let end = self.steps + 1;
        let words: [&[u64]; WORDS] = std::array::from_fn(|word| &inputs[word][..end]);
        if model.run(&words, &steps.0, state.wired(), &mut result[..end]) {
            self.follow(port, &result);
            return;
        }
        let mut fresh = true;
        for position in 0..=self.steps {
            let at = |position: usize| -> [u64; WORDS] { std::array::from_fn(|i| inputs[i][position]) };
            let same = !fresh && at(position) == at(position - 1);
            result[position] = if same { result[position - 1] } else { model.outputs(&at(position)) };
            fresh = position < self.steps && steps.bit(position) && model.clock(&at(position));
        }
        self.follow(port, &result);
    }

    // ---- between two blocks --------------------------------------------------------------------------------
    /// The steps up to the present position are over for good.
    pub(super) fn commit_block(&mut self, index: usize) {
        self.blocks[index].touched = false;
        let here = self.here;
        let ports = self.blocks[index].ports.clone();
        for port in ports.clone().map(|port| port as usize) {
            if self.ports[port].is_registered {
                self.commit_registers(port);
            }
            let outputs = self.ports[port].outputs.iter().enumerate().filter(|(_, signal)| **signal > 1);
            let out = outputs.fold(0, |out, (i, signal)| out | u64::from(self.wave[*signal as usize].bit(here)) << i);
            self.ports[port].out = out;
            (self.ports[port].rows, self.ports[port].is_computed) = (Rows::default(), false);
        }
        let block = &mut self.blocks[index];
        for entry in block.log.writes.drain(..).take_while(|entry| (entry.step as usize) < here) {
            block.model.store(&entry.write);
        }
        block.log.rows = Rows::default();
        // the log is empty by now, so the position only chooses the levels of the inputs
        for port in ports.map(|port| port as usize) {
            self.ports[port].waits = self.waits_at(port, here);
        }
    }
    fn commit_registers(&mut self, port: usize) {
        let (state, here) = (&self.ports[port], self.here);
        let index = state.block as usize;
        let steps = self.domains[state.domain as usize].steps & Wave::first(here);
        // its resets do not wait for a clock, so they count at every position
        let resets = &state.inputs[self.blocks[index].model.resets()];
        let resets = resets.iter().fold(Wave::LOW, |all, signal| all | self.wave[*signal as usize]);
        let positions = steps | resets & Wave::first(here + 1);
        let count = state.inputs.len().div_ceil(64).min(WORDS_MAX);
        if positions.0.iter().map(|word| word.count_ones()).sum::<u32>() > FEW {
            let mut all = [[0; POSITIONS]; WORDS_MAX];
            for (word, all) in all.iter_mut().enumerate().take(count) {
                *all = self.numbers_of(port, 64 * word);
            }
            let words: [&[u64]; WORDS_MAX] = std::array::from_fn(|word| &all[word][..=here]);
            let wired = self.ports[port].wired();
            if self.blocks[index].model.run(&words[..count], &steps.0, wired, &mut [0; POSITIONS][..=here]) {
                return;
            }
            self.replay(index, count, steps, positions, |_, position| std::array::from_fn(|word| all[word][position]));
        } else {
            self.replay(index, count, steps, positions, |waves, position| waves.words_at(port, position));
        }
    }
    /// Goes through the steps with the model itself.
    #[inline]
    fn replay(
        &mut self,
        index: usize,
        count: usize,
        steps: Wave,
        positions: Wave,
        words: impl Fn(&Self, usize) -> [u64; WORDS_MAX],
    ) {
        for position in positions.positions() {
            let words = words(self, position);
            let model = &mut self.blocks[index].model;
            model.outputs(&words[..count]);
            if steps.bit(position) {
                model.clock(&words[..count]);
            }
        }
    }
    fn words_at(&self, port: usize, position: usize) -> [u64; WORDS_MAX] {
        std::array::from_fn(
            |word| {
                if 64 * word < self.ports[port].inputs.len() { self.number_at(port, 64 * word, position) } else { 0 }
            },
        )
    }

    /// Would a clock after this position change anything?
    fn waits_at(&self, port: usize, position: usize) -> bool {
        let state = &self.ports[port];
        if state.domain == NONE {
            return false;
        }
        let is_off = |signal: &u32| !self.wave[*signal as usize].bit(position);
        if state.inputs[state.enables.clone()].iter().any(is_off) {
            return false;
        }
        let block = &self.blocks[state.block as usize];
        let (step, number) = (position as u32, state.number as usize);
        match state.role {
            Role::Look | Role::Logic => {
                state.is_registered && {
                    let words = self.words_at(port, position);
                    let resets = &state.inputs[block.model.resets()];
                    // a reset does not wait for the clock, but what it leaves may
                    resets.iter().any(|signal| self.wave[*signal as usize].bit(position))
                        || block.model.clone().clock(&words[..state.inputs.len().div_ceil(64).min(WORDS_MAX)])
                }
            }
            Role::Read => {
                let inputs = self.number_at(port, 0, position);
                let new = match block.model.access(number, inputs) {
                    Access::Keep => return false,
                    Access::Fixed(value) => value,
                    Access::Row(row) => block.model.select(number, inputs, block.log.read(step, row, block.model.word(row))),
                };
                let wired = state.outputs.iter().enumerate().filter(|(_, signal)| **signal > 1);
                let mut wired = wired.map(|(i, signal)| (new >> i & 1 == 1) != self.wave[*signal as usize].bit(position));
                wired.any(|differs| differs)
            }
            Role::Write => {
                block.model.change(number, self.number_at(port, 0, position)).is_some_and(|write| {
                    // it may matter as soon as another port writes at the same moment
                    if block.writers > 1 {
                        return true;
                    }
                    if write.row == EVERY_ROW {
                        // a wipe counts as a change after any write
                        return !block.model.is_blank() || !block.log.writes.is_empty();
                    }
                    (block.log.read(step, write.row, block.model.word(write.row)) ^ write.value) & write.mask != 0
                })
            }
        }
    }

    /// The first position at which a port whose clock was left out begins to wait for it.
    pub(super) fn first_wait(&self, index: usize) -> usize {
        let is_written = !self.blocks[index].log.writes.is_empty();
        let mut first = usize::MAX;
        for port in self.blocks[index].ports.clone().map(|port| port as usize) {
            let state = &self.ports[port];
            if state.domain == NONE || !self.domains[state.domain as usize].left_out {
                continue;
            }
            // it did not wait when the block began, so something must have happened to it since, or just now at the present position
            let mut places = if is_written {
                Wave::HIGH
            } else {
                state.inputs.iter().fold(Wave::LOW, |moves, signal| moves | self.wave[*signal as usize].moves()).later(1)
                    | Wave::only(self.here)
            };
            places &= Wave::first(self.steps + 1);
            for signal in &state.inputs[state.enables.clone()] {
                places &= self.wave[*signal as usize];
            }
            first = first.min(places.positions().find(|position| self.waits_at(port, *position)).unwrap_or(usize::MAX));
        }
        first
    }
}

/// Input words of the largest multiplier.
const WORDS_MAX: usize = 4;
/// Up to so many positions it is faster to look at the inputs one by one.
const FEW: u32 = 4;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_waves_are_two_views_of_the_same_bits() {
        let random = |i: u64| (i + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let waves: Vec<Wave> = (0..37).map(|i| Wave(std::array::from_fn(|word| random(4 * i + word as u64)))).collect();
        let numbers = numbers(waves.iter().copied(), POSITIONS);
        for (position, number) in numbers.iter().enumerate() {
            for (index, wave) in waves.iter().enumerate() {
                assert_eq!(number >> index & 1 == 1, wave.bit(position));
            }
        }
        // the same for every width
        for count in [1, 8, 9, 16, 17, 32, 33, 37] {
            let some = super::numbers(waves[..count].iter().copied(), 100);
            assert!((0..100).all(|position| some[position] == numbers[position] & ((1 << count) - 1)));
            waves_of(&some, count, 100, |index, wave| {
                assert!((0..100).all(|position| wave.bit(position) == waves[index].bit(position)));
            });
        }
        let mut seen = 0;
        waves_of(&numbers, waves.len(), POSITIONS, |index, wave| {
            assert_eq!(wave, waves[index]);
            seen += 1;
        });
        assert_eq!(seen, waves.len());
    }
}
