//! The caches between the cores and the external flash and PSRAM: EXTMEM registers and the MMU table (TRM 4.3.3).
//! Owner: espsoc.
//!
//! No cache lines are modelled: what the MMU table maps is read and written directly, and the operations that move lines
//! about are done at once. What remains visible is what goes wrong when the firmware touches external memory while the
//! cache is off or no page is there.
use crate::chips::{Chip, Values};
use crate::interrupt::source;
use crate::memory::{BusError, CODE_WINDOW, DATA_WINDOW, Memory, PAGE};
use crate::soc::Soc;
use board::{Kind, Severity};
use corekit::Access;

/// Bits of an MMU entry (`soc/ext_mem_defs.h`).
pub(crate) const INVALID: u32 = 1 << 14;
const PSRAM: u32 = 1 << 15;
const NUMBER: u32 = 0x3FFF;

/// Reset values that are not zero (`soc/extmem_reg.h`).
pub(crate) const RESET: Values = &[
    (0x04, 0x3),
    (0x08, 0x5),
    (0x1C, 0x4),
    (0x34, 0x2),
    (0x40, 0x2),
    (0x4C, 0x8),
    (0x64, 0x3),
    (0x68, 0x5),
    (0x7C, 0x4),
    (0x94, 0x2),
    (0xA0, 0x8),
    (0xB4, 0x4400_0000),
    (0xB8, 0x47FF_FFFF),
    (0x104, 0xFFFF_FFFF),
    (0x10C, 0xFFFF_FFFF),
    (0x114, 0xFFFF_FFFF),
    (0x11C, 0xFFFF_FFFF),
    (0x12C, 0x5),
    (0x130, 0x1001),
    (0x138, 0x7),
    (0x14C, 0x7),
    (0x150, 0x4),
    (0x154, 0x4),
    (0x158, 0x1),
    (0x15C, 0x1),
    (0x164, 0x1),
    (0x3FC, 0x201_2310),
];

const DCACHE_CTRL: usize = 0x00;
const ICACHE_CTRL: usize = 0x60;
const DCACHE_FREEZE: usize = 0x150;
const ICACHE_FREEZE: usize = 0x154;
const ILLEGAL_ENA: usize = 0xDC;
const ILLEGAL_ST: usize = 0xE4;
/// `CORE0_ACS_CACHE_INT_ENA`, `_CLR`, `_ST`; core 1 follows 0xC later.
const CORE_ENA: usize = 0xE8;
const CORE_ST: usize = 0xF0;
const FAULT_CONTENT: usize = 0x120;
const FAULT_ADDRESS: usize = 0x124;

/// Bits of `CACHE_ILG_INT_ST`.
const WRITE_FLASH: u32 = 1 << 4;
const ENTRY_FAULT: u32 = 1 << 5;

#[derive(Debug)]
pub(crate) struct Cache {
    regs: [u32; 0x100],
    /// As many entries as the chip has pages, a power of two.
    table: Vec<u32>,
    single: bool,
    /// The core that has frozen the data and the instruction cache, so that whoever misses has to wait.
    frozen_by: [Option<usize>; 2],
}

impl Cache {
    pub fn new(chip: &Chip) -> Self {
        let mut regs = [0; 0x100];
        for (offset, value) in chip.cache_reset {
            regs[offset / 4] = *value;
        }
        Self { regs, table: vec![INVALID; chip.pages], single: chip.single_cache, frozen_by: [None; 2] }
    }
    /// The data and the code window are switched on.
    fn shown(&self) -> [bool; 2] {
        if self.single {
            let on = self.regs[ICACHE_CTRL / 4] & 1 != 0 && self.regs[ICACHE_FREEZE / 4] & 1 == 0;
            // `ICACHE_SHUT_DBUS` and `ICACHE_SHUT_IBUS`
            return [2, 1].map(|shut| on && self.regs[ICACHE_CTRL / 4 + 1] & shut == 0);
        }
        [(DCACHE_CTRL, DCACHE_FREEZE), (ICACHE_CTRL, ICACHE_FREEZE)]
            .map(|(control, freeze)| self.regs[control / 4] & 1 != 0 && self.regs[freeze / 4] & 1 == 0)
    }
}

impl Soc {
    /// Bytes of each of the two windows.
    #[inline]
    pub(crate) fn window(&self) -> u32 {
        self.chip.pages as u32 * PAGE
    }

