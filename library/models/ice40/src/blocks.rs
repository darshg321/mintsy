//! Block RAM, SPRAM and multiplier.
//!
//! Inputs arrive as bits of 32-bit words that the evaluator keeps up to date; a model looks at them only at a clock edge
//! or, for the parts of a multiplier without registers, when one of them changed.
use crate::circuit::BlockKind;
use crate::netlist::Special;

/// Where input number `index` of a block goes: word, bit, and the port whose clock samples it.
pub fn place(kind: &BlockKind, index: usize) -> (usize, usize, usize) {
    match kind {
        // read address 11, RE, RCLKE; write address 11, WE, WCLKE; data 16, mask 16
        BlockKind::Ram { .. } => match index {
            0..13 => (0, index, 0),
            13..26 => (1, index - 13, 1),
            _ => (2, index - 26, 1),
        },
        // address 14, write mask 4, WREN, CHIPSELECT, STANDBY, SLEEP, POWEROFF; data 16
        BlockKind::Spram => {
            if index < 23 {
                (0, index, 0)
            } else {
                (1, index - 23, 0)
            }
        }
        // A 16, B 16; C 16, D 16; controls and cascade
        BlockKind::Mac(_) => (index / 32, index % 32, 0),
    }
}

pub const WORDS: usize = 3;

/// Whatever of these a circuit has.
pub(crate) enum Model {
    Ram(Ram),
    Spram(Spram),
    Mac(Mac),
}

pub struct Ram {
    read_mode: u8,
    write_mode: u8,
    pub words: Box<[u16; 256]>,
}

/// The bits of a word that an address of a narrow port reaches: bit 0, 1 .. of each group (`cells_sim.v` of Yosys and
/// Lattice FPGA-TN-02002, "`SB_RAM40_4K`").
fn lanes(mode: u8, address: u32) -> u16 {
    match mode {
        0 => 0xFFFF,
        1 => 0x5555 << (address >> 8 & 1),
        2 => 0x1111 << (address >> 8 & 3),
        _ => 0x0101 << (address >> 8 & 7),
    }
}

impl Ram {
    pub fn new(read_mode: u8, write_mode: u8, words: Box<[u16; 256]>) -> Self {
        Self { read_mode, write_mode, words }
    }
    /// The new outputs, or `None` when the port is not enabled.
    pub fn read(&self, port: u32) -> Option<u16> {
        if port >> 11 & 3 != 3 {
            return None;
        }
        Some(self.select(port, self.words[(port & 0xFF) as usize]))
    }
    /// What a read at `port` makes of the stored word.
    pub fn select(&self, port: u32, word: u16) -> u16 {
        let bits = word & lanes(self.read_mode, port);
        // each group of 2, 4 or 8 bits is one output, in the middle of the group
        match self.read_mode {
            0 => bits,
            1 => (bits | bits >> 1) & 0x5555,
            2 => {
                let pairs = bits | bits >> 1;
                ((pairs | pairs >> 2) & 0x1111) << 1
            }
            _ => {
                let pairs = bits | bits >> 1;
                let fours = pairs | pairs >> 2;
                ((fours | fours >> 4) & 0x0101) << 3
            }
        }
    }
    /// The new bits of the stored word that a write brings, and which they are.
    pub fn lanes_written(&self, port: u32, data_and_mask: u32) -> (u16, u16) {
        let (data, mask) = (data_and_mask as u16, (data_and_mask >> 16) as u16);
        match self.write_mode {
            0 => (data, !mask),
            1 => ((data & 0x5555) * 3, lanes(1, port)),
            2 => ((data >> 1 & 0x1111) * 15, lanes(2, port)),
            _ => ((data >> 3 & 0x0101) * 255, lanes(3, port)),
        }
    }
    /// True when the contents changed.
    pub fn write(&mut self, port: u32, data_and_mask: u32) -> bool {
        if port >> 11 & 3 != 3 {
            return false;
        }
        let (spread, enabled) = self.lanes_written(port, data_and_mask);
        let word = &mut self.words[(port & 0xFF) as usize];
        let new = *word & !enabled | spread & enabled;
        std::mem::replace(word, new) != new
    }
}

