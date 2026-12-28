//! The memories and multipliers of the chip, as the evaluators see them.
use fpga::circuit::{Block, Port, Role, Signal};
use fpga::model::{Access, KEEP, Model, NO_ROW, Write};

#[derive(Debug, Clone)]
pub enum Cell {
    /// Lookup tables used as memory: 16 words.
    Lutram([u64; 16]),
    Ebr(Box<Ebr>),
    /// A multiplier of 18 x 18 bits. Its registers are flip-flops of the circuit.
    Multiplier,
}

/// Address 4, write enable, data.
const LUTRAM_DATA: usize = 5;
/// Bits that one of these can have: the inputs of a port fit 64 bits.
pub const LUTRAM_WIDTH: usize = 32;

/// Inputs of an `Ebr` port: address 14, clock enable, write enable, chip select 3, reset, data 36.
const ENABLE: u32 = 14;
const WRITE: u32 = 15;
const SELECT: u32 = 16;
const RESET: u32 = 19;
const DATA: u32 = 20;
/// How many there are, the data of both sides together included.
pub const EBR_INPUTS: usize = 56;

/// What reading does at a clock edge that writes (FPGA-TN-02204, "Write Mode").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WriteMode {
    /// The outputs stay.
    #[default]
    Normal,
    WriteThrough,
    ReadBeforeWrite,
}

/// One of the two sides of a block RAM.
#[derive(Debug, Clone, Copy, Default)]
pub struct Side {
    /// 1, 2, 4, 9, 18 or 36 bits.
    pub width: u8,
    pub mode: WriteMode,
    /// The chip select that it answers to.
    pub select: u8,
    /// It only reads, or it writes at every enabled clock.
    pub only_reads: bool,
    pub only_writes: bool,
}

/// `DP16KD` and `PDPW16KD`: 18 kbit. A row has 36 bits, of which narrower ports see a part.
#[derive(Debug, Clone)]
pub struct Ebr {
    pub rows: [u64; 512],
    /// By the number of the port in the block.
    pub sides: Vec<Side>,
}

impl Ebr {
    fn read_all<const WIDTH: u8>(&self, side: Side, inputs: &[u64], rows: &mut [u32], outputs: &mut [u64]) {
        let side = Side { width: WIDTH, ..side };
        for ((inputs, row), output) in inputs.iter().zip(rows).zip(outputs) {
            (*row, *output) = match side.access(*inputs) {
                Access::Keep => (KEEP, 0),
                Access::Fixed(value) => (NO_ROW, value),
                Access::Row(row) => (row, side.shown(*inputs, self.rows[(row & 0x1FF) as usize])),
            };
        }
    }
}

impl Side {
    #[inline]
    fn access(self, inputs: u64) -> Access {
        if inputs >> RESET & 1 == 1 {
            Access::Fixed(0)
        } else if !self.is_selected(inputs) || self.writes(inputs) && self.mode == WriteMode::Normal {
            Access::Keep
        } else {
            Access::Row((inputs >> 5 & 0x1FF) as u32)
        }
    }
    /// What it shows of a row that it reads.
    #[inline]
    fn shown(self, inputs: u64, word: u64) -> u64 {
        let word = if self.mode == WriteMode::WriteThrough && self.writes(inputs) {
            let (value, mask) = self.write(inputs);
            word & !mask | value & mask
        } else {
            word
        };
        word >> self.shift(inputs) & self.mask()
    }
    fn mask(self) -> u64 {
        (1 << self.width) - 1
    }
    /// Where its bits lie in a row. Widths up to 4 leave out every ninth bit.
    fn shift(self, inputs: u64) -> u64 {
        let address = |from: u32, bits: u32| inputs >> from & ((1 << bits) - 1);
        match self.width {
            36 => 0,
            18 => 18 * address(4, 1),
            9 => 9 * address(3, 2),
            4 => 9 * address(3, 2) + 4 * address(2, 1),
            2 => 9 * address(3, 2) + 2 * address(1, 2),
            _ => 9 * address(3, 2) + address(0, 3),
        }
    }
    fn is_selected(self, inputs: u64) -> bool {
        inputs >> ENABLE & 1 == 1 && inputs >> SELECT & 7 == u64::from(self.select)
    }
    fn writes(self, inputs: u64) -> bool {
        !self.only_reads && (self.only_writes || inputs >> WRITE & 1 == 1)
    }
    /// Data and the bits of the row that they replace.
    fn write(self, inputs: u64) -> (u64, u64) {
        // the byte enables of the wide ports are the lowest address bits
        let bytes = |count: u32| (0..count).filter(|i| inputs >> i & 1 == 1).fold(0, |mask, i| mask | 0x1FF << (9 * i));
        let mask = match self.width {
            36 => bytes(4),
            18 => bytes(2),
            _ => self.mask(),
        };
        let shift = self.shift(inputs);
        ((inputs >> DATA & self.mask()) << shift, mask << shift)
    }
}

