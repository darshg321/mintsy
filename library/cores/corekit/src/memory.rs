//! Plain memory: blocks of bytes, and where in the address space they appear.
//!
//! The ESP32-S3 shows the same memory at several addresses (SRAM on the instruction and on the data bus) and moves
//! flash and PSRAM pages about at run time. So the bytes live in blocks, and a table with one entry per 4 KB of address space says
//! which of them appear there.
//!
//! The cores keep decoded instructions by position in a block, not by address. This file only remembers which
//! words have been decoded; when one of them changes, `contents` gets a new number and the cores start over.

use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{BusError, Width};

const PAGE_BITS: u32 = 12;
/// Mappings are made of pages of this many bytes.
pub const PAGE: u32 = 1 << PAGE_BITS;
const PAGES: usize = 1 << (32 - PAGE_BITS);
const OFFSET: u32 = PAGE - 1;

/// Table entries are the position of the page in `Memory::data` plus these flags.
const WRITE: u32 = 1;
const EXECUTE: u32 = 2;
const WORDS: u32 = 4;
/// Beyond the end of any `data`, so that every access through it misses without a check of its own.
const NONE: u32 = !OFFSET;

/// A memory: the SRAM, the ROM, the flash chip, the PSRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(usize);

/// What the core may do through a mapping. Reading is always allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Access {
    /// Stores go to the block. Otherwise they go to the `Bus`.
    pub write: bool,
    /// Instructions can be fetched. Otherwise jumping here is an InstFetchProhibited exception.
    pub execute: bool,
    /// Only aligned 32-bit accesses work, others are a LoadStoreError exception: the instruction bus.
    pub words_only: bool,
}

impl Access {
    /// Data bus view of ROM or flash.
    pub const READ: Self = Self { write: false, execute: false, words_only: false };
    /// Data bus view of RAM.
    pub const READ_WRITE: Self = Self { write: true, execute: false, words_only: false };
    /// Instruction bus view of ROM or flash.
    pub const CODE: Self = Self { write: false, execute: true, words_only: true };
    /// Instruction bus view of RAM.
    pub const CODE_WRITE: Self = Self { write: true, execute: true, words_only: true };
    /// RAM that both buses reach at the same address, like the RTC memories.
    pub const ALL: Self = Self { write: true, execute: true, words_only: false };

    const fn flags(self) -> u32 {
        (if self.write { WRITE } else { 0 })
            | (if self.execute { EXECUTE } else { 0 })
            | (if self.words_only { WORDS } else { 0 })
    }
}

/// `map` was asked for something impossible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    /// Address, length and offset must be multiples of [`PAGE`].
    Unaligned,
    /// The mapping would reach beyond the end of the block or of the address space.
    Outside,
}

/// All plain memory of the chip, shared by the cores (fast path) and the bus (DMA, flash programming).
#[derive(Debug)]
pub struct Memory {
    /// What the cores see now.
    pages: Box<[u32; PAGES]>,
    /// The same, including mappings that `show` has switched off.
    mapped: Box<[u32; PAGES]>,
    /// Address ranges that are switched off, in pages.
    hidden: Vec<Range<usize>>,
    /// All blocks, one after the other.
    data: Vec<u8>,
    /// Position and length of each block in `data`.
    blocks: Vec<Range<usize>>,
    /// One bit for every word of `data`: some core has decoded instructions from it.
    decoded: Vec<u64>,
    /// Which elements of `decoded` are not zero.
    marked: Vec<u32>,
    contents: u64,
    layout: u64,
    /// As `layout`, for the pages that hold code.
    code_layout: u64,
}

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for Memory {
    fn clone(&self) -> Self {
        Self {
            pages: self.pages.clone(),
            mapped: self.mapped.clone(),
            hidden: self.hidden.clone(),
            data: self.data.clone(),
            blocks: self.blocks.clone(),
            decoded: vec![0; self.decoded.len()],
            marked: Vec::new(),
            contents: number(),
            layout: number(),
            code_layout: number(),
        }
    }
}