/// `SB_SPRAM256KA`, 16K x 16 bits, one port (Lattice FPGA-TN-02022).
pub struct Spram {
    pub words: Vec<u16>,
}

impl Default for Spram {
    fn default() -> Self {
        Self { words: vec![0; 1 << 14] }
    }
}

/// What a clock edge makes an SPRAM do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Nothing,
    Read(u32),
    /// Address, data, and which bits are written.
    Write(u32, u16, u16),
    /// The outputs are low.
    Sleep,
    /// The same, and nothing is left of the contents.
    Off,
}

impl Action {
    /// The new outputs, or `None` when they stay. `stored` is the contents.
    pub fn word(self, stored: impl Fn(u32) -> u16) -> Option<u16> {
        match self {
            Self::Read(address) => Some(stored(address)),
            Self::Sleep | Self::Off => Some(0),
            Self::Nothing | Self::Write(..) => None,
        }
    }
    /// Address, new data, and the bits that change; the address may be `Spram::EVERYWHERE`.
    pub fn write(self) -> Option<(u32, u16, u16)> {
        match self {
            Self::Write(address, value, mask) => Some((address, value, mask)),
            Self::Off => Some((Spram::EVERYWHERE, 0, u16::MAX)),
            _ => None,
        }
    }
}

impl Spram {
    pub const EVERYWHERE: u32 = u32::MAX;

    pub fn action(control: u32, data: u32) -> Action {
        let bit = |n: u32| control >> n & 1 == 1;
        let [write, select, standby, sleep, power] = [18, 19, 20, 21, 22].map(bit);
        let address = control & 0x3FFF;
        if !power {
            // "This signal when driven low, shuts down the power to the SPRAM"
            Action::Off
        } else if sleep {
            Action::Sleep
        } else if standby || !select {
            // section 3.2: the outputs do not change in standby
            Action::Nothing
        } else if write {
            let mask = (0..4).fold(0, |m, n| if control >> (14 + n) & 1 == 1 { m | 0xF << (4 * n) } else { m });
            Action::Write(address, data as u16, mask)
        } else {
            Action::Read(address)
        }
    }

    /// The new outputs, or `None` when they stay.
    pub fn clock(&mut self, control: u32, data: u32) -> Option<u16> {
        let action = Self::action(control, data);
        let word = action.word(|address| self.words[address as usize]);
        match action {
            Action::Write(address, value, mask) => {
                let word = &mut self.words[address as usize];
                *word = *word & !mask | value & mask;
            }
            Action::Off => self.words.fill(0),
            _ => {}
        }
        word
    }
}

/// Controls of a multiplier in the order of the bits in its third input word; the cascade inputs follow.
pub const MAC_CONTROLS: [&str; 16] = [
    "CE",
    "AHOLD",
    "BHOLD",
    "CHOLD",
    "DHOLD",
    "IRSTTOP",
    "IRSTBOT",
    "ORSTTOP",
    "ORSTBOT",
    "OLOADTOP",
    "OLOADBOT",
    "ADDSUBTOP",
    "ADDSUBBOT",
    "OHOLDTOP",
    "OHOLDBOT",
    "CI",
];

/// Configuration of an `SB_MAC16` (Lattice FPGA-TN-02007, table 2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacSettings {
    x: u8,
    y: u8,
    /// Registers of A, B, C, D.
    registers: [bool; 4],
    /// Registers of the upper and lower 8 x 8 product, of the other two products, and of the 16 x 16 product.
    top_product: bool,
    bottom_product: bool,
    middle_products: bool,
    full_product: bool,
    top: HalfSettings,
    bottom: HalfSettings,
    only_8x8: bool,
    a_signed: bool,
    b_signed: bool,
}

/// One of the two 16-bit accumulators.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct HalfSettings {
    output: u32,
    lower_input: u32,
    loads: bool,
    carry: u32,
}

