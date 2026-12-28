//! The cells, their banks and the commands, without wires or time in nanoseconds: one call per rising edge of the clock.
use std::collections::BTreeMap;

/// How the part is organised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub rows: u32,
    pub columns: u32,
}

/// Levels at a rising edge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sample {
    pub command: Command,
    pub bank: usize,
    pub address: u32,
    /// One bit per byte: masked.
    pub mask: u8,
    pub data: u16,
}

/// CS, RAS, CAS and WE at a rising edge (W9825G6KH, table 1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Command {
    #[default]
    Nothing,
    Activate,
    Read,
    Write,
    Precharge,
    Refresh,
    Mode,
    Stop,
}

impl Command {
    pub fn of([select, row, column, write]: [bool; 4]) -> Self {
        match (select, row, column, write) {
            (true, ..) | (_, true, true, true) => Self::Nothing,
            (_, false, true, true) => Self::Activate,
            (_, true, false, true) => Self::Read,
            (_, true, false, false) => Self::Write,
            (_, false, true, false) => Self::Precharge,
            (_, false, false, true) => Self::Refresh,
            (_, false, false, false) => Self::Mode,
            (_, true, true, false) => Self::Stop,
        }
    }
}

/// What a controller does wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fault {
    /// Reads or writes a bank without an open row.
    Closed,
    /// Opens a row in a bank that has one open.
    Open,
    /// Refreshes, or sets the mode, while a row is open.
    Busy,
    /// Reads or writes before the mode register was ever set.
    NoMode,
    /// A mode that the part does not have.
    BadMode(u32),
}

/// Latencies that the mode register can choose.
const LATENCIES: std::ops::RangeInclusive<usize> = 2..=3;

#[derive(Debug, Clone, Copy)]
struct Burst {
    bank: usize,
    row: u32,
    start: u32,
    done: u32,
    /// Closes the bank at its end.
    precharges: bool,
}

/// The mode register (section 7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    /// 1, 2, 4, 8, or a whole row.
    pub length: u32,
    pub interleaved: bool,
    pub latency: usize,
    pub single_writes: bool,
}

pub struct Array {
    shape: Shape,
    /// Rows that were ever opened, by bank and row.
    cells: BTreeMap<(usize, u32), Box<[u16]>>,
    open: [Option<u32>; 4],
    pub mode: Option<Mode>,
    /// What was written to the mode register last, if that is no mode of this chip.
    bad_mode: Option<u32>,
    read: Option<Burst>,
    write: Option<Burst>,
    /// Words on their way to the outputs: what shows after the last edge, after the next one, and so on.
    pipe: [Option<u16>; 4],
    /// The mask at the edge before: "DQM read latency is two clocks".
    mask: u8,
}

impl Array {
    pub fn new(shape: Shape) -> Self {
        Self {
            shape,
            cells: BTreeMap::new(),
            open: [None; 4],
            mode: None,
            bad_mode: None,
            read: None,
            write: None,
            pipe: [None; 4],
            mask: 0,
        }
    }
    pub fn open_rows(&self) -> [Option<u32>; 4] {
        self.open
    }
    /// Something will come out, or is taken in, at the next edges even without another command.
    pub fn is_busy(&self) -> bool {
        self.read.is_some() || self.write.is_some() || self.pipe.iter().any(Option::is_some)
    }
    pub fn rows_used(&self) -> usize {
        self.cells.len()
    }

