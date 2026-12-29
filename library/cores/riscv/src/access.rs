//! Loads and stores. The fast path is a small table of pages that are plain memory, wholly allowed, and not watched; the slow
//! path is for everything else: peripherals, protection, watchpoints, unaligned addresses, and stores into code.

use crate::config::{MPP, MPRV};
use crate::cpu::Cpu;
use crate::pmp::Want;
use crate::trap::{Fault, cause};
use crate::trigger::Access;
use crate::{Bus, Cycles, Memory, PAGE, Width};

const PAGES: usize = 256;
const OFFSET: u32 = PAGE - 1;
/// No aligned address looks like this.
pub(crate) const NO_PAGE: u32 = u32::MAX;

/// Where the bytes of some pages are in `Memory::bytes`, by the low bits of their number.
#[derive(Debug, Clone)]
pub(crate) struct Pages(Box<[(u32, u32); PAGES]>);

impl Default for Pages {
    fn default() -> Self {
        Self(Box::new([(NO_PAGE, 0); PAGES]))
    }
}

impl Pages {
    /// Position of an aligned access of so many bytes, if its page is in the table.
    #[inline(always)]
    pub fn find(&self, address: u32, bytes: u32) -> Option<usize> {
        let (page, at) = self.0[(address / PAGE) as usize % PAGES];
        (address & (!OFFSET | (bytes - 1)) == page).then_some((at + (address & OFFSET)) as usize)
    }

    fn keep(&mut self, address: u32, at: u32) {
        self.0[(address / PAGE) as usize % PAGES] = (address & !OFFSET, at & !OFFSET);
    }

    pub fn clear(&mut self) {
        self.0.fill((NO_PAGE, 0));
    }
}

impl Cpu {
    /// Whose rights loads and stores have.
    pub(crate) fn data_as_machine(&self) -> bool {
        if self.machine && self.mstatus & MPRV != 0 { self.mstatus & MPP != 0 } else { self.machine }
    }

    /// Bytes that may be fetched from `pc` on, up to the end of its page.
    pub(crate) fn room(&self, pc: u32) -> u32 {
        let rest = PAGE - (pc & OFFSET);
        if self.pmp.allows_page(pc, Want::Fetch, self.machine) {
            // an instruction may reach into the next page
            let next = self.pmp.allows(pc.wrapping_add(rest), 2, Want::Fetch, self.machine);
            return rest + if next { 2 } else { 0 };
        }
        let allowed = |at: &u32| self.pmp.allows(pc.wrapping_add(*at), 2, Want::Fetch, self.machine);
        (0..rest).step_by(2).take_while(allowed).count() as u32 * 2
    }

    /// What the core may do has changed.
    pub(crate) fn forget_pages(&mut self) {
        self.loads.clear();
        self.stores.clear();
        self.clear = [NO_PAGE; 2];
    }

    /// Whether nothing on the page of this address needs a second look: neither the protection nor the triggers.
    fn page_is_clear(&self, address: u32, store: bool) -> bool {
        let want = if store { Want::Write } else { Want::Read };
        self.pmp.allows_page(address, want, self.data_as_machine()) && !self.triggers.near(address, store)
    }

    #[inline]
    fn check(&mut self, address: u32, bytes: u32, store: bool) -> Result<(), Fault> {
        // an address that is not aligned may reach into the next page
        if address & (!OFFSET | (bytes - 1)) == self.clear[usize::from(store)] {
            return Ok(());
        }
        self.look_closer(address, bytes, store)
    }

