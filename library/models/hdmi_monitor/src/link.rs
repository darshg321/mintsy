//! Three data lanes and a clock as rows of bits: finds where characters begin, and puts pixels together to a picture.
use crate::tmds::{Character, Table, packet};

/// Lanes: blue with the sync levels, green, red, clock.
pub const LANES: usize = 4;
pub const CLOCK: usize = 3;
/// So many control characters in a row at one place tell where characters begin. "At least 12 characters" of blanking are
/// guaranteed (DVI 1.0, section 3.3); a pixel cannot look like one.
const ALIGNED: u32 = 8;
/// Characters that carry no pixel at the start of a line of an HDMI source.
const GUARD: u32 = 2;
/// Larger pictures than any source here makes.
const WIDEST: usize = 8192;
const HIGHEST: usize = 8192;

/// The bits of a lane that wait for the other lanes.
#[derive(Debug, Clone, Default)]
struct Lane {
    bits: Vec<u64>,
    /// Bits in all, and those that are used up.
    count: usize,
    taken: usize,
    /// Where characters begin after `taken`, and how sure that is.
    offset: usize,
    control_at: [u32; 10],
    is_aligned: bool,
}

impl Lane {
    fn push(&mut self, bits: u64, count: usize) {
        let (word, shift) = (self.count / 64, self.count % 64);
        self.bits.resize((self.count + count).div_ceil(64), 0);
        self.bits[word] |= bits << shift;
        if shift + count > 64 {
            self.bits[word + 1] |= bits >> (64 - shift);
        }
        self.count += count;
    }
    /// Up to 57 bits from `at` on.
    #[inline]
    fn peek(&self, at: usize) -> u64 {
        let (word, shift) = (at / 64, at % 64);
        let low = self.bits.get(word).copied().unwrap_or(0) >> shift;
        if shift == 0 { low } else { low | self.bits.get(word + 1).copied().unwrap_or(0) << (64 - shift) }
    }
    fn drop_taken(&mut self) {
        let words = self.taken / 64;
        self.bits.drain(..words.min(self.bits.len()));
        self.count -= words * 64;
        self.taken -= words * 64;
    }
}

/// What a frame was like.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timing {
    pub width: u32,
    pub height: u32,
    /// Characters from line to line and lines from frame to frame, blanking included.
    pub line: u32,
    pub lines: u32,
    /// Sync pulses are high.
    pub positive: [bool; 2],
}

#[derive(Default)]
pub struct Link {
    lanes: [Lane; LANES],
    table: Table,
    /// Bits of the row for each bit on the wire: 1, or 2 when the row has one for each half of a clock.
    pub cells: usize,
    /// `cells` is known from outside, and the clock lane has no bits.
    pub has_clock: bool,
    /// Picture so far, and where the present line begins in it.
    rgb: Vec<u8>,
    line_at: usize,
    width: usize,
    height: usize,
    /// Lines that were not as wide as the first one.
    ragged: u32,
    levels: u8,
    was_active: bool,
    guard: u32,
    in_packet: bool,
    /// CTL0 to CTL3 before the present character.
    preamble: u8,
    /// Characters since the last line and frame began, for the timing.
    since_line: u32,
    lines: u32,
    line: u32,
    /// How long HSYNC and VSYNC were high, less how long they were low.
    balance: [i64; 2],
    /// The frame before.
    before: Timing,
    pub frames: u64,
    pub is_hdmi: bool,
}

/// A frame is complete.
pub struct Frame<'a> {
    pub timing: Timing,
    pub rgb: &'a [u8],
    /// Lines of different widths: the signal is broken.
    pub is_ragged: bool,
}

impl Link {
    /// Adds bits to a lane, the lowest first.
    pub fn push(&mut self, lane: usize, bits: u64, count: usize) {
        let mask = if count >= 64 { u64::MAX } else { (1 << count) - 1 };
        self.lanes[lane].push(bits & mask, count.min(64));
    }
    /// Forgets everything: the link was interrupted.
    pub fn reset(&mut self) {
        let table = std::mem::take(&mut self.table);
        *self = Self { table, frames: self.frames, cells: self.cells, has_clock: self.has_clock, ..Self::default() };
    }
    pub fn is_aligned(&self) -> bool {
        self.lanes[..CLOCK].iter().all(|lane| lane.is_aligned)
    }
    /// The clock lane must rise once in ten bits. Sets `cells` from it; false if it does something else.
    fn learn_clock(&mut self) -> bool {
        let lane = &self.lanes[CLOCK];
        let level = |at: usize| lane.peek(at) & 1 == 1;
        let mut rises = (1..lane.count.min(256)).filter(|at| level(*at) && !level(*at - 1));
        let (Some(first), Some(second)) = (rises.next(), rises.next()) else { return false };
        self.cells = match second - first {
            10 => 1,
            20 => 2,
            _ => return false,
        };
        true
    }

