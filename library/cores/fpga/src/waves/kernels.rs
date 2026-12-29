//! Gates of up to three inputs, many of the same kind in a row, for all positions of a block. A gate with four inputs is made of
//! two or three of them.
//!
//! The table of a gate is known to the compiler here, so each of the functions below is one short loop with only the logical
//! operations that this table needs, and there is nothing to decide between one gate and the next.
use super::wave::{WORDS, Wave};

/// Inputs that a gate does not use are low.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Op {
    pub inputs: [u32; 3],
    pub out: u32,
}

pub(super) type Kernel = fn(&mut [Wave], &[Op]);

/// The function of two inputs with this table: bit `a + 2 * b` is the output.
#[inline(always)]
#[allow(clippy::inline_always)]
const fn pair(table: u8, a: u64, b: u64) -> u64 {
    match table & 15 {
        0 => 0,
        1 => !(a | b),
        2 => a & !b,
        3 => !b,
        4 => !a & b,
        5 => !a,
        6 => a ^ b,
        7 => !(a & b),
        8 => a & b,
        9 => !(a ^ b),
        10 => a,
        11 => a | !b,
        12 => b,
        13 => !a | b,
        14 => a | b,
        _ => u64::MAX,
    }
}
/// How many operations that takes.
const fn effort(table: u8) -> u32 {
    match table & 15 {
        0 | 10 | 12 | 15 => 0,
        3 | 5 | 6 | 8 | 14 | 2 | 4 => 1,
        _ => 2,
    }
}

fn run<const TABLE: u8>(wave: &mut [Wave], ops: &[Op]) {
    // with the third input low, and where a high one makes a difference
    let (low, differs) = (TABLE & 15, (TABLE ^ TABLE >> 4) & 15);
    // spelled out, without closures: these are calls unless the whole program is optimised at once
    for op in ops {
        let [a, b, c] = op.inputs;
        let (a, b) = (&wave[a as usize].0, &wave[b as usize].0);
        let mut out = [0; WORDS];
        for (i, out) in out.iter_mut().enumerate() {
            *out = pair(low, a[i], b[i]);
        }
        if differs != 0 {
            let c = &wave[c as usize].0;
            for (i, out) in out.iter_mut().enumerate() {
                *out ^= c[i] & pair(differs, a[i], b[i]);
            }
        }
        wave[op.out as usize] = Wave(out);
    }
}

macro_rules! kernels {
    ($($table:literal)*) => { [$(run::<$table>),*] };
}
/// By table.
#[rustfmt::skip]
pub(super) static KERNELS: [Kernel; 256] = kernels!(
    0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15
    16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
    32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47
    48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63
    64 65 66 67 68 69 70 71 72 73 74 75 76 77 78 79
    80 81 82 83 84 85 86 87 88 89 90 91 92 93 94 95
    96 97 98 99 100 101 102 103 104 105 106 107 108 109 110 111
    112 113 114 115 116 117 118 119 120 121 122 123 124 125 126 127
    128 129 130 131 132 133 134 135 136 137 138 139 140 141 142 143
    144 145 146 147 148 149 150 151 152 153 154 155 156 157 158 159
    160 161 162 163 164 165 166 167 168 169 170 171 172 173 174 175
    176 177 178 179 180 181 182 183 184 185 186 187 188 189 190 191
    192 193 194 195 196 197 198 199 200 201 202 203 204 205 206 207
    208 209 210 211 212 213 214 215 216 217 218 219 220 221 222 223
    224 225 226 227 228 229 230 231 232 233 234 235 236 237 238 239
    240 241 242 243 244 245 246 247 248 249 250 251 252 253 254 255
);

/// Operations for a gate with this table.
pub(super) fn cost(table: u8) -> u32 {
    let differs = (table ^ table >> 4) & 15;
    effort(table) + if differs == 0 { 0 } else { 2 + effort(differs) }
}

/// Where an input of a part comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    Nothing,
    /// An input of the whole gate.
    Input(usize),
    /// What this part puts out.
    Part(usize),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Piece {
    pub table: u8,
    pub inputs: [Origin; 3],
}

/// A gate of four inputs as one to three gates of three inputs; the last one has its output.
pub(super) fn split(table: u16) -> Vec<Piece> {
    let level = |i: usize| table >> i & 1 == 1;
    let used: Vec<usize> = (0..4).filter(|input| (0..16).any(|i| level(i) != level(i ^ 1 << input))).collect();
    if used.len() < 4 {
        let place = |i: usize| used.iter().enumerate().fold(0, |at, (number, input)| at | (i >> number & 1) << input);
        let small = (0..8).fold(0, |small, i| small | u8::from(level(place(i))) << i);
        let mut inputs = [Origin::Nothing; 3];
        inputs.iter_mut().zip(&used).for_each(|(slot, input)| *slot = Origin::Input(*input));
        return vec![arranged(small, inputs)];
    }
    in_two(table).unwrap_or_else(|| in_three(table))
}

