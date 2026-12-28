//! Block RAM, SPRAM and multipliers in a block of steps. They work on numbers and not on waves, so their inputs are turned
//! into one word per step, and their outputs back.
use super::wave::{POSITIONS, Wave};
use super::{BlockState, Waves};
use crate::blocks::{Model, Spram};

/// What a memory takes in during a block. It gets into the memory itself when the steps are really over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Log {
    pub writes: Vec<Write>,
    /// Rows of a block RAM that are read or written, one bit each.
    pub read_rows: [u64; 4],
    pub written_rows: [u64; 4],
    /// The read port has been computed in this block; before that its rows are not known.
    pub is_read: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Write {
    step: u32,
    address: u32,
    /// The new word is `value` where `mask` is 1.
    value: u16,
    mask: u16,
}

impl Log {
    /// The word at `address` as a read at `step` sees it: a write at the same step comes too late.
    fn read(&self, step: u32, address: u32, stored: u16) -> u16 {
        // for block RAMs it is known which rows are written at all
        if address < 256 && self.written_rows != [0; 4] && self.written_rows[(address >> 6) as usize] >> (address & 63) & 1 == 0 {
            return stored;
        }
        let before = self.writes.iter().take_while(|write| write.step < step);
        before
            .filter(|write| write.address == address || write.address == Spram::EVERYWHERE)
            .fold(stored, |word, write| word & !write.mask | write.value & write.mask)
    }
    fn meets(&self) -> bool {
        !self.is_read || self.read_rows.iter().zip(&self.written_rows).any(|(read, written)| read & written != 0)
    }
}

/// Rows and columns of a matrix of 8 x 8 bits change places (Hacker's Delight, section 7-3).
fn transpose(mut x: u64) -> u64 {
    let t = (x ^ x >> 7) & 0x00AA_00AA_00AA_00AA;
    x ^= t ^ t << 7;
    let t = (x ^ x >> 14) & 0x0000_CCCC_0000_CCCC;
    x ^= t ^ t << 14;
    let t = (x ^ x >> 28) & 0x0000_0000_F0F0_F0F0;
    x ^ t ^ t << 28
}

/// One number per position from up to 64 waves, the first of them being bit 0. Only the first `positions` are needed.
pub(super) fn numbers(mut waves: impl Iterator<Item = Wave>, positions: usize) -> [u64; POSITIONS] {
    let mut numbers = [0; POSITIONS];
    for shift in (0..64).step_by(8) {
        let mut eight = [Wave::LOW; 8];
        let count = eight.iter_mut().zip(&mut waves).map(|(slot, wave)| *slot = wave).count();
        if count == 0 {
            break;
        }
        for (byte, steps) in numbers.as_chunks_mut::<8>().0.iter_mut().enumerate().take(positions.div_ceil(8)) {
            let (word, at) = (byte / 8, byte % 8 * 8);
            let square = eight.iter().enumerate().fold(0, |x, (i, wave)| x | (wave.0[word] >> at & 0xFF) << (8 * i));
            let square = transpose(square);
            for (step, number) in steps.iter_mut().enumerate() {
                *number |= (square >> (8 * step) & 0xFF) << shift;
            }
        }
    }
    numbers
}
/// The other way: wave `index` holds bit `index` of the first `positions` numbers, and later on something or other.
pub(super) fn waves_of(numbers: &[u64; POSITIONS], count: usize, positions: usize, mut each: impl FnMut(usize, Wave)) {
    for group in 0..count.div_ceil(8) {
        let mut eight = [Wave::LOW; 8];
        for (byte, steps) in numbers.as_chunks::<8>().0.iter().enumerate().take(positions.div_ceil(8)) {
            let (word, at) = (byte / 8, byte % 8 * 8);
            let square = steps.iter().enumerate().fold(0, |x, (step, number)| x | (number >> (8 * group) & 0xFF) << (8 * step));
            let square = transpose(square);
            eight.iter_mut().enumerate().for_each(|(i, wave)| wave.0[word] |= (square >> (8 * i) & 0xFF) << at);
        }
        eight.iter().enumerate().take(count - 8 * group).for_each(|(i, wave)| each(8 * group + i, *wave));
    }
}