/// A number that was never used before, in no `Memory`, so that a core notices when it is given another one.
fn number() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn empty_table() -> Box<[u32; PAGES]> {
    let table: Result<Box<[u32; PAGES]>, _> = vec![NONE; PAGES].into_boxed_slice().try_into();
    table.unwrap_or_else(|_| unreachable!("the length is PAGES"))
}

macro_rules! fast_access {
    ($load:ident, $store:ident, $get:ident, $put:ident, $read:ident, $write:ident, $int:ty, $bytes:literal) => {
        /// Core: what is at a position in `bytes`.
        #[inline(always)]
        pub fn $get(&self, at: usize) -> Option<$int> {
            Some(<$int>::from_le_bytes(self.data.get(at..at + $bytes)?.try_into().ok()?))
        }

        /// Core: change what is at a position in `bytes`. False, and nothing is stored, if there are decoded instructions.
        #[inline(always)]
        pub fn $put(&mut self, at: usize, value: $int) -> bool {
            if self.decoded.get(at / 256).is_none_or(|bits| bits >> (at / 4 % 64) & 1 != 0) {
                return false;
            }
            // as an array, whose length the compiler knows: it calls a function to copy a slice, even for one byte
            let Some(bytes) = self.data.get_mut(at..at + $bytes).and_then(<[u8]>::as_mut_array) else { return false };
            *bytes = value.to_le_bytes();
            true
        }

        /// Core: aligned load from plain memory, or `None` for everything else.
        #[inline(always)]
        pub fn $load(&self, address: u32) -> Option<$int> {
            let entry = self.pages[(address >> PAGE_BITS) as usize];
            if !address.is_multiple_of($bytes) || ($bytes != 4 && entry & WORDS != 0) {
                return None;
            }
            self.$get((entry & !OFFSET | address & OFFSET) as usize)
        }

        /// Core: aligned store to writable memory. False for everything else, which includes memory with decoded
        /// instructions; nothing is stored then.
        #[inline(always)]
        pub fn $store(&mut self, address: u32, value: $int) -> bool {
            let entry = self.pages[(address >> PAGE_BITS) as usize];
            let wanted = if $bytes == 4 { WRITE } else { WRITE | WORDS };
            if !address.is_multiple_of($bytes) || entry & wanted != WRITE {
                return false;
            }
            self.$put((entry & !OFFSET | address & OFFSET) as usize, value)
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
            if self.$store(address, value) {
                return Ok(());
            }
            self.write(address, &value.to_le_bytes())
        }
    };
}

impl Memory {
    pub fn new() -> Self {
        Self {
            pages: empty_table(),
            mapped: empty_table(),
            hidden: Vec::new(),
            data: Vec::new(),
            blocks: Vec::new(),
            decoded: Vec::new(),
            marked: Vec::new(),
            contents: number(),
            layout: number(),
            code_layout: number(),
        }
    }

    /// Add a memory. It appears nowhere until it is mapped.
    ///
    /// # Panics
    /// When all blocks together reach 4 GB. The memories are chosen by us, not by the firmware.
    pub fn add_block(&mut self, bytes: &[u8]) -> BlockId {
        let start = self.data.len();
        let end = start + bytes.len().next_multiple_of(PAGE as usize);
        assert!(end < NONE as usize, "too much memory");
        self.data.extend_from_slice(bytes);
        self.data.resize(end, 0);
        self.decoded.resize(end / 256, 0);
        self.blocks.push(start..start + bytes.len());
        BlockId(self.blocks.len() - 1)
    }

    fn range(&self, block: BlockId) -> Range<usize> {
        self.blocks.get(block.0).cloned().unwrap_or(0..0)
    }

    /// The bytes of a block, wherever they are mapped.
    pub fn block(&self, block: BlockId) -> &[u8] {
        &self.data[self.range(block)]
    }