    fn look_closer(&mut self, address: u32, bytes: u32, store: bool) -> Result<(), Fault> {
        let (want, what, number) =
            if store { (Want::Write, Access::Store, cause::STORE) } else { (Want::Read, Access::Load, cause::LOAD) };
        if self.triggers.matches(address, bytes, what, self.machine) {
            return Err(Fault { cause: cause::BREAKPOINT, value: address });
        }
        if !self.pmp.allows(address, bytes, want, self.data_as_machine()) {
            return Err(Fault { cause: number, value: address });
        }
        if self.page_is_clear(address, store) {
            self.clear[usize::from(store)] = address & !OFFSET;
        }
        Ok(())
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
        if !address.is_multiple_of(bytes) {
            if !self.config.unaligned {
                return Err(Fault { cause: cause::LOAD_UNALIGNED, value: address });
            }
            let mut value = 0;
            for n in 0..bytes {
                value |= self.load_slow(mem, bus, address.wrapping_add(n), Width::Byte, now)? << (8 * n);
            }
            return Ok(value);
        }
        self.check(address, bytes, false)?;
        let failed = |_| Fault { cause: cause::LOAD, value: address };
        let Some((at, access)) = mem.position(address) else {
            self.bus_used = true;
            if self.poll.active && !bus.steady(self.core, address) {
                self.poll.spoil();
            }
            return bus.read(mem, self.core, address, width, now).map_err(failed);
        };
        if access.words_only {
            return if width == Width::Word { mem.read_u32(address).map_err(failed) } else { Err(failed(crate::BusError)) };
        }
        if self.page_is_clear(address, false) {
            self.loads.keep(address, at);
        }
        mem.load(address, width).map_err(failed)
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
        if !address.is_multiple_of(bytes) {
            if !self.config.unaligned {
                return Err(Fault { cause: cause::STORE_UNALIGNED, value: address });
            }
            // all or nothing: what a later byte may not do must not leave the earlier ones behind
            self.check(address, bytes, true)?;
            for n in 0..bytes {
                self.store_slow(mem, bus, address.wrapping_add(n), Width::Byte, value >> (8 * n) & 0xFF, now)?;
            }
            return Ok(());
        }
        self.check(address, bytes, true)?;
        let failed = |_| Fault { cause: cause::STORE, value: address };
        let plain = mem.position(address).filter(|(_, access)| access.write);
        let Some((at, access)) = plain else {
            self.poll.command();
            self.bus_used = true;
            return bus.write(mem, self.core, address, width, value, now).map_err(failed);
        };
        if access.words_only && width != Width::Word {
            return Err(failed(crate::BusError));
        }
        if self.poll.active {
            self.poll.store(mem, address);
        } else if !access.words_only && self.page_is_clear(address, true) {
            self.stores.keep(address, at);
        }
        let before = mem.contents();
        let done = mem.store(address, width, value);
        // code has changed: this run may be the one
        self.bus_used |= mem.contents() != before;
        done.map_err(failed)
    }

    /// LR, SC and AMO on a word, which has to be aligned on every core. The result is what goes to rd.
    pub(crate) fn atomic<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, op: crate::op::Op, now: Cycles) -> Result<u32, Fault> {
        use crate::op::Kind;
        let (address, value) = (self.x[usize::from(op.s % 32)], self.x[usize::from(op.t % 32)]);
        let load = op.kind == Kind::LrW;
        if !address.is_multiple_of(4) {
            let cause = if load { cause::LOAD_UNALIGNED } else { cause::STORE_UNALIGNED };
            return Err(Fault { cause, value: address });
        }
        if load {
            let value = self.load_slow(mem, bus, address, Width::Word, now)?;
            self.reserved = Some((address, value));
            self.poll.spoil();
            return Ok(value);
        }
        self.check(address, 4, true)?;
        // whatever goes wrong counts as a failed store
        let as_store =
            |fault: Fault| Fault { cause: if fault.cause == cause::LOAD { cause::STORE } else { fault.cause }, ..fault };
        let old = self.load_slow(mem, bus, address, Width::Word, now).map_err(as_store)?;
        if op.kind == Kind::ScW {
            // another core may have been there meanwhile
            let holds = self.reserved.take() == Some((address, old));
            if holds {
                self.store_slow(mem, bus, address, Width::Word, value, now)?;
            }
            return Ok(u32::from(!holds));
        }
        let new = match op.i {
            0 => old.wrapping_add(value),
            1 => value,
            4 => old ^ value,
            8 => old | value,
            12 => old & value,
            16 => (old as i32).min(value as i32) as u32,
            20 => (old as i32).max(value as i32) as u32,
            24 => old.min(value),
            _ => old.max(value),
        };
        self.store_slow(mem, bus, address, Width::Word, new, now)?;
        Ok(old)
    }
}
