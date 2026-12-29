//! Plain memory and, beside it, the cache of decoded instructions.

use std::rc::Rc;

use crate::decode;
use crate::lines::Lines;
use crate::op::{Op, OpCell};
use crate::{Arch, BusError, Region};

/// Regions are found by the top 12 address bits. Two regions in the same megabyte still work, but the second
/// one takes the slow path.
const GRANULE_BITS: u32 = 20;
const GRANULES: usize = 1 << (32 - GRANULE_BITS);
const SLOTS: usize = 16;
/// Always empty, so every access through it misses.
const EMPTY: u8 = (SLOTS - 1) as u8;
/// Below this address there is only the boot alias, on every chip with an ST-style memory map.
const ALIAS_END: u32 = 0x0800_0000;

/// Decoded instructions of one region, indexed by halfword. Shared with the running CPU, which is why the cells
/// have interior mutability: a store or a DMA transfer can drop an entry while the loop holds the slice.
pub(crate) type Code = Rc<[OpCell]>;

#[derive(Debug, Default)]
struct Slot {
    base: u32,
    data: Vec<u8>,
    writable: bool,
    code: Option<Code>,
    /// One bit for every word that holds decoded instructions, or a part of one. Empty while there is no code.
    decoded: Vec<u64>,
}

impl Slot {
    /// Forget decoded instructions in all words that `len` bytes at `offset` touch.
    #[cold]
    #[inline(never)]
    fn invalidate(&mut self, offset: usize, len: usize) {
        let Some(code) = &self.code else { return };
        let words = offset / 4..(offset + len).div_ceil(4);
        // An instruction starting one halfword earlier can reach into the written bytes.
        let cells = (words.start * 2).saturating_sub(1)..(words.end * 2).min(code.len());
        for cell in code.get(cells).unwrap_or_default() {
            cell.set(Op::UNDECODED);
        }
        for word in words {
            self.decoded[word / 64] &= !(1 << (word % 64));
        }
    }

    /// Whether these words, at most 64, hold decoded code.
    #[inline(always)]
    fn has_code(&self, offset: u32, words: u32) -> bool {
        let (index, first) = (offset as usize / 256, offset / 4 % 64);
        let Some(bits) = self.decoded.get(index) else { return false };
        let next = if first + words > 64 { self.decoded.get(index + 1).map_or(0, |bits| bits << (64 - first)) } else { 0 };
        ((bits >> first) | next) & (u64::MAX >> (64 - words)) != 0
    }

    fn write(&mut self, offset: usize, data: &[u8]) {
        if let Some(target) = self.data.get_mut(offset..offset + data.len()) {
            target.copy_from_slice(data);
            if !self.decoded.is_empty() {
                self.invalidate(offset, data.len());
            }
        }
    }
}

/// All plain memory, shared by the CPU (fast path) and the bus (DMA, flash programming).
#[derive(Debug)]
pub struct Memory {
    readable: [u8; GRANULES],
    writable: [u8; GRANULES],
    slots: [Slot; SLOTS],
    alias: Option<u32>,
    /// How often somebody else than the fast path of the CPU has written here: a DMA, or the chip its flash.
    writes: u64,
    /// Code behind a cache, for ARMv6-M only.
    pub(crate) lines: Lines,
}