impl MacSettings {
    pub fn new(cell: &Special) -> Self {
        let half = |name: &str| HalfSettings {
            output: cell.number(&format!("{name}OUTPUT_SELECT")),
            lower_input: cell.number(&format!("{name}ADDSUB_LOWERINPUT")),
            loads: cell.is_set(&format!("{name}ADDSUB_UPPERINPUT")),
            carry: cell.number(&format!("{name}ADDSUB_CARRYSELECT")),
        };
        Self {
            x: cell.x,
            y: cell.y,
            registers: ["A_REG", "B_REG", "C_REG", "D_REG"].map(|name| cell.is_set(name)),
            top_product: cell.is_set("TOP_8x8_MULT_REG"),
            bottom_product: cell.is_set("BOT_8x8_MULT_REG"),
            middle_products: cell.is_set("PIPELINE_16x16_MULT_REG1"),
            full_product: cell.is_set("PIPELINE_16x16_MULT_REG2"),
            top: half("TOP"),
            bottom: half("BOT"),
            only_8x8: cell.is_set("MODE_8x8"),
            a_signed: cell.is_set("A_SIGNED"),
            b_signed: cell.is_set("B_SIGNED"),
        }
    }
    /// Can a clock change what comes out? `carries`: somebody uses the carry outputs.
    pub fn has_registers(&self, carries: bool) -> bool {
        let halves = [&self.top, &self.bottom];
        let adds = carries || halves.iter().any(|half| half.output == 0);
        self.registers.contains(&true)
            || self.top_product
            || self.bottom_product
            || self.middle_products
            || self.full_product
            || halves.iter().any(|half| half.output == 1 || adds && !half.loads)
    }
    /// Do this one's cascade outputs go to `other`?
    pub fn feeds(&self, other: &Self) -> bool {
        self.x == other.x && self.y + 5 == other.y
    }
}

#[derive(Debug, Clone)]
pub struct Mac {
    settings: MacSettings,
    inputs: [u16; 4],
    /// F, J, K, G in the drawings of the Lattice guide.
    products: [u16; 4],
    full: u32,
    /// Q and S.
    accumulators: [u16; 2],
}

/// Everything between the registers.
struct Paths {
    products: [u16; 4],
    full: u32,
    accumulators: [u16; 2],
    outputs: u64,
}

fn halves(word: u32) -> [u16; 2] {
    [word as u16, (word >> 16) as u16]
}
fn byte(value: u16, signed: bool) -> i32 {
    if signed { i32::from(value as u8 as i8) } else { i32::from(value & 0xFF) }
}

#[allow(clippy::many_single_char_names)] // the names in the drawings of the Lattice guide
impl Mac {
    pub fn new(settings: MacSettings) -> Self {
        Self { settings, inputs: [0; 4], products: [0; 4], full: 0, accumulators: [0; 2] }
    }

