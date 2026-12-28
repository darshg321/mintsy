//! Block RAM, SPRAM and multiplier.
//!
//! `Cell` is what the evaluators see of them (`fpga::model`).
use crate::netlist::Special;
use fpga::circuit::{Block, HIGH, LOW, Port, Role, Signal};
use fpga::model::{Access, EVERY_ROW, KEEP, Model, NO_ROW, Write};
use std::ops::Range;

/// Any of these, as the evaluators take them.
#[derive(Debug, Clone)]
pub enum Cell {
    Ram(Ram),
    Spram(Spram),
    Mac(Mac),
}

/// A clock wire, and whether the falling edge counts.
pub type Edge = (Signal, bool);

impl Cell {
    /// `read`: address 11, RE, RCLKE; `write`: address 11, WE, WCLKE, data 16, mask 16.
    pub fn ram(ram: Ram, read: [Signal; 13], write: Vec<Signal>, outputs: Vec<Signal>, clocks: [Edge; 2]) -> Block<Self> {
        let port = |role, clock, inputs, outputs| Port { role, clock: Some(clock), inputs, enables: 11..13, outputs };
        let ports = vec![port(Role::Read, clocks[0], read.to_vec(), outputs), port(Role::Write, clocks[1], write, Vec::new())];
        Block { model: Self::Ram(ram), ports }
    }
    /// `inputs`: address 14, write mask 4, WREN, CHIPSELECT, STANDBY, SLEEP, POWEROFF; data 16.
    pub fn spram(inputs: Vec<Signal>, outputs: Vec<Signal>, clock: Edge) -> Block<Self> {
        // without power or asleep it does something without being selected
        let is_simple = inputs[21] == LOW && inputs[22] == HIGH;
        let port = |role, inputs, enables: Range<usize>, outputs| {
            let enables = if is_simple { enables } else { 0..0 };
            Port { role, clock: Some(clock), inputs, enables, outputs }
        };
        let read = port(Role::Read, inputs[..23].to_vec(), 19..20, outputs);
        let ports = vec![read, port(Role::Write, inputs, 18..20, Vec::new())];
        Block { model: Self::Spram(Spram::default()), ports }
    }
    /// `inputs`: A 16, B 16, C 16, D 16, `MAC_CONTROLS`, cascade 2.
    pub fn mac(settings: MacSettings, inputs: Vec<Signal>, outputs: Vec<Signal>, clock: Edge) -> Block<Self> {
        let ports = vec![Port { role: Role::Logic, clock: Some(clock), inputs, enables: 0..0, outputs }];
        Block { model: Self::Mac(Mac::new(settings)), ports }
    }
}