impl Model for Cell {
    #[inline]
    fn access(&self, port: usize, inputs: u64) -> Access {
        match self {
            Self::Lutram(_) => Access::Row(inputs as u32 & 15),
            Self::Ebr(ram) => ram.sides.get(port).copied().unwrap_or_default().access(inputs),
            Self::Multiplier => Access::Keep,
        }
    }
    #[inline]
    fn select(&self, port: usize, inputs: u64, word: u64) -> u64 {
        let Self::Ebr(ram) = self else { return word };
        ram.sides.get(port).copied().unwrap_or_default().shown(inputs, word)
    }
    fn read_all(&self, port: usize, inputs: &[u64], rows: &mut [u32], outputs: &mut [u64]) {
        match self {
            Self::Lutram(words) => {
                for ((inputs, row), output) in inputs.iter().zip(rows).zip(outputs) {
                    *row = *inputs as u32 & 15;
                    *output = words[*row as usize];
                }
            }
            Self::Ebr(ram) => {
                let side = ram.sides.get(port).copied().unwrap_or_default();
                match side.width {
                    36 => ram.read_all::<36>(side, inputs, rows, outputs),
                    18 => ram.read_all::<18>(side, inputs, rows, outputs),
                    9 => ram.read_all::<9>(side, inputs, rows, outputs),
                    4 => ram.read_all::<4>(side, inputs, rows, outputs),
                    2 => ram.read_all::<2>(side, inputs, rows, outputs),
                    _ => ram.read_all::<1>(side, inputs, rows, outputs),
                }
            }
            Self::Multiplier => rows.fill(KEEP),
        }
    }
    #[inline]
    fn change(&self, port: usize, inputs: u64) -> Option<Write> {
        match self {
            Self::Lutram(_) => (inputs >> 4 & 1 == 1).then_some(Write {
                row: inputs as u32 & 15,
                value: inputs >> LUTRAM_DATA,
                mask: (1 << LUTRAM_WIDTH) - 1,
            }),
            Self::Ebr(ram) => {
                let side = ram.sides.get(port).copied().unwrap_or_default();
                let (value, mask) = side.write(inputs);
                let row = (inputs >> 5 & 0x1FF) as u32;
                (side.is_selected(inputs) && side.writes(inputs)).then_some(Write { row, value, mask })
            }
            Self::Multiplier => None,
        }
    }
    #[inline]
    fn word(&self, row: u32) -> u64 {
        match self {
            Self::Lutram(words) => words[(row & 15) as usize],
            Self::Ebr(ram) => ram.rows[(row & 0x1FF) as usize],
            Self::Multiplier => 0,
        }
    }
    fn store(&mut self, write: &Write) -> bool {
        let word = match self {
            Self::Lutram(words) => &mut words[(write.row & 15) as usize],
            Self::Ebr(ram) => &mut ram.rows[(write.row & 0x1FF) as usize],
            Self::Multiplier => return false,
        };
        let new = *word & !write.mask | write.value & write.mask;
        std::mem::replace(word, new) != new
    }
    fn outputs(&mut self, inputs: &[u64]) -> u64 {
        inputs.first().map_or(0, |inputs| product(*inputs))
    }
    fn run(&mut self, inputs: &[&[u64]], _edges: &[u64], _wired: u64, outputs: &mut [u64]) -> bool {
        let (Self::Multiplier, [inputs, ..]) = (self, inputs) else { return false };
        outputs.iter_mut().zip(*inputs).for_each(|(output, inputs)| *output = product(*inputs));
        true
    }
}

/// A 18, B 18, whether each has a sign.
#[inline]
fn product(inputs: u64) -> u64 {
    let factor = |at: u32, sign: u32| {
        let value = (inputs >> at & 0x3_FFFF) as i64;
        // with a sign the highest bit counts down instead of up
        value - ((value >> 17 & (inputs >> sign) as i64 & 1) << 18)
    };
    (factor(0, 36) * factor(18, 37)) as u64 & 0xF_FFFF_FFFF
}

impl Cell {
    /// `width` bits of each word; `write`: address 4, enable, data; `look`: address 4.
    pub fn lutram(
        words: [u64; 16],
        write: Vec<Signal>,
        clock: (Signal, bool),
        look: Vec<Signal>,
        out: Vec<Signal>,
    ) -> Block<Self> {
        let port = |role, clock, inputs, enables, outputs| Port { role, clock, inputs, enables, outputs };
        let ports = vec![port(Role::Look, None, look, 0..0, out), port(Role::Write, Some(clock), write, 4..5, Vec::new())];
        Block { model: Self::Lutram(words), ports }
    }
    pub fn multiplier(inputs: Vec<Signal>, outputs: Vec<Signal>) -> Block<Self> {
        Block { model: Self::Multiplier, ports: vec![Port { role: Role::Logic, clock: None, inputs, enables: 0..0, outputs }] }
    }
}