impl Default for Memory {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl Clone for Memory {
    /// Copies the contents; the clone decodes its own code.
    fn clone(&self) -> Self {
        let regions = self
            .slots
            .iter()
            .filter(|slot| !slot.data.is_empty())
            .map(|slot| Region { base: slot.base, data: slot.data.clone(), writable: slot.writable })
            .collect();
        Self { alias: self.alias, lines: self.lines.clone(), ..Self::new(regions) }
    }
}

macro_rules! fast_access {
    ($load:ident, $store:ident, $read:ident, $write:ident, $int:ty, $bytes:literal) => {
        /// CPU path: aligned access to plain memory, or `None` for everything else.
        #[inline(always)]
        pub(crate) fn $load(&self, address: u32) -> Option<$int> {
            if !address.is_multiple_of($bytes) {
                return None;
            }
            let slot = &self.slots[usize::from(self.readable[(address >> GRANULE_BITS) as usize]) % SLOTS];
            let offset = address.wrapping_sub(slot.base) as usize;
            let bytes = slot.data.get(offset..offset + $bytes)?;
            Some(<$int>::from_le_bytes(bytes.try_into().ok()?))
        }

        /// CPU path: aligned store to writable memory; false for everything else.
        #[inline(always)]
        pub(crate) fn $store(&mut self, address: u32, value: $int) -> bool {
            if !address.is_multiple_of($bytes) {
                return false;
            }
            let slot = &mut self.slots[usize::from(self.writable[(address >> GRANULE_BITS) as usize]) % SLOTS];
            let offset = address.wrapping_sub(slot.base);
            let start = offset as usize;
            // as an array, whose length the compiler knows: it calls a function to copy a slice, even for one byte
            let bytes = slot.data.get_mut(start..start + $bytes).and_then(<[u8]>::as_mut_array);
            let Some(bytes) = bytes else { return false };
            *bytes = value.to_le_bytes();
            if slot.has_code(offset, 1) {
                slot.invalidate(start, $bytes);
            }
            true
        }

        #[inline]
        pub fn $read(&self, address: u32) -> Result<$int, BusError> {
            if let Some(value) = self.$load(address) {
                return Ok(value);
            }
            let mut bytes = [0; $bytes];
            self.read(address, &mut bytes)?;
            Ok(<$int>::from_le_bytes(bytes))
        }

        #[inline]
        pub fn $write(&mut self, address: u32, value: $int) -> Result<(), BusError> {
            self.writes += 1;
            if self.$store(address, value) {
                return Ok(());
            }
            self.write(address, &value.to_le_bytes())
        }
    };
}

impl Memory {
    /// # Panics
    /// With more than 15 regions. The memory map is written by us, not by the firmware.
    pub fn new(regions: Vec<Region>) -> Self {
        assert!(regions.len() < SLOTS, "too many memory regions");
        let mut memory = Self {
            readable: [EMPTY; GRANULES],
            writable: [EMPTY; GRANULES],
            slots: Default::default(),
            alias: None,
            writes: 0,
            lines: Lines::default(),
        };
        for (index, region) in regions.into_iter().enumerate() {
            if region.data.is_empty() {
                continue;
            }
            let first = region.base >> GRANULE_BITS;
            let last = region.base.saturating_add((region.data.len() - 1) as u32) >> GRANULE_BITS;
            for granule in first as usize..=last as usize {
                if memory.readable[granule] == EMPTY {
                    memory.readable[granule] = index as u8;
                }
                if region.writable && memory.writable[granule] == EMPTY {
                    memory.writable[granule] = index as u8;
                }
            }
            memory.slots[index] = Slot { base: region.base, data: region.data, writable: region.writable, ..Slot::default() };
        }
        memory
    }

    /// What appears at `0x0000_0000`, as chosen by the boot pins.
    pub fn set_alias(&mut self, target: u32) {
        self.alias = Some(target);
    }

    fn find_direct(&self, address: u32) -> Option<(usize, usize)> {
        self.slots.iter().enumerate().find_map(|(index, slot)| {
            let offset = address.wrapping_sub(slot.base) as usize;
            (offset < slot.data.len()).then_some((index, offset))
        })
    }

    /// Slot and offset of an address, looking through the boot alias.
    fn find(&self, address: u32) -> Option<(usize, usize)> {
        self.find_direct(address).or_else(|| {
            let target = self.alias.filter(|_| address < ALIAS_END)?;
            self.find_direct(target.wrapping_add(address))
        })
    }

    /// All of the region that this address is in, from its start.
    pub fn region(&self, address: u32) -> Option<&[u8]> {
        self.find(address).map(|(index, _)| &self.slots[index].data[..])
    }

    pub fn read(&self, mut address: u32, mut out: &mut [u8]) -> Result<(), BusError> {
        while !out.is_empty() {
            let (index, offset) = self.find(address).ok_or(BusError)?;
            let data = &self.slots[index].data[offset..];
            let (now, rest) = out.split_at_mut(data.len().min(out.len()));
            now.copy_from_slice(&data[..now.len()]);
            address = address.wrapping_add(now.len() as u32);
            out = rest;
        }
        Ok(())
    }