    /// Some bytes of a block, to be changed: programming flash, DMA. `None` if the range is not inside the block.
    /// Decoded instructions from exactly this range are dropped, so ask for no more than what changes.
    pub fn block_mut(&mut self, block: BlockId, range: Range<usize>) -> Option<&mut [u8]> {
        let whole = self.range(block);
        if range.start > range.end || range.end > whole.len() {
            return None;
        }
        let at = whole.start + range.start..whole.start + range.end;
        self.touch(at.clone());
        self.data.get_mut(at)
    }

    /// Let `length` bytes at `address` show the block from `offset` on. Replaces what was there. Cheap enough for
    /// the cache MMU of the ESP32-S3, and decoded instructions of the block survive.
    ///
    /// # Errors
    /// Nothing changes then.
    pub fn map(&mut self, address: u32, length: u32, block: BlockId, offset: u32, access: Access) -> Result<(), MapError> {
        if (address | length | offset) & OFFSET != 0 {
            return Err(MapError::Unaligned);
        }
        let whole = self.range(block);
        let room = whole.len().next_multiple_of(PAGE as usize);
        if offset as usize + length as usize > room || u64::from(address) + u64::from(length) > 1 << 32 {
            return Err(MapError::Outside);
        }
        let entry = (whole.start as u32 + offset) | access.flags();
        let first = (address >> PAGE_BITS) as usize;
        let mut changed = false;
        for (page, entry) in (first..first + (length >> PAGE_BITS) as usize).zip((entry..).step_by(PAGE as usize)) {
            changed |= self.mapped[page] != entry;
            self.mapped[page] = entry;
        }
        if changed {
            self.refresh(first..first + (length >> PAGE_BITS) as usize);
        }
        Ok(())
    }

    /// Accesses to these addresses go to the `Bus` from now on. Rounded outwards to whole pages.
    pub fn unmap(&mut self, address: u32, length: u32) {
        let pages = Self::pages(address, length);
        self.mapped[pages.clone()].fill(NONE);
        self.refresh(pages);
    }

    /// Switch a window off (`false`) and on again without losing its mappings, as suspending and resuming the flash
    /// cache does. While it is off, accesses go to the `Bus` and `map` takes effect later. Costs about a microsecond
    /// for 32 MB. Use the same address and length for both directions.
    pub fn show(&mut self, address: u32, length: u32, on: bool) {
        let pages = Self::pages(address, length);
        self.hidden.retain(|range| *range != pages);
        if !on {
            self.hidden.push(pages.clone());
        }
        self.refresh(pages);
    }

    fn pages(address: u32, length: u32) -> Range<usize> {
        let end = (u64::from(address) + u64::from(length)).div_ceil(u64::from(PAGE)) as usize;
        (address >> PAGE_BITS) as usize..end.min(PAGES)
    }

    /// Bring `pages` up to date with `mapped` and `hidden`.
    fn refresh(&mut self, pages: Range<usize>) {
        // many entries at a time: ESP-IDF switches windows of thousands of them off and on around every access to the flash
        let holds_code =
            |pages: &[u32]| pages.chunks(64).any(|some| some.iter().fold(0, |all, entry| all | entry) & EXECUTE != 0);
        let mut moves_code = holds_code(&self.pages[pages.clone()]);
        self.pages[pages.clone()].copy_from_slice(&self.mapped[pages.clone()]);
        for hidden in &self.hidden {
            let (start, end) = (hidden.start.max(pages.start), hidden.end.min(pages.end));
            if start < end {
                self.pages[start..end].fill(NONE);
            }
        }
        moves_code |= holds_code(&self.pages[pages]);
        self.layout = number();
        if moves_code {
            self.code_layout = self.layout;
        }
    }

    /// Position in `data` of an address, if something is mapped there.
    fn find(&self, address: u32) -> Option<usize> {
        let entry = self.pages[(address >> PAGE_BITS) as usize];
        (entry & !OFFSET != NONE).then_some((entry & !OFFSET | address & OFFSET) as usize)
    }