impl Model for Cell {
    #[inline]
    fn access(&self, _port: usize, inputs: u64) -> Access {
        match self {
            Self::Ram(_) if inputs >> 11 & 3 == 3 => Access::Row(inputs as u32 & 0xFF),
            Self::Spram(_) => match Spram::action(inputs as u32, 0) {
                Action::Read(address) => Access::Row(address),
                Action::Sleep | Action::Off => Access::Fixed(0),
                Action::Nothing | Action::Write(..) => Access::Keep,
            },
            _ => Access::Keep,
        }
    }
    #[inline]
    fn select(&self, _port: usize, inputs: u64, word: u64) -> u64 {
        if let Self::Ram(ram) = self { u64::from(ram.select(inputs as u32, word as u16)) } else { word }
    }
    fn read_all(&self, port: usize, inputs: &[u64], rows: &mut [u32], outputs: &mut [u64]) {
        match self {
            Self::Ram(ram) => match ram.read_mode {
                0 => ram.read_all::<0>(inputs, rows, outputs),
                1 => ram.read_all::<1>(inputs, rows, outputs),
                2 => ram.read_all::<2>(inputs, rows, outputs),
                _ => ram.read_all::<3>(inputs, rows, outputs),
            },
            _ => {
                for ((inputs, row), output) in inputs.iter().zip(rows).zip(outputs) {
                    (*row, *output) = match self.access(port, *inputs) {
                        Access::Keep => (KEEP, 0),
                        Access::Fixed(value) => (NO_ROW, value),
                        Access::Row(row) => (row, self.word(row)),
                    };
                }
            }
        }
    }
    #[inline]
    fn change(&self, _port: usize, inputs: u64) -> Option<Write> {
        match self {
            Self::Ram(ram) => {
                let (value, mask) = ram.lanes_written(inputs as u32, (inputs >> 13) as u32);
                let row = inputs as u32 & 0xFF;
                (inputs >> 11 & 3 == 3).then_some(Write { row, value: u64::from(value), mask: u64::from(mask) })
            }
            Self::Spram(_) => match Spram::action(inputs as u32 & 0x7F_FFFF, (inputs >> 23) as u32) {
                Action::Write(row, value, mask) => Some(Write { row, value: u64::from(value), mask: u64::from(mask) }),
                Action::Off => Some(Write { row: EVERY_ROW, value: 0, mask: u64::MAX }),
                _ => None,
            },
            Self::Mac(_) => None,
        }
    }
    #[inline]
    fn word(&self, row: u32) -> u64 {
        match self {
            Self::Ram(ram) => u64::from(ram.words[(row & 0xFF) as usize]),
            Self::Spram(ram) => u64::from(ram.words[(row & 0x3FFF) as usize]),
            Self::Mac(_) => 0,
        }
    }
    fn store(&mut self, write: &Write) -> bool {
        let words: &mut [u16] = match self {
            Self::Ram(ram) => &mut ram.words[..],
            Self::Spram(ram) => &mut ram.words,
            Self::Mac(_) => return false,
        };
        if write.row == EVERY_ROW {
            let was_blank = words.iter().all(|word| *word == 0);
            words.fill(0);
            return !was_blank;
        }
        let Some(word) = words.get_mut(write.row as usize) else { return false };
        let new = *word & !write.mask as u16 | (write.value & write.mask) as u16;
        std::mem::replace(word, new) != new
    }
    fn is_blank(&self) -> bool {
        if let Self::Spram(ram) = self { ram.words.iter().all(|word| *word == 0) } else { false }
    }

    fn outputs(&mut self, inputs: &[u64]) -> u64 {
        if let Self::Mac(mac) = self { mac.outputs(words(inputs)) } else { 0 }
    }
    fn clock(&mut self, inputs: &[u64]) -> bool {
        if let Self::Mac(mac) = self { mac.clock(words(inputs)) } else { false }
    }
    fn run(&mut self, inputs: &[&[u64]], edges: &[u64], wired: u64, outputs: &mut [u64]) -> bool {
        if let Self::Mac(mac) = self { mac.run(inputs, edges, wired, outputs) } else { false }
    }
    fn resets(&self) -> Range<usize> {
        // IRSTTOP to ORSTBOT among `MAC_CONTROLS`
        69..73
    }
    fn is_registered(&self, is_wired: &dyn Fn(usize) -> bool) -> bool {
        if let Self::Mac(mac) = self { mac.settings.has_registers(is_wired(32) || is_wired(33)) } else { false }
    }
}

/// The inputs of a multiplier as `Mac` takes them: A and B, C and D, the rest.
fn words(inputs: &[u64]) -> [u32; 3] {
    let [data, rest] = [0, 1].map(|index| inputs.get(index).copied().unwrap_or(0));
    [data as u32, (data >> 32) as u32, rest as u32]
}

#[derive(Debug, Clone)]
pub struct Ram {
    read_mode: u8,
    write_mode: u8,
    pub words: Box<[u16; 256]>,
}