    /// Goes through what all lanes have, and calls `show` for each frame that ends.
    pub fn decode(&mut self, mut show: impl FnMut(Frame)) {
        if self.cells == 0 && (self.lanes[CLOCK].count < 64 || !self.learn_clock()) {
            if self.lanes[CLOCK].count >= 256 {
                self.lanes = Default::default();
            }
            return;
        }
        let bits = 10 * self.cells;
        let lanes = if self.has_clock { CLOCK } else { LANES };
        let left = self.lanes[..lanes].iter().map(|lane| lane.count - lane.taken).min().unwrap_or(0);
        // the last characters wait, because a lane may begin its characters later than the others
        for _ in 0..(left / bits).saturating_sub(2) {
            let codes: [u16; CLOCK] = std::array::from_fn(|lane| self.code(lane));
            for lane in &mut self.lanes[..lanes] {
                lane.taken += bits;
            }
            self.character(codes, &mut show);
        }
        self.lanes.iter_mut().for_each(Lane::drop_taken);
    }

    #[inline]
    fn code(&mut self, lane: usize) -> u16 {
        let cells = self.cells;
        let lane = &mut self.lanes[lane];
        let at = lane.taken;
        if !lane.is_aligned {
            for offset in 0..10 {
                let code = gather(lane.peek(at + offset * cells), cells);
                let is_control = crate::tmds::CONTROL.contains(&code);
                lane.control_at[offset] = if is_control { lane.control_at[offset] + 1 } else { 0 };
                if lane.control_at[offset] == ALIGNED {
                    (lane.offset, lane.is_aligned) = (offset * cells, true);
                }
            }
        }
        gather(lane.peek(at + lane.offset), cells)
    }

    #[inline]
    fn character(&mut self, codes: [u16; CLOCK], show: &mut impl FnMut(Frame)) {
        self.since_line += 1;
        if !self.lanes[..CLOCK].iter().all(|lane| lane.is_aligned) {
            return;
        }
        let [blue, green, red] = codes.map(|code| self.table.character(code));
        if let Character::Control(levels) = blue {
            if self.was_active {
                self.end_line();
            }
            (self.in_packet, self.guard) = (false, 0);
            let control = |character| if let Character::Control(level) = character { level } else { 0 };
            self.preamble = control(green) | control(red) << 2;
            self.sync(levels, show);
            return;
        }
        if !self.was_active && !self.in_packet {
            // "CTL0 to CTL3 are 1000 before pixels and 1010 before a data packet" (HDMI 1.3a, table 5-2)
            match self.preamble {
                0b0101 => self.in_packet = true,
                0b0001 => self.guard = GUARD,
                _ => {}
            }
            self.is_hdmi |= self.in_packet || self.guard > 0;
            self.preamble = 0;
        }
        if self.in_packet {
            if let Some(number) = packet(codes[0]) {
                self.sync(number & 3, show);
            }
            return;
        }
        self.was_active = true;
        if self.guard > 0 {
            self.guard -= 1;
            return;
        }
        let value = |character| if let Character::Data(value) = character { value } else { 0 };
        if self.rgb.len() < self.line_at + 3 * WIDEST {
            self.rgb.extend([value(red), value(green), value(blue)]);
        }
    }

    fn end_line(&mut self) {
        self.was_active = false;
        let width = (self.rgb.len() - self.line_at) / 3;
        if self.height == 0 {
            self.width = width;
        }
        if width != self.width || self.height >= HIGHEST {
            // a line of another width is cut or filled, so that the picture shows where it went wrong
            self.ragged += 1;
            self.rgb.resize(self.line_at + 3 * self.width, 0);
        }
        self.line_at = self.rgb.len();
        self.height += 1;
    }

    #[inline]
    fn sync(&mut self, levels: u8, show: &mut impl FnMut(Frame)) {
        let changed = std::mem::replace(&mut self.levels, levels) ^ levels;
        for (index, balance) in self.balance.iter_mut().enumerate() {
            *balance += if levels >> index & 1 == 1 { 1 } else { -1 };
        }
        if changed == 0 {
            return;
        }
        // a pulse is the level that lasts shorter
        let positive = self.balance.map(|balance| balance < 0);
        if changed & 1 != 0 && (levels & 1 == 1) == positive[0] {
            self.line = std::mem::take(&mut self.since_line);
            self.lines += 1;
        }
        if changed & 2 != 0 && (levels >> 1 & 1 == 1) == positive[1] {
            self.end_frame(positive, show);
        }
    }
    fn end_frame(&mut self, positive: [bool; 2], show: &mut impl FnMut(Frame)) {
        let timing = Timing {
            width: self.width as u32,
            height: self.height as u32,
            line: self.line,
            lines: std::mem::take(&mut self.lines),
            positive,
        };
        // the first one after an interruption is seldom whole
        let before = std::mem::replace(&mut self.before, timing);
        if timing.width > 0 && timing.height > 0 && timing == before {
            self.frames += 1;
            show(Frame { timing, rgb: &self.rgb, is_ragged: self.ragged > 0 });
        }
        self.rgb.clear();
        // what was long ago counts less
        self.balance = self.balance.map(|balance| balance / 2);
        (self.line_at, self.width, self.height, self.ragged) = (0, 0, 0, 0);
    }
}