    /// Read what is mapped at `address`, whatever its access rules. For DMA and debugging.
    ///
    /// # Errors
    /// If part of the range is not plain memory. `out` may be partly filled then.
    pub fn read(&self, mut address: u32, mut out: &mut [u8]) -> Result<(), BusError> {
        while !out.is_empty() {
            let at = self.find(address).ok_or(BusError)?;
            let length = out.len().min((PAGE - (address & OFFSET)) as usize);
            let (now, rest) = out.split_at_mut(length);
            now.copy_from_slice(&self.data[at..at + length]);
            address = address.wrapping_add(length as u32);
            out = rest;
        }
        Ok(())
    }

    /// Write to what is mapped at `address`, whatever its access rules. Drops stale decoded instructions.
    ///
    /// # Errors
    /// If part of the range is not plain memory. What came before it has been written then.
    pub fn write(&mut self, mut address: u32, mut data: &[u8]) -> Result<(), BusError> {
        while !data.is_empty() {
            let at = self.find(address).ok_or(BusError)?;
            let length = data.len().min((PAGE - (address & OFFSET)) as usize);
            let (now, rest) = data.split_at(length);
            self.touch(at..at + length);
            self.data[at..at + length].copy_from_slice(now);
            address = address.wrapping_add(length as u32);
            data = rest;
        }
        Ok(())
    }

    fast_access!(load8, store8, get8, put8, read_u8, write_u8, u8, 1);
    fast_access!(load16, store16, get16, put16, read_u16, write_u16, u16, 2);
    fast_access!(load32, store32, get32, put32, read_u32, write_u32, u32, 4);

    /// `read_u8`, `read_u16` or `read_u32`.
    #[inline]
    pub fn load(&self, address: u32, width: Width) -> Result<u32, BusError> {
        match width {
            Width::Byte => self.read_u8(address).map(u32::from),
            Width::Half => self.read_u16(address).map(u32::from),
            Width::Word => self.read_u32(address),
        }
    }

    /// `write_u8`, `write_u16` or `write_u32` of the low bits.
    #[inline]
    pub fn store(&mut self, address: u32, width: Width, value: u32) -> Result<(), BusError> {
        match width {
            Width::Byte => self.write_u8(address, value as u8),
            Width::Half => self.write_u16(address, value as u16),
            Width::Word => self.write_u32(address, value),
        }
    }

    /// Core: sixteen bytes at a multiple of that, for the vector extension. As `load32` and `store32`.
    #[inline(always)]
    pub fn load128(&self, address: u32) -> Option<u128> {
        let entry = self.pages[(address >> PAGE_BITS) as usize];
        let at = (entry & !OFFSET | address & OFFSET & !15) as usize;
        Some(u128::from_le_bytes(self.data.get(at..at + 16)?.try_into().ok()?))
    }

    #[inline(always)]
    pub fn store128(&mut self, address: u32, value: u128) -> bool {
        let entry = self.pages[(address >> PAGE_BITS) as usize];
        let at = (entry & !OFFSET | address & OFFSET & !15) as usize;
        if entry & WRITE == 0 || self.decoded.get(at / 256).is_none_or(|bits| bits >> (at / 4 % 64) & 15 != 0) {
            return false;
        }
        let Some(bytes) = self.data.get_mut(at..at + 16).and_then(<[u8]>::as_mut_array) else { return false };
        *bytes = value.to_le_bytes();
        true
    }

    /// What a core may do at this address, if something is mapped there.
    #[inline]
    pub fn access(&self, address: u32) -> Option<Access> {
        let entry = self.pages[(address >> PAGE_BITS) as usize];
        (entry & !OFFSET != NONE).then_some(Access {
            write: entry & WRITE != 0,
            execute: entry & EXECUTE != 0,
            words_only: entry & WORDS != 0,
        })
    }

    /// Position in `bytes` of an address and what a core may do there, for cores with a table of their own. Good until `layout`
    /// changes.
    #[inline]
    pub fn position(&self, address: u32) -> Option<(u32, Access)> {
        Some((self.find(address)? as u32, self.access(address)?))
    }

    /// Position in `bytes` of an instruction, if there may be one at this address.
    #[inline]
    pub fn code(&self, address: u32) -> Option<u32> {
        let entry = self.pages[(address >> PAGE_BITS) as usize];
        (entry & EXECUTE != 0).then_some(entry & !OFFSET | address & OFFSET)
    }