/// Inputs of a block RAM: read address and the two read enables, the same for writing, data and mask.
const READ: std::ops::Range<usize> = 0..13;
const WRITE: std::ops::Range<usize> = 13..26;
const DATA: std::ops::Range<usize> = 26..58;
/// Inputs of an SPRAM: address, mask and controls; data.
const CONTROL: std::ops::Range<usize> = 0..23;
const INPUT: std::ops::Range<usize> = 23..39;
/// The four resets among the inputs of a multiplier, see `MAC_CONTROLS`.
const MAC_RESETS: std::ops::Range<usize> = 69..73;

impl Waves {
    fn numbers_of(&self, index: usize, range: std::ops::Range<usize>) -> [u64; POSITIONS] {
        numbers(self.blocks[index].inputs[range].iter().map(|signal| self.wave[*signal as usize]), self.steps + 1)
    }
    /// Inputs of a block at one position.
    fn number_at(&self, index: usize, range: std::ops::Range<usize>, position: usize) -> u32 {
        let signals = self.blocks[index].inputs[range].iter().enumerate();
        signals.fold(0, |number, (i, signal)| number | u32::from(self.wave[*signal as usize].bit(position)) << i)
    }
    /// Steps at which a port of a block RAM is clocked and enabled.
    fn enabled(&self, index: usize, port: usize) -> Wave {
        let block = &self.blocks[index];
        let enables = if port == 0 { 11..13 } else { 24..26 };
        let steps = self.domains[block.domains[port] as usize].steps;
        block.inputs[enables].iter().fold(steps, |steps, signal| steps & self.wave[*signal as usize])
    }

    /// Gives the outputs what was read at the steps in `taken`; they keep it in between.
    fn hold(&mut self, index: usize, taken: Wave, numbers: &[u64; POSITIONS]) {
        let gaps = Wave::gaps(taken.later(1) | Wave::only(0));
        let count = self.blocks[index].outputs.len();
        let mut waves = [Wave::LOW; 64];
        if !taken.is_low() {
            waves_of(numbers, count, self.steps + 1, |i, wave| waves[i] = wave);
        }
        for (i, wave) in waves.iter().enumerate().take(count) {
            let mut wave = (*wave & taken).later(1);
            wave.0[0] |= self.blocks[index].out >> i & 1;
            let signal = self.blocks[index].outputs[i];
            self.store_output(signal, wave.fill(&gaps));
        }
    }
    fn store_output(&mut self, signal: u32, wave: Wave) {
        // outputs that nobody reads are the constant low
        if signal > 1 {
            self.store(signal, wave);
        }
    }

    pub(super) fn read(&mut self, index: usize) {
        self.blocks[index].touched = true;
        let taken = self.enabled(index, 0);
        let mut result = [0; POSITIONS];
        let mut rows = [0; 4];
        if !taken.is_low() {
            let ports = self.numbers_of(index, READ);
            let BlockState { model: Model::Ram(ram), log, .. } = &self.blocks[index] else { return };
            for step in taken.positions() {
                let port = ports[step] as u32;
                let row = port & 0xFF;
                rows[(row >> 6) as usize] |= 1 << (row & 63);
                let word = log.read(step as u32, row, ram.words[row as usize]);
                result[step] = u64::from(ram.select(port, word));
            }
        }
        let log = &mut self.blocks[index].log;
        (log.read_rows, log.is_read) = (rows, true);
        self.hold(index, taken, &result);
    }

    pub(super) fn write(&mut self, index: usize) {
        self.blocks[index].touched = true;
        let taken = self.enabled(index, 1);
        if taken.is_low() && self.blocks[index].log.writes.is_empty() {
            return;
        }
        let mut writes = Vec::new();
        let mut rows = [0; 4];
        if !taken.is_low() {
            let (ports, data) = (self.numbers_of(index, WRITE), self.numbers_of(index, DATA));
            let Model::Ram(ram) = &self.blocks[index].model else { return };
            for step in taken.positions() {
                let port = ports[step] as u32;
                let (value, mask) = ram.lanes_written(port, data[step] as u32);
                let row = port & 0xFF;
                rows[(row >> 6) as usize] |= 1 << (row & 63);
                writes.push(Write { step: step as u32, address: row, value, mask });
            }
        }
        let block = &mut self.blocks[index];
        if block.log.writes == writes {
            return;
        }
        // rows that were or are written and that are read in this block too
        let met = block.log.meets();
        (block.log.writes, block.log.written_rows) = (writes, rows);
        if met || block.log.meets() {
            let rank = block.ranks[0];
            self.mark(rank);
            self.goes_back = true;
        }
    }