/// The bits of a word that an address of a narrow port reaches: bit 0, 1 .. of each group (`cells_sim.v` of Yosys and
/// Lattice FPGA-TN-02002, "`SB_RAM40_4K`").
#[inline]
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
    fn read_all<const MODE: u8>(&self, inputs: &[u64], rows: &mut [u32], outputs: &mut [u64]) {
        for ((inputs, row), output) in inputs.iter().zip(rows).zip(outputs) {
            let address = *inputs as u32 & 0xFF;
            *row = if inputs >> 11 & 3 == 3 { address } else { KEEP };
            *output = u64::from(Self::selected(MODE, *inputs as u32, self.words[address as usize]));
        }
    }
    /// What a read at `port` makes of the stored word.
    pub fn select(&self, port: u32, word: u16) -> u16 {
        Self::selected(self.read_mode, port, word)
    }
    #[inline(always)]
    #[allow(clippy::inline_always)] // where the mode is known only its own way is left
    fn selected(mode: u8, port: u32, word: u16) -> u16 {
        let bits = word & lanes(mode, port);
        // each group of 2, 4 or 8 bits is one output, in the middle of the group
        match mode {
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
}

/// `SB_SPRAM256KA`, 16K x 16 bits, one port (Lattice FPGA-TN-02022).
#[derive(Debug, Clone)]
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

impl Spram {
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
    pub settings: MacSettings,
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

/// The products F, J, K and G of the bytes of A and B.
fn products(s: &MacSettings, a: u16, b: u16) -> [u16; 4] {
    // the lower halves are signed only when they are numbers of their own
    let (high_a, low_a) = (byte(a >> 8, s.a_signed), byte(a, s.a_signed && s.only_8x8));
    let (high_b, low_b) = (byte(b >> 8, s.b_signed), byte(b, s.b_signed && s.only_8x8));
    [high_a * high_b, byte(a, false) * high_b, high_a * byte(b, false), low_a * low_b].map(|p| p as u16)
}
/// The product of 16 x 16 bits that they add up to.
fn full_product(s: &MacSettings, [f, j, k, g]: [u16; 4]) -> u32 {
    let widen = |value: u16, signed: bool| if signed { i32::from(value as i16) as u32 } else { u32::from(value) };
    // the sign goes only as far as bit 23 of the two middle products, which is bit 31 of the sum
    u32::from(g).wrapping_add(widen(k, s.a_signed) << 8).wrapping_add(widen(j, s.b_signed) << 8).wrapping_add(u32::from(f) << 16)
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

        let products = products(s, a, b);
        let registered = [s.top_product, s.middle_products, s.middle_products, s.bottom_product];
        let [f, j, k, g]: [u16; 4] = std::array::from_fn(|i| if registered[i] { self.products[i] } else { products[i] });

        let full = full_product(s, [f, j, k, g]);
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
    /// See `Model::run`. For a multiplier whose adders nobody uses, without a reset.
    fn run(&mut self, inputs: &[&[u64]], edges: &[u64], wired: u64, outputs: &mut [u64]) -> bool {
        const STEPS: usize = 256;
        const RESETS: u64 = 0b1111 << 5;
        let s = &self.settings;
        let is_product = |half: &HalfSettings| half.output == 2 || (half.output == 3 && !s.only_8x8);
        let is_alike = s.top_product == s.bottom_product && (s.only_8x8 || s.top_product == s.middle_products);
        let &[pins, control] = inputs else { return false };
        let count = outputs.len();
        if !(is_product(&s.top) && is_product(&s.bottom) && is_alike && wired >> 32 == 0)
            || !(1..=STEPS).contains(&count)
            || control.iter().any(|control| control & RESETS != 0)
        {
            return false;
        }
        let takes = |k: usize| edges[k >> 6] >> (k & 63) & 1 == 1 && control[k] & 1 == 1;
        // A in the lower half and B in the upper one
        let mut factors = [0_u32; STEPS];
        factors.iter_mut().zip(pins).for_each(|(factors, pins)| *factors = *pins as u32);
        for (index, hold) in [(0, 1), (1, 2)] {
            if s.registers[index] {
                let (mut kept, half) = (u32::from(self.inputs[index]) << (16 * index), 0xFFFF << (16 * index));
                for (k, factors) in factors.iter_mut().enumerate().take(count) {
                    let pin = *factors & half;
                    *factors = *factors & !half | kept;
                    if takes(k) && control[k] >> hold & 1 == 0 {
                        kept = pin;
                    }
                }
                self.inputs[index] = (kept >> (16 * index)) as u16;
            }
        }
        // from here on the registers of the products count, which hold those of these factors
        let mut fresh = 0;
        let before = self.products;
        if s.top_product {
            let mut kept = 0;
            fresh = count;
            for (k, factors) in factors.iter_mut().enumerate().take(count) {
                let now = std::mem::replace(factors, kept);
                if takes(k) {
                    kept = now;
                    fresh = fresh.min(k + 1);
                }
            }
            if fresh < count {
                self.products = products(s, kept as u16, (kept >> 16) as u16);
            }
        }
        let mut full = [0_u32; STEPS];
        let widen = |value: u32, signed: bool| if signed { value as u16 as i16 as u32 } else { value & 0xFFFF };
        let is_signed = [s.a_signed, s.b_signed];
        for (full, factors) in full.iter_mut().zip(&factors).take(count) {
            *full = widen(*factors, is_signed[0]).wrapping_mul(widen(factors >> 16, is_signed[1]));
        }
        full[..fresh].fill(full_product(s, before));
        if s.full_product {
            let mut kept = self.full;
            for (k, full) in full.iter_mut().enumerate().take(count) {
                let now = std::mem::replace(full, kept);
                if takes(k) {
                    kept = now;
                }
            }
            self.full = kept;
        }
        outputs.iter_mut().zip(&full).for_each(|(output, full)| *output = u64::from(*full));
        let halves = [(s.bottom.output == 2, 0xFFFF_u64), (s.top.output == 2, 0xFFFF_0000)];
        let small = halves.iter().fold(0, |small, (is_small, half)| if *is_small { small | half } else { small });
        if small != 0 {
            for (k, output) in outputs.iter_mut().enumerate() {
                let [f, .., g] = if k < fresh { before } else { products(s, factors[k] as u16, (factors[k] >> 16) as u16) };
                *output = *output & !small | (u64::from(f) << 16 | u64::from(g)) & small;
            }
        }
        true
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A block of steps at once is the same as step by step, whatever the settings, the inputs and the state before.
    #[test]
    fn a_multiplier_does_a_block_at_once() {
        let mut state = 1_u64;
        let mut random = move || {
            state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
            (state ^ state >> 31).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 8
        };
        let mut done = 0;
        for _ in 0..2_000 {
            let bits = random();
            let bit = |n: u32| bits >> n & 1 == 1;
            let half = |n: u32| HalfSettings { output: if bit(n) { 3 } else { 2 }, lower_input: 2, loads: false, carry: 2 };
            let settings = MacSettings {
                registers: [bit(0), bit(1), bit(2), bit(3)],
                top_product: bit(4),
                bottom_product: bit(4),
                middle_products: bit(4),
                full_product: bit(5),
                top: half(6),
                bottom: half(if bit(7) { 6 } else { 8 }),
                only_8x8: bit(9) && !bit(6) && (bit(7) || !bit(8)),
                a_signed: bit(10),
                b_signed: bit(11),
                ..MacSettings::default()
            };
            let mut quick = Mac::new(settings);
            // some state from before
            for _ in 0..3 {
                quick.clock([random() as u32, random() as u32, 1]);
            }
            let mut slow = quick.clone();
            let count = 1 + random() as usize % 256;
            let pins: Vec<u64> = (0..count).map(|_| random() << 32 | random()).collect();
            // enabled mostly, and the holds now and then
            let control: Vec<u64> = (0..count)
                .map(|_| {
                    let holds = random() & random() & random() & 0b1_1110;
                    holds | u64::from(random() % 4 != 0) | u64::from(bit(12) && random() % 200 == 0) << 6
                })
                .collect();
            let mut edges: [u64; 4] = std::array::from_fn(|_| if bit(13) { u64::MAX } else { random() });
            for k in count - 1..256 {
                edges[k >> 6] &= !(1 << (k & 63));
            }
            let mut outputs = vec![0; count];
            if !quick.run(&[&pins, &control], &edges, 0xFFFF_FFFF, &mut outputs) {
                assert!(bit(12), "only for a reset");
                continue;
            }
            done += 1;
            for k in 0..count {
                let words = [pins[k] as u32, (pins[k] >> 32) as u32, control[k] as u32];
                assert_eq!(slow.outputs(words) & 0xFFFF_FFFF, outputs[k], "{k} of {count}: {:?}", slow.settings);
                if edges[k >> 6] >> (k & 63) & 1 == 1 {
                    slow.clock(words);
                }
            }
            // the state that counts later on
            let last = [random() as u32, random() as u32, 1];
            for _ in 0..4 {
                assert_eq!(slow.outputs(last) & 0xFFFF_FFFF, quick.outputs(last) & 0xFFFF_FFFF, "{:?}", slow.settings);
                slow.clock(last);
                quick.clock(last);
            }
        }
        assert!(done > 1_200, "{done}");
    }
}