    /// All bytes, for reading instructions at the positions `code` returns.
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// Changes with every change to decoded bytes. Decoded instructions are only good for the number they were made
    /// under.
    #[inline(always)]
    pub fn contents(&self) -> u64 {
        self.contents
    }

    /// Changes with every change of the mappings.
    #[inline(always)]
    pub fn layout(&self) -> u64 {
        self.layout
    }

    /// Changes with every change of the mappings of code. ESP-IDF switches the window for data off and on with every transfer from
    /// PSRAM, and what is known of the code need not be thrown away for that.
    #[inline(always)]
    pub fn code_layout(&self) -> u64 {
        self.code_layout
    }

    /// A core has decoded these bytes.
    pub fn mark(&mut self, at: u32, length: u32) {
        for word in at / 4..(at + length).div_ceil(4) {
            if let Some(bits) = self.decoded.get_mut(word as usize / 64) {
                if *bits == 0 {
                    self.marked.push(word / 64);
                }
                *bits |= 1 << (word % 64);
            }
        }
    }

    /// Bytes in this range are about to change.
    fn touch(&mut self, range: Range<usize>) {
        if self.marked.is_empty() || range.is_empty() {
            return;
        }
        let (first, last) = (range.start / 4, (range.end - 1) / 4);
        let hit = (first / 64..=last / 64).any(|index| {
            let mut bits = self.decoded.get(index).copied().unwrap_or(0);
            if index == first / 64 {
                bits &= u64::MAX << (first % 64);
            }
            if index == last / 64 {
                bits &= u64::MAX >> (63 - last % 64);
            }
            bits != 0
        });
        if hit {
            self.forget();
        }
    }