    pub(super) fn evaluate_block(&mut self, index: usize) {
        self.blocks[index].touched = true;
        match self.blocks[index].model {
            Model::Spram(_) => self.evaluate_spram(index),
            Model::Mac(_) => self.evaluate_mac(index),
            Model::Ram(_) => {}
        }
    }

    fn evaluate_spram(&mut self, index: usize) {
        let steps = self.domains[self.blocks[index].domains[0] as usize].steps;
        let mut result = [0; POSITIONS];
        let mut taken = Wave::LOW;
        let mut log = std::mem::take(&mut self.blocks[index].log);
        log.writes.clear();
        if !steps.is_low() {
            let (controls, data) = (self.numbers_of(index, CONTROL), self.numbers_of(index, INPUT));
            for step in steps.positions() {
                let Model::Spram(ram) = &self.blocks[index].model else { return };
                let action = Spram::action(controls[step] as u32, data[step] as u32);
                let at = step as u32;
                if let Some(word) = action.word(|address| log.read(at, address, ram.words[(address & 0x3FFF) as usize])) {
                    result[step] = u64::from(word);
                    taken |= Wave::only(step);
                }
                if let Some((address, value, mask)) = action.write() {
                    log.writes.push(Write { step: at, address, value, mask });
                }
            }
        }
        self.blocks[index].log = log;
        self.hold(index, taken, &result);
    }

    fn evaluate_mac(&mut self, index: usize) {
        let steps = self.domains[self.blocks[index].domains[0] as usize].steps;
        let words = [0..32, 32..64, 64..self.blocks[index].inputs.len()].map(|range| self.numbers_of(index, range));
        let Model::Mac(base) = &self.blocks[index].model else { return };
        let is_registered = self.blocks[index].is_registered;
        let mut mac = base.clone();
        let mut result = [0; POSITIONS];
        let mut fresh = true;
        for position in 0..=self.steps {
            let at = |position: usize| [0, 1, 2].map(|i| words[i][position] as u32);
            let same = !fresh && at(position) == at(position - 1);
            result[position] = if same { result[position - 1] } else { mac.outputs(at(position)) };
            fresh = is_registered && position < self.steps && steps.bit(position) && mac.clock(at(position));
        }
        let count = self.blocks[index].outputs.len();
        let mut waves = [Wave::LOW; 64];
        waves_of(&result, count, self.steps + 1, |i, wave| waves[i] = wave.held_from(self.steps));
        for (i, wave) in waves.iter().enumerate().take(count) {
            let signal = self.blocks[index].outputs[i];
            self.store_output(signal, *wave);
        }
    }

    // ---- between two blocks --------------------------------------------------------------------------------
    /// The steps up to the present position are over for good.
    pub(super) fn commit_block(&mut self, index: usize) {
        self.blocks[index].touched = false;
        let here = self.here;
        let steps = self.domains[self.blocks[index].domains[0] as usize].steps & Wave::first(here);
        if self.blocks[index].is_registered {
            // its resets do not wait for a clock, so they count at every position
            let resets =
                self.blocks[index].inputs[MAC_RESETS].iter().fold(Wave::LOW, |all, signal| all | self.wave[*signal as usize]);
            for position in (steps | resets & Wave::first(here + 1)).positions() {
                let words = self.mac_words(index, position);
                if let Model::Mac(mac) = &mut self.blocks[index].model {
                    mac.outputs(words);
                    if steps.bit(position) {
                        mac.clock(words);
                    }
                }
            }
        }
        let outputs = &self.blocks[index].outputs;
        let out = outputs.iter().enumerate().filter(|(_, signal)| **signal > 1);
        let out = out.fold(0, |out, (i, signal)| out | u64::from(self.wave[*signal as usize].bit(here)) << i);
        let block = &mut self.blocks[index];
        block.out = out;
        let writes = block.log.writes.drain(..).take_while(|write| (write.step as usize) < here);
        let words: &mut [u16] = match &mut block.model {
            Model::Ram(ram) => &mut ram.words[..],
            Model::Spram(ram) => &mut ram.words,
            Model::Mac(_) => &mut [],
        };
        for write in writes {
            if write.address == Spram::EVERYWHERE {
                words.fill(0);
            } else if let Some(word) = words.get_mut(write.address as usize) {
                *word = *word & !write.mask | write.value & write.mask;
            }
        }
        (block.log.read_rows, block.log.written_rows, block.log.is_read) = ([0; 4], [0; 4], false);
        // the log is empty by now, so the position only chooses the levels of the inputs
        self.blocks[index].waits = self.waits_now(index);
    }
    fn mac_words(&self, index: usize, position: usize) -> [u32; 3] {
        [0..32, 32..64, 64..self.blocks[index].inputs.len()].map(|range| self.number_at(index, range, position))
    }