    /// A rising edge. Returns the word that the outputs show after it and the bytes that are masked, `None` when they are off.
    pub fn edge(&mut self, sample: &Sample, mut fault: impl FnMut(Fault)) -> Option<(u16, u8)> {
        self.pipe.rotate_left(1);
        self.pipe[3] = None;
        let bank = sample.bank & 3;
        match sample.command {
            Command::Nothing => {}
            Command::Activate => {
                if self.open[bank].is_some() {
                    fault(Fault::Open);
                }
                self.open[bank] = Some(sample.address & (self.shape.rows - 1));
            }
            Command::Read | Command::Write => {
                if self.mode.is_none() {
                    fault(self.bad_mode.map_or(Fault::NoMode, Fault::BadMode));
                }
                // either one ends a burst that is under way
                (self.read, self.write) = (None, None);
                let burst = self.open[bank].map(|row| Burst {
                    bank,
                    row,
                    start: self.first_column(sample.address),
                    done: 0,
                    precharges: sample.address >> 10 & 1 == 1,
                });
                if burst.is_none() {
                    fault(Fault::Closed);
                }
                if sample.command == Command::Read { self.read = burst } else { self.write = burst }
            }
            Command::Precharge => {
                let all = sample.address >> 10 & 1 == 1;
                for index in (0..4).filter(|index| all || *index == bank) {
                    self.open[index] = None;
                    for burst in [&mut self.read, &mut self.write] {
                        if burst.is_some_and(|burst| burst.bank == index) {
                            *burst = None;
                        }
                    }
                }
            }
            Command::Refresh | Command::Mode => {
                if self.open.iter().any(Option::is_some) {
                    fault(Fault::Busy);
                }
                if sample.command == Command::Mode {
                    self.set_mode(sample.address);
                }
            }
            Command::Stop => (self.read, self.write) = (None, None),
        }
        if let Some(burst) = self.write {
            let column = self.column(burst) as usize;
            let keeps = [0x00FF, 0xFF00].iter().enumerate().filter(|(byte, _)| sample.mask >> byte & 1 == 1);
            let keeps = keeps.fold(0, |all, (_, mask)| all | mask);
            if let Some(word) = self.row(burst.bank, burst.row).get_mut(column) {
                *word = *word & keeps | sample.data & !keeps;
            }
            self.write = self.advance(burst, self.mode.is_some_and(|mode| mode.single_writes));
        }
        if let Some(burst) = self.read {
            let column = self.column(burst) as usize;
            let word = self.row(burst.bank, burst.row).get(column).copied();
            // a word is there to be taken at the edge `latency` after the command, so it leaves one edge earlier
            self.pipe[self.mode.map_or(3, |mode| mode.latency) - 1] = word;
            self.read = self.advance(burst, false);
        }
        // "DQM read latency is two clocks": the mask of the edge before counts for what leaves now
        let mask = std::mem::replace(&mut self.mask, sample.mask);
        self.pipe[0].map(|word| (word, mask))
    }

