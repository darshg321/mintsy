//! Code and constants behind a cache, as in a chip that runs from flash outside.
//!
//! The chip decides which lines the cache holds and what a miss costs; this is only where the lines are kept, at the addresses
//! they stand for. A line that is present is read and executed at the speed of plain memory. Dropping it drops its decoded
//! instructions too, so that running into it again comes back to the chip (`Bus::fetch`) without a check anywhere in the hot
//! loop. That makes a real cache with evictions exact and free.

use std::rc::Rc;

use crate::decode::decode_for;
use crate::memory::Code;
use crate::op::{Op, OpCell};
use crate::{Arch, Memory};

/// Bytes per line, and lines per word of the bitmap.
pub const LINE: usize = 8;
const LINES: usize = 64;
/// Bytes whose decoded instructions are kept together, made when the first of them is executed.
const CHUNK: usize = 1 << 16;

#[derive(Debug, Clone, Default)]
pub(crate) struct Lines {
    base: u32,
    data: Vec<u8>,
    present: Vec<u64>,
    code: Vec<Option<Code>>,
}

impl Lines {
    #[inline(always)]
    fn is_present(&self, offset: usize) -> bool {
        self.present.get(offset / (LINE * LINES)).is_some_and(|word| (word >> (offset / LINE % LINES)) & 1 != 0)
    }

    /// `width` aligned bytes, if their line is there.
    #[inline(always)]
    pub fn load(&self, address: u32, width: usize) -> Option<u32> {
        let offset = address.wrapping_sub(self.base) as usize;
        if !self.is_present(offset) || offset & (width - 1) != 0 {
            return None;
        }
        let word = self.data.get(offset & !3..(offset & !3) + 4)?;
        let word = u32::from_le_bytes(word.try_into().ok()?) >> (offset % 4 * 8);
        Some(if width == 4 { word } else { word & ((1 << (width * 8)) - 1) })
    }

    fn half(&self, offset: usize) -> Option<u16> {
        Some(u16::from_le_bytes(self.data.get(offset..offset + 2)?.try_into().ok()?))
    }

    /// The line that has to be fetched before the instruction at `pc` can be decoded.
    pub fn missing(&self, pc: u32) -> Option<u32> {
        let offset = pc.wrapping_sub(self.base) as usize & !1;
        if offset >= self.data.len() {
            return None;
        }
        if !self.is_present(offset) {
            return Some(pc & !7);
        }
        let long = offset % LINE == LINE - 2 && self.half(offset).is_some_and(|first| first >> 11 > 0b11100);
        (long && offset + 2 < self.data.len() && !self.is_present(offset + 2)).then_some((pc & !7).wrapping_add(8))
    }

    pub fn code(&mut self, pc: u32) -> Option<(Code, u32)> {
        let offset = pc.wrapping_sub(self.base) as usize;
        if offset >= self.data.len() {
            return None;
        }
        let make = || std::iter::repeat_with(|| OpCell::new(Op::UNDECODED)).take(CHUNK / 2).collect();
        let code = self.code.get_mut(offset / CHUNK)?.get_or_insert_with(make);
        Some((Rc::clone(code), pc.wrapping_sub((offset % CHUNK) as u32)))
    }

    pub fn decode<A: Arch>(&mut self, pc: u32) -> Op {
        let offset = pc.wrapping_sub(self.base) as usize & !1;
        let Some(first) = self.half(offset) else { return Op::UNDEFINED };
        let op = decode_for::<A>(first, self.half(offset + 2));
        if let Some(cell) = self.code.get(offset / CHUNK).and_then(Option::as_ref).and_then(|code| code.get(offset % CHUNK / 2)) {
            cell.set(op);
        }
        op
    }

    fn forget(&self, half: usize) {
        if let Some(code) = self.code.get(half * 2 / CHUNK).and_then(Option::as_ref)
            && let Some(cell) = code.get(half % (CHUNK / 2))
        {
            cell.set(Op::UNDECODED);
        }
    }
}