    /// Ignores `writable`: this is how the chip loads and programs flash. Drops stale decoded code.
    pub fn write(&mut self, mut address: u32, mut data: &[u8]) -> Result<(), BusError> {
        self.writes += 1;
        while !data.is_empty() {
            let (index, offset) = self.find(address).ok_or(BusError)?;
            let slot = &mut self.slots[index];
            let (now, rest) = data.split_at((slot.data.len() - offset).min(data.len()));
            slot.write(offset, now);
            address = address.wrapping_add(now.len() as u32);
            data = rest;
        }
        Ok(())
    }

    fast_access!(load8, store8, read_u8, write_u8, u8, 1);
    fast_access!(load16, store16, read_u16, write_u16, u16, 2);
    fast_access!(load32, store32, read_u32, write_u32, u32, 4);

    pub(crate) fn writes(&self) -> u64 {
        self.writes
    }

    /// Whether some region may be here; false for peripherals without searching.
    pub(crate) fn covers(&self, address: u32) -> bool {
        self.readable[(address >> GRANULE_BITS) as usize] != EMPTY || address < ALIAS_END
    }

    /// Whether the CPU may store here directly. Anything else belongs to the bus.
    pub(crate) fn is_writable(&self, address: u32) -> bool {
        self.find(address).is_some_and(|(index, _)| self.slots[index].writable)
    }

    /// Consecutive words for LDM, if they all lie in one region.
    #[inline(always)]
    pub(crate) fn words(&self, address: u32, count: usize) -> Option<&[u8]> {
        if address % 4 != 0 {
            return None;
        }
        let slot = &self.slots[usize::from(self.readable[(address >> GRANULE_BITS) as usize]) % SLOTS];
        let offset = address.wrapping_sub(slot.base) as usize;
        slot.data.get(offset..offset + count * 4)
    }

    /// Consecutive writable words for STM. Drops decoded code up front.
    #[inline(always)]
    pub(crate) fn words_mut(&mut self, address: u32, count: usize) -> Option<&mut [u8]> {
        if address % 4 != 0 || count == 0 {
            return None;
        }
        let slot = &mut self.slots[usize::from(self.writable[(address >> GRANULE_BITS) as usize]) % SLOTS];
        let offset = address.wrapping_sub(slot.base);
        let len = count * 4;
        if slot.has_code(offset, count as u32) {
            slot.invalidate(offset as usize, len);
        }
        slot.data.get_mut(offset as usize..offset as usize + len)
    }

    /// Decoded code around `pc`, and the address its first entry stands for. `None` when nothing executable is
    /// there.
    pub(crate) fn code(&mut self, pc: u32) -> Option<(Code, u32)> {
        if let Some(code) = self.lines.code(pc) {
            return Some(code);
        }
        let (index, offset) = self.find(pc)?;
        let slot = &mut self.slots[index];
        let len = slot.data.len() / 2;
        if slot.code.is_none() {
            slot.decoded = vec![0; slot.data.len().div_ceil(256)];
        }
        let code = slot.code.get_or_insert_with(|| std::iter::repeat_with(|| OpCell::new(Op::UNDECODED)).take(len).collect());
        (offset / 2 < len).then(|| (Rc::clone(code), pc.wrapping_sub(offset as u32)))
    }