    /// A10 is no part of the column.
    fn first_column(&self, address: u32) -> u32 {
        (address & 0x3FF | address >> 1 & 0xC00) & (self.shape.columns - 1)
    }
    fn column(&self, burst: Burst) -> u32 {
        let (length, interleaved) = self.mode.map_or((1, false), |mode| (mode.length, mode.interleaved));
        let length = length.min(self.shape.columns);
        let within = if interleaved { burst.start ^ burst.done } else { burst.start.wrapping_add(burst.done) };
        burst.start & !(length - 1) | within & (length - 1)
    }
    /// The burst after one more word, `None` when that was the last.
    fn advance(&mut self, burst: Burst, single: bool) -> Option<Burst> {
        let length = if single { 1 } else { self.mode.map_or(1, |mode| mode.length) };
        let done = burst.done + 1;
        // a whole row goes on until it is stopped
        if done < length || length >= self.shape.columns {
            return Some(Burst { done, ..burst });
        }
        if burst.precharges {
            self.open[burst.bank] = None;
        }
        None
    }
    /// A wrong one is no fault as long as nobody relies on it: a controller may set the right one afterwards.
    fn set_mode(&mut self, value: u32) {
        let length = match value & 7 {
            code @ 0..=3 => Some(1 << code),
            7 => Some(self.shape.columns),
            _ => None,
        };
        let latency = Some((value >> 4 & 7) as usize).filter(|latency| LATENCIES.contains(latency));
        let (Some(length), Some(latency)) = (length, latency) else {
            (self.mode, self.bad_mode) = (None, Some(value));
            return;
        };
        let (interleaved, single_writes) = (value >> 3 & 1 == 1, value >> 9 & 1 == 1);
        self.mode = Some(Mode { length, interleaved, latency, single_writes });
    }
    /// The cells of a row. After power-up they hold anything, here numbers that look random and are the same in every run.
    fn row(&mut self, bank: usize, row: u32) -> &mut [u16] {
        let columns = self.shape.columns;
        self.cells.entry((bank, row)).or_insert_with(|| {
            let noise = |column: u32| {
                let seed = u64::from(row) << 34 | (bank as u64) << 32 | u64::from(column);
                (seed.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 41) as u16
            };
            (0..columns).map(noise).collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn array() -> Array {
        Array::new(Shape { rows: 8192, columns: 512 })
    }
    fn send(command: Command, bank: usize, address: u32, data: u16) -> Sample {
        Sample { command, bank, address, mask: 0, data }
    }
    const IDLE: Sample = Sample { command: Command::Nothing, bank: 0, address: 0, mask: 0, data: 0 };

    /// Runs samples and gives what the outputs showed after each.
    fn run(array: &mut Array, samples: &[Sample]) -> Vec<Option<u16>> {
        let step = |sample: &Sample| array.edge(sample, |fault| panic!("{fault:?} at {sample:?}")).map(|out| out.0);
        samples.iter().map(step).collect()
    }
    /// Length code, interleaved, latency.
    fn prepared(length: u32, interleaved: bool, latency: u32) -> Array {
        let mut array = array();
        run(&mut array, &[send(Command::Mode, 0, length | u32::from(interleaved) << 3 | latency << 4, 0)]);
        run(&mut array, &[send(Command::Activate, 1, 77, 0)]);
        array
    }
    fn fill(array: &mut Array, start: u32) {
        run(array, &[send(Command::Write, 1, start, 100)]);
        (1..8).for_each(|i| _ = run(array, &[Sample { data: 100 + i, ..IDLE }]));
    }

    /// Table 2 and 3 of the W9825G6KH, and its figure 11.7: the first word can be taken CAS latency edges after the command.
    #[test]
    fn bursts_come_in_the_order_of_the_tables_after_the_latency() {
        for latency in [2, 3] {
            for (interleaved, order) in [(false, [5, 6, 7, 4]), (true, [5, 4, 7, 6])] {
                let mut array = prepared(3, false, latency);
                fill(&mut array, 0);
                run(&mut array, &[send(Command::Precharge, 0, 1 << 10, 0)]);
                run(&mut array, &[send(Command::Mode, 0, 2 | u32::from(interleaved) << 3 | latency << 4, 0)]);
                run(&mut array, &[send(Command::Activate, 1, 77, 0)]);
                let mut samples = vec![send(Command::Read, 1, 5, 0)];
                samples.extend([IDLE; 7]);
                let out = run(&mut array, &samples);
                let first = latency as usize - 1;
                assert_eq!(out[..first], vec![None; first]);
                let expected: Vec<Option<u16>> = order.iter().map(|column| Some(100 + column)).collect();
                assert_eq!(out[first..first + 4], expected);
                assert_eq!(out[first + 4], None);
            }
        }
    }

    #[test]
    fn masks_keep_bytes_and_silence_outputs() {
        let mut array = prepared(0, false, 3);
        run(&mut array, &[send(Command::Write, 1, 9, 0x1234)]);
        array.edge(&Sample { mask: 0b01, ..send(Command::Write, 1, 9, 0xABCD) }, |_| {});
        assert_eq!(run(&mut array, &[send(Command::Read, 1, 9, 0), IDLE, IDLE])[2], Some(0xAB34));
        // the mask at an edge counts two edges later, when the word would be taken
        let out: Vec<_> = [send(Command::Read, 1, 9, 0), Sample { mask: 0b10, ..IDLE }, IDLE]
            .iter()
            .map(|sample| array.edge(sample, |_| {}))
            .collect();
        assert_eq!(out[2], Some((0xAB34, 0b10)));
    }

    #[test]
    fn a_second_read_takes_over_without_a_gap_and_a_stop_ends_a_row() {
        let mut array = prepared(3, false, 2);
        fill(&mut array, 0);
        let out = run(&mut array, &[send(Command::Read, 1, 0, 0), IDLE, send(Command::Read, 1, 6, 0), IDLE, IDLE]);
        assert_eq!(out, [None, Some(100), Some(101), Some(106), Some(107)]);
        run(&mut array, &[send(Command::Precharge, 1, 0, 0), IDLE, send(Command::Mode, 0, 7 | 2 << 4, 0)]);
        run(&mut array, &[send(Command::Activate, 1, 77, 0)]);
        let mut samples = vec![send(Command::Read, 1, 510, 0)];
        samples.extend([IDLE; 4]);
        samples.push(send(Command::Stop, 0, 0, 0));
        samples.extend([IDLE; 2]);
        let out = run(&mut array, &samples);
        // the row begins again at its first column, and the stop acts after the latency
        assert_eq!(out[3..5], [Some(100), Some(101)]);
        assert_eq!((out[5].is_some(), out[6]), (true, None));
    }

    #[test]
    fn wrong_orders_are_noticed() {
        let mut array = array();
        let mut faults = Vec::new();
        for sample in [
            send(Command::Read, 0, 0, 0),
            send(Command::Mode, 0, 0x20, 0),
            send(Command::Activate, 0, 1, 0),
            send(Command::Activate, 0, 2, 0),
            send(Command::Refresh, 0, 0, 0),
            send(Command::Read, 0, 1 << 10, 0),
            send(Command::Read, 0, 0, 0),
            send(Command::Mode, 0, 0x55, 0),
            send(Command::Mode, 0, 0x55, 0),
            send(Command::Activate, 0, 1, 0),
            send(Command::Write, 0, 0, 0),
        ] {
            array.edge(&sample, |fault| faults.push(fault));
        }
        let expected = [Fault::NoMode, Fault::Closed, Fault::Open, Fault::Busy, Fault::Closed, Fault::BadMode(0x55)];
        assert_eq!(faults, expected);
    }
}