    pub(crate) fn cache_reset(&mut self, mem: &mut Memory) {
        self.cache = Cache::new(self.chip);
        let size = self.window();
        for window in [DATA_WINDOW, CODE_WINDOW] {
            mem.unmap(window, size);
            mem.show(window, size, false);
        }
        self.cache_interrupts();
    }

    /// Entry `index` of the MMU table changed, or what lies behind it.
    fn cache_map(&mut self, mem: &mut Memory, index: usize) {
        let entry = self.cache.table[index];
        let at = index as u32 * PAGE;
        let (block, size) = if entry & PSRAM != 0 {
            (self.blocks.psram, mem.block(self.blocks.psram).len() as u32)
        } else {
            (self.blocks.flash, mem.block(self.blocks.flash).len() as u32)
        };
        if entry & INVALID != 0 || size < PAGE {
            mem.unmap(DATA_WINDOW + at, PAGE);
            mem.unmap(CODE_WINDOW + at, PAGE);
            return;
        }
        // The chip ignores the address bits it does not have.
        let offset = ((entry & NUMBER) % (size / PAGE)) * PAGE;
        if entry & PSRAM == 0 {
            self.outside_load(mem, offset);
        }
        let data = if entry & PSRAM != 0 { Access::READ_WRITE } else { Access::READ };
        // both are inside the block and aligned
        let _ = mem.map(DATA_WINDOW + at, PAGE, block, offset, data);
        let _ = mem.map(CODE_WINDOW + at, PAGE, block, offset, Access::CODE);
    }