    /// Decode the instruction at `pc` into the cache.
    #[cold]
    #[inline(never)]
    pub(crate) fn decode<A: Arch>(&mut self, pc: u32) -> Op {
        let Some((index, offset)) = self.find(pc) else { return self.lines.decode::<A>(pc) };
        let slot = &mut self.slots[index];
        let half = |at: usize| {
            let bytes = slot.data.get(at..at + 2)?;
            Some(u16::from_le_bytes(bytes.try_into().ok()?))
        };
        let Some(first) = half(offset) else { return Op::UNDEFINED };
        let op = decode::decode_for::<A>(first, half(offset + 2));
        if let Some(cell) = slot.code.as_ref().and_then(|code| code.get(offset / 2)) {
            cell.set(op);
            for word in [offset / 4, (offset + 2) / 4] {
                if let Some(bits) = slot.decoded.get_mut(word / 64) {
                    *bits |= 1 << (word % 64);
                }
            }
        }
        op
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::op::Kind;

    fn memory() -> Memory {
        let mut memory = Memory::new(vec![
            Region { base: 0x0800_0000, data: vec![0xFF; 0x1000], writable: false },
            Region { base: 0x2000_0000, data: vec![0; 0x100], writable: true },
            Region { base: 0x2000_0100, data: vec![0; 0x100], writable: true },
        ]);
        memory.set_alias(0x0800_0000);
        memory
    }

    #[test]
    fn alias_shows_flash_at_zero() {
        let mut memory = memory();
        memory.write_u32(0x0800_0004, 0x1234_5678).unwrap();
        assert_eq!(memory.read_u32(4), Ok(0x1234_5678));
        assert_eq!(memory.read_u16(6), Ok(0x1234));
        assert_eq!(memory.read_u32(0x1000), Err(BusError));
    }

    #[test]
    fn accesses_cross_adjacent_regions_but_not_the_end() {
        let mut memory = memory();
        memory.write(0x2000_00FE, &[1, 2, 3, 4]).unwrap();
        assert_eq!(memory.read_u32(0x2000_00FE), Ok(0x0403_0201));
        assert_eq!(memory.read_u8(0x2000_0100), Ok(3));
        assert_eq!(memory.write(0x2000_01FE, &[0; 4]), Err(BusError));
        assert_eq!(memory.read_u32(0xFFFF_FFFE), Err(BusError));
    }

    #[test]
    fn cpu_stores_never_reach_read_only_memory() {
        let mut memory = memory();
        assert!(!memory.store32(0x0800_0000, 0));
        assert!(!memory.is_writable(0x0800_0000));
        assert!(memory.store32(0x2000_0000, 7));
        assert_eq!(memory.load32(0x2000_0000), Some(7));
    }

    #[test]
    fn writes_drop_decoded_code() {
        let mut memory = memory();
        memory.write_u16(0x2000_0010, 0xBF00).unwrap();
        let (code, base) = memory.code(0x2000_0010).unwrap();
        assert_eq!(base, 0x2000_0000);
        assert_eq!(memory.decode::<crate::V7em>(0x2000_0010).kind, Kind::Nop);
        assert_eq!(code[8].get().kind, Kind::Nop);
        assert!(memory.store16(0x2000_0012, 0)); // could have been the second half of the instruction
        assert_eq!(code[8].get().kind, Kind::Undecoded);
    }

    /// An instruction of four bytes that begins in one word and ends in the next, whose marks lie in different elements.
    #[test]
    fn only_stores_to_code_drop_it() {
        let mut memory = Memory::new(vec![Region { base: 0x2000_0000, data: vec![0; 0x400], writable: true }]);
        let (code, _) = memory.code(0x2000_0000).unwrap();
        let mut decoded = |store: &mut dyn FnMut(&mut Memory)| {
            memory.write(0x2000_00FE, &[0x00, 0xF0, 0x00, 0xF8]).unwrap();
            assert_eq!(memory.decode::<crate::V6m>(0x2000_00FE).kind, Kind::Bl);
            store(&mut memory);
            code[0x7F].get().kind != Kind::Undecoded
        };
        assert!(decoded(&mut |memory| assert!(memory.store32(0x2000_00F8, 1) && memory.store8(0x2000_0104, 1))));
        assert!(decoded(&mut |memory| assert!(
            memory.words_mut(0x2000_00C0, 15).is_some() && memory.words_mut(0x2000_0104, 16).is_some()
        )));
        assert!(!decoded(&mut |memory| assert!(memory.store8(0x2000_0101, 0xF8))));
        assert!(!decoded(&mut |memory| assert!(memory.store8(0x2000_00FC, 0))));
        assert!(!decoded(&mut |memory| assert!(memory.words_mut(0x2000_00C4, 16).is_some())));
        assert!(!decoded(&mut |memory| memory.write(0x2000_0100, &[0; 0x80]).unwrap()));
    }
}