/// Ten bits, of which each may be there twice.
#[inline]
fn gather(bits: u64, cells: usize) -> u16 {
    if cells == 1 {
        return (bits & 0x3FF) as u16;
    }
    // the first of each pair, brought together
    let mut bits = bits & 0x5_5555;
    bits = (bits | bits >> 1) & 0x3_3333;
    bits = (bits | bits >> 2) & 0x0F_0F0F;
    bits = (bits | bits >> 4) & 0xFF_00FF;
    ((bits | bits >> 8) & 0x3FF) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmds::CONTROL;
    use crate::tmds::tests::encode;

    /// Sends frames of 20 x 4 pixels with `cells` bits per bit, a skew for each lane, and pieces of odd sizes.
    fn run(cells: usize, skew: [usize; 3], hdmi: bool) -> Vec<(Timing, Vec<u8>)> {
        let mut codes: Vec<[u16; 3]> = Vec::new();
        let mut disparity = [0; 3];
        for _ in 0..7 {
            for line in 0..9_u16 {
                for x in 0..40_u16 {
                    let (h, v) = (!(24..30).contains(&x), !(5..7).contains(&line));
                    let levels = usize::from(h) | usize::from(v) << 1;
                    codes.push(if x < 20 && line < 4 {
                        let pixel = [(x * 7) as u8, (line * 50) as u8, (x * line) as u8];
                        std::array::from_fn(|lane| encode(pixel[lane], &mut disparity[lane]))
                    } else if hdmi && x >= 38 && (line < 3 || line == 8) {
                        [0x2CC, 0x133, 0x2CC]
                    } else if hdmi && x >= 30 && (line < 3 || line == 8) {
                        [CONTROL[levels], CONTROL[1], CONTROL[0]]
                    } else {
                        [CONTROL[levels], CONTROL[0], CONTROL[0]]
                    });
                }
            }
        }
        let mut link = Link::default();
        let mut rows: [Vec<bool>; 4] = Default::default();
        for lane in 0..3 {
            rows[lane].extend(vec![false; skew[lane] * cells]);
            for code in &codes {
                (0..10).for_each(|bit| rows[lane].extend(vec![code[lane] >> bit & 1 == 1; cells]));
            }
        }
        (0..codes.len() * 10 * cells).for_each(|bit| rows[3].push(bit / cells % 10 < 5));
        let mut frames = Vec::new();
        let (mut at, mut size) = (0, 1);
        while at < rows[3].len() {
            for (lane, row) in rows.iter().enumerate() {
                let part = &row[at..(at + size).min(row.len()).max(at)];
                let bits = part.iter().rev().fold(0, |bits, bit| bits << 1 | u64::from(*bit));
                link.push(lane, bits, part.len());
            }
            link.decode(|frame| frames.push((frame.timing, frame.rgb.to_vec())));
            at += size;
            size = size % 64 + 1;
        }
        assert_eq!(link.is_hdmi, hdmi);
        frames
    }

    #[test]
    fn pictures_arrive_whatever_the_skew_and_the_size_of_the_pieces() {
        for (cells, skew, hdmi) in [(1, [0; 3], false), (2, [0, 3, 9], false), (1, [4, 4, 11], false), (2, [1, 0, 0], true)] {
            let frames = run(cells, skew, hdmi);
            assert!(frames.len() >= 2, "{} frames with {cells} cells and skew {skew:?}", frames.len());
            for (timing, rgb) in frames {
                assert_eq!((timing.width, timing.height, timing.line, timing.lines), (20, 4, 40, 9));
                assert_eq!(timing.positive, [false; 2]);
                let pixel = |x: usize, y: usize| [rgb[3 * (20 * y + x)], rgb[3 * (20 * y + x) + 1], rgb[3 * (20 * y + x) + 2]];
                assert_eq!(pixel(11, 3), [33, 150, 77]);
                assert_eq!(pixel(19, 1), [19, 50, 133]);
            }
        }
    }
}