/// `f = last(first(x, y, z), u, v)`, the cheapest there is.
fn in_two(table: u16) -> Option<Vec<Piece>> {
    let mut best: Option<(u32, [Piece; 2])> = None;
    for other in 0..4 {
        let three: Vec<usize> = (0..4).filter(|input| *input != other).collect();
        // the row of the first part for each row of the whole
        let rows: [usize; 16] =
            std::array::from_fn(|i| three.iter().enumerate().fold(0, |at, (number, input)| at | (i >> input & 1) << number));
        // the opposite of a function does as well as the function itself
        for first in 1..128_u8 {
            let of_first = |i: usize| usize::from(first >> rows[i] & 1);
            for again in [None, Some(three[0]), Some(three[1]), Some(three[2])] {
                let bit = |i: usize, input: usize| i >> input & 1;
                let (mut last, mut known) = (0_u8, 0_u8);
                let fits = (0..16).all(|i| {
                    let at = of_first(i) | bit(i, other) << 1 | again.map_or(0, |input| bit(i, input)) << 2;
                    let level = (table >> i & 1) as u8;
                    let fits = known >> at & 1 == 0 || last >> at & 1 == level;
                    (last, known) = (last | level << at, known | 1 << at);
                    fits
                });
                if !fits {
                    continue;
                }
                if again.is_none() {
                    last |= last << 4;
                }
                let inputs = [0, 1, 2].map(|i| Origin::Input(three[i]));
                let first = arranged(first, inputs);
                let last = arranged(last, [Origin::Part(0), Origin::Input(other), again.map_or(Origin::Nothing, Origin::Input)]);
                let cost = cost(first.table) + cost(last.table);
                if best.as_ref().is_none_or(|(least, _)| cost < *least) {
                    best = Some((cost, [first, last]));
                }
            }
        }
    }
    best.map(|(_, pieces)| pieces.to_vec())
}
/// One input chooses between two functions of the others.
fn in_three(table: u16) -> Vec<Piece> {
    let halves = |by: usize| {
        let three: Vec<usize> = (0..4).filter(|input| *input != by).collect();
        let half = |high: usize| {
            let place = |i: usize| (0..3).fold(high << by, |at, number| at | (i >> number & 1) << three[number]);
            let small = (0..8).fold(0, |small, i| small | ((table >> place(i) & 1) as u8) << i);
            arranged(small, [0, 1, 2].map(|i| Origin::Input(three[i])))
        };
        [half(0), half(1)]
    };
    let cost = |by: &usize| halves(*by).iter().map(|piece| cost(piece.table)).sum::<u32>();
    let by = (0..4).min_by_key(cost).unwrap_or(0);
    let [low, high] = halves(by);
    // 0xCA: the third input chooses the second instead of the first
    vec![low, high, arranged(0xCA, [Origin::Part(0), Origin::Part(1), Origin::Input(by)])]
}

/// The same function with its inputs in the order that is the least work, which also makes many tables one. Inputs that make no
/// difference are dropped.
fn arranged(table: u8, inputs: [Origin; 3]) -> Piece {
    const ORDERS: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    let pieces = ORDERS.iter().map(|order| {
        // input `n` of the new gate is input `order[n]` of the old one
        let place = |i: usize| (0..3).fold(0, |at, n| at | (i >> n & 1) << order[n]);
        let table = (0..8).fold(0, |new, i| new | (table >> place(i) & 1) << i);
        let mut inputs = order.map(|n| inputs[n]);
        for (n, input) in inputs.iter_mut().enumerate() {
            if (0..8).all(|i| table >> i & 1 == table >> (i ^ 1 << n) & 1) {
                *input = Origin::Nothing;
            }
        }
        Piece { table, inputs }
    });
    pieces.min_by_key(|piece| (cost(piece.table), piece.table)).unwrap_or(Piece { table, inputs })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every gate of four inputs there is, with the 16 possible inputs side by side.
    #[test]
    fn gates_in_pieces_are_the_same_gates() {
        let counts = [0xAAAA_u64, 0xCCCC, 0xF0F0, 0xFF00].map(|word| Wave([word; 4]));
        for table in 0..=u16::MAX {
            // all are tried where it is quick, and a sample of the rest
            if table > 0x0FFF && table % 23 != 0 {
                continue;
            }
            let mut waves = vec![Wave::LOW; 8];
            waves[1..5].copy_from_slice(&counts);
            let pieces = split(table);
            assert!(pieces.len() <= 3);
            for (number, piece) in pieces.iter().enumerate() {
                let inputs = piece.inputs.map(|input| match input {
                    Origin::Nothing => 0,
                    Origin::Input(input) => 1 + input as u32,
                    Origin::Part(part) => 5 + part as u32,
                });
                KERNELS[piece.table as usize](&mut waves, &[Op { inputs, out: 5 + number as u32 }]);
            }
            assert_eq!(waves[4 + pieces.len()].0.map(|word| word & 0xFFFF), [u64::from(table); 4], "{table:04x}");
        }
    }
    #[test]
    fn usual_gates_take_few_operations() {
        // a & b & c & d, a full adder's sum with an inverted input, a choice of two
        assert_eq!(split(0x8000).len(), 2);
        assert_eq!(split(0x6996).len(), 2);
        let [choice] = split(0xCACA)[..] else { panic!("{:?}", split(0xCACA)) };
        assert_eq!(cost(choice.table), 3);
    }
}
