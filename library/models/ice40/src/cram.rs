//! Which bit of the four memory banks belongs to which bit of which tile.
//!
//! The banks are the quadrants of the chip, each counted from its outer corner. The orders are those of
//! `CramIndexConverter` and `BramIndexConverter` in `icepack.cc` (Project `IceStorm`, ISC licence).
use crate::bitstream::Bitstream;
use crate::chipdb::{Class, Device};

/// The configuration of one tile: 16 rows, bit `c` is column `c`.
pub type Rows = [u64; 16];

/// Is this bit (`row * 64 + column`, as in the chip database) set?
pub fn is_set(rows: &Rows, bit: u16) -> bool {
    rows[usize::from(bit >> 6) & 15] >> (bit & 63) & 1 == 1
}

/// Columns of configuration memory that each column of tiles takes, from the edge to the middle (`chip_cols`).
fn columns(die: &str) -> &'static [usize] {
    match die {
        "384" => &[18, 54, 54, 54, 54],
        "1k" => &[18, 54, 54, 42, 54, 54, 54],
        "8k" => &[18, 54, 54, 54, 54, 54, 54, 54, 42, 54, 54, 54, 54, 54, 54, 54, 54],
        "lm4k" => &[18, 54, 54, 54, 54, 54, 42, 54, 54, 54, 54, 54, 54],
        // the first column holds SPRAM, multipliers and the other special blocks
        _ => &[54, 54, 54, 54, 54, 54, 42, 54, 54, 54, 54, 54, 54],
    }
}

/// Order of the bits in IO tiles at the top and bottom edge.
const EDGE_COLUMNS: [usize; 18] = [23, 25, 26, 27, 16, 17, 18, 19, 20, 14, 32, 33, 34, 35, 36, 37, 4, 5];
const EDGE_ROWS: [usize; 16] = [0, 1, 3, 2, 4, 5, 7, 6, 8, 9, 11, 10, 12, 13, 15, 14];

/// The quadrant of a tile.
struct Quadrant {
    right: bool,
    top: bool,
    /// Tile coordinates counted from the outer corner.
    x: usize,
    y: usize,
}

impl Quadrant {
    fn of(device: &Device, x: u8, y: u8) -> Self {
        let (x, y) = (usize::from(x), usize::from(y));
        // without the ring of IO tiles
        let (width, height) = (usize::from(device.width) - 2, usize::from(device.height) - 2);
        let right = x > width / 2;
        let top = y > first_top_row(device, height);
        Self { right, top, x: if right { width + 1 - x } else { x }, y: if top { height + 1 - y } else { y } }
    }
    fn bank(&self) -> usize {
        usize::from(self.top) | usize::from(self.right) << 1
    }
}

/// The lower banks of the UP5K are twice as high as the upper ones.
fn first_top_row(device: &Device, height: usize) -> usize {
    if device.name == "5k" { height * 2 / 3 } else { height / 2 }
}

/// The configuration bits of a tile.
pub fn tile(image: &Bitstream, device: &Device, x: u8, y: u8) -> Rows {
    let mut rows = [0; 16];
    let Some(kind) = device.kind(x, y) else { return rows };
    let quadrant = Quadrant::of(device, x, y);
    let columns = columns(device.name);
    let Some(width) = columns.get(quadrant.x).copied() else { return rows };
    let (left, bottom) = (columns[..quadrant.x].iter().sum::<usize>(), 16 * quadrant.y);
    let bank = &image.cram[quadrant.bank()];
    let side = x == 0 || x == device.width - 1;
    let count = match kind.class {
        Class::Io => 18,
        Class::RamB | Class::RamT => 42,
        _ => 54,
    };
    for (row, bits) in rows.iter_mut().enumerate() {
        for (column, edge) in EDGE_COLUMNS.iter().copied().chain(18..).take(count).enumerate() {
            // counted from the outer edge of the chip, or from its middle?
            let (across, up, from_right, from_top) = match kind.class {
                Class::Io if side => (column, row, true, quadrant.top),
                Class::Io => (edge, EDGE_ROWS[row], quadrant.right, true),
                _ => (column, row, quadrant.right, quadrant.top),
            };
            let bit_x = left + if from_right { width - 1 - across } else { across };
            let bit_y = bottom + if from_top { 15 - up } else { up };
            *bits |= u64::from(bank.bit(bit_x, bit_y)) << column;
        }
    }
    rows
}

/// The 256 words of a block RAM whose lower tile is at x, y.
pub fn ram_words(image: &Bitstream, device: &Device, x: u8, y: u8) -> Box<[u16; 256]> {
    let quadrant = Quadrant::of(device, x, y);
    let height = usize::from(device.height) - 2;
    let up = if quadrant.top { usize::from(y) - first_top_row(device, height) } else { usize::from(y).saturating_sub(1) };
    let bank = &image.bram[quadrant.bank()];
    let mut words = Box::new([0; 256]);
    for (address, word) in words.iter_mut().enumerate() {
        for bit in 0..16 {
            *word |= u16::from(bank.bit(16 * (up / 2) + 15 - bit, address)) << bit;
        }
    }
    words
}

/// Is a chip-wide configuration bit set?
pub fn extra(image: &Bitstream, bank: u8, x: u16, y: u16) -> bool {
    image.cram.get(usize::from(bank)).is_some_and(|b| b.bit(usize::from(x), usize::from(y)))
}
