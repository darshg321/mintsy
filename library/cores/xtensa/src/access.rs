//! Loads and stores that the fast path in `memory` refuses: peripherals, unaligned addresses, stores into code, and
//! errors.

use crate::cpu::{Cpu, allowed_data, cause};
use crate::system::DEBUG_LEVEL;
use crate::{Bus, Cycles, Memory, Width};

/// An access that failed: EXCCAUSE and EXCVADDR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fault {
    pub cause: u32,
    pub address: u32,
}

impl Cpu {
    /// Region protection, and the rule of the instruction bus. Returns whether plain memory is there.
    #[inline]
    fn check(&self, mem: &Memory, address: u32, width: Width, store: bool) -> Result<bool, Fault> {
        if !allowed_data(self.dtlb[(address >> 29) as usize]) {
            let cause = if store { cause::STORE_PROHIBITED } else { cause::LOAD_PROHIBITED };
            return Err(Fault { cause, address });
        }
        let Some(access) = mem.access(address) else { return Ok(false) };
        if access.words_only && (width != Width::Word || !address.is_multiple_of(4)) {
            return Err(Fault { cause: cause::LOAD_STORE_ERROR, address });
        }
        Ok(access.write || !store)
    }

    /// Whether a watchpoint for stores is near.
    #[inline(always)]
    pub(crate) fn guarded(&self, address: u32) -> bool {
        address.wrapping_sub(self.guard.0) < self.guard.1
    }

    /// Before a store of so many bytes, or before it is split into smaller ones: watchpoints.
    pub(crate) fn check_watchpoints(&self, address: u32, bytes: u32) -> Result<(), Fault> {
        if self.guard.1 == 0 || self.level() >= DEBUG_LEVEL {
            return Ok(());
        }
        match self.watched(address, bytes, true) {
            Some(index) => Err(Fault { cause: cause::WATCHPOINT + index, address }),
            None => Ok(()),
        }
    }

    /// What becomes of an access that has failed.
    fn refused<B: Bus>(&self, bus: &B, address: u32) -> Fault {
        Fault { cause: if bus.waits(self.core()) { cause::WAIT } else { cause::LOAD_STORE_PIF_ADDRESS }, address }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn load_slow<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        width: Width,
        now: Cycles,
    ) -> Result<u32, Fault> {
        let bytes = width.bytes();
        let plain = self.check(mem, address, width, false)?;
        if !address.is_multiple_of(bytes) {
            return self.load_unaligned(mem, bus, address, bytes, now);
        }
        let value = if plain {
            match width {
                Width::Byte => mem.read_u8(address).map(u32::from),
                Width::Half => mem.read_u16(address).map(u32::from),
                Width::Word => mem.read_u32(address),
            }
        } else {
            self.bus_used = true;
            if self.poll.active && !bus.steady(self.core(), address) {
                self.poll.spoil();
            }
            bus.read(mem, self.core(), address, width, now)
        };
        value.map_err(|_| self.refused(bus, address))
    }

    /// The hardware takes the words around the address and cuts out what was asked for (XCHAL_UNALIGNED_LOAD_HW).
    fn load_unaligned<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        bytes: u32,
        now: Cycles,
    ) -> Result<u32, Fault> {
        let shift = (address & 3) * 8;
        let low = self.load_slow(mem, bus, address & !3, Width::Word, now)?;
        let high = if (address & 3) + bytes > 4 {
            self.load_slow(mem, bus, (address & !3).wrapping_add(4), Width::Word, now)?
        } else {
            0
        };
        let value = ((u64::from(high) << 32 | u64::from(low)) >> shift) as u32;
        Ok(if bytes == 2 { value & 0xFFFF } else { value })
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn store_slow<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        width: Width,
        value: u32,
        now: Cycles,
    ) -> Result<(), Fault> {
        let bytes = width.bytes();
        self.check_watchpoints(address, bytes)?;
        let plain = self.check(mem, address, width, true)?;
        if !address.is_multiple_of(bytes) {
            // byte by byte; nothing must be written if the end is out of bounds
            let last = address.wrapping_add(bytes - 1);
            self.check(mem, last, Width::Byte, true)?;
            for (offset, byte) in (0..bytes).zip(value.to_le_bytes()) {
                self.store_slow(mem, bus, address.wrapping_add(offset), Width::Byte, byte.into(), now)?;
            }
            return Ok(());
        }
        // the hot loop has to look again: this may have been code, or a peripheral
        self.bus_used = true;
        if !plain {
            self.poll.command();
        } else if self.poll.active {
            self.poll.store(mem, address);
        }
        let done = if plain {
            match width {
                Width::Byte => mem.write_u8(address, value as u8),
                Width::Half => mem.write_u16(address, value as u16),
                Width::Word => mem.write_u32(address, value),
            }
        } else {
            bus.write(mem, self.core(), address, width, value, now)
        };
        done.map_err(|_| self.refused(bus, address))
    }

    /// Any load; for everything that is not in the hot loop.
    #[inline]
    pub(crate) fn load32<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, address: u32, now: Cycles) -> Result<u32, Fault> {
        match mem.load32(address) {
            Some(value) => Ok(value),
            None => self.load_slow(mem, bus, address, Width::Word, now),
        }
    }

    #[inline]
    pub(crate) fn store32<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        value: u32,
        now: Cycles,
    ) -> Result<(), Fault> {
        if !self.guarded(address) && mem.store32(address, value) {
            Ok(())
        } else {
            self.store_slow(mem, bus, address, Width::Word, value, now)
        }
    }

    /// S32C1I: store if memory holds SCOMPARE1; returns what it held. The low bits of the address are ignored.
    pub(crate) fn compare_and_swap<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        value: u32,
        now: Cycles,
    ) -> Result<u32, Fault> {
        let address = address & !3;
        self.check_watchpoints(address, 4)?;
        let old = self.load32(mem, bus, address, now)?;
        // a store has to be allowed even if none happens
        self.check(mem, address, Width::Word, true)?;
        if old == self.scompare1 {
            self.store32(mem, bus, address, value, now)?;
        }
        Ok(old)
    }
}