impl Memory {
    /// `size` bytes from `base` on lie behind a cache that holds nothing yet. `size` is rounded up to whole chunks of 64 KB.
    pub fn set_lines(&mut self, base: u32, size: usize) {
        let size = size.next_multiple_of(CHUNK);
        let (words, chunks) = (size / (LINE * LINES), size / CHUNK);
        self.lines = Lines { base, data: vec![0; size], present: vec![0; words], code: vec![None; chunks] };
    }

    /// The cache now holds this line.
    pub fn put_line(&mut self, address: u32, bytes: [u8; LINE]) {
        let lines = &mut self.lines;
        let offset = address.wrapping_sub(lines.base) as usize & !(LINE - 1);
        if let Some(data) = lines.data.get_mut(offset..offset + LINE) {
            data.copy_from_slice(&bytes);
            lines.present[offset / (LINE * LINES)] |= 1 << (offset / LINE % LINES);
        }
    }

    /// The cache no longer holds this line.
    pub fn drop_line(&mut self, address: u32) {
        let lines = &mut self.lines;
        let offset = address.wrapping_sub(lines.base) as usize & !(LINE - 1);
        let Some(word) = lines.present.get_mut(offset / (LINE * LINES)) else { return };
        *word &= !(1 << (offset / LINE % LINES));
        // An instruction starting one halfword earlier can reach into the line.
        for half in (offset / 2).saturating_sub(1)..offset / 2 + LINE / 2 {
            lines.forget(half);
        }
    }

    pub fn has_line(&self, address: u32) -> bool {
        self.lines.is_present(address.wrapping_sub(self.lines.base) as usize)
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn missing_code(&self, pc: u32) -> Option<u32> {
        self.lines.missing(pc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::V6m;
    use crate::op::Kind;

    const BASE: u32 = 0x1000_0000;

    #[test]
    fn what_is_not_present_is_neither_read_nor_executed() {
        let mut memory = Memory::new(Vec::new());
        memory.set_lines(BASE, 0x1000);
        assert_eq!(memory.missing_code(BASE + 0x106), Some(BASE + 0x100));
        assert_eq!(memory.lines.load(BASE + 0x100, 4), None);
        // the first half of a BL at the end of the line
        memory.put_line(BASE + 0x100, [1, 2, 3, 4, 0, 0xBF, 0, 0xF0]);
        assert_eq!(memory.lines.load(BASE + 0x100, 4), Some(0x0403_0201));
        assert_eq!(memory.lines.load(BASE + 0x103, 1), Some(4));
        assert_eq!(memory.lines.load(BASE + 0x102, 4), None); // unaligned
        assert_eq!(memory.missing_code(BASE + 0x104), None);
        assert_eq!(memory.missing_code(BASE + 0x106), Some(BASE + 0x108));
        assert_eq!(memory.lines.load(BASE + 0x108, 4), None);
        assert_eq!(memory.lines.load(BASE - 4, 4), None);
        assert_eq!(memory.lines.load(BASE + 0x10_0000, 4), None);
    }

    #[test]
    fn dropping_a_line_drops_what_reaches_into_it() {
        let mut memory = Memory::new(Vec::new());
        memory.set_lines(BASE, 0x1000);
        memory.put_line(BASE, [0, 0xBF, 0, 0xBF, 0, 0xBF, 0, 0xF0]);
        memory.put_line(BASE + 8, [1, 0xF8, 0, 0xBF, 0, 0, 0, 0]);
        let (code, base) = memory.code(BASE + 6).unwrap();
        assert_eq!(base, BASE);
        assert_eq!(memory.decode::<V6m>(BASE + 6).kind, Kind::Bl);
        assert_eq!(memory.decode::<V6m>(BASE + 4).kind, Kind::Nop);
        memory.drop_line(BASE + 8);
        assert_eq!(code[3].get().kind, Kind::Undecoded);
        assert_eq!(code[2].get().kind, Kind::Nop);
        assert!(memory.has_line(BASE) && !memory.has_line(BASE + 8));
    }
}