    /// Every core drops everything it has decoded, so no word is marked afterwards. Changing code is rare, and loading a
    /// program over an old one hits this once, not once per word.
    #[cold]
    fn forget(&mut self) {
        for index in self.marked.drain(..) {
            self.decoded[index as usize] = 0;
        }
        self.contents = number();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IRAM: u32 = 0x4037_8000;
    const DRAM: u32 = 0x3FC8_8000;
    const WINDOW: u32 = 0x4200_0000;

    fn memory() -> (Memory, BlockId, BlockId) {
        let mut memory = Memory::new();
        let ram = memory.add_block(&vec![0; 0x1_0000]);
        let flash: Vec<u8> = (0..0x4_0000u32).map(|at| (at >> 12) as u8).collect();
        let flash = memory.add_block(&flash);
        memory.map(IRAM, 0x1_0000, ram, 0, Access::CODE_WRITE).unwrap();
        memory.map(DRAM, 0x1_0000, ram, 0, Access::READ_WRITE).unwrap();
        (memory, ram, flash)
    }

    #[test]
    fn two_addresses_show_the_same_bytes() {
        let (mut memory, ram, _) = memory();
        assert!(memory.store32(IRAM + 0x20, 0x1234_5678));
        assert_eq!(memory.load16(DRAM + 0x22), Some(0x1234));
        assert_eq!(memory.block(ram)[0x20], 0x78);
        assert_eq!(memory.load32(DRAM - 4), None);
        assert_eq!(memory.load32(DRAM + 0x1_0000), None);
    }

    #[test]
    fn the_instruction_bus_wants_words() {
        let (mut memory, ..) = memory();
        assert_eq!((memory.load8(IRAM), memory.load16(IRAM), memory.load32(IRAM)), (None, None, Some(0)));
        assert!(!memory.store8(IRAM, 1) && !memory.store16(IRAM, 1) && memory.store32(IRAM, 1));
        assert!(!memory.store32(DRAM + 2, 1));
        assert_eq!(memory.read_u8(IRAM), Ok(1)); // not the core, so no rules
    }

    #[test]
    fn pages_can_be_moved_and_switched_off() {
        let (mut memory, _, flash) = memory();
        assert_eq!(memory.load32(WINDOW), None);
        memory.map(WINDOW, 0x1_0000, flash, 0x2_0000, Access::CODE).unwrap();
        assert_eq!(memory.load32(WINDOW + 0x1000), Some(0x2121_2121));
        assert!(!memory.store32(WINDOW, 0));
        memory.show(WINDOW, 0x10_0000, false);
        assert_eq!(memory.load32(WINDOW), None);
        memory.map(WINDOW, 0x1_0000, flash, 0x1_0000, Access::CODE).unwrap();
        assert_eq!(memory.code(WINDOW), None);
        memory.show(WINDOW, 0x10_0000, true);
        assert_eq!(memory.load32(WINDOW), Some(0x1010_1010));
        memory.unmap(WINDOW, 1);
        assert_eq!((memory.load32(WINDOW), memory.load32(WINDOW + 0x1000)), (None, Some(0x1111_1111)));
    }

    #[test]
    fn impossible_mappings_change_nothing() {
        let (mut memory, ram, _) = memory();
        assert_eq!(memory.map(WINDOW, 0x1000, ram, 0x800, Access::READ), Err(MapError::Unaligned));
        assert_eq!(memory.map(WINDOW, 0x2_0000, ram, 0, Access::READ), Err(MapError::Outside));
        assert_eq!(memory.map(0xFFFF_F000, 0x2000, ram, 0, Access::READ), Err(MapError::Outside));
        assert_eq!(memory.load32(WINDOW), None);
        assert!(memory.map(0xFFFF_F000, 0x1000, ram, 0, Access::READ).is_ok());
        assert_eq!(memory.load32(0xFFFF_FFFC), Some(0));
    }

    #[test]
    fn only_changes_to_decoded_bytes_count() {
        let (mut memory, ram, _) = memory();
        memory.mark(0x102, 3); // words 0x100 and 0x104
        let before = memory.contents();
        assert!(memory.store32(DRAM + 0xFC, 1) && memory.store32(DRAM + 0x108, 1));
        memory.write(DRAM, &[1; 0x100]).unwrap();
        memory.block_mut(ram, 0x108..0x200).unwrap().fill(2);
        assert_eq!(memory.contents(), before);
        assert!(!memory.store8(DRAM + 0x104, 1)); // the slow path has to do it
        memory.write_u8(DRAM + 0x104, 1).unwrap();
        assert_ne!(memory.contents(), before);
        assert_eq!(memory.read_u8(IRAM + 0x104), Ok(1));
        assert!(memory.store8(DRAM + 0x104, 1));
    }

    #[test]
    fn reads_and_writes_cross_pages_but_not_the_end() {
        let (mut memory, ..) = memory();
        memory.write(DRAM + 0xFFE, &[1, 2, 3, 4]).unwrap();
        assert_eq!(memory.read_u32(DRAM + 0xFFE), Ok(0x0403_0201));
        assert_eq!(memory.write(DRAM + 0xFFFE, &[0; 4]), Err(BusError));
        assert_eq!(memory.read_u32(0xFFFF_FFFE), Err(BusError));
    }

    #[test]
    fn code_stays_where_it_is_while_the_window_for_data_is_off() {
        let mut memory = Memory::new();
        let flash = memory.add_block(&[0; 2 * PAGE as usize]);
        memory.map(0x3C00_0000, PAGE, flash, 0, Access::READ).unwrap();
        memory.map(0x4200_0000, PAGE, flash, 0, Access::CODE).unwrap();
        let mut changes = |address: u32, on: bool| {
            let before = (memory.layout(), memory.code_layout());
            memory.show(address, PAGE, on);
            (memory.layout() != before.0, memory.code_layout() != before.1)
        };
        assert_eq!([changes(0x3C00_0000, false), changes(0x3C00_0000, true)], [(true, false); 2]);
        assert_eq!([changes(0x4200_0000, false), changes(0x4200_0000, true)], [(true, true); 2]);
        let before = memory.code_layout();
        memory.map(0x3C00_0000, PAGE, flash, PAGE, Access::CODE).unwrap();
        assert_ne!(memory.code_layout(), before, "data has become code");
    }
}