    fn waits_now(&self, index: usize) -> [bool; 2] {
        if let (Model::Mac(mac), true) = (&self.blocks[index].model, self.blocks[index].is_registered) {
            return [mac.clone().clock(self.mac_words(index, self.here)), false];
        }
        self.waits_at(index, self.here)
    }
    /// Would a clock after this position change anything? One answer per port.
    fn waits_at(&self, index: usize, position: usize) -> [bool; 2] {
        let block = &self.blocks[index];
        let step = position as u32;
        let outputs = || {
            let wired = block.outputs.iter().enumerate().filter(|(_, signal)| **signal > 1);
            wired.fold((0, 0), |(all, out), (i, signal)| {
                (all | 1_u64 << i, out | u64::from(self.wave[*signal as usize].bit(position)) << i)
            })
        };
        let differs = |word: u16| {
            let (wired, out) = outputs();
            (u64::from(word) ^ out) & wired != 0
        };
        match &block.model {
            Model::Ram(ram) => {
                let (read, write) = (self.number_at(index, READ, position), self.number_at(index, WRITE, position));
                let stored = |port: u32| block.log.read(step, port & 0xFF, ram.words[(port & 0xFF) as usize]);
                let reads = read >> 11 & 3 == 3 && differs(ram.select(read, stored(read)));
                let writes = write >> 11 & 3 == 3 && {
                    let (value, mask) = ram.lanes_written(write, self.number_at(index, DATA, position));
                    (stored(write) ^ value) & mask != 0
                };
                [reads, writes]
            }
            Model::Spram(ram) => {
                let action = Spram::action(self.number_at(index, CONTROL, position), self.number_at(index, INPUT, position));
                let stored = |address: u32| block.log.read(step, address, ram.words[(address & 0x3FFF) as usize]);
                let reads = action.word(stored).is_some_and(differs);
                // a wipe has no address and counts as a change
                let writes = action.write().is_some_and(|(address, value, mask)| {
                    address == Spram::EVERYWHERE && ram.words.iter().any(|word| *word != 0)
                        || address != Spram::EVERYWHERE && (stored(address) ^ value) & mask != 0
                });
                [reads || writes, false]
            }
            // whether its registers move after the first position is not looked into: the block just ends there
            Model::Mac(_) => [block.is_registered && position != 0, false],
        }
    }

    /// The first position at which a port whose clock was left out begins to wait for it.
    pub(super) fn first_wait(&self, index: usize) -> usize {
        let left_out = self.blocks[index].domains.map(|domain| self.domains[domain as usize].left_out);
        if left_out == [false, false] {
            return usize::MAX;
        }
        let waits = |position: &usize| {
            let [first, second] = self.waits_at(index, *position);
            first && left_out[0] || second && left_out[1]
        };
        (0..=self.steps).find(waits).unwrap_or(usize::MAX)
    }

    pub(super) fn block_waits(&self, port: u32) -> bool {
        self.blocks[(port >> 1) as usize].waits[(port & 1) as usize]
    }
    pub(super) fn mark_block(&mut self, port: u32) {
        let rank = self.blocks[(port >> 1) as usize].ranks[(port & 1) as usize];
        self.mark(rank);
    }
}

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
        let mut seen = 0;
        waves_of(&numbers, waves.len(), POSITIONS, |index, wave| {
            assert_eq!(wave, waves[index]);
            seen += 1;
        });
        assert_eq!(seen, waves.len());
    }
}