    fn paths(&self, words: [u32; 3]) -> Paths {
        let s = &self.settings;
        let ([a, b], [c, d]) = (halves(words[0]), halves(words[1]));
        let control = |n: u32| words[2] >> n & 1 == 1;
        let pins = [a, b, c, d];
        let [a, b, c, d]: [u16; 4] = std::array::from_fn(|i| if s.registers[i] { self.inputs[i] } else { pins[i] });

        // the lower halves are signed only when they are numbers of their own
        let (high_a, low_a) = (byte(a >> 8, s.a_signed), byte(a, s.a_signed && s.only_8x8));
        let (high_b, low_b) = (byte(b >> 8, s.b_signed), byte(b, s.b_signed && s.only_8x8));
        let products = [high_a * high_b, byte(a, false) * high_b, high_a * byte(b, false), low_a * low_b].map(|p| p as u16);
        let registered = [s.top_product, s.middle_products, s.middle_products, s.bottom_product];
        let [f, j, k, g]: [u16; 4] = std::array::from_fn(|i| if registered[i] { self.products[i] } else { products[i] });

        let widen = |value: u16, signed: bool| if signed { i32::from(value as i16) as u32 } else { u32::from(value) };
        // the sign goes only as far as bit 23 of the two middle products, which is bit 31 of the sum
        let full = u32::from(g)
            .wrapping_add(widen(k, s.a_signed) << 8)
            .wrapping_add(widen(j, s.b_signed) << 8)
            .wrapping_add(u32::from(f) << 16);
        let h = if s.full_product { self.full } else { full };

        let [subtract_top, subtract_bottom] = [control(11), control(12)];
        let invert = |on: bool| if on { 0xFFFF } else { 0 };
        let [q, accumulator] = self.accumulators;
        let y = if s.bottom.loads { d } else { accumulator };
        let z = match s.bottom.lower_input {
            0 => b,
            1 => g,
            2 => h as u16,
            _ => invert(control(17)),
        };
        let carry_in = match s.bottom.carry {
            0 => false,
            1 => true,
            2 => control(16),
            _ => control(15),
        };
        let sum = u32::from(z) + u32::from(y ^ invert(subtract_bottom)) + u32::from(carry_in);
        let (bottom_carry, bottom_sum) = (sum > 0xFFFF, sum as u16 ^ invert(subtract_bottom));
        let r = if control(10) { d } else { bottom_sum };

        let w = if s.top.loads { c } else { q };
        let x = match s.top.lower_input {
            0 => a,
            1 => f,
            2 => (h >> 16) as u16,
            _ => invert(z >> 15 == 1),
        };
        let carry_in = match s.top.carry {
            0 => false,
            1 => true,
            2 => bottom_carry,
            _ => bottom_carry != subtract_bottom,
        };
        let sum = u32::from(x) + u32::from(w ^ invert(subtract_top)) + u32::from(carry_in);
        let top_carry = sum > 0xFFFF;
        let p = if control(9) { c } else { sum as u16 ^ invert(subtract_top) };

        let select = |choice: u32, options: [u16; 4]| options[(choice & 3) as usize];
        let high = select(s.top.output, [p, q, f, (h >> 16) as u16]);
        let low = select(s.bottom.output, [r, accumulator, g, h as u16]);
        let outputs = u64::from(high) << 16
            | u64::from(low)
            | u64::from(top_carry != subtract_top) << 32
            | u64::from(top_carry) << 33
            | u64::from(x >> 15) << 34;
        Paths { products, full, accumulators: [p, r], outputs }
    }

    /// Outputs O, CO, ACCUMCO, SIGNEXTOUT. The resets do not wait for the clock, so they act here.
    pub fn outputs(&mut self, words: [u32; 3]) -> u64 {
        self.reset(words[2]);
        self.paths(words).outputs
    }
    fn reset(&mut self, controls: u32) {
        let control = |n: u32| controls >> n & 1 == 1;
        if control(5) {
            [self.inputs[0], self.inputs[2], self.products[0], self.products[1]] = [0; 4];
        }
        if control(6) {
            [self.inputs[1], self.inputs[3], self.products[2], self.products[3]] = [0; 4];
            self.full = 0;
        }
        if control(7) {
            self.accumulators[0] = 0;
        }
        if control(8) {
            self.accumulators[1] = 0;
        }
    }
    /// True when a register changed, so that the next edge may change something again.
    pub fn clock(&mut self, words: [u32; 3]) -> bool {
        let control = |n: u32| words[2] >> n & 1 == 1;
        if !control(0) {
            return false;
        }
        let before = (self.inputs, self.products, self.full, self.accumulators);
        let paths = self.paths(words);
        let ([a, b], [c, d]) = (halves(words[0]), halves(words[1]));
        for (i, (pin, hold)) in [(a, 1), (b, 2), (c, 3), (d, 4)].into_iter().enumerate() {
            if !control(hold) {
                self.inputs[i] = pin;
            }
        }
        let [f, j, k, g] = paths.products;
        (self.products[0], self.products[3]) = (f, g);
        if !self.settings.only_8x8 {
            (self.products[1], self.products[2], self.full) = (j, k, paths.full);
        }
        for (i, hold) in [(0, 13), (1, 14)] {
            if !control(hold) {
                self.accumulators[i] = paths.accumulators[i];
            }
        }
        self.reset(words[2]);
        before != (self.inputs, self.products, self.full, self.accumulators)
    }
}