    /// The table is reached word by word, 0x800 bytes from 0x600C5000.
    pub(crate) fn mmu_read(&self, offset: u32) -> u32 {
        let entry = self.cache.table[offset as usize / 4 % self.chip.pages];
        entry & !INVALID | (entry & INVALID) >> (INVALID.trailing_zeros() - self.chip.mmu_invalid)
    }
    pub(crate) fn mmu_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let index = offset as usize / 4 % self.chip.pages;
        // the flag right above the number of the page is higher up here
        let flag = 1 << self.chip.mmu_invalid;
        let value =
            if flag == INVALID { value & 0xFFFF } else { value & (flag - 1) | if value & flag != 0 { INVALID } else { 0 } };
        if self.cache.table[index] != value {
            self.cache.table[index] = value;
            self.cache_map(mem, index);
        }
    }

    /// External memory behind an address of the cache windows, whether the cache is on or not: what DMA sees.
    pub(crate) fn mapped(&self, mem: &Memory, address: u32) -> Option<(corekit::BlockId, usize)> {
        let window = address & !(self.window() - 1);
        if window != DATA_WINDOW && window != CODE_WINDOW {
            return None;
        }
        let entry = self.cache.table[(address / PAGE) as usize % self.chip.pages];
        let block = if entry & PSRAM != 0 { self.blocks.psram } else { self.blocks.flash };
        let pages = mem.block(block).len() as u32 / PAGE;
        (entry & INVALID == 0 && pages > 0).then(|| (block, (((entry & NUMBER) % pages) * PAGE + address % PAGE) as usize))
    }

    fn cache_interrupts(&mut self) {
        let r = &self.cache.regs;
        let pending = |ena: usize, st: usize| r[ena / 4] & r[st / 4] != 0;
        let (illegal, cores) = (pending(ILLEGAL_ENA, ILLEGAL_ST), [0, 0xC].map(|core| pending(CORE_ENA + core, CORE_ST + core)));
        self.set_source(source::CACHE_ILLEGAL, illegal);
        self.set_source(source::CACHE_CORE, cores[0]);
        self.set_source(source::CACHE_CORE + 1, cores[1]);
    }

    pub(crate) fn cache_read(&self, offset: u32) -> u32 {
        self.cache.regs.get(offset as usize / 4).copied().unwrap_or(0)
    }

    pub(crate) fn cache_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let offset = offset as usize;
        let shown = self.cache.shown();
        let Some(register) = self.cache.regs.get_mut(offset / 4) else { return };
        match offset {
            // operations that are over at once: the enable bits fall, the done bit rises
            0x1C | 0x7C => *register = 1 << 2,
            0x28 => *register = 1 << 3,
            0x34 | 0x88 => *register = 1 << 1,
            0x40 | 0x94 => *register = value & 1 << 2 | 1 << 1,
            0x4C | 0xA0 => *register = value & !(1 << 3) | 1 << 3,
            DCACHE_FREEZE | ICACHE_FREEZE => {
                *register = value & 3 | (value & 1) << 2;
                // FREEZE_MODE: "0: assert busy if CPU miss 1: assert hit if CPU miss"
                self.cache.frozen_by[(offset - DCACHE_FREEZE) / 4] = (value & 3 == 1).then_some(self.core);
            }
            0xE0 | 0xEC | 0xF8 => {
                self.cache.regs[offset / 4 + 1] &= !value;
                self.cache_interrupts();
            }
            ILLEGAL_ENA | CORE_ENA | 0xF4 => {
                *register = value;
                self.cache_interrupts();
            }
            0xE4 | 0xF0 | 0xFC..=FAULT_ADDRESS | 0x130 => {} // read only
            0x140 | 0x144 => *register = value & 0x12,       // interrupts nobody waits for
            _ => *register = value,
        }
        let after = self.cache.shown();
        if after != shown && self.held != [false; 2] {
            // whoever waits tries again
            self.held = [false; 2];
            self.stop = true;
        }
        for (n, window) in [DATA_WINDOW, CODE_WINDOW].into_iter().enumerate() {
            if after[n] != shown[n] {
                mem.show(window, self.window(), after[n]);
            }
        }
        if self.memories.outside.is_some() && after.contains(&true) && after != shown {
            // the flash may have been written while the cache was off
            for index in (0..self.chip.pages).filter(|n| self.cache.table[*n] & (INVALID | PSRAM) == 0).collect::<Vec<_>>() {
                self.cache_map(mem, index);
            }
        }
    }

    /// A core reached for an address of the windows that shows nothing, or wrote to flash. The access is over with a
    /// meaningless value and an interrupt, which ESP-IDF turns into a panic (`Cache error`). Or the core has to wait: while the other
    /// one has frozen the cache, to change the MMU table for example, only what lies in the cache is to be had. As no cache lines
    /// are modelled, the core waits with whatever it wants from there.
    #[cold]
    pub(crate) fn cache_fault(&mut self, address: u32, write: bool) -> Result<u32, BusError> {
        let code = address >= CODE_WINDOW;
        let on = self.cache.shown()[usize::from(code)];
        let core = self.core;
        if !on && self.cache.frozen_by[usize::from(code)].is_some_and(|by| by != core) {
            self.held[core] = true;
            self.stop = true;
            return Err(BusError);
        }
        let what = if on {
            let entry = self.cache.table[(address / PAGE) as usize % self.chip.pages];
            if entry & INVALID != 0 {
                self.cache.regs[FAULT_CONTENT / 4] = entry;
                self.cache.regs[FAULT_ADDRESS / 4] = address;
                self.cache.regs[ILLEGAL_ST / 4] |= ENTRY_FAULT;
                "which no page of flash or PSRAM is mapped to"
            } else if write {
                // the C3 tells of it with `DBUS_WR_ICACHE_ST`
                let (register, bit) = if self.chip.single_cache { (CORE_ST, 1 << 5) } else { (ILLEGAL_ST, WRITE_FLASH) };
                self.cache.regs[register / 4] |= bit;
                "which is flash and cannot be written like RAM"
            } else {
                self.cache.regs[FAULT_ADDRESS / 4] = address;
                "where it expects PSRAM, but the chip has none"
            }
        } else {
            // ACS_MSK: code in bit 0, data in bit 3
            self.cache.regs[(CORE_ST + 0xC * core) / 4] |= if code { 1 } else { 1 << 3 };
            "in flash or PSRAM, while the cache is off for a flash operation"
        };
        let verb = if write { "writes to" } else { "reads" };
        let name = self.name.clone();
        self.fabric.report(Severity::Error, Kind::Program, &[&name], || {
            format!("the firmware of {name} {verb} 0x{address:08X} on core {core}, {what}; it will crash")
        });
        self.cache_interrupts();
        Ok(0xBAD0_0BAD)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;
    use crate::memory::BusError;

    const EXTMEM: u32 = 0x600C_4000;
    const TABLE: u32 = 0x600C_5000;

    fn with_caches() -> (Soc, Memory) {
        let (mut soc, mut mem) = bench::bare();
        let flash = mem.block_mut(soc.blocks.flash, 0x2_0000..0x2_0004).unwrap();
        flash.copy_from_slice(&[1, 2, 3, 4]);
        soc.write_word(&mut mem, TABLE + 4 * 5, 2).unwrap(); // page 5 shows flash from 0x20000
        soc.write_word(&mut mem, EXTMEM, 1).unwrap();
        soc.write_word(&mut mem, EXTMEM + 0x60, 1).unwrap();
        (soc, mem)
    }

    #[test]
    fn a_page_appears_in_both_windows_while_the_cache_is_on() {
        let (mut soc, mut mem) = with_caches();
        assert_eq!(mem.read_u32(0x3C05_0000), Ok(0x0403_0201));
        assert_eq!(mem.read_u32(0x4205_0000), Ok(0x0403_0201));
        soc.write_word(&mut mem, EXTMEM + 0x60, 0).unwrap();
        assert_eq!(mem.read_u32(0x3C05_0000), Ok(0x0403_0201));
        assert_eq!(mem.read_u32(0x4205_0000), Err(BusError));
        assert_eq!(soc.mapped(&mem, 0x4205_0010), Some((soc.blocks.flash, 0x2_0010)));
        soc.write_word(&mut mem, TABLE + 4 * 5, INVALID).unwrap();
        assert_eq!(mem.read_u32(0x3C05_0000), Err(BusError));
    }

    /// ESP-IDF 6 freezes the caches with one core and lets the other one run on. `Cache_Freeze_ICache_Enable(CACHE_FREEZE_ACK_BUSY)`.
    #[test]
    fn the_other_core_waits_while_the_caches_are_frozen() {
        let (mut soc, mut mem) = with_caches();
        for (offset, address) in [(0x154, 0x4205_0000), (0x150, 0x3C05_0000)] {
            soc.core = 0;
            soc.write_word(&mut mem, EXTMEM + offset, 1).unwrap();
            assert_eq!(mem.read_u32(address), Err(BusError));
            soc.core = 1;
            assert_eq!((soc.cache_fault(address, false), soc.held), (Err(BusError), [false, true]));
            soc.core = 0;
            soc.write_word(&mut mem, EXTMEM + offset, 0).unwrap();
            assert_eq!((mem.read_u32(address), soc.held), (Ok(0x0403_0201), [false; 2]));
        }
        assert_eq!(soc.fabric.findings().len(), 0);
        // the core that has frozen it would wait for itself; and a miss gives anything if the mode says so
        soc.write_word(&mut mem, EXTMEM + 0x154, 1).unwrap();
        assert!(soc.cache_fault(0x4205_0000, false).is_ok());
        soc.write_word(&mut mem, EXTMEM + 0x154, 3).unwrap();
        soc.core = 1;
        assert!(soc.cache_fault(0x4205_0000, false).is_ok());
        assert_eq!(soc.fabric.findings().len(), 1);
    }

    #[test]
    fn operations_report_that_they_are_done() {
        let (mut soc, mut mem) = with_caches();
        for (offset, start, done) in [(0x28, 1, 1 << 3), (0x88, 1, 1 << 1), (0x40, 1, 1 << 1), (0x150, 1, 1 << 2)] {
            soc.write_word(&mut mem, EXTMEM + offset, start).unwrap();
            assert_ne!(soc.read_word(&mut mem, EXTMEM + offset).unwrap() & done, 0, "{offset:#x}");
        }
    }

    #[test]
    fn touching_flash_with_the_cache_off_interrupts_the_core_that_did() {
        let (mut soc, mut mem) = with_caches();
        soc.write_word(&mut mem, EXTMEM + 0xF4, 0x1F).unwrap(); // CORE1_ACS_CACHE_INT_ENA
        soc.write_word(&mut mem, EXTMEM, 0).unwrap();
        soc.core = 1;
        soc.cache_fault(0x3C05_0000, false).unwrap();
        assert!(soc.matrix.level(source::CACHE_CORE + 1) && !soc.matrix.level(source::CACHE_CORE));
        assert_eq!(soc.fabric.findings()[0].kind.name(), "program");
        soc.write_word(&mut mem, EXTMEM + 0xF8, 0x1F).unwrap();
        assert!(!soc.matrix.level(source::CACHE_CORE + 1));
    }
}
